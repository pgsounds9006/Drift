//! Enumerate disk shares on a directory worker. Path semantics live in paths.rs.
use async_channel::Sender;
use drift_core::v1::{DirectoryBatch, DirectoryEntry, DirectoryError};
use std::{
    ffi::{OsStr, OsString},
    os::windows::ffi::OsStringExt,
    path::Path,
};
use windows::core::PCWSTR;
use windows_sys::Win32::{
    NetworkManagement::NetManagement::NetApiBufferFree,
    Storage::FileSystem::{NetShareEnum, SHARE_INFO_1, STYPE_DISKTREE, STYPE_MASK, STYPE_SPECIAL},
};

use crate::filesystem::Batch;

struct ShareBuffer(*mut u8);
impl Drop for ShareBuffer {
    fn drop(&mut self) {
        if !self.0.is_null() {
            // SAFETY: NetShareEnum transfers ownership even on partial success.
            unsafe {
                NetApiBufferFree(self.0.cast());
            }
        }
    }
}

fn visible_disk(kind: u32, name: &OsStr) -> bool {
    kind & (STYPE_MASK | STYPE_SPECIAL) == STYPE_DISKTREE
        && !name.as_encoded_bytes().ends_with(b"$")
        && Path::new(name).file_name() == Some(name)
}

pub fn shares(name: &str, request_id: u64, tx: &Sender<Batch>) -> Result<(), DirectoryError> {
    enumerate_shares(name, || tx.is_closed(), Some((request_id, tx))).map(|_| ())
}

pub fn has_shares(name: &str, cancelled: impl Fn() -> bool) -> Result<bool, DirectoryError> {
    enumerate_shares(name, cancelled, None)
}

fn enumerate_shares(
    name: &str,
    cancelled: impl Fn() -> bool,
    listing: Option<(u64, &Sender<Batch>)>,
) -> Result<bool, DirectoryError> {
    let host: Vec<_> = name.encode_utf16().chain([0]).collect();
    let mut resume = 0;
    let mut ordinal = 0;
    while !cancelled() {
        let mut page = ShareBuffer(std::ptr::null_mut());
        let (mut read, mut total) = (0, 0);
        let previous = resume;
        // SAFETY: the terminated server name and all output arguments live
        // until return. Level 1 yields read SHARE_INFO_1 records.
        let code = unsafe {
            NetShareEnum(
                host.as_ptr(),
                1,
                &mut page.0,
                64 * 1024,
                &mut read,
                &mut total,
                &mut resume,
            )
        };
        let complete = match code {
            0 => true,
            234 if read > 0 && resume != previous => false,
            5 | 86 | 1326 => return Err(DirectoryError::AccessDenied),
            _ => return Err(super::native_error(code as i32).unwrap_or(DirectoryError::Io)),
        };
        if read > 0 && page.0.is_null() {
            return Err(DirectoryError::Io);
        }
        let mut entries = Vec::new();
        for i in 0..read as usize {
            // SAFETY: both the record and the terminated name are borrowed
            // only while the returned API buffer is owned by this iteration.
            let record = unsafe { &*page.0.cast::<SHARE_INFO_1>().add(i) };
            if record.shi1_netname.is_null() {
                continue;
            }
            let ptr = PCWSTR(record.shi1_netname);
            let name = OsString::from_wide(unsafe { ptr.as_wide() });
            if !visible_disk(record.shi1_type, &name) {
                continue;
            }
            if listing.is_none() {
                return Ok(true);
            }
            entries.push(DirectoryEntry {
                ordinal,
                name: Some(super::encode(&name)),
                directory: true,
                ..Default::default()
            });
            ordinal += 1;
        }
        drop(page);
        if let Some((request_id, tx)) = listing
            && (complete || !entries.is_empty())
            && tx
                .send_blocking(Ok(DirectoryBatch {
                    request_id,
                    entries,
                    complete,
                }))
                .is_err()
        {
            break;
        }
        if complete {
            break;
        }
    }
    Ok(ordinal != 0)
}

pub fn named_server(path: &std::path::Path) -> Option<&str> {
    let name = super::server(path)?.trim_start_matches('\\');
    name.parse::<std::net::IpAddr>().is_err().then_some(name)
}

pub fn server_addresses(host: String) -> drift_core::v1::ServerAddresses {
    use std::net::ToSocketAddrs;
    let mut ips: Vec<_> = (host.as_str(), 0)
        .to_socket_addrs()
        .into_iter()
        .flatten()
        .map(|s| s.ip())
        .collect();
    ips.sort_unstable();
    ips.dedup();
    drift_core::v1::ServerAddresses {
        host,
        addresses: ips.into_iter().map(|ip| ip.to_string()).collect(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn only_ordinary_visible_disk_shares_are_listed() {
        assert!(!visible_disk(STYPE_SPECIAL, OsStr::new("system")));
        assert!(!visible_disk(0, OsStr::new("hidden$")));
        assert!(!visible_disk(3, OsStr::new("IPC")));
        assert!(visible_disk(0, OsStr::new("공유 자료")));
    }

    #[test]
    fn only_named_server_roots_need_address_hints() {
        use std::path::Path;
        assert_eq!(named_server(Path::new(r"\\localhost\")), Some("localhost"));
        for path in [r"\\127.0.0.1\", r"\\localhost\share", r"C:\localhost"] {
            assert_eq!(named_server(Path::new(path)), None);
        }
        let ips = server_addresses("localhost".into()).addresses;
        assert!(!ips.is_empty());
        assert!(
            ips.iter()
                .all(|ip| ip.parse::<std::net::IpAddr>().unwrap().is_loopback())
        );
    }
}
