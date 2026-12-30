//! Window messages carry only integers. Authenticate on a worker before
//! returning a reply capability to the owner of the active tab.
use crate::{ACTIVATED, CATALOG, Endpoint, MAX_REPLY, MAX_REQUEST, mcp_message, peer::Peer};
use async_channel::{Receiver, Sender};
use drift_context::v1::{McpProgress, McpReply, McpRequest, mcp_reply, mcp_request::Operation};
use prost::Message;
use std::{
    fs::{File, OpenOptions},
    io::{self, Read, Write},
    os::windows::{fs::OpenOptionsExt, io::AsRawHandle},
};
use windows::Win32::{
    Foundation::{HANDLE, HWND, LPARAM, LRESULT, WPARAM},
    Storage::FileSystem::SECURITY_ANONYMOUS,
    System::{
        Performance::QueryPerformanceCounter,
        Pipes::{GetNamedPipeServerProcessId, PeekNamedPipe},
    },
    UI::{
        Shell::{DefSubclassProc, RemoveWindowSubclass, SetWindowSubclass},
        WindowsAndMessaging::*,
    },
};

pub struct Request {
    endpoint: Endpoint,
    activation: u64,
}

pub struct Incoming {
    pub operation: Operation,
    pub bridge_version: String,
}

impl Request {
    pub fn connect(self) -> io::Result<(Incoming, Reply)> {
        let endpoint = self.endpoint;
        let denied = io::ErrorKind::PermissionDenied;
        let peer = Peer::plugin(endpoint.pid).ok_or(denied)?;
        let mut reply = endpoint.open_reply()?;
        if !peer.alive() {
            return Err(denied.into());
        }
        let incoming = reply.read_mcp(self.activation)?;
        Ok((incoming, reply))
    }
}

impl Endpoint {
    pub(super) fn open_reply(&self) -> io::Result<Reply> {
        let pipe = OpenOptions::new()
            .read(true)
            .write(true)
            .security_qos_flags(SECURITY_ANONYMOUS.0)
            .open(self.pipe_name())?;
        let mut owner = 0;
        // SAFETY: the borrowed pipe stays open through the PID check and write.
        unsafe { GetNamedPipeServerProcessId(HANDLE(pipe.as_raw_handle()), &mut owner) }?;
        if owner != self.pid {
            return Err(io::ErrorKind::PermissionDenied.into());
        }
        Ok(Reply {
            pipe,
            request_id: self.nonce as u64,
        })
    }
}

pub struct Reply {
    pipe: File,
    request_id: u64,
}

/// Check the complete frame payload before committing to a resource response.
/// Every nonzero fixed64 request ID has the same encoded length.
pub fn mcp_reply_fits(outcome: &mcp_reply::Outcome) -> bool {
    let envelope = McpReply {
        request_id: u64::MAX,
        outcome: None,
    };
    envelope.encoded_len() + outcome.encoded_len() <= MAX_REPLY
}

impl Reply {
    pub(super) fn read_mcp(&mut self, activation: u64) -> io::Result<Incoming> {
        let mut length = [0; 4];
        self.pipe.read_exact(&mut length)?;
        let size = u32::from_le_bytes(length) as usize;
        if !(1..=MAX_REQUEST).contains(&size) {
            return Err(io::ErrorKind::InvalidData.into());
        }
        let mut message = vec![0; size];
        self.pipe.read_exact(&mut message)?;
        let request = McpRequest::decode(message.as_slice())?;
        if request.request_id != self.request_id
            || activation == 0
            || request.activation != activation
        {
            return Err(io::ErrorKind::InvalidData.into());
        }
        Ok(Incoming {
            operation: request.operation.ok_or(io::ErrorKind::InvalidData)?,
            bridge_version: request.bridge_version,
        })
    }

    /// Each tool owns a duplex pipe. After the request, the bridge writes
    /// nothing else and closes its end on cancellation, timeout or shutdown.
    pub fn connected(&self) -> bool {
        // SAFETY: self owns the open handle and no buffer is read or written.
        unsafe { PeekNamedPipe(HANDLE(self.pipe.as_raw_handle()), None, 0, None, None, None) }
            .is_ok()
    }

    pub fn progress(&mut self, progress: McpProgress) -> io::Result<()> {
        self.write_mcp(mcp_reply::Outcome::Progress(progress))
    }

    pub fn send_mcp(mut self, outcome: mcp_reply::Outcome) -> io::Result<()> {
        self.write_mcp(outcome)
    }

    fn write_mcp(&mut self, outcome: mcp_reply::Outcome) -> io::Result<()> {
        let reply = McpReply {
            request_id: self.request_id,
            outcome: Some(outcome),
        };
        let size = reply.encoded_len();
        if size > MAX_REPLY {
            return Err(io::ErrorKind::InvalidData.into());
        }
        self.pipe.write_all(&(size as u32).to_le_bytes())?;
        self.pipe.write_all(&reply.encode_to_vec())
    }
}

fn activated(hwnd: HWND) {
    let mut ticks = 0;
    // SAFETY: the 64-bit activation counter is comparable across processes.
    unsafe {
        if QueryPerformanceCounter(&mut ticks).is_ok() {
            // Stable across ordinary focus changes, distinct for a re-opened window.
            if GetPropW(hwnd, CATALOG).is_invalid() {
                let _ = SetPropW(hwnd, CATALOG, Some(HANDLE(ticks as _)));
            }
            let _ = SetPropW(hwnd, ACTIVATED, Some(HANDLE(ticks as _)));
        }
    }
}

pub fn listen(hwnd: HWND) -> Option<Receiver<Request>> {
    let id = mcp_message()? as usize;
    let (tx, rx) = async_channel::bounded::<Request>(8);
    // SAFETY: the GUI thread owns this HWND. The subclass owns the sender
    // until WM_NCDESTROY, including when the window is closed to the tray.
    unsafe {
        let ptr = Box::into_raw(Box::new(tx));
        if !SetWindowSubclass(hwnd, Some(receive), id, ptr as usize).as_bool() {
            drop(Box::from_raw(ptr));
            return None;
        }
        if GetForegroundWindow() == hwnd {
            activated(hwnd);
        }
    }
    Some(rx)
}

unsafe extern "system" fn receive(
    hwnd: HWND,
    msg: u32,
    wp: WPARAM,
    lp: LPARAM,
    id: usize,
    data: usize,
) -> LRESULT {
    // SAFETY: data was allocated by listen for this window on this thread.
    unsafe {
        let listener = data as *mut Sender<Request>;
        if msg as usize == id {
            if wp.0 == 0 || wp.0 > u32::MAX as usize || lp.0 == 0 {
                return LRESULT(0);
            }
            let _ = (*listener).try_send(Request {
                activation: GetPropW(hwnd, ACTIVATED).0 as u64,
                endpoint: Endpoint {
                    hwnd: hwnd.0 as usize,
                    pid: wp.0 as u32,
                    nonce: lp.0 as usize,
                },
            });
            return LRESULT(0);
        }
        if msg == WM_ACTIVATE && wp.0 as u16 != WA_INACTIVE as u16 {
            activated(hwnd);
        }
        if msg == WM_NCDESTROY {
            let _ = RemovePropW(hwnd, CATALOG);
            let _ = RemovePropW(hwnd, ACTIVATED);
            let _ = RemoveWindowSubclass(hwnd, Some(receive), id);
            drop(Box::from_raw(listener));
        }
        DefSubclassProc(hwnd, msg, wp, lp)
    }
}
