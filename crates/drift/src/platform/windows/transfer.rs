//! Each Shell operation stays on its own STA. Deletions can run alongside copies.
mod concurrent;
mod history;
mod progress;
pub(super) use history::placement;

use drift_core::v1::{
    ActionError, ActionResult, CreateFolder, ItemKind, ItemTarget, PathValue, TransferResult,
    TrashItems, delete_items::Mode, drop_items::Effect, transfer_result::Receipt,
};
use std::{
    collections::HashSet,
    num::NonZeroU32,
    path::{Component, Path, PathBuf, Prefix},
};
use windows::Win32::{
    Foundation::HWND,
    System::Com::{CLSCTX_INPROC_SERVER, CoCreateInstance},
    UI::{
        Shell::{
            FILEOPERATION_FLAGS, FOF_ALLOWUNDO, FOF_NO_CONNECTED_ELEMENTS, FOF_RENAMEONCOLLISION,
            FOF_WANTNUKEWARNING, FOFX_RECYCLEONDELETE, FileOperation, IFileOperation,
        },
        WindowsAndMessaging::IsWindow,
    },
};

use super::{
    action_result, clipboard, decode, encode, identity, items, path_key, presentation, server, sta,
    trash,
};
use crate::filesystem::{Transfer, TransferControl, TransferReply};
use concurrent::{Work, Workers};

fn native(value: &PathValue) -> Result<PathBuf, ActionError> {
    decode(value)
        .map(PathBuf::from)
        .ok_or(ActionError::InvalidInput)
}

// Resolve drive letters and UNC shares lexically. Hover must not contact a
// server or rescan a large selection on every mouse event.
pub struct DropSources {
    sources: HashSet<Vec<u8>>,
    parents: HashSet<Vec<u8>>,
    roots: HashSet<Vec<u8>>,
}

impl DropSources {
    pub fn new(items: &[ItemTarget]) -> Option<Self> {
        let mut group = Self {
            sources: HashSet::new(),
            parents: HashSet::new(),
            roots: HashSet::new(),
        };
        for item in items {
            let path = mutable_path(item)?;
            group.sources.insert(path_key(&path));
            group.parents.insert(path_key(path.parent()?));
            group.roots.insert(path_key(path.ancestors().last()?));
        }
        (!items.is_empty() && group.sources.len() == items.len()).then_some(group)
    }

    pub fn default_effect(&self, folder: &Path) -> Option<Effect> {
        let key = path_key(folder);
        if key.is_empty()
            || server(folder).is_some()
            || self.parents.contains(&key)
            || folder
                .ancestors()
                .any(|path| self.sources.contains(&path_key(path)))
        {
            return None;
        }
        let same_drive =
            self.roots.len() == 1 && self.roots.contains(&path_key(folder.ancestors().last()?));
        Some(if same_drive {
            Effect::Move
        } else {
            Effect::Copy
        })
    }
}

fn transfer(
    request: Transfer,
    sequence: Option<NonZeroU32>,
    owner: Option<HWND>,
    flags: FILEOPERATION_FLAGS,
    work: Option<Work>,
) -> Result<TransferResult, ActionError> {
    if let Some(w) = &work {
        w.updates
            .control
            .trace
            .worker
            .get_or_init(std::time::Instant::now);
    }
    let cancelled = || {
        work.as_ref()
            .is_some_and(|w| w.updates.control.observe_cancel())
    };
    let stopped = |effect: Effect| {
        Ok(TransferResult {
            result: Some(ActionResult::cancelled()),
            effect: effect.into(),
            ..Default::default()
        })
    };
    if cancelled() {
        return stopped(match &request {
            Transfer::InternalDrop(drop) => drop.effect(),
            Transfer::Drop(_) => Effect::Copy,
            _ => Effect::Unspecified,
        });
    }
    let (folder, paths, cut) = match request {
        // The offer is only valid during the window's drop callback.
        Transfer::ImportDrop(_) => return Err(ActionError::Unavailable),
        Transfer::CreateFolder(request) => return create_folder(request),
        Transfer::Rename(request) => return rename(request),
        Transfer::InternalDrop(drop) => {
            let folder = native(drop.destination.as_ref().ok_or(ActionError::InvalidInput)?)?;
            let moving = match drop.effect() {
                Effect::Move => true,
                Effect::Copy => false,
                Effect::Unspecified => return Err(ActionError::InvalidInput),
            };
            DropSources::new(&drop.items)
                .and_then(|group| group.default_effect(&folder))
                .ok_or(ActionError::InvalidInput)?;
            let mut verification = identity::Verification::default();
            let mut paths = Vec::with_capacity(drop.items.len());
            for item in &drop.items {
                if cancelled() {
                    return stopped(drop.effect());
                }
                paths.push(checked_path(item, &mut verification)?);
            }
            return perform(&folder, paths, moving, owner, flags, work);
        }
        Transfer::Delete(request) => {
            let policy = deletion(request.mode())?;
            let _guard = work
                .as_ref()
                .map(|w| w.reserve_delete(&request.items))
                .transpose()?;
            return delete(request.items, owner, policy, work.map(|w| w.updates));
        }
        Transfer::Restore(request) => return trash::restore(request.ids),
        Transfer::Purge(request) => return purge(request.ids, owner),
        Transfer::ReturnItems(request) => return history::return_items(request, owner),
        Transfer::Drop(drop) => (
            native(drop.destination.as_ref().ok_or(ActionError::InvalidInput)?)?,
            drop.sources
                .iter()
                .map(native)
                .collect::<Result<Vec<_>, _>>()?,
            None,
        ),
        Transfer::PasteInto(target) => {
            let folder = native(
                target
                    .destination
                    .as_ref()
                    .ok_or(ActionError::InvalidInput)?,
            )?;
            let sequence = sequence.ok_or(ActionError::Unavailable)?;
            if target
                .expected_revision
                .is_some_and(|v| v != u64::from(sequence.get()))
            {
                return Err(ActionError::Conflict);
            }
            let (paths, cut) = clipboard::read_files(sequence)?;
            (folder, paths, cut)
        }
    };
    let result = perform(&folder, paths, cut.is_some(), owner, flags, work)?;
    if let Some(cut) = cut
        && result.result == Some(ActionResult::completed())
    {
        cut.complete();
    }
    Ok(result)
}

fn perform(
    folder: &Path,
    mut sources: Vec<PathBuf>,
    moving: bool,
    owner: Option<HWND>,
    mut flags: FILEOPERATION_FLAGS,
    work: Option<Work>,
) -> Result<TransferResult, ActionError> {
    let effect = if moving { Effect::Move } else { Effect::Copy };
    if let Some(w) = &work {
        let _ = w.updates.control.trace.effect.set(effect);
    }
    let destination_key = path_key(folder);
    if destination_key.is_empty() || server(folder).is_some() || sources.is_empty() {
        return Err(ActionError::InvalidInput);
    }
    let mut parents = HashSet::new();
    for path in &sources {
        if path.file_name().is_none() || destination_key.starts_with(&path_key(path)) {
            return Err(ActionError::InvalidInput);
        }
        parents.insert(path.parent().ok_or(ActionError::InvalidInput)?);
    }
    let same_folder = |p: &Path| {
        p.parent()
            .is_some_and(|dir| path_key(dir) == destination_key)
    };
    let source_folders = if moving {
        let folders = parents.into_iter().map(|p| encode(p.as_os_str())).collect();
        // A cut pasted back into its own folder is already in place.
        sources.retain(|p| !same_folder(p));
        folders
    } else {
        // Only a pure in-place duplicate can opt the whole batch into
        // automatic renaming. Mixed-folder collisions need a user choice.
        if sources.iter().all(|path| same_folder(path)) {
            flags |= FOF_RENAMEONCOLLISION;
        }
        Vec::new()
    };
    let _guard = work
        .as_ref()
        .map(|w| w.reserve_transfer(&sources, folder))
        .transpose()?;
    let report = progress::Report::for_placement(&sources, folder, work.map(|w| w.updates));
    let result = if sources.is_empty() {
        ActionResult::completed()
    } else {
        run_operation(&report, owner, flags, |operation| {
            let destination = items::shell_item(folder)?;
            let selection =
                items::checked_item_array(sources.iter().map(PathBuf::as_path), || {
                    report.check_cancel()
                })?;
            // SAFETY: selection and destination are live on this worker's STA.
            unsafe {
                if moving {
                    operation.MoveItems(&selection, &destination)
                } else {
                    operation.CopyItems(&selection, &destination)
                }
            }
        })
    };
    Ok(TransferResult {
        result: Some(result),
        effect: effect.into(),
        source_folders,
        receipt: Receipt::placements(report.placements(&sources, moving, &result)),
    })
}

fn create_folder(request: CreateFolder) -> Result<TransferResult, ActionError> {
    use std::io::ErrorKind;

    let folder = native(
        request
            .destination
            .as_ref()
            .ok_or(ActionError::InvalidInput)?,
    )?;
    if server(&folder).is_some()
        || !valid_name(&request.name)
        || mutable_path(&crate::filesystem::item_target(
            &folder.join(&request.name),
            true,
        ))
        .is_none()
    {
        return Err(ActionError::InvalidInput);
    }
    for number in 1..=u32::MAX {
        let name = if number == 1 {
            request.name.clone()
        } else {
            format!("{} ({number})", request.name)
        };
        match std::fs::create_dir(folder.join(&name)) {
            Ok(()) => {
                let path = folder.join(&name);
                let mut target = crate::filesystem::item_target(&path, true);
                let created_entry =
                    identity::changed(&path, identity::parent_id(&folder).as_ref()).ok();
                target.expected_identity = created_entry
                    .as_ref()
                    .and_then(|record| record.identity.clone())
                    .map(Box::new);
                return Ok(TransferResult::created(target, created_entry));
            }
            Err(error) => match error.kind() {
                ErrorKind::AlreadyExists => continue,
                ErrorKind::PermissionDenied => return Err(ActionError::AccessDenied),
                ErrorKind::NotFound | ErrorKind::NotADirectory => {
                    return Err(ActionError::NotFound);
                }
                _ => return Err(ActionError::Io),
            },
        }
    }
    Err(ActionError::Io)
}

// Pure check shared by menu visibility and the worker. Never resolve a
// displayed name, a drive/share root or a parent segment into a mutation.
pub fn mutable_items(items: &[ItemTarget]) -> bool {
    !items.is_empty() && items.iter().all(|item| mutable_path(item).is_some())
}

pub fn mutable_path(item: &ItemTarget) -> Option<PathBuf> {
    let path = items::decode_path(item.path.as_ref()).ok()?;
    let mut parts = path.components();
    let Component::Prefix(prefix) = parts.next()? else {
        return None;
    };
    if !matches!(prefix.kind(), Prefix::Disk(_) | Prefix::VerbatimDisk(_) | Prefix::UNC(..) | Prefix::VerbatimUNC(..))
        || !matches!(parts.next(), Some(Component::RootDir))
        || path.file_name().is_none()
        || parts.any(|part| !matches!(part, Component::Normal(name) if !name.as_encoded_bytes().contains(&b':')))
        || item.kind() == ItemKind::Unspecified
    {
        return None;
    }
    Some(path)
}

// Check the entry itself, including directory links, again on the worker.
fn checked_path(
    item: &ItemTarget,
    verification: &mut identity::Verification,
) -> Result<PathBuf, ActionError> {
    let path = mutable_path(item).ok_or(ActionError::InvalidInput)?;
    verify(item, &path, verification)?;
    Ok(path)
}

fn verify(
    item: &ItemTarget,
    path: &Path,
    verification: &mut identity::Verification,
) -> Result<(), ActionError> {
    use std::os::windows::fs::MetadataExt;
    use windows_sys::Win32::Storage::FileSystem::FILE_ATTRIBUTE_DIRECTORY;
    let directory = if let Some(expected) = &item.expected_identity {
        verification.check(path, expected)?
    } else {
        let info = std::fs::symlink_metadata(path).map_err(identity::file_error)?;
        info.file_attributes() & FILE_ATTRIBUTE_DIRECTORY != 0
    };
    if directory != (item.kind() == ItemKind::Folder) {
        return Err(ActionError::InvalidInput);
    }
    Ok(())
}

pub fn valid_name(name: &str) -> bool {
    if name.is_empty()
        || name.ends_with([' ', '.'])
        || name.encode_utf16().count() > 255
        || name.contains(['<', '>', ':', '"', '/', '\\', '|', '?', '*'])
        || name.chars().any(|c| c < ' ')
    {
        return false;
    }
    let stem = name
        .split('.')
        .next()
        .unwrap()
        .trim_end_matches(' ')
        .to_ascii_uppercase();
    let device = stem
        .strip_prefix("COM")
        .or_else(|| stem.strip_prefix("LPT"));
    !matches!(
        stem.as_str(),
        "CON" | "PRN" | "AUX" | "NUL" | "CONIN$" | "CONOUT$"
    ) && !matches!(
        device,
        Some("1" | "2" | "3" | "4" | "5" | "6" | "7" | "8" | "9" | "¹" | "²" | "³")
    )
}

fn rename(request: drift_core::v1::RenameItem) -> Result<TransferResult, ActionError> {
    if !valid_name(&request.name) {
        return Err(ActionError::InvalidInput);
    }
    let item = request.item.as_ref().ok_or(ActionError::InvalidInput)?;
    let path = checked_path(item, &mut identity::Verification::default())?;
    let parent = path.parent().ok_or(ActionError::InvalidInput)?;
    let target = parent.join(request.name);
    if target != path {
        move_without_replacement(&path, &target)?;
    }
    Ok(TransferResult {
        result: Some(ActionResult::completed()),
        source_folders: vec![encode(parent.as_os_str())],
        receipt: if path == target {
            None
        } else {
            Receipt::placements(placement(&target, Some(&path)).into_iter().collect())
        },
        ..Default::default()
    })
}

fn move_without_replacement(path: &Path, target: &Path) -> Result<(), ActionError> {
    use windows::{
        Win32::{
            Foundation::{ERROR_ALREADY_EXISTS, ERROR_FILE_EXISTS, ERROR_SHARING_VIOLATION},
            Storage::FileSystem::{MOVE_FILE_FLAGS, MoveFileExW},
        },
        core::{HRESULT, HSTRING},
    };
    // SAFETY: both paths are absolute and NUL-free. No replace or copy
    // flags, so a concurrent creation cannot be overwritten.
    unsafe {
        MoveFileExW(
            &HSTRING::from(path),
            &HSTRING::from(target),
            MOVE_FILE_FLAGS(0),
        )
    }
    .map_err(|e| {
        let is =
            |code: windows::Win32::Foundation::WIN32_ERROR| e.code() == HRESULT::from_win32(code.0);
        if is(ERROR_ALREADY_EXISTS) || is(ERROR_FILE_EXISTS) {
            ActionError::Conflict
        } else if is(ERROR_SHARING_VIOLATION) {
            ActionError::AccessDenied
        } else {
            action_result(Err(e)).failure().unwrap_or(ActionError::Io)
        }
    })
}

#[derive(Debug, PartialEq)]
enum Deletion {
    Recycle,
    Shell(FILEOPERATION_FLAGS),
}

fn deletion(mode: Mode) -> Result<Deletion, ActionError> {
    match mode {
        Mode::Recycle => Ok(Deletion::Recycle),
        Mode::ConfirmIfPermanent => Ok(Deletion::Shell(
            FOF_NO_CONNECTED_ELEMENTS | FOF_ALLOWUNDO | FOFX_RECYCLEONDELETE | FOF_WANTNUKEWARNING,
        )),
        Mode::Permanent => Ok(Deletion::Shell(
            FOF_NO_CONNECTED_ELEMENTS | FOF_WANTNUKEWARNING,
        )),
        Mode::Unspecified => Err(ActionError::InvalidInput),
    }
}

fn delete(
    items: Vec<ItemTarget>,
    owner: Option<HWND>,
    policy: Deletion,
    updates: Option<progress::Updates>,
) -> Result<TransferResult, ActionError> {
    if items.is_empty() {
        return Err(ActionError::InvalidInput);
    }
    let mut sources = Vec::with_capacity(items.len());
    let mut parents = HashSet::new();
    let mut verification = identity::Verification::default();
    for item in &items {
        let path = mutable_path(item).ok_or(ActionError::InvalidInput)?;
        // Reject unsupported shares before waiting for remote metadata.
        if policy == Deletion::Recycle && !super::drives::local(&path) {
            return Err(ActionError::TrashUnavailable);
        }
        verify(item, &path, &mut verification)?;
        parents.insert(path.parent().ok_or(ActionError::InvalidInput)?.to_owned());
        if item.kind() == ItemKind::Folder {
            parents.insert(path.clone());
        }
        sources.push(path);
    }
    let mut reply = match policy {
        Deletion::Recycle => trash::recycle(&sources)?,
        Deletion::Shell(flags) => {
            let report = progress::Report::for_deletion(updates);
            let result = run_operation(&report, owner, flags, |operation| {
                let selection = items::item_array(sources.iter().map(PathBuf::as_path))?;
                // SAFETY: all sources were checked before queuing this single batch.
                unsafe { operation.DeleteItems(&selection) }
            });
            TransferResult {
                result: Some(result),
                receipt: Receipt::recycled(report.recycled()),
                ..Default::default()
            }
        }
    };
    reply.source_folders = parents.iter().map(|p| encode(p.as_os_str())).collect();
    Ok(reply)
}

pub(super) fn purge(ids: Vec<Vec<u8>>, owner: Option<HWND>) -> Result<TransferResult, ActionError> {
    let entries = trash::resolve(&ids)?;
    if entries.len() != ids.len() {
        return Err(ActionError::NotFound);
    }
    use windows::Win32::UI::{
        Shell::{BHID_SFUIObject, CMINVOKECOMMANDINFO, IContextMenu, SEE_MASK_NOASYNC},
        WindowsAndMessaging::SW_SHOWNORMAL,
    };
    let command = || -> windows::core::Result<()> {
        let selected = items::virtual_items((0..ids.len()).map(|index| &entries[&index].0))?;
        let info = CMINVOKECOMMANDINFO {
            cbSize: size_of::<CMINVOKECOMMANDINFO>() as u32,
            hwnd: owner.unwrap_or_default(),
            fMask: SEE_MASK_NOASYNC,
            lpVerb: windows::core::s!("delete"),
            nShow: SW_SHOWNORMAL.0,
            ..Default::default()
        };
        // SAFETY: one validated selection of virtual items, on the same STA.
        // The bin's delete verb owns the confirmation; direct DeleteItem on
        // a recycled item can bypass the warning even with WANTNUKEWARNING.
        unsafe {
            let menu: IContextMenu = selected.BindToHandler(None, &BHID_SFUIObject)?;
            if ids
                .iter()
                .enumerate()
                .any(|(index, id)| identity::trash_id(&entries[&index].1).as_ref() != Some(id))
            {
                return Err(windows::Win32::Foundation::ERROR_FILE_NOT_FOUND.into());
            }
            if owner.is_some() && !IsWindow(owner).as_bool() {
                return Err(windows::Win32::Foundation::E_ABORT.into());
            }
            menu.InvokeCommand(&info)
        }
    };
    let result = action_result(command());
    let removed = ids
        .into_iter()
        .enumerate()
        .filter_map(|(index, id)| {
            let path = &entries[&index].1;
            std::fs::symlink_metadata(path)
                .is_err_and(|e| e.kind() == std::io::ErrorKind::NotFound)
                .then_some(id)
        })
        .collect::<Vec<_>>();
    let result = if !removed.is_empty() && removed.len() != entries.len() {
        ActionResult::failed(ActionError::Partial)
    } else if removed.is_empty() && result == ActionResult::completed() {
        ActionResult::cancelled()
    } else {
        result
    };
    Ok(TransferResult {
        result: Some(result),
        receipt: (!removed.is_empty()).then_some(Receipt::Purged(TrashItems { ids: removed })),
        ..Default::default()
    })
}

fn run_operation(
    report: &progress::Report,
    owner: Option<HWND>,
    flags: FILEOPERATION_FLAGS,
    enqueue: impl FnOnce(&IFileOperation) -> windows::core::Result<()>,
) -> ActionResult {
    let execute = || -> windows::core::Result<bool> {
        report.check_cancel()?;
        // SAFETY: one STA owns the operation. The owner is borrowed, checked
        // before use, and never destroyed by this worker.
        unsafe {
            let operation: IFileOperation =
                CoCreateInstance(&FileOperation, None, CLSCTX_INPROC_SERVER)?;
            if let Some(hwnd) = owner {
                if !IsWindow(Some(hwnd)).as_bool() {
                    return Ok(false);
                }
                operation.SetOwnerWindow(hwnd)?;
            }
            operation.SetOperationFlags(flags)?;
            enqueue(&operation)?;
            report.check_cancel()?;
            let listener = report.listener();
            let cookie = operation.Advise(&listener)?;
            report.start_shell();
            let result = operation.PerformOperations();
            let aborted = operation.GetAnyOperationsAborted();
            let _ = operation.Unadvise(cookie);
            result?;
            Ok(!aborted?.as_bool())
        }
    };
    report.finish(match execute() {
        Ok(true) => ActionResult::completed(),
        Ok(false) => ActionResult::cancelled(),
        Err(error) => action_result(Err(error)),
    })
}

pub fn transfers(
    window: &gpui_kit::Window,
    cx: &gpui_kit::App,
) -> impl Fn(Transfer) -> Result<TransferReply, ActionError> + use<> {
    let incoming = super::incoming::attach(window, cx);
    let hwnd = presentation::handle(window).map(|h| h.0 as isize);
    // A long transfer or conflict dialog must not occupy a menu or clipboard STA.
    let workers = Workers::default();
    move |request| {
        let owner = hwnd.ok_or(ActionError::Unavailable)?;
        let sequence = match &request {
            Transfer::ImportDrop(drop) => return incoming.accept(drop),
            Transfer::Drop(_)
            | Transfer::InternalDrop(_)
            | Transfer::Delete(_)
            | Transfer::Restore(_)
            | Transfer::Purge(_)
            | Transfer::ReturnItems(_)
            | Transfer::Rename(_)
            | Transfer::CreateFolder(_) => None,
            Transfer::PasteInto(_) => clipboard_win::raw::seq_num(),
        };
        let (tx, result) = async_channel::bounded(1);
        let (updates, progress) = async_channel::bounded(1);
        let cancellable = crate::filesystem::is_file_transfer(&request);
        let control = TransferControl::default();
        let work = workers.work(updates, control.clone());
        workers.worker(&request).submit(move || async move {
            let reply = transfer(
                request,
                sequence,
                Some(HWND(owner as _)),
                FOF_ALLOWUNDO | FOF_NO_CONNECTED_ELEMENTS,
                Some(work),
            )
            .unwrap_or_else(|error| TransferResult {
                result: Some(ActionResult::failed(error)),
                ..Default::default()
            });
            let _ = tx.try_send(reply);
        })?;
        Ok(TransferReply {
            result,
            progress: cancellable.then_some(progress),
            control,
        })
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn cancellation_before_validation_preserves_known_effects() {
        for effect in [Effect::Move, Effect::Copy, Effect::Unspecified] {
            let request = if effect == Effect::Unspecified {
                Transfer::PasteInto(Default::default())
            } else {
                Transfer::InternalDrop(drift_core::v1::DropItems {
                    effect: effect.into(),
                    ..Default::default()
                })
            };
            let cancel = TransferControl::default();
            cancel.request();
            let work = Workers::default().work(async_channel::bounded(1).0, cancel);
            let result = transfer(request, None, None, QUIET, Some(work)).unwrap();
            assert_eq!(result.result, Some(ActionResult::cancelled()));
            assert_eq!(result.effect(), effect);
            assert!(result.source_folders.is_empty());
        }
    }

    #[test]
    fn cancel_while_preparing_shell_selection() {
        let _sta = sta::Apartment::new().unwrap();
        let root = tempfile::tempdir().unwrap();
        let missing = root.path().join("missing");
        let cancel = TransferControl::default();
        let updates = progress::Updates {
            sender: async_channel::bounded(1).0,
            control: cancel.clone(),
        };
        let report = progress::Report::for_placement(&[], root.path(), Some(updates));
        let paths = [root.path(), missing.as_path()].into_iter().inspect(|p| {
            if *p == missing {
                cancel.request();
            }
        });
        let error = items::checked_item_array(paths, || report.check_cancel()).unwrap_err();
        assert_eq!(
            error.code(),
            windows::Win32::UI::Shell::COPYENGINE_E_USER_CANCELLED
        );
    }

    use super::*;
    use std::fs;
    use windows::Win32::UI::Shell::{FOF_NOERRORUI, FOF_SILENT};

    fn placements(reply: &TransferResult) -> &[drift_core::v1::FilePlacement] {
        let Some(Receipt::Placements(group)) = &reply.receipt else {
            panic!("expected placements")
        };
        assert!(group.valid());
        &group.items
    }

    fn creation(reply: TransferResult) -> drift_core::v1::FolderCreation {
        let Some(Receipt::Creation(folder)) = reply.receipt else {
            panic!("expected creation")
        };
        folder
    }

    const QUIET: FILEOPERATION_FLAGS =
        FILEOPERATION_FLAGS(FOF_NOERRORUI.0 | FOF_SILENT.0 | FOF_NO_CONNECTED_ELEMENTS.0);

    #[test]
    fn new_folder_uses_an_unused_name_without_replacing_existing_entries() {
        let directory = tempfile::tempdir().unwrap();
        let folder = directory.path();
        fs::write(folder.join("새 폴더"), b"existing").unwrap();
        let request = CreateFolder {
            destination: Some(encode(folder.as_os_str())),
            name: "새 폴더".into(),
        };
        for number in [2, 3] {
            let result = transfer(
                Transfer::CreateFolder(request.clone()),
                None,
                None,
                QUIET,
                None,
            )
            .unwrap();
            assert_eq!(result.result, Some(ActionResult::completed()));
            let expected = folder.join(format!("새 폴더 ({number})"));
            assert!(expected.is_dir());
            let created = creation(result);
            let target = created.folder.unwrap();
            assert_eq!(mutable_path(&target), Some(expected.clone()));
            let record = created.entry.unwrap();
            assert!(record.directory);
            assert_eq!(
                record.name.as_ref().and_then(decode).as_deref(),
                expected.file_name()
            );
            assert_eq!(
                target.expected_identity.as_deref(),
                record.identity.as_ref()
            );
        }
        assert_eq!(fs::read(folder.join("새 폴더")).unwrap(), b"existing");
    }

    #[test]
    fn rename_does_not_replace_an_entry_or_escape_its_parent() {
        use crate::filesystem::item_target;
        let root = tempfile::tempdir().unwrap();
        let file = root.path().join("문서.txt");
        let other = root.path().join("다른.txt");
        fs::write(&file, b"source").unwrap();
        fs::write(&other, b"existing").unwrap();
        let change = |path: &Path, folder, name: &str| {
            let request = drift_core::v1::RenameItem {
                item: Some(item_target(path, folder)),
                name: name.to_owned(),
            };
            transfer(Transfer::Rename(request), None, None, QUIET, None)
        };
        for name in [
            "",
            ".",
            "..",
            "../other",
            r"sub\file",
            "CON.txt",
            "Lpt².bak",
            "target.",
            "trailing ",
            "file:stream",
            "a\0b",
            "file?.txt",
        ] {
            assert_eq!(change(&file, false, name), Err(ActionError::InvalidInput));
        }
        assert_eq!(change(&file, true, "wrong"), Err(ActionError::InvalidInput));
        assert_eq!(change(&file, false, "다른.txt"), Err(ActionError::Conflict));
        assert_eq!(fs::read(&other).unwrap(), b"existing");
        assert_eq!(fs::read(&file).unwrap(), b"source");
        let reply = change(&file, false, "[완료].txt").unwrap();
        assert_eq!(reply.source_folders, [encode(root.path().as_os_str())]);
        assert_eq!(fs::read(root.path().join("[완료].txt")).unwrap(), b"source");
        let folder = root.path().join("folder.v1");
        fs::create_dir(&folder).unwrap();
        fs::write(folder.join("child"), b"child").unwrap();
        change(&folder, true, "Folder.v1").unwrap();
        assert!(
            fs::read_dir(root.path())
                .unwrap()
                .any(|e| e.unwrap().file_name() == "Folder.v1")
        );
        assert!(root.path().join("Folder.v1/child").is_file());
    }

    #[test]
    fn replaced_source_rejects_rename_and_the_entire_delete_group() {
        use crate::filesystem::item_target;
        let temp = tempfile::tempdir().unwrap();
        let dir = temp.path();
        let path = dir.join("report.txt");
        let other = dir.join("other.txt");
        fs::write(&path, b"original").unwrap();
        let row = identity::entries(dir, || false)
            .unwrap()
            .next()
            .unwrap()
            .unwrap();
        let target = crate::listing::Row::try_from(row).unwrap().target(&path);
        assert!(target.expected_identity.is_some());
        fs::write(&path, b"edited").unwrap();
        assert_eq!(
            checked_path(&target, &mut Default::default()),
            Ok(path.clone())
        );
        fs::rename(&path, &other).unwrap();
        fs::write(&path, b"replacement").unwrap();
        let change = drift_core::v1::RenameItem {
            item: Some(target.clone()),
            name: "report.md".to_owned(),
        };
        assert_eq!(rename(change), Err(ActionError::Conflict));
        assert_eq!(
            delete(
                vec![item_target(&other, false), target],
                None,
                Deletion::Recycle,
                None,
            ),
            Err(ActionError::Conflict)
        );
        assert_eq!(fs::read(path).unwrap(), b"replacement");
        assert_eq!(fs::read(other).unwrap(), b"edited");
    }

    #[test]
    fn delete_validates_the_whole_group_and_separates_recycle_from_permanent() {
        use crate::filesystem::item_target;
        use windows::Win32::UI::Shell::FOF_NOCONFIRMATION;
        assert_eq!(deletion(Mode::Recycle), Ok(Deletion::Recycle));
        assert_eq!(
            deletion(Mode::ConfirmIfPermanent).unwrap(),
            Deletion::Shell(
                FOF_NO_CONNECTED_ELEMENTS
                    | FOF_ALLOWUNDO
                    | FOFX_RECYCLEONDELETE
                    | FOF_WANTNUKEWARNING
            )
        );
        assert_eq!(
            deletion(Mode::Permanent).unwrap(),
            Deletion::Shell(FOF_NO_CONNECTED_ELEMENTS | FOF_WANTNUKEWARNING)
        );
        assert_eq!(deletion(Mode::Unspecified), Err(ActionError::InvalidInput));
        let _sta = sta::Apartment::new().unwrap();
        let temp = tempfile::tempdir().unwrap();
        let file = temp.path().join("삭제.txt");
        let folder = temp.path().join("삭제할 폴더");
        std::fs::write(&file, b"test").unwrap();
        std::fs::create_dir(&folder).unwrap();
        std::fs::write(folder.join("child"), b"test").unwrap();
        let selection = |second| vec![item_target(&file, false), second];
        assert_eq!(
            delete(
                selection(item_target(r"\\server\share\remote.txt".as_ref(), false)),
                None,
                Deletion::Recycle,
                None,
            ),
            Err(ActionError::TrashUnavailable)
        );
        for path in [r"C:\", r"\\server\share", r"C:\work\..\other", "relative"] {
            assert!(mutable_path(&item_target(path.as_ref(), true)).is_none());
        }
        assert!(!mutable_items(&selection(item_target(
            r"C:\".as_ref(),
            true
        ))));
        // Only the two disposable test entries reach the Shell. A folder
        // replacing the selected file must reject even the valid first item.
        // FOF_WANTNUKEWARNING overrides FOF_NOCONFIRMATION, so use test-only flags.
        let flags = QUIET | FOF_NOCONFIRMATION;
        assert_eq!(
            delete(
                selection(item_target(&folder, false)),
                None,
                Deletion::Recycle,
                None,
            ),
            Err(ActionError::InvalidInput)
        );
        assert!(folder.exists() && file.exists());
        let reply = delete(
            selection(item_target(&folder, true)),
            None,
            Deletion::Shell(flags),
            None,
        )
        .unwrap();
        assert_eq!(reply.result, Some(ActionResult::completed()));
        assert!(!folder.exists() && !file.exists());
        assert!(temp.path().is_dir());
    }

    #[test]
    fn rename_undo_redo_refuses_a_collision_and_a_replaced_item() {
        let dir = tempfile::tempdir().unwrap();
        let before = dir.path().join("before.txt");
        let after = dir.path().join("after.txt");
        fs::write(&before, b"original").unwrap();
        let edit = rename(drift_core::v1::RenameItem {
            item: Some(crate::filesystem::item_target(&before, false)),
            name: "after.txt".into(),
        })
        .unwrap();
        let reverse = |items| history::return_items(drift_core::v1::ReturnItems { items }, None);
        fs::write(&before, b"do not replace").unwrap();
        assert_eq!(
            reverse(placements(&edit).to_vec()),
            Err(ActionError::Conflict)
        );
        assert_eq!(fs::read(&before).unwrap(), b"do not replace");
        fs::remove_file(&before).unwrap();
        let undone = reverse(placements(&edit).to_vec()).unwrap();
        assert_eq!(fs::read(&before).unwrap(), b"original");
        let redone = reverse(placements(&undone).to_vec()).unwrap();
        assert_eq!(fs::read(&after).unwrap(), b"original");
        fs::rename(&after, dir.path().join("moved.txt")).unwrap();
        fs::write(&after, b"replacement").unwrap();
        assert!(reverse(placements(&redone).to_vec()).is_err());
        assert_eq!(fs::read(&after).unwrap(), b"replacement");
    }

    #[test]
    fn drop_defaults_follow_drive_or_unc_share_without_accepting_a_descendant() {
        let source = |path: &str| {
            DropSources::new(&[crate::filesystem::item_target(Path::new(path), true)]).unwrap()
        };
        let group = source(r"C:\work\folder");
        assert_eq!(
            group.default_effect(Path::new(r"c:\next")),
            Some(Effect::Move)
        );
        assert_eq!(
            group.default_effect(Path::new(r"D:\next")),
            Some(Effect::Copy)
        );
        for path in [
            r"C:\work",
            r"C:\work\Folder",
            r"c:\work\folder\child",
            r"\\host\",
        ] {
            assert_eq!(group.default_effect(Path::new(path)), None);
        }
        let group = source(r"\\host\share\folder");
        assert_eq!(
            group.default_effect(Path::new(r"\\HOST\share\other")),
            Some(Effect::Move)
        );
        assert_eq!(
            group.default_effect(Path::new(r"\\host\other\folder")),
            Some(Effect::Copy)
        );
    }

    #[test]
    #[ignore = "requires a dedicated empty DRIFT_SMB_TEST_DIR on a writable share"]
    fn shell_drop_round_trip_on_an_isolated_share() {
        use std::path::{Component, Prefix};
        let _sta = sta::Apartment::new().unwrap();
        let remote = PathBuf::from(std::env::var_os("DRIFT_SMB_TEST_DIR").unwrap());
        assert!(
            matches!(remote.components().next(),Some(Component::Prefix(p)) if matches!(p.kind(),Prefix::UNC(..)))
        );
        assert!(
            remote
                .file_name()
                .unwrap()
                .to_str()
                .unwrap()
                .starts_with("drift-transfer-test-")
        );
        assert!(fs::read_dir(&remote).unwrap().next().is_none());
        let local = tempfile::tempdir().unwrap();
        let inner = remote.join("child");
        let back = local.path().join("return");
        fs::create_dir(&inner).unwrap();
        fs::create_dir(&back).unwrap();
        let name = "[Drift] 파일.txt";
        let source = local.path().join(name);
        fs::write(&source, b"drift transfer fixture").unwrap();
        let send = |from: &Path, to: &Path, normal: Effect, action: Effect| {
            let items = vec![crate::filesystem::item_target(from, false)];
            assert_eq!(
                DropSources::new(&items).unwrap().default_effect(to),
                Some(normal)
            );
            let request = Transfer::InternalDrop(drift_core::v1::DropItems {
                items,
                destination: Some(encode(to.as_os_str())),
                effect: action.into(),
            });
            let result = transfer(request, None, None, QUIET, None).unwrap();
            assert_eq!(result.result, Some(ActionResult::completed()));
            assert_eq!(result.source_folders.is_empty(), action == Effect::Copy);
            assert_eq!(fs::read(to.join(name)).unwrap(), b"drift transfer fixture");
            assert_eq!(from.exists(), action == Effect::Copy);
        };
        send(&source, &remote, Effect::Copy, Effect::Copy);
        // Creating a folder with the name of a real file must not replace it.
        let collision = create_folder(CreateFolder {
            destination: Some(encode(remote.as_os_str())),
            name: name.to_owned(),
        })
        .unwrap();
        let created = remote.join(format!("{name} (2)"));
        assert_eq!(
            mutable_path(&creation(collision).folder.unwrap()).as_ref(),
            Some(&created)
        );
        fs::remove_dir(created).unwrap();
        assert_eq!(
            fs::read(remote.join(name)).unwrap(),
            b"drift transfer fixture"
        );
        send(&remote.join(name), &inner, Effect::Move, Effect::Move);
        send(&inner.join(name), &back, Effect::Copy, Effect::Move);
        assert_eq!(
            fs::read(&source).unwrap(),
            fs::read(back.join(name)).unwrap()
        );
    }

    #[test]
    #[ignore = "uses disposable items in the Windows Recycle Bin"]
    fn default_delete_records_only_recycled_items_and_restores_them() {
        let _sta = sta::Apartment::new().unwrap();
        let root = tempfile::tempdir().unwrap();
        let paths = [
            root.path().join("drift-undo-one.txt"),
            root.path().join("drift-undo-two.txt"),
        ];
        for path in &paths {
            fs::write(path, b"old").unwrap();
        }
        let items = paths
            .iter()
            .map(|path| crate::filesystem::item_target(path, false))
            .collect();
        let reply = delete(
            items,
            None,
            deletion(Mode::ConfirmIfPermanent).unwrap(),
            None,
        )
        .unwrap();
        assert_eq!(reply.result, Some(ActionResult::completed()));
        let Some(Receipt::Recycled(group)) = reply.receipt else {
            panic!()
        };
        assert_eq!(group.ids.len(), 2);
        let restored = trash::restore(group.ids).unwrap();
        assert!(
            matches!(restored.receipt, Some(Receipt::Restored(group)) if group.items.len() == 2)
        );
        for path in &paths {
            assert_eq!(fs::read(path).unwrap(), b"old")
        }
    }

    #[test]
    #[ignore = "uses a temporary folder and a copy in the Windows Recycle Bin"]
    fn replay_folder_creation_and_copy_after_restoring_their_parent() {
        let _sta = sta::Apartment::new().unwrap();
        let dir = tempfile::tempdir().unwrap();
        let source = dir.path().join("source.txt");
        let target = dir.path().join("test-folder");
        let copy = target.join("source.txt");
        fs::write(&source, b"original").unwrap();
        let created = create_folder(CreateFolder {
            destination: Some(encode(dir.path().as_os_str())),
            name: "test-folder".into(),
        })
        .unwrap();
        let created = creation(created).folder.unwrap();
        let copied = perform(&target, vec![source.clone()], false, None, QUIET, None).unwrap();
        let copied = placements(&copied)[0].current.clone().unwrap();
        let recycle = |item| {
            let result = delete(vec![item], None, Deletion::Recycle, None).unwrap();
            assert_eq!(result.result, Some(ActionResult::completed()));
            let Some(Receipt::Recycled(group)) = result.receipt else {
                panic!()
            };
            assert_eq!(group.ids.len(), 1);
            group.ids
        };
        let copy_ids = recycle(copied);
        let folder_ids = recycle(created);
        assert!(!target.exists());
        fs::write(&source, b"edited after copying").unwrap();
        for ids in [folder_ids, copy_ids] {
            let result = trash::restore(ids).unwrap();
            assert_eq!(result.result, Some(ActionResult::completed()));
            assert!(
                matches!(result.receipt, Some(Receipt::Restored(group)) if group.items.len() == 1 && group.items[0].current.is_some())
            );
        }
        assert_eq!(fs::read(&source).unwrap(), b"edited after copying");
        assert_eq!(fs::read(&copy).unwrap(), b"original");
    }

    #[test]
    #[ignore = "cancel the Windows delete prompt on a dedicated DRIFT_SMB_TEST_DIR share"]
    fn cancel_delete_on_disposable_share() {
        let _sta = sta::Apartment::new().unwrap();
        let dir = PathBuf::from(std::env::var_os("DRIFT_SMB_TEST_DIR").unwrap());
        assert!(
            matches!(dir.components().next(),Some(Component::Prefix(p)) if matches!(p.kind(),Prefix::UNC(..)))
        );
        assert!(
            dir.file_name()
                .unwrap()
                .to_str()
                .unwrap()
                .starts_with("drift-transfer-test-")
        );
        assert!(fs::read_dir(&dir).unwrap().next().is_none());
        let path = dir.join("drift-cancel-delete.txt");
        std::fs::File::create_new(&path).unwrap();
        let reply = delete(
            vec![crate::filesystem::item_target(&path, false)],
            None,
            deletion(Mode::ConfirmIfPermanent).unwrap(),
            None,
        )
        .unwrap();
        assert!(path.is_file());
        fs::remove_file(&path).unwrap();
        assert_eq!(reply.result, Some(ActionResult::cancelled()));
        assert!(reply.receipt.is_none());
    }

    #[test]
    #[ignore = "requires intermediate progress while copying a temporary 64 MiB file"]
    fn shell_cancel_during_one_large_copy() {
        let _sta = sta::Apartment::new().unwrap();
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("payload.bin");
        let target = dir.path().join("target");
        fs::create_dir(&target).unwrap();
        fs::write(&file, vec![45u8; 64 * 1024 * 1024]).unwrap();
        let (sender, updates) = async_channel::unbounded();
        let cancel = TransferControl::default();
        let work = Workers::default().work(sender, cancel.clone());
        let click = std::thread::spawn(move || {
            while let Ok(progress) = updates.recv_blocking() {
                if progress.completed > 0 && progress.completed < progress.total {
                    cancel.request();
                    return;
                }
            }
            panic!("no intermediate progress");
        });
        let reply = perform(&target, vec![file.clone()], false, None, QUIET, Some(work)).unwrap();
        click.join().unwrap();
        assert_eq!(reply.result, Some(ActionResult::cancelled()));
        assert!(reply.receipt.is_none());
        assert_eq!(fs::metadata(file).unwrap().len(), 64 * 1024 * 1024);
        assert!(!target.join("payload.bin").exists());
    }

    #[test]
    #[ignore = "copies a 64 MiB file and requires intermediate Windows Shell progress"]
    fn shell_progress_during_one_large_copy() {
        let _sta = sta::Apartment::new().unwrap();
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("payload.bin");
        let target = dir.path().join("target");
        fs::create_dir(&target).unwrap();
        fs::write(&file, vec![45u8; 64 * 1024 * 1024]).unwrap();
        let (report, updates) = async_channel::unbounded();
        let work = Workers::default().work(report, TransferControl::default());
        let reply = perform(&target, vec![file], false, None, QUIET, Some(work)).unwrap();
        assert_eq!(reply.result, Some(ActionResult::completed()));
        assert!(
            std::iter::from_fn(|| updates.try_recv().ok())
                .any(|p| p.completed > 0 && p.completed < p.total)
        );
        assert_eq!(
            fs::metadata(target.join("payload.bin")).unwrap().len(),
            64 * 1024 * 1024
        );
    }

    #[test]
    fn shell_transfers_mixed_selections_and_rejects_invalid_groups_before_writing() {
        let _sta = sta::Apartment::new().unwrap();
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("메모.txt");
        let other = dir.path().join("source").join("폴더");
        let target = dir.path().join("target");
        fs::create_dir_all(&other).unwrap();
        fs::create_dir(&target).unwrap();
        fs::write(&file, b"memo").unwrap();
        fs::write(other.join("entry"), b"entry").unwrap();
        let group = [file.clone(), other.clone()];
        // The producer completed, but its clipboard was replaced before
        // the queued paste reached the host. Reject before reading any data.
        let stale = Transfer::PasteInto(drift_core::v1::PasteInto {
            destination: Some(encode(target.as_os_str())),
            expected_revision: Some(1),
        });
        assert_eq!(
            transfer(stale, NonZeroU32::new(2), None, QUIET, None),
            Err(ActionError::Conflict)
        );
        for invalid in [
            PathBuf::from("relative"),
            target.clone(),
            dir.path().to_owned(),
        ] {
            let invalid = vec![file.clone(), invalid];
            assert_eq!(
                perform(&target, invalid, true, None, QUIET, None),
                Err(ActionError::InvalidInput)
            );
            assert_eq!(fs::read_dir(&target).unwrap().count(), 0);
        }
        let drop = Transfer::Drop(drift_core::v1::CopyInto {
            sources: group.iter().map(|p| encode(p.as_os_str())).collect(),
            destination: Some(encode(target.as_os_str())),
        });
        let copy = transfer(drop, None, None, QUIET, None).unwrap();
        assert_eq!(copy.result, Some(ActionResult::completed()));
        assert_eq!(placements(&copy).len(), 2);
        assert!(placements(&copy).iter().all(|p| p.previous.is_none()));
        assert!(copy.source_folders.is_empty());
        for path in [&file, &target.join("메모.txt")] {
            assert_eq!(fs::read(path).unwrap(), b"memo");
        }
        for path in [&other, &target.join("폴더")] {
            assert_eq!(fs::read(path.join("entry")).unwrap(), b"entry");
        }
        let moved = dir.path().join("이동");
        fs::create_dir(&moved).unwrap();
        let request = |effect: Effect| {
            Transfer::InternalDrop(drift_core::v1::DropItems {
                items: group
                    .iter()
                    .map(|path| crate::filesystem::item_target(path, path.is_dir()))
                    .collect(),
                destination: Some(encode(moved.as_os_str())),
                effect: effect.into(),
            })
        };
        assert_eq!(
            transfer(request(Effect::Unspecified), None, None, QUIET, None),
            Err(ActionError::InvalidInput)
        );
        let reply = transfer(request(Effect::Move), None, None, QUIET, None).unwrap();
        assert_eq!(reply.effect(), Effect::Move);
        assert_eq!(reply.result, Some(ActionResult::completed()));
        assert_eq!(reply.source_folders.len(), 2);
        assert_eq!(placements(&reply).len(), 2);
        assert!(placements(&reply).iter().all(|p| p.previous.is_some()));
        assert!(!file.exists() && !other.exists());
        assert_eq!(fs::read(moved.join("폴더/entry")).unwrap(), b"entry");
        let reverse =
            |items| history::return_items(drift_core::v1::ReturnItems { items }, None).unwrap();
        let undo = reverse(placements(&reply).to_vec());
        assert_eq!(fs::read(&file).unwrap(), b"memo");
        assert_eq!(fs::read(other.join("entry")).unwrap(), b"entry");
        let redo = reverse(placements(&undo).to_vec());
        assert_eq!(placements(&redo).len(), 2);
        let same = vec![moved.join("메모.txt")];
        for moving in [true, false] {
            let reply = perform(&moved, same.clone(), moving, None, QUIET, None).unwrap();
            assert_eq!(
                reply.effect(),
                if moving { Effect::Move } else { Effect::Copy }
            );
            assert_eq!(reply.result, Some(ActionResult::completed()));
            assert_eq!(fs::read(&same[0]).unwrap(), b"memo");
            if !moving {
                assert_eq!(placements(&reply).len(), 1);
                let copy = mutable_path(placements(&reply)[0].current.as_ref().unwrap()).unwrap();
                assert_ne!(copy, same[0]);
                assert_eq!(fs::read(copy).unwrap(), b"memo");
            }
            assert_eq!(
                fs::read_dir(&moved).unwrap().count(),
                if moving { 2 } else { 3 }
            );
        }
    }
}
