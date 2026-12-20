//! Everything IPC SDK. The reply window and blocking calls belong to a lazy
//! worker, independent of the scanner and GPUI's background executor.
use std::thread;

use async_channel::Sender;
use drift_core::v1::{SearchAvailability, SearchError, SearchHit, SearchRequest, SearchResult};
use everything_ipc::{
    IpcWindow,
    wm::{EVERYTHING_IPC_GET_MINOR_VERSION, EverythingClient, IpcError, RequestFlags},
};
use windows::Win32::{
    Foundation::{LPARAM, WPARAM},
    UI::WindowsAndMessaging::{SMTO_ABORTIFHUNG, SMTO_BLOCK, SendMessageTimeoutW, WM_USER},
};
use windows_sys::Win32::Storage::FileSystem::{FILE_ATTRIBUTE_DIRECTORY, FILE_ATTRIBUTE_HIDDEN};

use crate::search::Job;

pub const ID: &str = "everything";

pub fn availability() -> SearchAvailability {
    if let Some(window) = IpcWindow::new() {
        // Same version probe as IpcWindow::is_ipc_available, with a time
        // limit so a hung process cannot block our next check.
        let mut minor = 0;
        // SAFETY: only integer parameters cross processes. Windows writes the result locally.
        let replied = unsafe {
            SendMessageTimeoutW(
                window.hwnd(),
                WM_USER,
                WPARAM(EVERYTHING_IPC_GET_MINOR_VERSION as usize),
                LPARAM(0),
                SMTO_ABORTIFHUNG | SMTO_BLOCK,
                120,
                Some(&mut minor),
            )
        };
        return if replied.0 != 0 && minor >= 4 {
            SearchAvailability::Ready
        } else {
            SearchAvailability::Unresponsive
        };
    }

    // Only check installer registrations. Portable copies need no registration
    // and are discovered through their running IPC window above.
    let installed = [
        windows_registry::CURRENT_USER,
        windows_registry::LOCAL_MACHINE,
    ]
    .iter()
    .any(|root| {
        [
            r"Software\Microsoft\Windows\CurrentVersion\Uninstall\Everything",
            r"Software\WOW6432Node\Microsoft\Windows\CurrentVersion\Uninstall\Everything",
        ]
        .iter()
        .any(|key| root.open(key).is_ok())
    });
    if installed {
        SearchAvailability::Stopped
    } else {
        SearchAvailability::NotDetected
    }
}

pub fn start() -> Option<Sender<Job>> {
    let (jobs, queue) = async_channel::bounded::<Job>(1);
    thread::Builder::new()
        .name("everything".into())
        .spawn(move || {
            let mut client = None;
            while let Ok((request, reply)) = queue.recv_blocking() {
                if reply.is_closed() {
                    continue;
                }
                let mut result = SearchResult {
                    query_id: request.query_id,
                    offset: request.offset,
                    ..Default::default()
                };
                if let Err(error) = query(&mut client, &request, &mut result) {
                    client = None; // Rediscover the IPC window after an engine restart.
                    result.error = Some(error.into());
                }
                let _ = reply.try_send(result);
            }
        })
        .ok()?;
    Some(jobs)
}

fn query(
    client: &mut Option<EverythingClient>,
    request: &SearchRequest,
    result: &mut SearchResult,
) -> Result<(), SearchError> {
    if client.is_none() {
        *client = Some(EverythingClient::new().map_err(|err| match err {
            IpcError::NoIpcWindow => SearchError::Unavailable,
            _ => SearchError::Disconnected,
        })?);
    }
    let list = client
        .as_ref()
        .unwrap()
        .query_wait(&request.query)
        .request_flags(RequestFlags::FullPathAndFileName | RequestFlags::Attributes)
        .offset(request.offset)
        .max_results(request.limit)
        .call()
        .map_err(|err| match err {
            IpcError::Timeout => SearchError::TimedOut,
            _ => SearchError::Disconnected,
        })?;
    if list.offset() != request.offset || list.len() > request.limit as usize {
        return Err(SearchError::InvalidResult);
    }
    result.hits = list
        .iter()
        .map(|item| {
            let path = item
                .get_str(RequestFlags::FullPathAndFileName)
                .ok_or(SearchError::InvalidResult)?
                .to_os_string();
            let attributes = item
                .get_u32(RequestFlags::Attributes)
                .ok_or(SearchError::InvalidResult)?;
            Ok(SearchHit {
                path: Some(super::encode(&path)),
                directory: attributes & FILE_ATTRIBUTE_DIRECTORY != 0,
                hidden: attributes & FILE_ATTRIBUTE_HIDDEN != 0,
                may_be_placeholder: super::cloud::needs_check(attributes),
            })
        })
        .collect::<Result<_, SearchError>>()?;
    result.total = list.total_len() as u32;
    Ok(())
}

#[test]
#[ignore = "requires Everything running and indexing the temporary directory"]
fn native_everything_pages() {
    use std::os::windows::fs::OpenOptionsExt;
    let dir = tempfile::tempdir().unwrap();
    std::fs::create_dir(dir.path().join("drift-native-검증")).unwrap();
    std::fs::OpenOptions::new()
        .create_new(true)
        .write(true)
        .attributes(FILE_ATTRIBUTE_HIDDEN)
        .open(dir.path().join("drift-native-검증.txt"))
        .unwrap();
    let text = format!(r#""{}\" drift-native-검증"#, dir.path().display());
    assert_eq!(availability(), SearchAvailability::Ready);
    let provider = crate::search::Provider::new(ID, start, None);
    let until = std::time::Instant::now() + std::time::Duration::from_secs(5);
    let mut hits = vec![];
    for offset in 0..2 {
        let request = SearchRequest {
            query_id: 1,
            query: text.clone(),
            offset,
            limit: 1,
        };
        let mut result = loop {
            let result = gpui_kit::block_on(provider.request(request.clone())).unwrap();
            assert_eq!(result.error, None);
            assert_eq!(result.query_id, request.query_id);
            assert_eq!(result.offset, offset);
            if result.total == 2 || std::time::Instant::now() >= until {
                break result;
            }
            std::thread::sleep(std::time::Duration::from_millis(100));
        };
        assert_eq!(result.total, 2);
        assert_eq!(result.hits.len(), 1);
        hits.push(result.hits.pop().unwrap());
    }
    for (name, directory, hidden) in [
        ("drift-native-검증.txt", false, true),
        ("drift-native-검증", true, false),
    ] {
        assert!(
            hits.iter().any(|hit| hit.directory == directory
                && hit.hidden == hidden
                && super::decode(hit.path.as_ref().unwrap())
                    .unwrap()
                    .eq_ignore_ascii_case(dir.path().join(name).as_os_str())),
            "{hits:?}"
        );
    }
}
