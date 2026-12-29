//! Drive visibility is a shell presentation policy. Never apply it to path
//! resolution, explicit navigation or filesystem access.
mod collection;
pub(crate) use collection::IndexDrive;

use std::path::{Component, Path, PathBuf, Prefix};

use super::registry_watch::RegistryWatch;
use async_channel::Sender;
use windows_registry::{CURRENT_USER, Key, LOCAL_MACHINE};

use smol::lock::Semaphore;
use windows::Win32::{
    Foundation::{HWND, LPARAM, LRESULT, WPARAM},
    Storage::FileSystem::{GetDiskFreeSpaceExW, GetDriveTypeW, GetVolumeInformationW},
    UI::{
        Shell::{
            DefSubclassProc, REST_NODRIVES, RemoveWindowSubclass, SHRestricted, SetWindowSubclass,
        },
        WindowsAndMessaging::{
            DBT_DEVICEARRIVAL, DBT_DEVICEREMOVECOMPLETE, WM_DEVICECHANGE, WM_NCDESTROY,
            WM_SETTINGCHANGE,
        },
    },
};
use windows::core::PCWSTR;

use windows_sys::Win32::System::{
    Diagnostics::Debug::{GetThreadErrorMode, SEM_FAILCRITICALERRORS, SetThreadErrorMode},
    WindowsProgramming::{
        DRIVE_CDROM, DRIVE_FIXED, DRIVE_NO_ROOT_DIR, DRIVE_RAMDISK, DRIVE_REMOTE, DRIVE_REMOVABLE,
    },
};

use crate::{
    localization::text,
    places::{DriveInfo, DriveSpace, Drives},
};

const POLICIES: &str = r"Software\Microsoft\Windows\CurrentVersion\Policies";
const EXPLORER: &str = r"Software\Microsoft\Windows\CurrentVersion\Policies\Explorer";

pub(super) fn local(path: &Path) -> bool {
    path.is_absolute() && letter(path).is_some_and(fixed)
}

pub(super) fn index_kind(
    path: &Path,
) -> Result<drift_core::v1::index_root_result::root::Kind, drift_core::v1::DirectoryError> {
    use drift_core::v1::{DirectoryError::UnsupportedLocation, index_root_result::root::Kind};
    if !path.is_absolute() {
        return Err(UnsupportedLocation);
    }
    if let Some(Component::Prefix(prefix)) = path.components().next()
        && let Prefix::UNC(_, share) | Prefix::VerbatimUNC(_, share) = prefix.kind()
    {
        return (!share.is_empty())
            .then_some(Kind::Network)
            .ok_or(UnsupportedLocation);
    }
    let drive = letter(path).ok_or(UnsupportedLocation)?;
    let root = [drive as u16, b':' as u16, b'\\' as u16, 0];
    // SAFETY: root is a live, NUL-terminated drive path.
    match unsafe { GetDriveTypeW(PCWSTR(root.as_ptr())) } {
        DRIVE_FIXED => Ok(Kind::Fixed),
        DRIVE_REMOVABLE => Ok(Kind::Removable),
        DRIVE_REMOTE => Ok(Kind::Network),
        DRIVE_NO_ROOT_DIR => Err(drift_core::v1::DirectoryError::Disconnected),
        _ => Err(UnsupportedLocation),
    }
}

fn fixed(drive: u8) -> bool {
    let root = [drive as u16, b':' as u16, b'\\' as u16, 0];
    // SAFETY: the root stays terminated and live for the duration of this call.
    unsafe { GetDriveTypeW(PCWSTR(root.as_ptr())) == DRIVE_FIXED }
}

// Read both policy scopes without relying on the shell's process cache. A
// machine policy, including an explicit zero, takes priority over the user.
fn hidden_drives() -> u32 {
    policy_mask([LOCAL_MACHINE, CURRENT_USER], EXPLORER)
}

fn policy_mask(hives: [&Key; 2], path: &str) -> u32 {
    for hive in hives {
        match hive.open(path).and_then(|key| key.get_u32("NoDrives")) {
            Ok(mask) => return mask,
            Err(error)
                if error.code()
                    == windows::Win32::Foundation::ERROR_FILE_NOT_FOUND.to_hresult() =>
            {
                continue;
            }
            // SAFETY: fixed policy identifier, no pointer arguments.
            Err(_) => return unsafe { SHRestricted(REST_NODRIVES) },
        }
    }
    0
}

fn policy_keys() -> Vec<(Key, bool)> {
    [LOCAL_MACHINE, CURRENT_USER]
        .into_iter()
        .filter_map(|root| {
            root.open(EXPLORER)
                .map(|key| (key, false))
                .or_else(|_| root.open(POLICIES).map(|key| (key, true)))
                .or_else(|_| {
                    root.open(r"Software\Microsoft\Windows\CurrentVersion")
                        .map(|key| (key, true))
                })
                .ok()
        })
        .collect()
}

struct DriveWatch {
    send: Sender<()>,
    _policy: Option<RegistryWatch>,
}

// A drive can be a disconnected mapping even before its type is known.
// Isolate each letter without querying the volume. UNC servers and shares
// share a bounded pool, including verbatim paths and bare server names.
pub(super) fn letter(path: &Path) -> Option<u8> {
    if let Some(Component::Prefix(prefix)) = path.components().next()
        && let Prefix::Disk(letter) | Prefix::VerbatimDisk(letter) = prefix.kind()
        && letter.is_ascii_alphabetic()
    {
        Some(letter.to_ascii_uppercase())
    } else {
        None
    }
}

fn drive_index(letter: Option<u8>) -> usize {
    letter.map_or(26, |letter| (letter - b'A') as usize)
}

pub(crate) fn directory_slots(path: &Path) -> &'static Semaphore {
    const LIMIT: usize = crate::filesystem::DIRECTORY_LIMIT;
    static DRIVES: [Semaphore; 27] = [const { Semaphore::new(LIMIT) }; 27];
    &DRIVES[drive_index(letter(path))]
}

// Classifying a mapped drive can itself block. Never probe from the UI or
// occupy the fixed-drive analysis slot while the type is still unknown.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) struct AnalysisDrive(Option<u8>);

pub(crate) struct AnalysisLimits {
    pub slot: Semaphore,
    pub readers: usize,
}

impl AnalysisDrive {
    pub(crate) fn of(path: Option<&Path>) -> Self {
        Self(path.and_then(letter))
    }

    pub(crate) fn slot(self) -> &'static Semaphore {
        static DRIVES: [Semaphore; 27] = [const { Semaphore::new(1) }; 27];
        &DRIVES[drive_index(self.0)]
    }

    // Worker only. The same classification controls admission and fan-out.
    pub(crate) fn limits(self) -> &'static AnalysisLimits {
        static FIXED: AnalysisLimits = AnalysisLimits {
            slot: Semaphore::new(1),
            readers: 6,
        };
        static OTHER: AnalysisLimits = AnalysisLimits {
            slot: Semaphore::new(1),
            readers: 2,
        };
        if self.0.is_some_and(fixed) {
            &FIXED
        } else {
            &OTHER
        }
    }
}

// Called only on a dedicated worker. Empty readers must not open a Windows
// "insert disk" dialog, and a disconnected mapping may block for a long time.
pub(crate) fn drive_info(letter: u8) -> DriveInfo {
    let root = [letter as u16, b':' as u16, b'\\' as u16, 0];
    let root = PCWSTR(root.as_ptr());
    let mut label = [0_u16; 261];
    let (mut total, mut free) = (0, 0);
    // SAFETY: the error mode is local to this short-lived thread. The root is
    // NUL-terminated and each output buffer lives through the synchronous call.
    unsafe {
        SetThreadErrorMode(
            GetThreadErrorMode() | SEM_FAILCRITICALERRORS,
            std::ptr::null_mut(),
        );
        let kind = match GetDriveTypeW(root) {
            DRIVE_FIXED | DRIVE_RAMDISK => text::DRIVE_LOCAL,
            DRIVE_REMOVABLE => text::DRIVE_REMOVABLE,
            DRIVE_REMOTE => text::DRIVE_NETWORK,
            DRIVE_CDROM => text::DRIVE_OPTICAL,
            _ => text::DRIVE_GENERIC,
        };
        let label = GetVolumeInformationW(root, Some(&mut label), None, None, None, None)
            .ok()
            .map(|_| {
                let end = label.iter().position(|&c| c == 0).unwrap_or(label.len());
                String::from_utf16_lossy(&label[..end])
            })
            .filter(|name| !name.trim().is_empty());

        // Use the same caller's quota for both numbers.
        let readable = GetDiskFreeSpaceExW(root, Some(&mut free), Some(&mut total), None).is_ok();
        let space = (readable && total > 0 && free <= total).then(|| DriveSpace {
            used: total - free,
            total,
        });
        DriveInfo { label, kind, space }
    }
}

pub(crate) fn drives() -> Drives {
    // SAFETY: these return A..Z bit masks without opening individual volumes.
    let assigned = unsafe { windows_sys::Win32::Storage::FileSystem::GetLogicalDrives() };
    let hidden = hidden_drives();
    drive_list(assigned, hidden)
}

fn drive_list(assigned: u32, hidden: u32) -> Drives {
    let mut drives = Drives::default();
    for (index, letter) in ('A'..='Z').enumerate() {
        let bit = 1 << index;
        if hidden & bit != 0 {
            // A saved shortcut or provider must not put a hidden root back.
            for path in [format!(r"{letter}:\"), format!(r"\\?\{letter}:\")] {
                drives.reserved.push(super::path_key(path.as_ref()));
            }
        } else if assigned & bit != 0 {
            drives.visible.push(PathBuf::from(format!(r"{letter}:\")));
        }
    }
    drives
}

pub(crate) fn watch_drives(window: &gpui_kit::Window, send: Sender<()>) {
    let Some(hwnd) = super::presentation::handle(window) else {
        return;
    };
    let wake = send.clone();
    let mut previous = hidden_drives();
    let policy = RegistryWatch::start("drift-drive-policy", policy_keys, move || {
        let current = hidden_drives();
        if current != previous {
            previous = current;
            let _ = wake.try_send(());
        }
        !wake.is_closed()
    });
    let data = Box::into_raw(Box::new(DriveWatch {
        send,
        _policy: policy,
    }));
    // SAFETY: installed on the owning thread. The subclass owns the sender
    // until WM_NCDESTROY, unless installation itself fails.
    unsafe {
        if !SetWindowSubclass(hwnd, Some(changed), 0, data as usize).as_bool() {
            drop(Box::from_raw(data));
        }
    }
}

unsafe extern "system" fn changed(
    hwnd: HWND,
    msg: u32,
    wp: WPARAM,
    lp: LPARAM,
    id: usize,
    data: usize,
) -> LRESULT {
    // SAFETY: only the window thread accesses this sender. Defer the policy
    // read until after the broadcast and coalesce bursts of notifications.
    unsafe {
        let sender = data as *mut DriveWatch;
        match msg {
            WM_SETTINGCHANGE => {
                let _ = (*sender).send.try_send(());
            }
            WM_DEVICECHANGE
                if matches!(wp.0 as u32, DBT_DEVICEARRIVAL | DBT_DEVICEREMOVECOMPLETE) =>
            {
                let _ = (*sender).send.try_send(());
            }
            WM_NCDESTROY => {
                let _ = RemoveWindowSubclass(hwnd, Some(changed), id);
                drop(Box::from_raw(sender));
            }
            _ => {}
        }
        DefSubclassProc(hwnd, msg, wp, lp)
    }
}

#[test]
#[ignore = "reads the system volume on this Windows installation"]
fn native_system_drive_capacity() {
    let letter = std::env::var("SystemDrive").unwrap().as_bytes()[0];
    let info = std::thread::spawn(move || drive_info(letter))
        .join()
        .unwrap();
    let space = info.space.expect("system drive should report its capacity");
    assert!(space.used <= space.total && space.total > 0);
}

#[test]
#[ignore = "uses an isolated temporary HKCU key"]
fn drive_policy_changes_without_device_or_settings_broadcast() {
    use std::{sync::mpsc, time::Duration};
    let path = format!(r"Software\DriftDriveTest-{}", std::process::id());
    assert!(CURRENT_USER.open(&path).is_err());
    let key = CURRENT_USER.create(&path).unwrap();
    let (tx, rx) = mpsc::channel();
    let watched = path.clone();
    let read = path.clone();
    let watch = RegistryWatch::start(
        "drive-policy-test",
        move || vec![(CURRENT_USER.open(&watched).unwrap(), false)],
        move || {
            tx.send(policy_mask([CURRENT_USER, LOCAL_MACHINE], &read))
                .is_ok()
        },
    )
    .unwrap();
    let assigned = (1 << 17) | (1 << 23);
    let next = || drive_list(assigned, rx.recv_timeout(Duration::from_secs(5)).unwrap()).visible;
    assert_eq!(next().len(), 2);
    key.set_u32("NoDrives", 1 << 17).unwrap();
    assert_eq!(next(), [PathBuf::from(r"X:\")]);
    key.set_u32("NoDrives", 1 << 23).unwrap();
    assert_eq!(next(), [PathBuf::from(r"R:\")]);
    key.remove_value("NoDrives").unwrap();
    assert_eq!(next().len(), 2);
    drop(watch);
    drop(key);
    CURRENT_USER.remove_tree(path).unwrap();
}

#[test]
fn policy_filters_only_the_requested_letters_including_the_endpoints() {
    let drives = drive_list(0x03ff_ffff, 1 | (1 << 17) | (1 << 25));
    assert_eq!(drives.visible.len(), 23);
    assert_eq!(drives.visible[0], std::path::Path::new(r"B:\"));
    assert_eq!(drives.visible[22], std::path::Path::new(r"Y:\"));
    assert!(!drives.visible.contains(&PathBuf::from(r"R:\")));
    assert!(drives.reserved.contains(&super::path_key(r"r:\".as_ref())));
    assert!(
        drives
            .reserved
            .contains(&super::path_key(r"\\?\R:\".as_ref()))
    );
    assert_eq!(drive_list(1 << 17, 0).visible, [PathBuf::from(r"R:\")]);
    assert!(drive_list(1 << 17, u32::MAX).visible.is_empty());
}
