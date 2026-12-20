//! Windows Explorer Quick Access. Keep enumeration and shell extensions off
//! the UI thread, including for disconnected UNC paths.
use super::{context_menu, path_key, sta};
use drift_core::v1::ActionError;
use std::{ffi::OsString, os::windows::ffi::OsStringExt, path::PathBuf, sync::OnceLock};
use windows::{
    Win32::{
        Foundation::PROPERTYKEY,
        System::{
            Com::CoTaskMemFree,
            SystemServices::{SFGAO_FILESYSTEM, SFGAO_FOLDER, SFGAO_STREAM},
        },
        UI::Shell::{
            BHID_EnumItems, IEnumShellItems, IShellItem, IShellItem2,
            PropertiesSystem::PSGetPropertyKeyFromName, SHCreateItemFromParsingName,
            SIGDN_FILESYSPATH,
        },
    },
    core::{Interface, w},
};

fn pinned_folders() -> windows::core::Result<Vec<PathBuf>> {
    // SAFETY: the caller owns an STA. All interfaces are used and released
    // here, and the returned paths own their original UTF-16 units.
    unsafe {
        let home: IShellItem = SHCreateItemFromParsingName(
            w!("shell:::{679f85cb-0220-4080-b29b-5540cc05aab6}"),
            None,
        )?;
        let items: IEnumShellItems = home.BindToHandler(None, &BHID_EnumItems)?;
        let mut pinned = PROPERTYKEY::default();
        PSGetPropertyKeyFromName(w!("System.Home.IsPinned"), &mut pinned)?;
        let mut folders = Vec::new();
        let required = SFGAO_FILESYSTEM | SFGAO_FOLDER;
        loop {
            let mut next = [None];
            items.Next(&mut next, None)?;
            let [Some(item)] = next else { break };
            // Frequent folders share this namespace with deliberate pins.
            let Ok(item) = item.cast::<IShellItem2>() else {
                continue;
            };
            if !item.GetBool(&pinned).is_ok_and(|v| v.as_bool())
                || item.GetAttributes(required | SFGAO_STREAM).ok() != Some(required)
            {
                continue;
            }
            let Ok(name) = item.GetDisplayName(SIGDN_FILESYSPATH) else {
                continue;
            };
            let path = PathBuf::from(OsString::from_wide(name.as_wide()));
            CoTaskMemFree(Some(name.0.cast()));
            if path.is_absolute() {
                folders.push(path);
            }
        }
        Ok(folders)
    }
}

async fn run<T: Send + 'static>(
    work: impl FnOnce() -> Result<T, ActionError> + Send + 'static,
) -> Result<T, ActionError> {
    static WORKER: OnceLock<sta::Pool> = OnceLock::new();
    let pool = WORKER.get_or_init(|| sta::Pool::new("drift-quick-access", 1));
    let (tx, rx) = async_channel::bounded(1);
    pool.submit(move || async move {
        if !tx.is_closed() {
            let _ = tx.try_send(work());
        }
    })?;
    rx.recv().await.map_err(|_| ActionError::Unavailable)?
}

#[cfg(feature = "onboarding")]
pub(crate) async fn folders() -> Result<drift_core::v1::Shortcuts, ActionError> {
    run(|| {
        let folders = pinned_folders().map_err(|_| ActionError::Unavailable)?;
        Ok(drift_core::v1::Shortcuts {
            folders: folders
                .iter()
                .map(|p| super::encode(p.as_os_str()))
                .collect(),
        })
    })
    .await
}

pub(crate) async fn pin(folder: drift_core::v1::PathValue) -> Result<(), ActionError> {
    run(move || {
        let path = PathBuf::from(super::decode(&folder).ok_or(ActionError::InvalidInput)?);
        let key = path_key(&path);
        if key.is_empty() || !path.is_absolute() {
            return Err(ActionError::InvalidInput);
        }
        let pinned = pinned_folders().map_err(|_| ActionError::Unavailable)?;
        if pinned.iter().any(|p| path_key(p) == key) {
            return Ok(());
        }
        context_menu::pin_folder(&path)
    })
    .await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    #[ignore = "reads the current Windows user's Quick Access without changing it"]
    fn native_quick_access() {
        let _sta = sta::Apartment::new().unwrap();
        let folders = pinned_folders().unwrap();
        eprintln!("{} pinned folders", folders.len());
        assert!(folders.iter().all(|p| p.is_absolute()));
    }
}
