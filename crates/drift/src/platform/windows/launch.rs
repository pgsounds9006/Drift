//! Serialize simultaneous starts until the session can accept new requests.
use async_channel::Sender;
use drift_core::v1::ApplicationRequest;
use drift_launch::handoff::MESSAGE;
use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
use windows::{
    Win32::{
        Foundation::{HANDLE, HWND, LPARAM, LRESULT, WAIT_ABANDONED, WAIT_OBJECT_0, WPARAM},
        System::Threading::*,
        UI::{
            Shell::{DefSubclassProc, RemoveWindowSubclass, SetWindowSubclass},
            WindowsAndMessaging::*,
        },
    },
    core::{PCWSTR, w},
};
mod hotkey;
mod tray;
pub(crate) const SYSTEM_KEY: &str = "Win";
mod win_e;
pub(crate) use tray::Resident;
pub(crate) use win_e::{ShortcutStatus, direct_launch};

pub(crate) fn language_error(error: &std::io::Error) {
    eprintln!("Drift: {error}");
    if !cfg!(debug_assertions) {
        let text: Vec<u16> = format!(
            "Drift could not load its English language file. Restore locales\\en.ftl beside DriftExplorer.exe.\n\n{error}"
        ).encode_utf16().chain([0]).collect();
        // SAFETY: the message and application name are NUL-terminated for the call.
        unsafe {
            MessageBoxW(
                None,
                PCWSTR(text.as_ptr()),
                w!("Drift"),
                MB_OK | MB_ICONERROR,
            )
        };
    }
}

// Setup and uninstall must also wait for a windowless session.
pub(crate) fn installation_guard() -> Option<OwnedHandle> {
    if !drift_launch::installed() {
        return None;
    }
    // SAFETY: each process owns one handle to the same named object.
    unsafe {
        let handle = CreateMutexW(None, false, w!("Drift.Windows.x64.Running")).ok()?;
        Some(OwnedHandle::from_raw_handle(handle.0))
    }
}

// Serialize simultaneous cold launches only until a window can accept requests.
pub(crate) struct Starting(OwnedHandle);

impl Drop for Starting {
    fn drop(&mut self) {
        // SAFETY: Startup and window creation run on the same main thread.
        let _ = unsafe { ReleaseMutex(HANDLE(self.0.as_raw_handle())) };
    }
}

impl Starting {
    pub(crate) fn acquire() -> Option<Self> {
        // SAFETY: successful creation hands ownership of the handle to us.
        unsafe {
            let handle = CreateMutexW(None, false, w!("Local\\Drift.NewTab.Starting.v1")).ok()?;
            let owned = OwnedHandle::from_raw_handle(handle.0);
            matches!(
                WaitForSingleObject(handle, 5000),
                WAIT_OBJECT_0 | WAIT_ABANDONED
            )
            .then(|| Self(owned))
        }
    }
}

pub(crate) fn listen(window: &gpui_kit::Window, sender: Sender<ApplicationRequest>) -> Option<()> {
    let hwnd = super::presentation::handle(window)?;
    // SAFETY: the subclass owns this sender until WM_NCDESTROY. No pointer
    // crosses the process boundary. The property is a presence marker only.
    unsafe {
        let message = RegisterWindowMessageW(MESSAGE) as usize;
        if message == 0 {
            return None;
        }
        let ptr = Box::into_raw(Box::new(sender));
        if !SetWindowSubclass(hwnd, Some(receive), message, ptr as usize).as_bool() {
            drop(Box::from_raw(ptr));
            return None;
        }
        SetPropW(hwnd, MESSAGE, Some(HANDLE(hwnd.0))).ok()?;
    }
    Some(())
}

unsafe extern "system" fn receive(
    hwnd: HWND,
    msg: u32,
    wp: WPARAM,
    lp: LPARAM,
    id: usize,
    data: usize,
) -> LRESULT {
    // SAFETY: the sender was allocated for this subclass on the window thread.
    unsafe {
        let sender = data as *mut Sender<ApplicationRequest>;
        if msg as usize == id && wp.0 == 0 && lp.0 == 0 {
            let _ = (*sender).try_send(ApplicationRequest::NewTab);
            return LRESULT(0);
        }
        if msg == WM_NCDESTROY {
            let _ = RemovePropW(hwnd, MESSAGE);
            let _ = RemoveWindowSubclass(hwnd, Some(receive), id);
            drop(Box::from_raw(sender));
        }
        DefSubclassProc(hwnd, msg, wp, lp)
    }
}
