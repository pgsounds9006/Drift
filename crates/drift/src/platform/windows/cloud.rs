//! Discover existing provider registrations without configuring or contacting an account.
use std::{
    os::windows::fs::MetadataExt,
    path::{Path, PathBuf},
};

use windows::{
    Storage::Provider::StorageProviderSyncRootManager,
    Win32::Storage::{
        CloudFilters::{
            CF_PLACEHOLDER_STATE_INVALID, CF_PLACEHOLDER_STATE_PARTIAL,
            CF_PLACEHOLDER_STATE_PARTIALLY_ON_DISK, CF_PLACEHOLDER_STATE_PLACEHOLDER,
            CfGetPlaceholderStateFromAttributeTag,
        },
        FileSystem::{FindClose, FindFirstFileW, WIN32_FIND_DATAW},
    },
    Win32::System::WinRT::{RO_INIT_MULTITHREADED, RoInitialize, RoUninitialize},
    core::{HSTRING, Result},
};
use windows_sys::Win32::Storage::FileSystem::{
    FILE_ATTRIBUTE_DIRECTORY, FILE_ATTRIBUTE_HIDDEN, FILE_ATTRIBUTE_OFFLINE, FILE_ATTRIBUTE_PINNED,
    FILE_ATTRIBUTE_RECALL_ON_DATA_ACCESS, FILE_ATTRIBUTE_RECALL_ON_OPEN,
    FILE_ATTRIBUTE_REPARSE_POINT,
};

use crate::{
    icons::{Artwork, Availability},
    places::SyncRoot,
};

pub fn sync_roots() -> Result<Vec<SyncRoot>> {
    // SAFETY: the discovery worker owns this apartment. All WinRT objects
    // are dropped inside registered_roots before its apartment is released.
    unsafe { RoInitialize(RO_INIT_MULTITHREADED)? };
    let result = registered_roots();
    unsafe { RoUninitialize() };
    result
}

fn registered_roots() -> Result<Vec<SyncRoot>> {
    let registered = StorageProviderSyncRootManager::GetCurrentSyncRoots()?;
    let mut roots = Vec::new();
    for index in 0..registered.Size()? {
        let Ok(info) = registered.GetAt(index) else {
            continue;
        };
        let Ok(path) = info.Path().and_then(|folder| folder.Path()) else {
            continue;
        };
        let path = PathBuf::from(path.to_os_string());
        // An indirect resource identifier is not a user-facing name.
        let name = info
            .DisplayNameResource()
            .ok()
            .map(|s| s.to_string_lossy())
            .filter(|s| {
                !s.trim().is_empty() && !s.starts_with('@') && !s.starts_with("ms-resource:")
            })
            .unwrap_or_else(|| super::folder_name(&path).to_string_lossy().into_owned());
        let icon = info
            .IconResource()
            .ok()
            .filter(|resource| !resource.is_empty())
            .map(|resource| resource.to_os_string().into());
        roots.push(SyncRoot { path, name, icon });
    }
    Ok(roots)
}

const RECALL: u32 =
    FILE_ATTRIBUTE_OFFLINE | FILE_ATTRIBUTE_RECALL_ON_OPEN | FILE_ATTRIBUTE_RECALL_ON_DATA_ACCESS;

pub fn may_be_placeholder(metadata: &std::fs::Metadata) -> bool {
    needs_check(metadata.file_attributes())
}

pub(super) fn needs_check(attributes: u32) -> bool {
    attributes & (FILE_ATTRIBUTE_REPARSE_POINT | RECALL | FILE_ATTRIBUTE_PINNED) != 0
}

// Enumeration gives us the attributes cheaply, but std::fs and Everything
// do not supply the reparse tag. Check only visible candidates on the icon
// worker. FindFirstFileW gets both values without opening the file's stream.
pub fn checked_artwork(path: &Path, pixels: u16) -> Artwork {
    if path.file_name().is_none() || super::server(path).is_some() {
        return Artwork {
            image: super::load_icon(path, pixels),
            ..Default::default()
        };
    }
    let mut data = WIN32_FIND_DATAW::default();
    // SAFETY: the UTF-16 path and output remain valid through the call.
    // No enumeration handle or borrowed buffer crosses the worker boundary.
    unsafe {
        let Ok(handle) = FindFirstFileW(&HSTRING::from(path), &mut data) else {
            return Artwork::default();
        };
        let _ = FindClose(handle);
    }
    let attributes = data.dwFileAttributes;
    let (availability, allow_shell) = presentation(attributes, data.dwReserved0);
    Artwork {
        hidden: attributes & FILE_ATTRIBUTE_HIDDEN != 0,
        availability,
        image: if allow_shell {
            super::load_icon(path, pixels)
        } else {
            None
        },
    }
}

fn presentation(attributes: u32, tag: u32) -> (Option<Availability>, bool) {
    let recall = attributes & RECALL != 0;
    if attributes & FILE_ATTRIBUTE_REPARSE_POINT == 0 {
        return (None, !recall);
    }
    // SAFETY: both integers come from the same directory record.
    let state = unsafe { CfGetPlaceholderStateFromAttributeTag(attributes, tag) };
    if state == CF_PLACEHOLDER_STATE_INVALID {
        return (None, false);
    }
    if !state.contains(CF_PLACEHOLDER_STATE_PLACEHOLDER) {
        return (None, !recall);
    }
    // A folder's population state says nothing about its children's data.
    // Even probing desktop.ini for a custom folder icon can cause a fetch.
    if attributes & FILE_ATTRIBUTE_DIRECTORY != 0 {
        return (None, false);
    }
    if recall || state.contains(CF_PLACEHOLDER_STATE_PARTIALLY_ON_DISK) {
        return (Some(Availability::Online), false);
    }
    if state.contains(CF_PLACEHOLDER_STATE_PARTIAL) {
        return (None, false);
    }
    if attributes & FILE_ATTRIBUTE_PINNED != 0 {
        (Some(Availability::Pinned), true)
    } else {
        (Some(Availability::Local), true)
    }
}

#[test]
fn cloud_availability_requires_a_real_placeholder_and_recall_takes_priority() {
    use windows::Win32::System::SystemServices::{
        IO_REPARSE_TAG_CLOUD, IO_REPARSE_TAG_CLOUD_6, IO_REPARSE_TAG_SYMLINK,
    };
    use windows_sys::Win32::Storage::FileSystem::FILE_ATTRIBUTE_UNPINNED;

    let file = FILE_ATTRIBUTE_REPARSE_POINT;
    assert!(!needs_check(FILE_ATTRIBUTE_HIDDEN));
    assert!(needs_check(file));
    assert_eq!(presentation(file, IO_REPARSE_TAG_SYMLINK), (None, true));
    assert_eq!(presentation(FILE_ATTRIBUTE_OFFLINE, 0), (None, false));
    assert_eq!(
        presentation(file | FILE_ATTRIBUTE_DIRECTORY, IO_REPARSE_TAG_CLOUD),
        (None, false)
    );
    for recall in [
        FILE_ATTRIBUTE_RECALL_ON_DATA_ACCESS,
        FILE_ATTRIBUTE_OFFLINE,
        FILE_ATTRIBUTE_RECALL_ON_OPEN,
    ] {
        assert_eq!(
            presentation(
                file | FILE_ATTRIBUTE_PINNED | recall,
                IO_REPARSE_TAG_CLOUD_6
            ),
            (Some(Availability::Online), false)
        );
    }
    assert_eq!(
        presentation(
            file | FILE_ATTRIBUTE_UNPINNED | FILE_ATTRIBUTE_RECALL_ON_DATA_ACCESS,
            IO_REPARSE_TAG_CLOUD
        ),
        (Some(Availability::Online), false)
    );
    // The unpinned policy alone does not mean the data was evicted.
    assert_eq!(
        presentation(file | FILE_ATTRIBUTE_UNPINNED, IO_REPARSE_TAG_CLOUD_6),
        (Some(Availability::Local), true)
    );
    assert_eq!(
        presentation(file | FILE_ATTRIBUTE_PINNED, IO_REPARSE_TAG_CLOUD_6),
        (Some(Availability::Pinned), true)
    );
}

#[test]
#[ignore = "requires a registered Windows sync provider"]
fn native_sync_roots() {
    let roots = sync_roots().unwrap();
    assert!(
        roots
            .iter()
            .any(|root| root.path.is_absolute() && !root.name.is_empty())
    );
}
