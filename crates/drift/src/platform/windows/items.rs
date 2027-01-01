//! Shared Shell selection construction. Call on the owning STA.
use drift_core::v1::{ActionError, PathValue};
use std::{
    os::windows::ffi::OsStrExt,
    path::{Path, PathBuf},
};
use windows::{
    Win32::{System::Com::CoTaskMemFree, UI::Shell::*},
    core::PCWSTR,
};

pub(super) fn decode_path(value: Option<&PathValue>) -> Result<PathBuf, ActionError> {
    value
        .and_then(super::decode)
        .map(PathBuf::from)
        .filter(|p| p.is_absolute() && !p.as_os_str().as_encoded_bytes().contains(&0))
        .ok_or(ActionError::InvalidInput)
}

pub(super) fn shell_item(path: &Path) -> windows::core::Result<IShellItem> {
    let name: Vec<_> = path.as_os_str().encode_wide().chain([0]).collect();
    // SAFETY: validated, terminated native path. The caller retains this STA.
    unsafe { SHCreateItemFromParsingName(PCWSTR(name.as_ptr()), None) }
}

pub(super) fn item_array<'a>(
    paths: impl ExactSizeIterator<Item = &'a Path>,
) -> windows::core::Result<IShellItemArray> {
    checked_item_array(paths, || Ok(()))
}

pub(super) fn checked_item_array<'a>(
    mut paths: impl ExactSizeIterator<Item = &'a Path>,
    check: impl Fn() -> windows::core::Result<()>,
) -> windows::core::Result<IShellItemArray> {
    if paths.len() == 0 {
        return Err(windows::Win32::Foundation::E_INVALIDARG.into());
    }
    if paths.len() == 1 {
        check()?;
        let item = shell_item(paths.next().unwrap())?;
        // SAFETY: the item is live on this STA through the call.
        return unsafe { SHCreateShellItemArrayFromShellItem(&item) };
    }
    let mut ids = Vec::with_capacity(paths.len());
    for path in paths {
        check()?;
        let name: Vec<_> = path.as_os_str().encode_wide().chain([0]).collect();
        let mut id = std::ptr::null_mut();
        // SAFETY: keep all PIDLs until the array is built, including on error.
        unsafe { SHParseDisplayName(PCWSTR(name.as_ptr()), None, &mut id, 0, None)? };
        ids.push(Id(id));
    }
    check()?;
    selection(ids)
}

pub(super) fn virtual_items<'a>(
    items: impl Iterator<Item = &'a IShellItem>,
) -> windows::core::Result<IShellItemArray> {
    let ids = items
        .map(|item| {
            // SAFETY: the enumerated virtual item belongs to this STA. Keep the
            // full PIDL so the shell selects the recycled record, not its path.
            unsafe { SHGetIDListFromObject(item) }.map(Id)
        })
        .collect::<windows::core::Result<Vec<_>>>()?;
    selection(ids)
}

struct Id(*mut Common::ITEMIDLIST);
impl Drop for Id {
    fn drop(&mut self) {
        // SAFETY: each Shell PIDL is owned here once.
        unsafe { CoTaskMemFree(Some(self.0.cast())) };
    }
}
fn selection(ids: Vec<Id>) -> windows::core::Result<IShellItemArray> {
    let pointers: Vec<_> = ids.iter().map(|id| id.0.cast_const()).collect();
    // SAFETY: all PIDLs remain alive for the call. Use only an array that represents the complete requested group.
    unsafe {
        let array = SHCreateShellItemArrayFromIDLists(&pointers)?;
        if array.GetCount()? as usize != pointers.len() {
            return Err(windows::Win32::Foundation::E_FAIL.into());
        }
        Ok(array)
    }
}
