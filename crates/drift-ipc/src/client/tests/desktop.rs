//! Two real processes on a private desktop. No interactive windows or
//! installation keys are needed, and neither test executable is trusted.
use super::*;
use std::{
    io::{Read, Write},
    process::{Command, Stdio},
    time::Instant,
};
use windows::{
    Win32::{
        Foundation::GENERIC_ALL,
        System::{StationsAndDesktops::*, Threading::GetCurrentThreadId},
    },
    core::{HSTRING, PCWSTR, w},
};

const CHILD: &str = "DRIFT_TEST_MCP_DESKTOP";

fn window() -> HWND {
    // SAFETY: the calling thread has already joined the private desktop.
    unsafe {
        let hwnd = CreateWindowExW(
            WS_EX_NOACTIVATE,
            w!("STATIC"),
            w!("Drift test"),
            WS_VISIBLE | WS_POPUP,
            0,
            0,
            1,
            1,
            None,
            None,
            None,
            None,
        )
        .unwrap();
        let _ = crate::listen(hwnd).unwrap();
        activate(hwnd);
        hwnd
    }
}

fn activate(hwnd: HWND) {
    // SAFETY: no pointers, same-thread notification to our own window.
    unsafe {
        SendMessageW(hwnd, WM_ACTIVATE, Some(WPARAM(WA_ACTIVE as usize)), None);
    }
}

fn wait_for(pid: u32, modern: bool) -> ActiveWindow {
    let until = Instant::now() + Duration::from_secs(5);
    loop {
        if let Some(active) = current_window().unwrap()
            && active.catalog.pid == pid
            && (active.catalog.generation != 0) == modern
        {
            return active;
        }
        assert!(Instant::now() < until, "did not discover expected window");
        std::thread::sleep(Duration::from_millis(10));
    }
}

#[tokio::test]
#[ignore = "requires permission to create an isolated Windows desktop"]
async fn newest_visible_window_across_processes_and_reopen() {
    let child = std::env::var(CHILD).ok();
    let name = child
        .clone()
        .unwrap_or_else(|| format!("DriftTest{:032x}", GUID::new().unwrap().to_u128()));
    assert!(name.starts_with("DriftTest") && name.len() == 41);
    let name = HSTRING::from(name);
    // SAFETY: this current-thread test never switches the input desktop.
    // Both test threads join before creating any windows and leave after
    // destroying their own. The parent keeps its desktop open for the child.
    let original = unsafe { GetThreadDesktop(GetCurrentThreadId()).unwrap() };
    let desktop = unsafe {
        let desktop = if child.is_some() {
            OpenDesktopW(&name, Default::default(), false, GENERIC_ALL.0)
        } else {
            CreateDesktopW(
                &name,
                PCWSTR::null(),
                None,
                Default::default(),
                GENERIC_ALL.0,
                None,
            )
        }
        .unwrap();
        SetThreadDesktop(desktop).unwrap();
        desktop
    };
    let a = window();
    if child.is_some() {
        let mut command = [0];
        while std::io::stdin().read_exact(&mut command).is_ok() {
            activate(a);
            if command[0] == b'o' {
                // Simulate a pre-discovery app. The activation still counts.
                unsafe {
                    RemovePropW(a, CATALOG).unwrap();
                }
            }
        }
    } else {
        let first = wait_for(process::id(), true);
        let mut other = Command::new(std::env::current_exe().unwrap())
            .args([
                "newest_visible_window_across_processes_and_reopen",
                "--ignored",
                "--test-threads=1",
            ])
            .env(CHILD, name.to_string_lossy())
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .spawn()
            .unwrap();
        let second = wait_for(other.id(), true);
        assert_ne!(first.catalog, second.catalog);
        assert!(!first.matches(Scope::Active).unwrap());
        assert!(first.matches(Scope::Origin).unwrap());
        activate(a);
        let again = wait_for(process::id(), true);
        assert_eq!(first.catalog, again.catalog);
        assert_ne!(first, again);
        assert!(!first.matches(Scope::Active).unwrap());
        assert!(first.matches(Scope::Origin).unwrap());
        other.stdin.as_mut().unwrap().write_all(b"o").unwrap();
        wait_for(other.id(), false);
        assert_eq!(catalog(), None);
        assert_eq!(
            exchange(
                Operation::ListTools(Default::default()),
                "test",
                |_| async {}
            )
            .await,
            Err(ContextError::AccessDenied)
        );
        assert!(other.wait().unwrap().success());
        assert_eq!(catalog(), Some(first.catalog));
        // SAFETY: simulate a tray-only process, then a different window lifetime.
        unsafe {
            let _ = ShowWindow(a, SW_HIDE);
        }
        assert_eq!(catalog(), None);
        assert!(!first.matches(Scope::Origin).unwrap());
        assert_eq!(
            exchange(
                Operation::ListTools(Default::default()),
                "test",
                |_| async {}
            )
            .await,
            Ok(None)
        );
        let next = window();
        assert_ne!(catalog().unwrap().generation, first.catalog.generation);
        assert!(!first.matches(Scope::Origin).unwrap());
        unsafe {
            DestroyWindow(next).unwrap();
        }
    }
    // SAFETY: only the creator destroys this window and releases this handle.
    unsafe {
        DestroyWindow(a).unwrap();
        SetThreadDesktop(original).unwrap();
        CloseDesktop(desktop).unwrap();
    }
}
