//! One ephemeral pipe per operation. No window, peer or result is pinned across calls.
use crate::{ACTIVATED, CATALOG, Endpoint, MAX_REPLY, MAX_REQUEST, mcp_message, peer::Peer};
use drift_context::v1::{
    ContextError, McpReply, McpRequest, mcp_reply::Outcome, mcp_request::Operation,
};
use prost::Message;
use std::{os::windows::io::AsRawHandle, process, time::Duration};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::windows::named_pipe::{NamedPipeServer, ServerOptions},
    time::timeout,
};
use windows::{
    Win32::{
        Foundation::{ERROR_SUCCESS, HANDLE, HWND, LPARAM, SetLastError, WPARAM},
        System::Pipes::GetNamedPipeClientProcessId,
        UI::WindowsAndMessaging::*,
    },
    core::{BOOL, GUID},
};

/// An untrusted hint for list invalidation. Never use it to authorize a request.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Catalog {
    hwnd: usize,
    pid: u32,
    generation: usize,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct ActiveWindow {
    catalog: Catalog,
    activated: usize,
}

unsafe extern "system" fn visit(hwnd: HWND, data: LPARAM) -> BOOL {
    // SAFETY: EnumWindows borrows the slot synchronously. Window properties
    // are integers, never dereferenced as pointers.
    unsafe {
        let latest = &mut *(data.0 as *mut Option<ActiveWindow>);
        let activated = GetPropW(hwnd, ACTIVATED).0 as usize;
        if activated != 0
            && latest.is_none_or(|w| w.activated < activated)
            && IsWindowVisible(hwnd).as_bool()
        {
            let mut pid = 0;
            GetWindowThreadProcessId(hwnd, Some(&mut pid));
            *latest = Some(ActiveWindow {
                catalog: Catalog {
                    hwnd: hwnd.0 as usize,
                    pid,
                    generation: GetPropW(hwnd, CATALOG).0 as usize,
                },
                activated,
            });
        }
    }
    true.into()
}

fn current_window() -> Result<Option<ActiveWindow>, ContextError> {
    let mut latest = None;
    // SAFETY: visit only borrows latest for this synchronous call.
    unsafe {
        SetLastError(ERROR_SUCCESS);
        if let Err(error) = EnumWindows(Some(visit), LPARAM((&raw mut latest) as isize))
            && error.code().is_err()
        {
            return Err(ContextError::Unavailable);
        }
    }
    Ok(latest)
}

pub fn catalog() -> Option<Catalog> {
    // Select the newest window *before* checking discovery support.
    current_window()
        .ok()
        .flatten()
        .map(|w| w.catalog)
        .filter(|c| c.generation != 0)
}

impl Endpoint {
    fn new(hwnd: usize) -> Result<Self, ContextError> {
        let nonce = GUID::new()
            .map_err(|_| ContextError::Unavailable)?
            .to_u128() as usize;
        if nonce == 0 {
            return Err(ContextError::Unavailable);
        }
        Ok(Self {
            hwnd,
            pid: process::id(),
            nonce,
        })
    }

    fn create_pipe(&self) -> Result<NamedPipeServer, ContextError> {
        ServerOptions::new()
            .first_pipe_instance(true)
            .reject_remote_clients(true)
            .access_outbound(true)
            .max_instances(1)
            .create(self.pipe_name())
            .map_err(|_| ContextError::Unavailable)
    }

    fn post(&self) -> Result<(), ContextError> {
        let msg = mcp_message().ok_or(ContextError::Unavailable)?;
        // SAFETY: no pointer is shared. A destroyed window fails the request.
        unsafe {
            PostMessageW(
                Some(HWND(self.hwnd as _)),
                msg,
                WPARAM(self.pid as usize),
                LPARAM(self.nonce as isize),
            )
        }
        .map_err(|error| {
            if error.code() == windows::Win32::Foundation::E_ACCESSDENIED {
                ContextError::AccessDenied
            } else {
                ContextError::WindowNotFound
            }
        })
    }

    async fn receive(
        &self,
        mut pipe: NamedPipeServer,
        pid: u32,
        request: &McpRequest,
        check: impl Fn() -> Result<(), ContextError>,
    ) -> Result<Outcome, ContextError> {
        let invalid = ContextError::Unavailable;
        pipe.connect().await.map_err(|_| invalid)?;
        let mut owner = 0;
        // SAFETY: the connected pipe is borrowed until the read completes.
        unsafe { GetNamedPipeClientProcessId(HANDLE(pipe.as_raw_handle()), &mut owner) }
            .map_err(|_| ContextError::AccessDenied)?;
        if owner != pid {
            return Err(ContextError::AccessDenied);
        }
        // Verification and pipe setup can take time. Do not dispatch a call
        // after losing the target, and never retry it against another window.
        check()?;
        let bytes = request.encode_to_vec();
        pipe.write_u32_le(bytes.len() as u32)
            .await
            .map_err(|_| invalid)?;
        pipe.write_all(&bytes).await.map_err(|_| invalid)?;
        let size = pipe.read_u32_le().await.map_err(|_| invalid)? as usize;
        if !(1..=MAX_REPLY).contains(&size) {
            return Err(invalid);
        }
        let mut bytes = vec![0; size];
        pipe.read_exact(&mut bytes).await.map_err(|_| invalid)?;
        let reply = McpReply::decode(bytes.as_slice()).map_err(|_| invalid)?;
        check()?;
        if reply.request_id != self.nonce as u64 {
            return Err(invalid);
        }
        reply.outcome.ok_or(invalid)
    }
}

async fn send(
    operation: Operation,
    version: &str,
) -> Result<Option<(Catalog, Outcome)>, ContextError> {
    let Some(window) = current_window()? else {
        return Ok(None);
    };
    let endpoint = Endpoint::new(window.catalog.hwnd)?;
    let request = McpRequest {
        request_id: endpoint.nonce as u64,
        activation: window.activated as u64,
        bridge_version: version.into(),
        operation: Some(operation),
    };
    if request.encoded_len() > MAX_REQUEST {
        return Err(ContextError::RequestTooLarge);
    }
    let pid = window.catalog.pid;
    let peer = tokio::task::spawn_blocking(move || Peer::explorer(pid))
        .await
        .map_err(|_| ContextError::Unavailable)?
        .ok_or(ContextError::AccessDenied)?;
    let check = || {
        if !peer.alive() || current_window()? != Some(window) {
            return Err(ContextError::WindowNotFound);
        }
        Ok(())
    };
    check()?;
    if window.catalog.generation == 0 {
        return Err(ContextError::UpgradeRequired);
    }
    let pipe = endpoint.create_pipe()?;
    endpoint.post()?;
    let outcome = endpoint.receive(pipe, pid, &request, check).await?;
    Ok(Some((window.catalog, outcome)))
}

/// None means there is no visible Drift window, including tray-only mode.
pub async fn exchange(
    operation: Operation,
    version: &str,
) -> Result<Option<(Catalog, Outcome)>, ContextError> {
    timeout(Duration::from_secs(2), send(operation, version))
        .await
        .unwrap_or(Err(ContextError::TimedOut))
}

#[cfg(all(test, feature = "host"))]
mod tests;
