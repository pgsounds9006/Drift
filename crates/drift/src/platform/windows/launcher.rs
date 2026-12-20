//! Runs only when requested. No GPUI, background listener or saved session.
#![windows_subsystem = "windows"]

use std::{ffi::OsString, os::windows::ffi::OsStringExt, path::PathBuf, process::Command};
use windows::Win32::System::SystemInformation::GetWindowsDirectoryW;

fn open_explorer() -> bool {
    let mut buf = [0; 32768];
    // SAFETY: the API receives a writable slice and returns a UTF-16 length.
    let len = unsafe { GetWindowsDirectoryW(Some(&mut buf)) } as usize;
    if len == 0 || len >= buf.len() {
        return false;
    }
    let windows = PathBuf::from(OsString::from_wide(&buf[..len]));
    // Supply a real folder, never re-enter the no-argument shell verb.
    Command::new(windows.join("explorer.exe"))
        .arg(dirs::home_dir().unwrap_or_else(|| windows.clone()))
        .current_dir(windows)
        .spawn()
        .is_ok()
}

fn activate() -> bool {
    drift_launch::launch() || open_explorer()
}

fn main() -> std::process::ExitCode {
    let mut args = std::env::args_os().skip(1);
    let ok = match (args.next().as_deref().and_then(|a| a.to_str()), args.next()) {
        (Some(drift_launch::NEW_TAB), None) => activate(),
        (Some(drift_launch::NEW_TAB), Some(flag))
            if flag == "-Embedding" && args.next().is_none() =>
        {
            drift_launch::activation::serve_once(activate)
        }
        (Some(drift_launch::RESTORE), None) => drift_launch::restore_defaults(),
        _ => false,
    };
    if ok {
        std::process::ExitCode::SUCCESS
    } else {
        std::process::ExitCode::FAILURE
    }
}
