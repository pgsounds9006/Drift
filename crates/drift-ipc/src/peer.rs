//! Pin the live process before checking its role. A window property or
//! message PID is never sufficient to authorize a peer.
use sha2::{Digest, Sha256};
use std::{
    ffi::OsString,
    fs::File,
    io::Read,
    os::windows::{
        ffi::OsStringExt,
        io::{AsRawHandle, FromRawHandle, OwnedHandle},
    },
    path::PathBuf,
};
#[cfg(feature = "client")]
use std::{path::Path, sync::Mutex};
use windows::{
    Win32::{
        Foundation::{HANDLE, LUID, WAIT_TIMEOUT},
        Security::{GetTokenInformation, TOKEN_QUERY, TOKEN_STATISTICS, TokenStatistics},
        System::{RemoteDesktop::ProcessIdToSessionId, Threading::*},
    },
    core::PWSTR,
};
#[cfg(feature = "client")]
use windows_registry::CURRENT_USER;

fn open(pid: u32, access: PROCESS_ACCESS_RIGHTS) -> Option<OwnedHandle> {
    // SAFETY: OpenProcess transfers one non-inherited handle on success.
    unsafe {
        Some(OwnedHandle::from_raw_handle(
            OpenProcess(access, false, pid).ok()?.0,
        ))
    }
}

pub fn process_image(pid: u32) -> Option<PathBuf> {
    let process = open(pid, PROCESS_QUERY_LIMITED_INFORMATION)?;
    image(HANDLE(process.as_raw_handle()))
}

fn image(process: HANDLE) -> Option<PathBuf> {
    let mut buf = vec![0; 32768];
    let mut len = buf.len() as u32;
    // SAFETY: live process handle and writable buffer sized in UTF-16 units.
    unsafe {
        QueryFullProcessImageNameW(
            process,
            PROCESS_NAME_WIN32,
            PWSTR(buf.as_mut_ptr()),
            &mut len,
        )
        .ok()?;
    }
    Some(OsString::from_wide(&buf[..len as usize]).into())
}

fn session(pid: u32) -> Option<u32> {
    let mut id = 0;
    // SAFETY: the output is a single session ID.
    unsafe { ProcessIdToSessionId(pid, &mut id) }.ok()?;
    Some(id)
}

fn logon(process: HANDLE) -> Option<LUID> {
    let mut token = HANDLE::default();
    let mut stats = TOKEN_STATISTICS::default();
    // SAFETY: the owned query token lives throughout the fixed-size read.
    unsafe {
        OpenProcessToken(process, TOKEN_QUERY, &mut token).ok()?;
        let _token = OwnedHandle::from_raw_handle(token.0);
        GetTokenInformation(
            token,
            TokenStatistics,
            Some((&raw mut stats).cast()),
            size_of::<TOKEN_STATISTICS>() as u32,
            &mut 0,
        )
        .ok()?;
    }
    Some(stats.AuthenticationId)
}

#[cfg(feature = "client")]
fn store_explorer(process: HANDLE) -> bool {
    use windows::Win32::{
        Foundation::ERROR_SUCCESS, Storage::Packaging::Appx::GetPackageFamilyName,
    };
    // Only a release built for a known Partner Center identity accepts a package.
    let Some(family) = option_env!("DRIFT_STORE_PACKAGE_FAMILY").filter(|s| !s.is_empty()) else {
        return false;
    };
    let expected: Vec<_> = family.encode_utf16().chain([0]).collect();
    let mut actual = vec![0; expected.len()];
    let mut length = actual.len() as u32;
    // SAFETY: process is live and length includes space for the terminator.
    let status =
        unsafe { GetPackageFamilyName(process, &mut length, Some(PWSTR(actual.as_mut_ptr()))) };
    status == ERROR_SUCCESS && actual == expected
}

pub(super) fn digest(mut file: &File) -> Option<[u8; 32]> {
    let mut hash = Sha256::new();
    let mut buffer = [0; 64 * 1024];
    loop {
        let n = file.read(&mut buffer).ok()?;
        if n == 0 {
            return Some(hash.finalize().into());
        }
        hash.update(&buffer[..n]);
    }
}

pub struct Peer {
    #[cfg(feature = "client")]
    pid: u32,
    process: OwnedHandle,
}

impl Peer {
    pub fn alive(&self) -> bool {
        // SAFETY: zero-time poll on a borrowed SYNCHRONIZE handle.
        unsafe { WaitForSingleObject(HANDLE(self.process.as_raw_handle()), 0) == WAIT_TIMEOUT }
    }

    fn same_logon(pid: u32) -> Option<Self> {
        let process = open(pid, PROCESS_QUERY_LIMITED_INFORMATION | PROCESS_SYNCHRONIZE)?;
        let handle = HANDLE(process.as_raw_handle());
        // SAFETY: GetCurrentProcess returns a borrowed pseudo-handle.
        if session(pid)? != session(std::process::id())?
            || logon(handle)? != logon(unsafe { GetCurrentProcess() })?
        {
            return None;
        }
        Some(Self {
            #[cfg(feature = "client")]
            pid,
            process,
        })
    }

    #[cfg(feature = "host")]
    pub fn plugin(pid: u32) -> Option<Self> {
        let peer = Self::same_logon(pid)?;
        let handle = HANDLE(peer.process.as_raw_handle());
        let path = image(handle)?;
        let _verified = crate::plugin::verify(&path)?;
        (image(handle)? == path && peer.alive()).then_some(peer)
    }
}

#[cfg(feature = "client")]
impl Peer {
    pub fn explorer(pid: u32) -> Option<Self> {
        let peer = Self::same_logon(pid)?;
        let handle = HANDLE(peer.process.as_raw_handle());
        let actual = image(handle)?;
        if actual.file_name()? != "DriftExplorer.exe" {
            return None;
        }
        if store_explorer(handle) {
            return Some(peer);
        }
        let expected = dirs::data_local_dir()?.join(r"Programs\Drift\DriftExplorer.exe");
        if actual != expected {
            return None;
        }
        let pin = CURRENT_USER
            .open(r"Software\Drift\Installation")
            .ok()?
            .get_string("ImageSHA256")
            .ok()?;
        peer.matches_pin(&actual, &pin).then_some(peer)
    }

    fn matches_pin(&self, path: &Path, pin: &str) -> bool {
        // Alternating between two processes must not rehash the entire image
        // on every focus change. Keep only live process handles and digests,
        // never image files. The caller checks path, logon and pin every time.
        const MAX_PROCESSES: usize = 8;
        static VERIFIED: Mutex<Vec<(Peer, String)>> = Mutex::new(Vec::new());
        let Ok(mut cache) = VERIFIED.lock() else {
            return false;
        };
        cache.retain(|(peer, _)| peer.alive());
        if let Some((_, hash)) = cache.iter().find(|(peer, _)| peer.pid == self.pid) {
            return hash.eq_ignore_ascii_case(pin);
        }
        if pin.len() != 64
            || !File::open(path)
                .ok()
                .and_then(|file| digest(&file))
                .is_some_and(|hash| hex::encode(hash).eq_ignore_ascii_case(pin))
            || !self.alive()
        {
            return false;
        }
        if let Ok(process) = self.process.try_clone() {
            if cache.len() == MAX_PROCESSES {
                cache.remove(0);
            }
            cache.push((
                Peer {
                    pid: self.pid,
                    process,
                },
                pin.to_owned(),
            ));
        }
        true
    }
}

#[cfg(all(test, feature = "client"))]
mod tests {
    use super::*;

    #[test]
    fn a_live_process_must_still_match_the_current_installation_pin() {
        let pid = std::process::id();
        let peer = Peer::same_logon(pid).unwrap();
        let path = process_image(pid).unwrap();
        let hash = hex::encode(digest(&File::open(&path).unwrap()).unwrap());
        let wrong = "00".repeat(32);
        assert!(!peer.matches_pin(&path, &wrong));
        assert!(peer.matches_pin(&path, &hash.to_uppercase()));
        assert!(!peer.matches_pin(&path, &wrong));
        assert!(!peer.matches_pin(&path, ""));
        #[cfg(feature = "host")]
        assert!(Peer::plugin(pid).is_none());
        assert!(Peer::explorer(pid).is_none());
    }
}
