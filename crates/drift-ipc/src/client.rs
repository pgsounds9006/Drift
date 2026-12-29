//! One ephemeral pipe per operation. No window, peer or result is pinned across calls.
use crate::{ACTIVATED, CATALOG, Endpoint, MAX_REPLY, MAX_REQUEST, mcp_message, peer::Peer};
use drift_context::v1::{
    ContextError, McpProgress, McpReply, McpRequest, mcp_reply::Outcome, mcp_request::Operation,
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

const REQUEST_LIMIT: Duration = Duration::from_secs(2);
const TOOL_LIMIT: Duration = Duration::from_secs(30 * 60);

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

#[derive(Clone, Copy)]
enum Scope {
    Active,
    Origin,
}

impl ActiveWindow {
    fn visible(hwnd: HWND) -> Option<Self> {
        // SAFETY: all window properties are integers. No foreign pointers are read.
        unsafe {
            let activated = GetPropW(hwnd, ACTIVATED).0 as usize;
            if activated == 0 || !IsWindowVisible(hwnd).as_bool() {
                return None;
            }
            let mut pid = 0;
            GetWindowThreadProcessId(hwnd, Some(&mut pid));
            Some(Self {
                catalog: Catalog {
                    hwnd: hwnd.0 as usize,
                    pid,
                    generation: GetPropW(hwnd, CATALOG).0 as usize,
                },
                activated,
            })
        }
    }

    fn matches(self, scope: Scope) -> Result<bool, ContextError> {
        match scope {
            Scope::Active => Ok(current_window()? == Some(self)),
            // Once dispatched a tool only returns the result of its own work.
            // Clicking back into Drift must not cancel it. Check the original
            // window lifetime even when some other window is now active.
            Scope::Origin => Ok(Self::visible(HWND(self.catalog.hwnd as _)).is_some_and(
                |window| window.catalog == self.catalog && window.catalog.generation != 0,
            )),
        }
    }
}

unsafe extern "system" fn visit(hwnd: HWND, data: LPARAM) -> BOOL {
    // SAFETY: EnumWindows borrows the slot synchronously.
    let latest = unsafe { &mut *(data.0 as *mut Option<ActiveWindow>) };
    if let Some(window) = ActiveWindow::visible(hwnd)
        && latest.is_none_or(|w| w.activated < window.activated)
    {
        *latest = Some(window);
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

    async fn dispatch(
        &self,
        pipe: &mut NamedPipeServer,
        pid: u32,
        request: &McpRequest,
        check: &impl Fn(Scope) -> Result<(), ContextError>,
    ) -> Result<(), ContextError> {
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
        check(Scope::Active)?;
        let bytes = request.encode_to_vec();
        pipe.write_u32_le(bytes.len() as u32)
            .await
            .map_err(|_| invalid)?;
        pipe.write_all(&bytes).await.map_err(|_| invalid)
    }

    async fn read_frame(&self, pipe: &mut NamedPipeServer) -> Result<Outcome, ContextError> {
        let invalid = ContextError::Unavailable;
        let size = pipe.read_u32_le().await.map_err(|_| invalid)? as usize;
        if !(1..=MAX_REPLY).contains(&size) {
            return Err(invalid);
        }
        let mut bytes = vec![0; size];
        pipe.read_exact(&mut bytes).await.map_err(|_| invalid)?;
        let reply = McpReply::decode(bytes.as_slice()).map_err(|_| invalid)?;
        if reply.request_id != self.nonce as u64 {
            return Err(invalid);
        }
        reply.outcome.ok_or(invalid)
    }

    async fn receive<F: Future<Output = ()>>(
        &self,
        mut pipe: NamedPipeServer,
        pid: u32,
        request: &McpRequest,
        check: impl Fn(Scope) -> Result<(), ContextError>,
        mut progress: impl FnMut(McpProgress) -> F,
    ) -> Result<Outcome, ContextError> {
        timeout(
            REQUEST_LIMIT,
            self.dispatch(&mut pipe, pid, request, &check),
        )
        .await
        .map_err(|_| ContextError::TimedOut)??;
        let tool = matches!(request.operation, Some(Operation::CallTool(_)));
        let mut previous = None;
        loop {
            let outcome = self.read_frame(&mut pipe).await?;
            check(if tool { Scope::Origin } else { Scope::Active })?;
            let Outcome::Progress(update) = outcome else {
                return Ok(outcome);
            };
            // MCP numbers must remain strictly increasing as JSON doubles.
            if !tool || update.progress >= 1 << 53 || previous.is_some_and(|n| n >= update.progress)
            {
                return Err(ContextError::Unavailable);
            }
            previous = Some(update.progress);
            progress(update).await;
        }
    }
}

async fn send<F: Future<Output = ()>>(
    operation: Operation,
    version: &str,
    progress: impl FnMut(McpProgress) -> F,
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
    let peer = timeout(
        REQUEST_LIMIT,
        tokio::task::spawn_blocking(move || Peer::explorer(pid)),
    )
    .await
    .map_err(|_| ContextError::TimedOut)?
    .map_err(|_| ContextError::Unavailable)?
    .ok_or(ContextError::AccessDenied)?;
    let check = |scope| {
        if !peer.alive() || !window.matches(scope)? {
            return Err(ContextError::WindowNotFound);
        }
        Ok(())
    };
    check(Scope::Active)?;
    if window.catalog.generation == 0 {
        return Err(ContextError::UpgradeRequired);
    }
    let pipe = endpoint.create_pipe()?;
    endpoint.post()?;
    let outcome = endpoint
        .receive(pipe, pid, &request, check, progress)
        .await?;
    Ok(Some((window.catalog, outcome)))
}

/// None means there is no visible Drift window, including tray-only mode.
/// Progress cannot extend the absolute deadline. Dropping the future closes
/// this request's pipe, even when the peer never subscribed to progress.
pub async fn exchange<F: Future<Output = ()>>(
    operation: Operation,
    version: &str,
    progress: impl FnMut(McpProgress) -> F,
) -> Result<Option<(Catalog, Outcome)>, ContextError> {
    let limit = if matches!(operation, Operation::CallTool(_)) {
        TOOL_LIMIT
    } else {
        REQUEST_LIMIT
    };
    timeout(limit, send(operation, version, progress))
        .await
        .unwrap_or(Err(ContextError::TimedOut))
}

#[cfg(all(test, feature = "host"))]
mod tests;
