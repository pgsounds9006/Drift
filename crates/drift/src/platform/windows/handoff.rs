//! Only deliver payload-free requests to another process running the same installation.
use std::path::Path;
use windows::{
    Win32::{
        Foundation::{HWND, LPARAM, WPARAM},
        UI::WindowsAndMessaging::*,
    },
    core::{BOOL, PCWSTR, w},
};
pub const MESSAGE: PCWSTR = w!("Drift.NewTab.v1");
pub const RESIDENT: PCWSTR = w!("Drift.Resident.v1");

struct Target<'a> {
    exe: &'a Path,
    message: u32,
    resident_only: bool,
    sent: bool,
}

unsafe extern "system" fn visit(hwnd: HWND, data: LPARAM) -> BOOL {
    // SAFETY: EnumWindows calls us synchronously with the borrowed Target.
    unsafe {
        let target = &mut *(data.0 as *mut Target<'_>);
        let resident = !GetPropW(hwnd, RESIDENT).is_invalid();
        if !resident && (target.resident_only || GetPropW(hwnd, MESSAGE).is_invalid()) {
            return true.into();
        }
        if IsHungAppWindow(hwnd).as_bool() {
            return true.into();
        }
        let mut pid = 0;
        GetWindowThreadProcessId(hwnd, Some(&mut pid));
        if pid == std::process::id() || drift_ipc::process_image(pid).as_deref() != Some(target.exe)
        {
            return true.into();
        }
        if target.message == 0 {
            target.sent = true;
            return false.into();
        }
        let _ = AllowSetForegroundWindow(pid);
        if IsIconic(hwnd).as_bool() {
            let _ = ShowWindowAsync(hwnd, SW_RESTORE);
        }
        target.sent = PostMessageW(Some(hwnd), target.message, WPARAM(0), LPARAM(0)).is_ok();
        if target.sent && !resident {
            let _ = SetForegroundWindow(hwnd);
        }
        (!target.sent).into()
    }
}

pub fn resident(show: bool) -> bool {
    std::env::current_exe().is_ok_and(|exe| find(&exe, true, show))
}

pub fn new_tab(exe: &Path) -> bool {
    find(exe, false, true)
}

fn find(exe: &Path, resident_only: bool, send: bool) -> bool {
    // SAFETY: the registered message has no data and Target remains on this stack.
    unsafe {
        let message = RegisterWindowMessageW(if resident_only { RESIDENT } else { MESSAGE });
        if message == 0 {
            return false;
        }
        let mut target = Target {
            exe,
            resident_only,
            message: if send { message } else { 0 },
            sent: false,
        };
        let _ = EnumWindows(Some(visit), LPARAM((&raw mut target) as isize));
        target.sent
    }
}
