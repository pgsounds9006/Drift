//! A single Windows Shell worker owns each file operation through its final result.
use drift_core::v1::{
    ActionError, ActionResult, CreateFolder, ItemKind, ItemTarget, PathValue, TransferResult,
    delete_items::Mode,
};
use std::{
    cell::OnceCell,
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
            FOF_WANTNUKEWARNING, FOFX_ADDUNDORECORD, FOFX_RECYCLEONDELETE, FileOperation,
            IFileOperation,
        },
        WindowsAndMessaging::IsWindow,
    },
};

use super::{
    action_result, clipboard, decode, encode, identity, items, path_key, presentation, server, sta,
};
use crate::filesystem::{Transfer, TransferReply};

fn native(value: &PathValue) -> Result<PathBuf, ActionError> {
    decode(value)
        .map(PathBuf::from)
        .ok_or(ActionError::InvalidInput)
}

fn transfer(
    request: Transfer,
    sequence: Option<NonZeroU32>,
    owner: Option<HWND>,
    flags: FILEOPERATION_FLAGS,
) -> Result<TransferResult, ActionError> {
    let (folder, paths, cut) = match request {
        Transfer::CreateFolder(request) => return create_folder(request),
        Transfer::Rename(request) => return rename(request),
        Transfer::Delete(request) => {
            let flags = delete_flags(request.mode())?;
            return delete(request.items, owner, flags);
        }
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
    let result = perform(&folder, paths, cut.is_some(), owner, flags)?;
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
) -> Result<TransferResult, ActionError> {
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
        if parents.iter().any(|p| path_key(p) == destination_key) {
            flags |= FOF_RENAMEONCOLLISION;
        }
        Vec::new()
    };
    let result = if sources.is_empty() {
        ActionResult::completed()
    } else {
        run_operation(owner, flags, |operation| {
            let destination = items::shell_item(folder)?;
            let selection = items::item_array(sources.iter().map(PathBuf::as_path))?;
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
        source_folders,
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
                return Ok(TransferResult {
                    result: Some(ActionResult::completed()),
                    source_folders: vec![],
                });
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
    use std::os::windows::fs::MetadataExt;
    use windows_sys::Win32::Storage::FileSystem::FILE_ATTRIBUTE_DIRECTORY;
    let path = mutable_path(item).ok_or(ActionError::InvalidInput)?;
    let directory = if let Some(expected) = &item.expected_identity {
        verification.check(&path, expected)?
    } else {
        let info = std::fs::symlink_metadata(&path).map_err(identity::file_error)?;
        info.file_attributes() & FILE_ATTRIBUTE_DIRECTORY != 0
    };
    if directory != (item.kind() == ItemKind::Folder) {
        return Err(ActionError::InvalidInput);
    }
    Ok(path)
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
    use windows::{
        Win32::{
            Foundation::{ERROR_ALREADY_EXISTS, ERROR_FILE_EXISTS, ERROR_SHARING_VIOLATION},
            Storage::FileSystem::{MOVE_FILE_FLAGS, MoveFileExW},
        },
        core::{HRESULT, HSTRING},
    };
    if !valid_name(&request.name) {
        return Err(ActionError::InvalidInput);
    }
    let item = request.item.as_ref().ok_or(ActionError::InvalidInput)?;
    let path = checked_path(item, &mut identity::Verification::default())?;
    let parent = path.parent().ok_or(ActionError::InvalidInput)?;
    let target = parent.join(request.name);
    if target != path {
        // SAFETY: both paths are absolute and NUL-free. No replace or copy
        // flags, so a concurrent creation cannot be overwritten.
        unsafe {
            MoveFileExW(
                &HSTRING::from(path.as_path()),
                &HSTRING::from(target.as_path()),
                MOVE_FILE_FLAGS(0),
            )
        }
        .map_err(|e| {
            let is = |code: windows::Win32::Foundation::WIN32_ERROR| {
                e.code() == HRESULT::from_win32(code.0)
            };
            if is(ERROR_ALREADY_EXISTS) || is(ERROR_FILE_EXISTS) {
                ActionError::Conflict
            } else if is(ERROR_SHARING_VIOLATION) {
                ActionError::AccessDenied
            } else {
                action_result(Err(e)).failure().unwrap_or(ActionError::Io)
            }
        })?;
    }
    Ok(TransferResult {
        result: Some(ActionResult::completed()),
        source_folders: vec![encode(parent.as_os_str())],
    })
}

fn delete_flags(mode: Mode) -> Result<FILEOPERATION_FLAGS, ActionError> {
    // The Shell owns confirmation, including when recycling is unavailable.
    let base = FOF_NO_CONNECTED_ELEMENTS | FOF_WANTNUKEWARNING;
    match mode {
        Mode::Recycle => Ok(base | FOFX_RECYCLEONDELETE | FOFX_ADDUNDORECORD),
        Mode::Permanent => Ok(base),
        Mode::Unspecified => Err(ActionError::InvalidInput),
    }
}

fn delete(
    items: Vec<ItemTarget>,
    owner: Option<HWND>,
    flags: FILEOPERATION_FLAGS,
) -> Result<TransferResult, ActionError> {
    if items.is_empty() {
        return Err(ActionError::InvalidInput);
    }
    let mut sources = Vec::with_capacity(items.len());
    let mut parents = HashSet::new();
    let mut verification = identity::Verification::default();
    for item in &items {
        let path = checked_path(item, &mut verification)?;
        parents.insert(path.parent().ok_or(ActionError::InvalidInput)?.to_owned());
        if item.kind() == ItemKind::Folder {
            parents.insert(path.clone());
        }
        sources.push(path);
    }
    let result = run_operation(owner, flags, |operation| {
        let selection = items::item_array(sources.iter().map(PathBuf::as_path))?;
        // SAFETY: one validated selection on the same STA as the operation.
        unsafe { operation.DeleteItems(&selection) }
    });
    Ok(TransferResult {
        result: Some(result),
        source_folders: parents.iter().map(|p| encode(p.as_os_str())).collect(),
    })
}

fn run_operation(
    owner: Option<HWND>,
    flags: FILEOPERATION_FLAGS,
    enqueue: impl FnOnce(&IFileOperation) -> windows::core::Result<()>,
) -> ActionResult {
    let execute = || -> windows::core::Result<bool> {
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
            let result = operation.PerformOperations();
            let aborted = operation.GetAnyOperationsAborted();
            result?;
            Ok(!aborted?.as_bool())
        }
    };
    match execute() {
        Ok(true) => ActionResult::completed(),
        Ok(false) => ActionResult::cancelled(),
        Err(error) => action_result(Err(error)),
    }
}

pub fn transfers(
    window: &gpui_kit::Window,
) -> impl Fn(Transfer) -> Result<TransferReply, ActionError> + use<> {
    let hwnd = presentation::handle(window).map(|h| h.0 as isize);
    // A long transfer or conflict dialog must not occupy a menu or clipboard STA.
    let worker = OnceCell::new();
    move |request| {
        let owner = hwnd.ok_or(ActionError::Unavailable)?;
        let sequence = match &request {
            Transfer::Drop(_)
            | Transfer::Delete(_)
            | Transfer::Rename(_)
            | Transfer::CreateFolder(_) => None,
            Transfer::PasteInto(_) => clipboard_win::raw::seq_num(),
        };
        let (tx, rx) = async_channel::bounded(1);
        worker
            .get_or_init(|| sta::Pool::new("drift-transfer", 1))
            .submit(move || async move {
                let reply = transfer(
                    request,
                    sequence,
                    Some(HWND(owner as _)),
                    FOF_ALLOWUNDO | FOF_NO_CONNECTED_ELEMENTS,
                )
                .unwrap_or_else(|error| TransferResult {
                    result: Some(ActionResult::failed(error)),
                    ..Default::default()
                });
                let _ = tx.try_send(reply);
            })?;
        Ok(rx)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use windows::Win32::UI::Shell::{FOF_NOERRORUI, FOF_SILENT};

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
            let result =
                transfer(Transfer::CreateFolder(request.clone()), None, None, QUIET).unwrap();
            assert_eq!(result.result, Some(ActionResult::completed()));
            assert!(folder.join(format!("새 폴더 ({number})")).is_dir());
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
            transfer(Transfer::Rename(request), None, None, QUIET)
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
        let row = identity::entries(dir).unwrap().next().unwrap().unwrap();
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
            delete(vec![item_target(&other, false), target], None, QUIET),
            Err(ActionError::Conflict)
        );
        assert_eq!(fs::read(path).unwrap(), b"replacement");
        assert_eq!(fs::read(other).unwrap(), b"edited");
    }

    #[test]
    fn delete_validates_the_whole_group_and_separates_recycle_from_permanent() {
        use crate::filesystem::item_target;
        use windows::Win32::UI::Shell::FOF_NOCONFIRMATION;
        let recycle = delete_flags(Mode::Recycle).unwrap();
        assert!(recycle.contains(FOFX_RECYCLEONDELETE | FOF_WANTNUKEWARNING));
        assert!(!recycle.contains(FOF_NOCONFIRMATION));
        assert_eq!(
            delete_flags(Mode::Permanent).unwrap(),
            FOF_NO_CONNECTED_ELEMENTS | FOF_WANTNUKEWARNING
        );
        assert_eq!(
            delete_flags(Mode::Unspecified),
            Err(ActionError::InvalidInput)
        );
        let _sta = sta::Apartment::new().unwrap();
        let temp = tempfile::tempdir().unwrap();
        let file = temp.path().join("삭제.txt");
        let folder = temp.path().join("삭제할 폴더");
        std::fs::write(&file, b"test").unwrap();
        std::fs::create_dir(&folder).unwrap();
        std::fs::write(folder.join("child"), b"test").unwrap();
        let selection = |second| vec![item_target(&file, false), second];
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
            delete(selection(item_target(&folder, false)), None, flags),
            Err(ActionError::InvalidInput)
        );
        assert!(folder.exists() && file.exists());
        let reply = delete(selection(item_target(&folder, true)), None, flags).unwrap();
        assert_eq!(reply.result, Some(ActionResult::completed()));
        assert!(!folder.exists() && !file.exists());
        assert!(temp.path().is_dir());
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
        let group = vec![file.clone(), other.clone()];
        // The producer completed, but its clipboard was replaced before
        // the queued paste reached the host. Reject before reading any data.
        let stale = Transfer::PasteInto(drift_core::v1::PasteInto {
            destination: Some(encode(target.as_os_str())),
            expected_revision: Some(1),
        });
        assert_eq!(
            transfer(stale, NonZeroU32::new(2), None, QUIET),
            Err(ActionError::Conflict)
        );
        for invalid in [
            PathBuf::from("relative"),
            target.clone(),
            dir.path().to_owned(),
        ] {
            let invalid = vec![file.clone(), invalid];
            assert_eq!(
                perform(&target, invalid, true, None, QUIET),
                Err(ActionError::InvalidInput)
            );
            assert_eq!(fs::read_dir(&target).unwrap().count(), 0);
        }
        let drop = Transfer::Drop(drift_core::v1::CopyInto {
            sources: group.iter().map(|p| encode(p.as_os_str())).collect(),
            destination: Some(encode(target.as_os_str())),
        });
        let copy = transfer(drop, None, None, QUIET).unwrap();
        assert_eq!(copy.result, Some(ActionResult::completed()));
        assert!(copy.source_folders.is_empty());
        for path in [&file, &target.join("메모.txt")] {
            assert_eq!(fs::read(path).unwrap(), b"memo");
        }
        for path in [&other, &target.join("폴더")] {
            assert_eq!(fs::read(path.join("entry")).unwrap(), b"entry");
        }
        let moved = dir.path().join("이동");
        fs::create_dir(&moved).unwrap();
        let reply = perform(&moved, group, true, None, QUIET).unwrap();
        assert_eq!(reply.result, Some(ActionResult::completed()));
        assert_eq!(reply.source_folders.len(), 2);
        assert!(!file.exists() && !other.exists());
        assert_eq!(fs::read(moved.join("폴더/entry")).unwrap(), b"entry");
        let same = vec![moved.join("메모.txt")];
        for moving in [true, false] {
            let reply = perform(&moved, same.clone(), moving, None, QUIET).unwrap();
            assert_eq!(reply.result, Some(ActionResult::completed()));
            assert_eq!(fs::read(&same[0]).unwrap(), b"memo");
            assert_eq!(
                fs::read_dir(&moved).unwrap().count(),
                if moving { 2 } else { 3 }
            );
        }
    }
}
