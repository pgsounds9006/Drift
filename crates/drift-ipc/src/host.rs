//! Window messages carry only integers. Authenticate on a worker before
//! returning a reply capability to the owner of the active tab.
use crate::{
    ACTIVATED, CATALOG, Endpoint, MAX_REPLY, MAX_REQUEST, legacy_message, mcp_message, peer::Peer,
};
use async_channel::{Receiver, Sender};
use drift_context::v1::{
    ContextResult, CurrentContextReply, McpReply, McpRequest, ReadCurrentContext, ReadResource,
    mcp_reply, mcp_request::Operation, read_resource::Query,
};
use prost::Message;
use std::{
    fs::{File, OpenOptions},
    io::{self, Read, Write},
    os::windows::{fs::OpenOptionsExt, io::AsRawHandle},
};
use windows::Win32::{
    Foundation::{HANDLE, HWND, LPARAM, LRESULT, WPARAM},
    Storage::FileSystem::SECURITY_ANONYMOUS,
    System::{Performance::QueryPerformanceCounter, Pipes::GetNamedPipeServerProcessId},
    UI::{
        Shell::{DefSubclassProc, RemoveWindowSubclass, SetWindowSubclass},
        WindowsAndMessaging::*,
    },
};

pub struct Request {
    endpoint: Endpoint,
    protocol: Protocol,
}

enum Protocol {
    Current,
    Resource,
    Mcp { activation: u64 },
}

pub enum Incoming {
    // 0.3 callers omit the query. 0.4 requests exactly one typed resource.
    Context(Option<Query>),
    Mcp {
        operation: Operation,
        bridge_version: String,
    },
}

impl Request {
    pub fn connect(self) -> io::Result<(Incoming, Reply)> {
        let endpoint = self.endpoint;
        let denied = io::ErrorKind::PermissionDenied;
        let peer = Peer::plugin(endpoint.pid).ok_or(denied)?;
        let mut reply = endpoint.open_reply(matches!(self.protocol, Protocol::Current))?;
        if !peer.alive() {
            return Err(denied.into());
        }
        let incoming = match self.protocol {
            Protocol::Current => Incoming::Context(None),
            Protocol::Resource => Incoming::Context(Some(reply.read_query()?)),
            Protocol::Mcp { activation } => reply.read_mcp(activation)?,
        };
        Ok((incoming, reply))
    }
}

impl Endpoint {
    pub(super) fn open_reply(&self, legacy: bool) -> io::Result<Reply> {
        let pipe = OpenOptions::new()
            .read(!legacy)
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

impl Reply {
    fn read<T: Message + Default>(&mut self) -> io::Result<T> {
        let mut length = [0; 4];
        self.pipe.read_exact(&mut length)?;
        let mut bytes = [0; MAX_REQUEST];
        let message = bytes
            .get_mut(..u32::from_le_bytes(length) as usize)
            .filter(|m| !m.is_empty())
            .ok_or(io::ErrorKind::InvalidData)?;
        self.pipe.read_exact(message)?;
        Ok(T::decode(&*message)?)
    }

    pub(super) fn read_query(&mut self) -> io::Result<Query> {
        self.read::<ReadResource>()?
            .query
            .filter(Query::valid)
            .ok_or_else(|| io::ErrorKind::InvalidData.into())
    }

    pub(super) fn read_mcp(&mut self, activation: u64) -> io::Result<Incoming> {
        let request = self.read::<McpRequest>()?;
        if request.request_id != self.request_id
            || activation == 0
            || request.activation != activation
        {
            return Err(io::ErrorKind::InvalidData.into());
        }
        Ok(Incoming::Mcp {
            operation: request.operation.ok_or(io::ErrorKind::InvalidData)?,
            bridge_version: request.bridge_version,
        })
    }

    pub fn send_mcp(mut self, outcome: mcp_reply::Outcome) -> io::Result<()> {
        self.write(McpReply {
            request_id: self.request_id,
            outcome: Some(outcome),
        })
    }

    pub fn send(mut self, result: ContextResult) -> io::Result<()> {
        self.write(CurrentContextReply {
            request_id: self.request_id,
            result: Some(result),
        })
    }

    fn write(&mut self, reply: impl Message) -> io::Result<()> {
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

struct Listener {
    tx: Sender<Request>,
    current: u32,
    resource: u32,
}

pub fn listen(hwnd: HWND) -> Option<Receiver<Request>> {
    let id = mcp_message()? as usize;
    let current = legacy_message::<ReadCurrentContext>()?;
    let resource = legacy_message::<ReadResource>()?;
    let (tx, rx) = async_channel::bounded::<Request>(8);
    // SAFETY: the GUI thread owns this HWND. The subclass owns the sender
    // until WM_NCDESTROY, including when the window is closed to the tray.
    unsafe {
        let ptr = Box::into_raw(Box::new(Listener {
            tx,
            current,
            resource,
        }));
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
    // SAFETY: data was allocated in listen for this window on this thread.
    unsafe {
        let listener = data as *mut Listener;
        if msg as usize == id || msg == (*listener).current || msg == (*listener).resource {
            if wp.0 == 0 || wp.0 > u32::MAX as usize || lp.0 == 0 {
                return LRESULT(0);
            }
            let _ = (*listener).tx.try_send(Request {
                protocol: if msg as usize == id {
                    Protocol::Mcp {
                        activation: GetPropW(hwnd, ACTIVATED).0 as u64,
                    }
                } else if msg == (*listener).current {
                    Protocol::Current
                } else {
                    Protocol::Resource
                },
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
