//! Exercise the real Windows clipboard formats off the interactive station.
use super::*;
use crate::filesystem::item_target;
use windows::{
    Win32::{
        Foundation::{ERROR_SUCCESS, GENERIC_ALL, GetLastError, HANDLE, SetLastError},
        System::{StationsAndDesktops::*, Threading::GetCurrentThreadId},
        UI::WindowsAndMessaging::{CreateWindowExW, DestroyWindow, HWND_MESSAGE, WSF_VISIBLE},
    },
    core::{PCWSTR, w},
};

// A separate desktop alone would still share the user's clipboard. The
// subprocess owns the station and desktop handles until exit. Fail closed
// before writing if the station isn't noninteractive or is already in use.
fn isolated_owner() -> HWND {
    // SAFETY: only the isolated child calls this, before COM or any windows.
    unsafe {
        SetLastError(ERROR_SUCCESS);
        let station = CreateWindowStationW(PCWSTR::null(), 0, GENERIC_ALL.0, None).unwrap();
        assert_eq!(GetLastError(), ERROR_SUCCESS);
        SetProcessWindowStation(station).unwrap();
        let desktop = CreateDesktopW(
            w!("Drift"),
            PCWSTR::null(),
            None,
            Default::default(),
            GENERIC_ALL.0,
            None,
        )
        .unwrap();
        SetThreadDesktop(desktop).unwrap();
        assert_eq!(GetProcessWindowStation().unwrap(), station);
        assert_eq!(GetThreadDesktop(GetCurrentThreadId()).unwrap(), desktop);
        let mut flags = USEROBJECTFLAGS::default();
        GetUserObjectInformationW(
            HANDLE(station.0),
            UOI_FLAGS,
            Some((&raw mut flags).cast()),
            size_of_val(&flags) as u32,
            None,
        )
        .unwrap();
        assert_eq!(flags.dwFlags & WSF_VISIBLE as u32, 0);
        SetLastError(ERROR_SUCCESS);
        assert_eq!(raw::count_formats(), Some(0));
        assert!(raw::get_owner().is_none());
        CreateWindowExW(
            Default::default(),
            w!("STATIC"),
            w!("Drift"),
            Default::default(),
            0,
            0,
            0,
            0,
            Some(HWND_MESSAGE),
            None,
            None,
            None,
        )
        .unwrap()
    }
}

#[test]
#[ignore = "requires a separate, empty noninteractive window station"]
fn native_file_clipboard() {
    const CHILD: &str = "DRIFT_CLIPBOARD_TEST_CHILD";
    if std::env::var_os(CHILD).is_none() {
        let status = std::process::Command::new(std::env::current_exe().unwrap())
            .args([
                "native_file_clipboard",
                "--ignored",
                "--nocapture",
                "--test-threads=1",
            ])
            .env(CHILD, "1")
            .status()
            .unwrap();
        assert!(status.success());
        return;
    }

    let owner = isolated_owner();
    let _sta = sta::Apartment::new().unwrap();
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("첫 파일.txt");
    let folder = dir.path().join("하위 폴더");
    let other = folder.join("첫 파일.txt");
    std::fs::create_dir(&folder).unwrap();
    std::fs::write(&file, []).unwrap();
    std::fs::write(&other, []).unwrap();
    let preferred = raw::register_format(PREFERRED).unwrap().get();
    for paths in [
        vec![&file],
        vec![&folder],
        vec![&file, &folder],
        vec![&file, &other],
    ] {
        for operation in [Operation::Copy, Operation::Cut] {
            let request = ItemCommand {
                operation: operation.into(),
                items: paths.iter().map(|p| item_target(p, p.is_dir())).collect(),
            };
            let data = FileDrop::prepare(&request).unwrap();
            let before = raw::seq_num();
            let written = data.publish(owner, before, || false).unwrap();
            let after = raw::seq_num().unwrap();
            assert_eq!(written.result, Some(ActionResult::completed()));
            assert_eq!(written.revision, Some(u64::from(after.get())));
            let moving = operation == Operation::Cut;
            assert_eq!(
                read_cut_items(preferred).keys.len(),
                if moving { paths.len() } else { 0 }
            );
            let (files, cut) = read_files(after).unwrap();
            assert_eq!(files.iter().collect::<Vec<_>>(), paths);
            assert_eq!(cut.is_some(), moving);
            let stale = data.publish(owner, before, || false).unwrap();
            assert_eq!(stale.result, Some(ActionResult::cancelled()));
            assert_eq!(raw::seq_num(), Some(after));
            if let Some(cut) = cut {
                cut.complete();
                assert!(!can_paste());
            }
        }
    }
    // SAFETY: this thread created the message-only control above.
    unsafe { DestroyWindow(owner).unwrap() };
}
