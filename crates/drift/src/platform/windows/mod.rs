//! Windows implementation of the host's path, shell and appearance operations.
use std::{
    ffi::{OsStr, OsString},
    os::windows::ffi::{OsStrExt, OsStringExt},
    path::{Path, PathBuf},
    sync::Arc,
};

use drift_core::v1::{
    ActionError, ActionResult, DirectoryEntry, DirectoryError, PathValue,
    path_value::Representation,
};
use gpui_kit::RenderImage;
use image::RgbaImage;
use windows::{
    Win32::{
        Foundation::{
            ERROR_ACCESS_DENIED, ERROR_CANCELLED, ERROR_FILE_NOT_FOUND, ERROR_NO_ASSOCIATION,
            ERROR_PATH_NOT_FOUND,
        },
        System::Com::{
            COINIT_APARTMENTTHREADED, COINIT_DISABLE_OLE1DDE, CoInitializeEx, CoUninitialize,
        },
        UI::{
            Shell::{
                COPYENGINE_E_USER_CANCELLED, OAIF_EXEC, OPENASINFO, SEE_MASK_FLAG_NO_UI,
                SEE_MASK_NOASYNC, SHELLEXECUTEINFOW, SHOP_FILEPATH, SHObjectProperties,
                SHOpenWithDialog, ShellExecuteExW,
            },
            WindowsAndMessaging::SW_SHOWNORMAL,
        },
    },
    core::{HRESULT, PCWSTR},
};

use crate::filesystem::OpenReply;

mod appearance;
mod clipboard;
mod cloud;
mod context_menu;
mod drives;
#[cfg(feature = "everything")]
pub mod everything;
mod icon_resource;
mod identity;
mod incoming;
mod items;
pub(crate) mod launch;
mod network;
mod paths;
mod presentation;
pub(crate) mod quick_access;
pub mod region;
mod registry_watch;
mod sta;
mod terminal;
mod transfer;
pub(crate) mod trash;
mod watch;

pub use appearance::{attach_window, set_window_mode};
pub use clipboard::{can_paste, item_commands, watch_cut_items};
pub use cloud::{checked_artwork, sync_roots};
#[cfg(test)]
pub(crate) use context_menu::isolated_menu_provider;
pub use context_menu::menu_provider;
pub(crate) use drives::{AnalysisDrive, directory_slots, drive_info, drives, watch_drives};
pub(crate) use identity::{entries, index};
#[cfg(test)]
pub(crate) use incoming::tests::drop_messages;
pub use network::{has_shares, named_server, server_addresses, shares};
#[cfg(feature = "onboarding")]
pub use paths::ancestors;
pub(crate) use paths::{address_drive, address_path, address_variable};
pub use paths::{address_link, drive_letter, folder_name, parent, resolve, server, split_root};
pub use presentation::{redraw_after_delay, redraw_on_change, redraw_on_input, set_busy};
pub use terminal::{open_terminal, terminal_folder};
pub use transfer::{DropSources, mutable_items, mutable_path, transfers, valid_name};
pub(crate) use watch::Subscription;

pub(crate) fn context_requests(
    window: &gpui_kit::Window,
) -> Option<async_channel::Receiver<drift_ipc::Request>> {
    drift_ipc::listen(presentation::handle(window)?)
}

pub(crate) fn edit_keybindings(path: &Path) -> std::io::Result<()> {
    let windows = std::env::var_os("SystemRoot").ok_or(std::io::ErrorKind::NotFound)?;
    std::process::Command::new(Path::new(&windows).join("System32/notepad.exe"))
        .arg(path)
        .spawn()
        .map(|_| ())
}

pub fn background_worker() {
    use windows::Win32::System::Threading::{
        GetCurrentThread, SetThreadPriority, THREAD_MODE_BACKGROUND_BEGIN,
    };
    // SAFETY: this dedicated worker performs only speculative I/O until exit.
    let _ = unsafe { SetThreadPriority(GetCurrentThread(), THREAD_MODE_BACKGROUND_BEGIN) };
}

pub fn entry_metadata(metadata: &std::fs::Metadata) -> DirectoryEntry {
    use std::os::windows::fs::MetadataExt;
    entry_attributes(metadata.file_attributes())
}

// ID enumeration, fallback reads, watcher updates and child probes must classify
// the attributes from the same directory record without opening the item.
fn entry_attributes(bits: u32) -> DirectoryEntry {
    use windows_sys::Win32::Storage::FileSystem::{
        FILE_ATTRIBUTE_DIRECTORY, FILE_ATTRIBUTE_HIDDEN, FILE_ATTRIBUTE_SYSTEM,
    };
    DirectoryEntry {
        directory: bits & FILE_ATTRIBUTE_DIRECTORY != 0,
        hidden: bits & FILE_ATTRIBUTE_HIDDEN != 0,
        system_managed: bits & FILE_ATTRIBUTE_SYSTEM != 0,
        may_be_placeholder: cloud::needs_check(bits),
        ..Default::default()
    }
}

#[derive(Clone, Copy)]
enum ShellAction {
    Open,
    OpenWith,
    Properties,
}

pub fn open(path: PathValue) -> Result<OpenReply, ActionError> {
    let path = decode(&path).ok_or(ActionError::InvalidInput)?;
    run_shell(ShellAction::Open, path.into())
}

fn run_shell(action: ShellAction, path: PathBuf) -> Result<OpenReply, ActionError> {
    let (tx, rx) = async_channel::bounded(1);
    std::thread::Builder::new()
        .name("drift-open".into())
        .spawn(move || {
            let _ = tx.try_send(shell(action, &path).unwrap_or_else(ActionResult::failed));
        })
        .map_err(|_| ActionError::Unavailable)?;
    Ok(rx)
}

pub fn encode(value: &OsStr) -> PathValue {
    match value.to_str() {
        Some(text) => Representation::Text(text.to_owned()),
        None => Representation::UnitsLe(value.encode_wide().flat_map(u16::to_le_bytes).collect()),
    }
    .into()
}

pub fn decode(value: &PathValue) -> Option<OsString> {
    if !value.valid() {
        return None;
    }
    match value.representation.as_ref()? {
        Representation::Text(text) => Some(OsString::from(text)),
        Representation::UnitsLe(bytes) => {
            let units: Vec<_> = bytes
                .as_chunks::<2>()
                .0
                .iter()
                .copied()
                .map(u16::from_le_bytes)
                .collect();
            Some(OsString::from_wide(&units))
        }
        Representation::Octets(_) => None,
    }
}

pub fn address_input(text: &str) -> &str {
    text.trim().trim_matches('"')
}

/// Runs only on the dedicated shell thread. Never reconstruct a path from a UI label.
fn shell(action: ShellAction, path: &Path) -> Result<ActionResult, ActionError> {
    let mut name: Vec<_> = path.as_os_str().encode_wide().collect();
    if !path.is_absolute() || name.contains(&0) {
        return Err(ActionError::InvalidInput);
    }
    name.push(0);
    let file = PCWSTR(name.as_ptr());
    // SAFETY: This thread owns its COM apartment. The UTF-16 buffer outlives each call.
    // NOASYNC finishes the launch handshake before the thread exits, not the opened app.
    let result = unsafe {
        CoInitializeEx(None, COINIT_APARTMENTTHREADED | COINIT_DISABLE_OLE1DDE)
            .ok()
            .map_err(|_| ActionError::Unavailable)?;
        let result = match action {
            ShellAction::Open => ShellExecuteExW(&mut SHELLEXECUTEINFOW {
                cbSize: size_of::<SHELLEXECUTEINFOW>() as u32,
                fMask: SEE_MASK_NOASYNC | SEE_MASK_FLAG_NO_UI,
                lpFile: file,
                nShow: SW_SHOWNORMAL.0,
                ..Default::default()
            }),
            ShellAction::OpenWith => SHOpenWithDialog(
                None,
                &OPENASINFO {
                    pcszFile: file,
                    oaifInFlags: OAIF_EXEC,
                    ..Default::default()
                },
            ),
            ShellAction::Properties => {
                SHObjectProperties(None, SHOP_FILEPATH, file, PCWSTR::null()).ok()
            }
        };
        CoUninitialize();
        result
    };
    Ok(action_result(result))
}

fn action_result(result: windows::core::Result<()>) -> ActionResult {
    let Err(error) = result else {
        return ActionResult::completed();
    };
    let code = error.code();
    if code == HRESULT::from_win32(ERROR_CANCELLED.0) || code == COPYENGINE_E_USER_CANCELLED {
        return ActionResult::cancelled();
    }
    ActionResult::failed(if code == HRESULT::from_win32(ERROR_NO_ASSOCIATION.0) {
        ActionError::NoAssociation
    } else if code == HRESULT::from_win32(ERROR_FILE_NOT_FOUND.0)
        || code == HRESULT::from_win32(ERROR_PATH_NOT_FOUND.0)
    {
        ActionError::NotFound
    } else if code == HRESULT::from_win32(ERROR_ACCESS_DENIED.0) {
        ActionError::AccessDenied
    } else {
        ActionError::Failed
    })
}

#[test]
fn native_errors_and_cancellation_have_distinct_protocol_outcomes() {
    use prost::Message;
    assert_eq!(
        action_result(Err(COPYENGINE_E_USER_CANCELLED.into())),
        ActionResult::cancelled()
    );
    for (native, expected) in [
        (ERROR_CANCELLED, ActionResult::cancelled()),
        (
            ERROR_ACCESS_DENIED,
            ActionResult::failed(ActionError::AccessDenied),
        ),
        (
            ERROR_NO_ASSOCIATION,
            ActionResult::failed(ActionError::NoAssociation),
        ),
        (
            ERROR_PATH_NOT_FOUND,
            ActionResult::failed(ActionError::NotFound),
        ),
    ] {
        let result = action_result(Err(HRESULT::from_win32(native.0).into()));
        assert_eq!(
            ActionResult::decode(result.encode_to_vec().as_slice()).unwrap(),
            expected
        );
    }
    assert_eq!(
        ActionResult::default().failure(),
        Some(ActionError::Interrupted)
    );
}

// Use the same identity for a single segment as for the full path key.
pub(crate) fn same_component(left: &OsStr, right: &OsStr) -> bool {
    left.eq_ignore_ascii_case(right)
}

// Preserve the component-wise ASCII comparison without probing a network drive.
// NUL separates components and cannot occur in an accepted path.
pub fn path_key(path: &Path) -> Vec<u8> {
    if (!path.is_absolute() && server(path).is_none())
        || path.as_os_str().as_encoded_bytes().contains(&0)
    {
        return Vec::new();
    }
    let mut key = Vec::with_capacity(path.as_os_str().len() + 2);
    for part in path.components() {
        key.extend_from_slice(part.as_os_str().as_encoded_bytes());
        key.push(0);
    }
    key.make_ascii_lowercase();
    key
}

pub fn copy_text(request: crate::filesystem::ClipboardText<'_>) -> ActionResult {
    use crate::filesystem::ClipboardText;
    use clipboard_win::{Clipboard, formats::CF_UNICODETEXT, raw};

    let text = match request {
        ClipboardText::Text(value) => OsString::from(value),
        ClipboardText::Paths(request) => {
            if request.paths.is_empty() {
                return ActionResult::failed(ActionError::InvalidInput);
            }
            let mut text = OsString::new();
            for (i, value) in request.paths.iter().enumerate() {
                let Some(path) = decode(value) else {
                    return ActionResult::failed(ActionError::InvalidInput);
                };
                if i != 0 {
                    text.push("\r\n");
                }
                text.push(path);
            }
            text
        }
    };
    let bytes: Vec<u8> = text
        .encode_wide()
        .chain([0])
        .flat_map(u16::to_le_bytes)
        .collect();
    let Ok(_clipboard) = Clipboard::new() else {
        return ActionResult::failed(ActionError::Unavailable);
    };
    match raw::set(CF_UNICODETEXT, &bytes) {
        Ok(_) => ActionResult::completed(),
        Err(_) => ActionResult::failed(ActionError::Io),
    }
}

pub fn native_error(code: i32) -> Option<DirectoryError> {
    match code {
        53 | 64 | 67 | 1231 | 1722 | 2250 | 2310 | 2351 => Some(DirectoryError::Disconnected),
        121 | 1460 | 10060 => Some(DirectoryError::TimedOut),
        _ => None,
    }
}

pub(crate) fn icon_session() -> Option<impl Drop> {
    sta::Apartment::new().ok()
}

pub fn recycled_icon(token: &[u8], pixels: u16) -> Option<Arc<RenderImage>> {
    let path = Path::new(std::str::from_utf8(identity::trash_location(token)?).ok()?);
    if !drives::local(path) || identity::trash_id(path).as_deref() != Some(token) {
        return None;
    }
    load_icon(path, pixels)
}

pub fn type_icon(name: &Path, folder: bool, pixels: u16) -> Option<Arc<RenderImage>> {
    icon_resource::kind(name, folder, pixels).map(crate::icons::render_rgba)
}

pub fn load_icon(path: &Path, pixels: u16) -> Option<Arc<RenderImage>> {
    if let Some(bitmap) = icon_resource::item(path, pixels) {
        return Some(crate::icons::render_rgba(bitmap));
    }
    // Preserve the image factory fallback for paths the shell lookup rejects.
    let icon = file_icon_provider::get_file_icon(path, pixels).ok()?;
    let bitmap = RgbaImage::from_raw(icon.width, icon.height, icon.pixels)?;
    Some(crate::icons::render_rgba(bitmap))
}

pub fn load_resource(source: &OsStr, pixels: u16) -> Option<Arc<RenderImage>> {
    icon_resource::extract(source, pixels).map(crate::icons::render_rgba)
}
