//! Only the shell can supply a recycled item and its original destination.
//! Keep all interfaces on the calling STA. No delete fallback, even on error.
use super::{action_result, drives::local, encode, identity, items, sta};
use drift_core::v1::{
    ActionError, ActionResult, ItemKind, RestoredItems, TransferResult, TrashEntry, TrashSnapshot,
    restored_items, transfer_result::Receipt,
};
use std::{
    collections::{HashMap, HashSet},
    ffi::OsString,
    fs, io,
    os::windows::{ffi::OsStringExt, fs::MetadataExt},
    path::{Component, Path, PathBuf},
    sync::OnceLock,
};
use windows::{
    Win32::{
        Foundation::PROPERTYKEY,
        System::Com::CoTaskMemFree,
        UI::Shell::{
            BHID_EnumItems, BHID_Transfer, FOLDERID_RecycleBinFolder, IEnumShellItems, IShellItem,
            IShellItem2, ITransferSource, KF_FLAG_DEFAULT, SHGetKnownFolderItem, SIGDN_FILESYSPATH,
            TSF_FAIL_EXIST,
        },
    },
    core::{GUID, HSTRING, Interface, PWSTR},
};

const UNAVAILABLE: ActionError = ActionError::TrashUnavailable;
const DISPLACED: GUID = GUID::from_u128(0x9b174b33_40ff_11d2_a27e_00c04fc30871);
const FROM: PROPERTYKEY = PROPERTYKEY {
    fmtid: DISPLACED,
    pid: 2,
};
const REMOVED: PROPERTYKEY = PROPERTYKEY {
    fmtid: DISPLACED,
    pid: 3,
};
const FILE_NAME: PROPERTYKEY = PROPERTYKEY {
    fmtid: GUID::from_u128(0x41cf5ae0_f75a_4806_bd87_59c7d9248eb9),
    pid: 100,
};

fn bin() -> Result<IShellItem, ActionError> {
    // SAFETY: the calling worker holds an STA.
    unsafe { SHGetKnownFolderItem(&FOLDERID_RecycleBinFolder, KF_FLAG_DEFAULT, None) }
        .map_err(|_| UNAVAILABLE)
}

fn owned(name: PWSTR) -> OsString {
    // SAFETY: these shell getters return an owned, terminated CoTaskMem string.
    unsafe {
        let value = OsString::from_wide(name.as_wide());
        CoTaskMemFree(Some(name.0.cast()));
        value
    }
}

pub(super) fn physical(item: &IShellItem) -> Option<PathBuf> {
    // SAFETY: this item is live on the worker's STA.
    Some(owned(unsafe { item.GetDisplayName(SIGDN_FILESYSPATH) }.ok()?).into())
}

fn finish(receipt: Option<Receipt>, failure: Option<ActionError>) -> TransferResult {
    let result = match failure {
        None => ActionResult::completed(),
        Some(error) if receipt.is_none() => ActionResult::failed(error),
        Some(_) => ActionResult::failed(ActionError::Partial),
    };
    TransferResult {
        result: Some(result),
        receipt,
        ..Default::default()
    }
}

pub(super) fn recycle(paths: &[PathBuf]) -> Result<TransferResult, ActionError> {
    debug_assert!(paths.iter().all(|path| local(path)));
    let bin = bin()?;
    let mut recycled = Vec::new();
    for path in paths {
        // SAFETY: all shell items belong to this STA. RecycleItem has no
        // permanent-delete branch. Only its returned item identifies this move.
        let moved = unsafe {
            items::shell_item(path).and_then(|item| {
                let source: ITransferSource =
                    item.GetParent()?.BindToHandler(None, &BHID_Transfer)?;
                source.RecycleItem(&item, &bin, TSF_FAIL_EXIST.0 as u32)
            })
        };
        let Ok(item) = moved else {
            return Ok(finish(Receipt::recycled(recycled), Some(UNAVAILABLE)));
        };
        let Some(id) = physical(&item).and_then(|p| identity::trash_id(&p)) else {
            return Ok(finish(
                Receipt::recycled(recycled),
                Some(ActionError::Interrupted),
            ));
        };
        recycled.push(id);
    }
    Ok(finish(Receipt::recycled(recycled), None))
}

fn original(item: &IShellItem2) -> Option<PathBuf> {
    // SAFETY: the property keys are valid for the lifetime of the calls.
    let (parent, name) = unsafe {
        (
            PathBuf::from(owned(item.GetString(&FROM).ok()?)),
            owned(item.GetString(&FILE_NAME).ok()?),
        )
    };
    if !local(&parent)
        || parent
            .components()
            .skip(2)
            .any(|c| !matches!(c, Component::Normal(_)))
        || Path::new(&name).file_name()? != name
        || name.as_encoded_bytes().contains(&b':')
    {
        return None;
    }
    Some(parent.join(name))
}

fn contents(
    bin: &IShellItem,
) -> Result<impl Iterator<Item = Result<IShellItem, ActionError>>, ActionError> {
    // SAFETY: enumeration and both consumers run on this STA.
    let items: IEnumShellItems =
        unsafe { bin.BindToHandler(None, &BHID_EnumItems) }.map_err(|_| UNAVAILABLE)?;
    Ok(std::iter::from_fn(move || {
        let mut next = [None];
        if unsafe { items.Next(&mut next, None) }.is_err() {
            return Some(Err(UNAVAILABLE));
        }
        let [item] = next;
        item.map(Ok)
    }))
}

fn entry(item: IShellItem) -> Option<TrashEntry> {
    let path = physical(&item)?;
    let item = item.cast::<IShellItem2>().ok()?;
    let original = original(&item)?;
    // SAFETY: REMOVED is the shell's deletion FILETIME.
    let removed_unix_ms = unsafe { item.GetFileTime(&REMOVED) }.ok().map(|time| {
        let ticks = (u64::from(time.dwHighDateTime) << 32) | u64::from(time.dwLowDateTime);
        (ticks / 10_000) as i64 - 11_644_473_600_000
    });
    let metadata = fs::symlink_metadata(&path).ok()?;
    Some(TrashEntry {
        id: identity::trash_id(&path)?,
        original_path: Some(encode(original.as_os_str())),
        kind: if metadata.is_dir() {
            ItemKind::Folder
        } else {
            ItemKind::File
        }
        .into(),
        removed_unix_ms,
        size_bytes: metadata.is_file().then_some(metadata.len()),
        modified_unix_ms: Some((metadata.last_write_time() / 10_000) as i64 - 11_644_473_600_000),
    })
}

fn list() -> Result<TrashSnapshot, ActionError> {
    let mut snapshot = TrashSnapshot::default();
    for item in contents(&bin()?)? {
        match entry(item?) {
            Some(row) => snapshot.entries.push(row),
            None => snapshot.incomplete = true,
        }
    }
    Ok(snapshot)
}

pub(crate) async fn snapshot() -> Result<TrashSnapshot, ActionError> {
    static WORKER: OnceLock<sta::Pool> = OnceLock::new();
    WORKER
        .get_or_init(|| sta::Pool::new("drift-trash", 1))
        .request(list)
        .await
}

fn put_back(
    source: &ITransferSource,
    item: IShellItem,
    path: &Path,
    id: &[u8],
) -> Result<PathBuf, ActionError> {
    let original = original(&item.cast().map_err(|_| UNAVAILABLE)?).ok_or(UNAVAILABLE)?;
    let parent = original.parent().ok_or(UNAVAILABLE)?;
    let name = HSTRING::from(original.file_name().ok_or(UNAVAILABLE)?);
    match fs::symlink_metadata(&original) {
        Ok(_) => return Err(ActionError::Conflict),
        Err(error) if error.kind() == io::ErrorKind::NotFound => {}
        Err(error) => return Err(identity::file_error(error)),
    }
    let destination = items::shell_item(parent).map_err(|_| ActionError::NotFound)?;
    if identity::trash_id(path).as_deref() != Some(id) {
        return Err(ActionError::NotFound);
    }
    // SAFETY: this STA owns both items. Fail on collision even if a file
    // appears between checking the destination and moving the entry.
    unsafe { source.MoveItem(&item, &destination, &name, TSF_FAIL_EXIST.0 as u32) }.map_err(
        |error| {
            action_result(Err(error))
                .failure()
                .unwrap_or(ActionError::Io)
        },
    )?;
    Ok(original)
}

pub(super) fn resolve(
    ids: &[Vec<u8>],
) -> Result<HashMap<usize, (IShellItem, PathBuf)>, ActionError> {
    let wanted: HashMap<_, _> = ids
        .iter()
        .enumerate()
        .filter_map(|(index, id)| Some((identity::trash_location(id)?, index)))
        .collect();
    if ids.is_empty() || wanted.len() != ids.len() {
        return Err(ActionError::InvalidInput);
    }
    let bin = bin()?;
    // Resolve tokens against a fresh enumeration. Never treat a caller's
    // bytes as a path or change the collection while enumerating it.
    let mut matches = HashMap::new();
    for item in contents(&bin)? {
        let item = item?;
        if let Some(path) = physical(&item)
            && let Some(&index) = wanted.get(path.as_os_str().as_encoded_bytes())
            && identity::trash_id(&path).as_ref() == Some(&ids[index])
        {
            matches.insert(index, (item, path));
            if matches.len() == ids.len() {
                break;
            }
        }
    }
    Ok(matches)
}

pub(super) fn restore(ids: Vec<Vec<u8>>) -> Result<TransferResult, ActionError> {
    let mut matches = resolve(&ids)?;
    let bin = bin()?;
    // SAFETY: all matching items and the source belong to this STA.
    let source: ITransferSource =
        unsafe { bin.BindToHandler(None, &BHID_Transfer) }.map_err(|_| UNAVAILABLE)?;
    let mut items = Vec::new();
    let mut failure = None;
    let mut parents = HashSet::new();
    for (index, id) in ids.into_iter().enumerate() {
        match matches
            .remove(&index)
            .ok_or(ActionError::NotFound)
            .and_then(|(item, path)| put_back(&source, item, &path, &id))
        {
            Ok(original) => {
                parents.extend(original.parent().map(Path::to_owned));
                items.push(restored_items::Item {
                    id,
                    current: super::transfer::placement(&original, None).and_then(|p| p.current),
                });
            }
            Err(error) => {
                failure.get_or_insert(error);
            }
        }
    }
    let receipt = (!items.is_empty()).then_some(Receipt::Restored(RestoredItems { items }));
    let mut reply = finish(receipt, failure);
    reply.source_folders = parents.iter().map(|p| encode(p.as_os_str())).collect();
    Ok(reply)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn recycled(reply: TransferResult) -> Vec<Vec<u8>> {
        let Some(Receipt::Recycled(group)) = reply.receipt else {
            panic!("expected recycling")
        };
        group.ids
    }

    fn restored(reply: TransferResult) -> Vec<Vec<u8>> {
        let Some(Receipt::Restored(group)) = reply.receipt else {
            panic!("expected restoration")
        };
        group.items.into_iter().map(|entry| entry.id).collect()
    }

    #[test]
    fn refuses_invalid_restore_requests_before_mutating() {
        for ids in [vec![], vec![vec![]], vec![vec![1; 48], vec![1; 48]]] {
            assert_eq!(restore(ids.clone()), Err(ActionError::InvalidInput));
            assert_eq!(resolve(&ids).err(), Some(ActionError::InvalidInput));
            assert_eq!(
                super::super::transfer::purge(ids, None),
                Err(ActionError::InvalidInput)
            );
        }
    }

    #[test]
    #[ignore = "requires confirming permanent deletion of one disposable Recycle Bin item"]
    fn purge_only_removes_the_recycled_copy_of_a_temporary_file() {
        let _sta = sta::Apartment::new().unwrap();
        let temp = tempfile::tempdir().unwrap();
        let path = temp.path().join("recycled-copy.txt");
        fs::write(&path, b"old").unwrap();
        let ids = recycled(recycle(std::slice::from_ref(&path)).unwrap());
        assert_eq!(ids.len(), 1);
        let snapshot = list().unwrap();
        let entry = snapshot.entries.iter().find(|e| e.id == ids[0]).unwrap();
        assert_eq!(entry.original_path, Some(encode(path.as_os_str())));
        assert_eq!(entry.size_bytes, Some(3));
        assert!(entry.modified_unix_ms.is_some());
        fs::write(&path, b"new").unwrap();
        let cancelled = super::super::transfer::purge(ids.clone(), None).unwrap();
        assert_eq!(cancelled.result, Some(ActionResult::cancelled()));
        assert!(cancelled.receipt.is_none());
        assert!(list().unwrap().entries.iter().any(|e| e.id == ids[0]));
        assert_eq!(
            super::super::transfer::purge(ids.clone(), None)
                .unwrap()
                .receipt,
            Some(Receipt::Purged(drift_core::v1::TrashItems {
                ids: ids.clone()
            }))
        );
        assert!(!list().unwrap().entries.iter().any(|e| e.id == ids[0]));
        assert_eq!(fs::read(&path).unwrap(), b"new");
    }

    #[test]
    #[ignore = "cancel one Windows dialog for two disposable items"]
    fn cancel_group_purge_keeps_both_recycled_items() {
        let _sta = sta::Apartment::new().unwrap();
        let temp = tempfile::tempdir().unwrap();
        let paths = [temp.path().join("one.txt"), temp.path().join("two.txt")];
        for path in &paths {
            fs::write(path, b"group").unwrap();
        }
        let ids = recycled(recycle(&paths).unwrap());
        assert_eq!(ids.len(), 2);
        let cancelled = super::super::transfer::purge(ids.clone(), None).unwrap();
        let restored = restore(ids).unwrap();
        assert_eq!(cancelled.result, Some(ActionResult::cancelled()));
        assert!(cancelled.receipt.is_none());
        assert!(
            matches!(restored.receipt, Some(Receipt::Restored(group)) if group.items.len() == 2)
        );
        for path in &paths {
            assert_eq!(fs::read(path).unwrap(), b"group");
        }
    }

    #[test]
    #[ignore = "uses the current user's Windows Recycle Bin with disposable files"]
    fn recycle_and_restore_exact_items_without_replacing_a_collision() {
        let _sta = sta::Apartment::new().unwrap();
        let temp = tempfile::tempdir().unwrap();
        let file = temp.path().join("문서.txt");
        let folder = temp.path().join("하위 폴더");
        let child = folder.join("child");
        fs::write(&file, b"first").unwrap();
        fs::create_dir(&folder).unwrap();
        fs::write(&child, b"nested").unwrap();
        let first = recycle(std::slice::from_ref(&file)).unwrap();
        assert_eq!(first.result, Some(ActionResult::completed()));
        fs::write(&file, b"second").unwrap();
        let batch = recycle(&[file.clone(), folder.clone()]).unwrap();
        assert_eq!(batch.result, Some(ActionResult::completed()));
        let ids = recycled(batch);
        assert_eq!(ids.len(), 2);
        assert!(!file.exists() && !folder.exists());
        let snapshot = list().unwrap();
        for (path, id) in [&file, &folder].into_iter().zip(&ids) {
            let entry = snapshot.entries.iter().find(|e| &e.id == id).unwrap();
            assert_eq!(entry.original_path, Some(encode(path.as_os_str())));
            assert!(entry.removed_unix_ms.is_some());
        }
        fs::write(&file, b"keep").unwrap();
        let mixed = restore(ids.clone()).unwrap();
        assert_eq!(
            mixed.result,
            Some(ActionResult::failed(ActionError::Partial))
        );
        assert_eq!(restored(mixed), ids[1..]);
        assert_eq!(fs::read(&file).unwrap(), b"keep");
        assert_eq!(fs::read(child).unwrap(), b"nested");
        fs::remove_file(&file).unwrap();
        let second = vec![ids[0].clone()];
        assert_eq!(restored(restore(second.clone()).unwrap()), second);
        assert_eq!(fs::read(&file).unwrap(), b"second");
        fs::remove_file(&file).unwrap();
        assert_eq!(
            restore(second).unwrap().result,
            Some(ActionResult::failed(ActionError::NotFound))
        );
        assert!(!file.exists());
        assert_eq!(
            restore(recycled(first)).unwrap().result,
            Some(ActionResult::completed())
        );
        assert_eq!(fs::read(&file).unwrap(), b"first");
    }
}
