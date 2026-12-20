//! One ephemeral pipe per read. Send the query only after checking the app PID.
use crate::{ACTIVATED, Endpoint, MAX_REPLY, MAX_REQUEST, message, peer::Peer};
use drift_context::v1::{
    ContextError, ContextResult, CurrentContextReply, NoContextReason, ReadResource,
    context_result::Outcome, read_resource::Query,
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

#[derive(Clone, Copy, PartialEq, Eq)]
struct ActiveWindow {
    hwnd: usize,
    pid: u32,
    activated: usize,
}

unsafe extern "system" fn visit(hwnd: HWND, data: LPARAM) -> BOOL {
    // SAFETY: EnumWindows borrows the slot synchronously. The activation
    // property is an integer, never dereferenced as a pointer.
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
                hwnd: hwnd.0 as usize,
                pid,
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

impl Endpoint {
    fn new(hwnd: usize) -> Result<Self, ContextError> {
        Ok(Self {
            hwnd,
            pid: process::id(),
            nonce: GUID::new()
                .map_err(|_| ContextError::Unavailable)?
                .to_u128() as usize,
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
        let msg = message::<ReadResource>().ok_or(ContextError::Unavailable)?;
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
        query: Query,
    ) -> Result<ContextResult, ContextError> {
        pipe.connect()
            .await
            .map_err(|_| ContextError::Unavailable)?;
        let mut owner = 0;
        // SAFETY: the connected pipe is borrowed until the read completes.
        unsafe { GetNamedPipeClientProcessId(HANDLE(pipe.as_raw_handle()), &mut owner) }
            .map_err(|_| ContextError::AccessDenied)?;
        if owner != pid {
            return Err(ContextError::AccessDenied);
        }
        let bytes = ReadResource { query: Some(query) }.encode_to_vec();
        if bytes.len() > MAX_REQUEST {
            return Err(ContextError::Unavailable);
        }
        pipe.write_u32_le(bytes.len() as u32)
            .await
            .map_err(|_| ContextError::Unavailable)?;
        pipe.write_all(&bytes)
            .await
            .map_err(|_| ContextError::Unavailable)?;
        let size = pipe
            .read_u32_le()
            .await
            .map_err(|_| ContextError::Unavailable)? as usize;
        if !(1..=MAX_REPLY).contains(&size) {
            return Err(ContextError::Unavailable);
        }
        let mut bytes = vec![0; size];
        pipe.read_exact(&mut bytes)
            .await
            .map_err(|_| ContextError::Unavailable)?;
        let reply =
            CurrentContextReply::decode(bytes.as_slice()).map_err(|_| ContextError::Unavailable)?;
        if reply.request_id != self.nonce as u64 {
            return Err(ContextError::Unavailable);
        }
        reply
            .result
            .filter(|r| r.outcome.is_some())
            .ok_or(ContextError::Unavailable)
    }
}

async fn read(query: Query) -> Result<ContextResult, ContextError> {
    let Some(window) = current_window()? else {
        return Ok(ContextResult {
            outcome: Some(Outcome::NoContext(NoContextReason::NoWindow.into())),
        });
    };
    // The first read of a new process hashes its image off the stdio runtime.
    let peer = tokio::task::spawn_blocking(move || Peer::explorer(window.pid))
        .await
        .map_err(|_| ContextError::Unavailable)?
        .ok_or(ContextError::AccessDenied)?;
    let request = Endpoint::new(window.hwnd)?;
    let pipe = request.create_pipe()?;
    request.post()?;
    let result = request.receive(pipe, window.pid, query).await?;
    // Fail closed if the original process died, or even briefly lost focus
    // to another Drift window, during the read.
    if !peer.alive() || current_window()? != Some(window) {
        return Err(ContextError::WindowNotFound);
    }
    Ok(result)
}

pub async fn read_resource(query: Query) -> Result<ContextResult, ContextError> {
    timeout(Duration::from_secs(2), read(query))
        .await
        .unwrap_or(Err(ContextError::TimedOut))
}

#[cfg(all(test, feature = "host"))]
#[tokio::test]
async fn a_reply_is_bound_to_its_pipe_process_and_request() {
    let result = ContextResult {
        outcome: Some(Outcome::NoContext(NoContextReason::Settings.into())),
    };
    let query = Query::Tab(drift_context::v1::ReadTabContext {
        tab: Some(drift_context::v1::TabRef {
            window_id: "window".into(),
            tab_id: u64::MAX,
        }),
    });
    for (pid, change_nonce, expected) in [
        (process::id(), false, Ok(result.clone())),
        (0, false, Err(ContextError::AccessDenied)),
        (process::id(), true, Err(ContextError::Unavailable)),
    ] {
        let mut endpoint = Endpoint::new(1).unwrap();
        let pipe = endpoint.create_pipe().unwrap();
        assert!(endpoint.create_pipe().is_err());
        let mut reply = endpoint.open_reply(false).unwrap();
        let sent = result.clone();
        let request = query.clone();
        let worker = tokio::task::spawn_blocking(move || {
            if pid == 0 {
                assert!(reply.read_query().is_err());
            } else {
                assert_eq!(reply.read_query().unwrap(), request);
                reply.send(sent).unwrap();
            }
        });
        if change_nonce {
            endpoint.nonce ^= 1;
        }
        assert_eq!(endpoint.receive(pipe, pid, query.clone()).await, expected);
        worker.await.unwrap();
    }
    let mut endpoint = Endpoint::new(1).unwrap();
    endpoint.pid = 0;
    let _pipe = endpoint.create_pipe().unwrap();
    assert_eq!(
        endpoint.open_reply(false).err().unwrap().kind(),
        std::io::ErrorKind::PermissionDenied
    );
}
