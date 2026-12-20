//! File transfer formats and clipboard observation. No file contents are read.
use std::{
    mem::offset_of,
    num::NonZeroU32,
    os::windows::ffi::OsStrExt,
    path::{Path, PathBuf},
    thread,
};

use clipboard_win::{Clipboard, Monitor, formats::CF_HDROP, raw};
use drift_core::v1::{
    ActionError, ActionResult, ClipboardWrite, CutItems, ItemCommand, ItemKind,
    item_command::Operation,
};
use gpui_kit::Context;
use windows::Win32::{
    Foundation::HWND,
    System::{
        Ole::{DROPEFFECT_COPY, DROPEFFECT_MOVE},
        SystemServices::{SFGAO_CANCOPY, SFGAO_CANMOVE, SFGAO_FILESYSTEM},
    },
    UI::{
        Shell::{DROPFILES, SIATTRIBFLAGS_AND},
        WindowsAndMessaging::IsWindow,
    },
};

use super::{items, mutable_path, path_key, presentation, sta};
use crate::{explorer::Explorer, filesystem::ClipboardReply};

#[cfg(test)]
mod clipboard_test;

const PREFERRED: &str = "Preferred DropEffect";

// Publish one eager drop for all selections. Invoking a menu verb then
// flushing its delayed data races clipboard readers, including our own watcher.
struct FileDrop {
    files: Vec<u8>,
    effect: u32,
}

impl FileDrop {
    fn prepare(request: &ItemCommand) -> Result<Self, ActionError> {
        let operation = request.operation();
        let (capability, effect) = match operation {
            Operation::Copy => (SFGAO_CANCOPY, DROPEFFECT_COPY),
            Operation::Cut => (SFGAO_CANMOVE, DROPEFFECT_MOVE),
            Operation::Unspecified => return Err(ActionError::InvalidInput),
        };
        if request.items.is_empty()
            || request
                .items
                .iter()
                .any(|item| item.kind() == ItemKind::Unspecified)
        {
            return Err(ActionError::InvalidInput);
        }
        let paths = request
            .items
            .iter()
            .map(|item| {
                if operation == Operation::Cut {
                    return mutable_path(item).ok_or(ActionError::Disabled);
                }
                items::decode_path(item.path.as_ref())
            })
            .collect::<Result<Vec<_>, _>>()?;
        let paths = paths.iter().map(PathBuf::as_path);
        let required = SFGAO_FILESYSTEM | capability;
        let allowed = items::item_array(paths.clone())
            .and_then(|array| {
                // SAFETY: the worker owns the shell array for the entire call.
                unsafe { array.GetAttributes(SIATTRIBFLAGS_AND, required) }
            })
            .map_err(|error| {
                super::action_result(Err(error))
                    .failure()
                    .unwrap_or(ActionError::Unavailable)
            })?;
        if !allowed.contains(required) {
            return Err(ActionError::Disabled);
        }
        Ok(Self {
            files: Self::encode(paths),
            effect: effect.0,
        })
    }

    fn encode<'a>(paths: impl Iterator<Item = &'a Path>) -> Vec<u8> {
        // clipboard-win's file-list writer accepts UTF-8 strings only. Use
        // its raw writer so unpaired native UTF-16 units also survive.
        let header = size_of::<DROPFILES>();
        let mut files = vec![0; header];
        files[..4].copy_from_slice(&(header as u32).to_le_bytes());
        files[offset_of!(DROPFILES, fWide)] = 1;
        for path in paths {
            files.extend(
                path.as_os_str()
                    .encode_wide()
                    .chain([0])
                    .flat_map(u16::to_le_bytes),
            );
        }
        files.extend_from_slice(&[0, 0]);
        files
    }

    fn publish(
        &self,
        owner: HWND,
        sequence: Option<NonZeroU32>,
        cancelled: impl FnOnce() -> bool,
    ) -> Result<ClipboardWrite, ActionError> {
        let preferred = raw::register_format(PREFERRED).ok_or(ActionError::Io)?;
        let _clipboard = Clipboard::new_attempts_for(owner.0, 8).map_err(|_| ActionError::Io)?;
        // A newer request, closed window or another writer wins even if
        // the selection took a long time to resolve or the clipboard was busy.
        // SAFETY: IsWindow only checks the borrowed window handle.
        if cancelled() || !unsafe { IsWindow(Some(owner)) }.as_bool() || sequence != raw::seq_num()
        {
            return Ok(ClipboardWrite {
                result: Some(ActionResult::cancelled()),
                revision: None,
            });
        }
        // Publish the intent first. A failed cut must never look like a copy.
        raw::set(preferred.get(), &self.effect.to_le_bytes()).map_err(|_| ActionError::Io)?;
        if raw::set_without_clear(CF_HDROP, &self.files).is_err() {
            let _ = raw::empty();
            return Err(ActionError::Io);
        }
        // Capture our revision before another writer can acquire the clipboard.
        let revision = raw::seq_num()
            .filter(|&new| Some(new) != sequence)
            .map(|value| u64::from(value.get()));
        Ok(ClipboardWrite {
            result: Some(ActionResult::completed()),
            revision,
        })
    }
}

pub fn item_commands(
    window: &gpui_kit::Window,
) -> impl Fn(ItemCommand) -> Result<ClipboardReply, ActionError> + use<> {
    let hwnd = presentation::handle(window).map(|handle| handle.0 as isize);
    let pool = sta::Pool::new("drift-item-command", 1);
    move |request| {
        let hwnd = hwnd.ok_or(ActionError::Unavailable)?;
        let sequence = raw::seq_num();
        let (tx, rx) = async_channel::bounded(1);
        pool.submit(move || async move {
            if tx.is_closed() {
                return;
            }
            let reply = FileDrop::prepare(&request)
                .and_then(|drop| drop.publish(HWND(hwnd as _), sequence, || tx.is_closed()))
                .unwrap_or_else(|error| ClipboardWrite {
                    result: Some(ActionResult::failed(error)),
                    revision: None,
                });
            let _ = tx.try_send(reply);
        })?;
        Ok(rx)
    }
}

pub fn can_paste() -> bool {
    raw::is_format_avail(CF_HDROP)
}

// Never infer a move from a combination of flags, a malformed value, or
// presentation state. Ordinary CF_HDROP without an effect is a copy.
fn is_cut(preferred: u32) -> Result<bool, ActionError> {
    if !raw::is_format_avail(preferred) {
        return Ok(false);
    }
    let mut effect = [0; 4];
    if raw::get(preferred, &mut effect).ok() != Some(effect.len()) {
        return Err(ActionError::InvalidData);
    }
    move_requested(u32::from_le_bytes(effect))
}

fn move_requested(effect: u32) -> Result<bool, ActionError> {
    if effect == DROPEFFECT_MOVE.0 {
        Ok(true)
    } else if effect & DROPEFFECT_COPY.0 != 0 {
        Ok(false)
    } else {
        Err(ActionError::Disabled)
    }
}

pub(super) struct Cut(NonZeroU32);

pub(super) fn read_files(expected: NonZeroU32) -> Result<(Vec<PathBuf>, Option<Cut>), ActionError> {
    let preferred = raw::register_format(PREFERRED).ok_or(ActionError::Unavailable)?;
    let mut paths = Vec::new();
    let sequence = {
        let _clipboard = Clipboard::new_attempts(10).map_err(|_| ActionError::Unavailable)?;
        if raw::seq_num() != Some(expected) {
            return Err(ActionError::Conflict);
        }
        if !can_paste() {
            return Err(ActionError::Disabled);
        }
        let moving = is_cut(preferred.get())?;
        raw::get_file_list_path(&mut paths).map_err(|_| ActionError::InvalidData)?;
        if !moving {
            return Ok((paths, None));
        }
        // Delayed rendering may itself advance the sequence while locked.
        raw::seq_num().ok_or(ActionError::Unavailable)?
    };
    Ok((paths, Some(Cut(sequence))))
}

impl Cut {
    pub(super) fn complete(self) {
        // MoveItems owns the whole move, including source removal. Sending a
        // second "Paste Succeeded" MOVE can delete a surviving Shell item.
        // Clear only the original cut, never a newer clipboard from another app.
        if let Ok(_clipboard) = Clipboard::new_attempts(10)
            && raw::seq_num() == Some(self.0)
        {
            let _ = raw::empty();
        }
    }
}

fn read_cut_items(preferred: u32) -> CutItems {
    if !raw::is_format_avail(preferred) || !raw::is_format_avail(CF_HDROP) {
        return CutItems::default();
    }
    let mut paths = Vec::new();
    {
        // A clipboard owner can supply files lazily. Only the watcher waits.
        let Ok(_clipboard) = Clipboard::new_attempts(8) else {
            return CutItems::default();
        };
        if is_cut(preferred) != Ok(true) || raw::get_file_list_path(&mut paths).is_err() {
            return CutItems::default();
        }
    }
    CutItems {
        keys: paths
            .iter()
            .map(|path| path_key(path))
            .filter(|key| !key.is_empty())
            .collect(),
    }
}

pub fn watch_cut_items(cx: &Context<Explorer>) {
    let (ready, setup) = async_channel::bounded(1);
    let (send, updates) = async_channel::bounded(1);
    let worker = thread::Builder::new()
        .name("drift-clipboard".into())
        .spawn(move || {
            let Some(preferred) = raw::register_format(PREFERRED) else {
                return;
            };
            let Ok(mut monitor) = Monitor::new() else {
                return;
            };
            if ready.try_send(monitor.shutdown_channel()).is_err() {
                return;
            }
            // Subscribe before the first read. Coalesce complete snapshots if the
            // owner changes again while the explorer is busy.
            loop {
                if send.force_send(read_cut_items(preferred.get())).is_err()
                    || !matches!(monitor.recv(), Ok(true))
                {
                    break;
                }
            }
        });
    if worker.is_err() {
        return;
    }
    let task = cx.spawn(async move |view, cx| {
        let Ok(_shutdown) = setup.recv().await else {
            return;
        };
        while let Ok(items) = updates.recv().await {
            if view
                .update(cx, |view, cx| view.replace_cut_items(items, cx))
                .is_err()
            {
                break;
            }
        }
    });
    cx.on_release(move |_, _| drop(task)).detach();
}

#[test]
fn a_move_requires_exclusive_intent() {
    use windows::Win32::System::Ole::DROPEFFECT_LINK;

    assert_eq!(move_requested(DROPEFFECT_MOVE.0), Ok(true));
    assert_eq!(
        move_requested(DROPEFFECT_COPY.0 | DROPEFFECT_MOVE.0),
        Ok(false)
    );
    assert_eq!(
        move_requested(DROPEFFECT_LINK.0),
        Err(ActionError::Disabled)
    );
}

#[test]
fn windows_reads_one_drop_in_order_across_roots_without_using_the_clipboard() {
    use std::{ffi::OsString, os::windows::ffi::OsStringExt, path::PathBuf};
    use windows::Win32::{
        Foundation::GlobalFree,
        System::Memory::{GMEM_FIXED, GlobalAlloc},
        UI::Shell::{DragQueryFileW, HDROP},
    };
    let name = OsString::from_wide(&[0xd800, 0x61]);
    let paths = [
        PathBuf::from(r"C:\자료").join(&name),
        PathBuf::from(r"\\host\공유").join(name),
    ];
    let files = FileDrop::encode(paths.iter().map(|p| p.as_path()));
    // SAFETY: GMEM_FIXED returns a pointer valid until GlobalFree. Windows
    // only reads the copied bytes and writes to the supplied output slices.
    let decoded: Vec<_> = unsafe {
        let mem = GlobalAlloc(GMEM_FIXED, files.len()).unwrap();
        std::ptr::copy_nonoverlapping(files.as_ptr(), mem.0.cast(), files.len());
        let drop = HDROP(mem.0);
        let count = DragQueryFileW(drop, u32::MAX, None);
        let result = (0..count)
            .map(|index| {
                let mut buf = [0; 260];
                let n = DragQueryFileW(drop, index, Some(&mut buf)) as usize;
                PathBuf::from(OsString::from_wide(&buf[..n]))
            })
            .collect();
        let _ = GlobalFree(Some(mem));
        result
    };
    assert_eq!(decoded, paths);
}
