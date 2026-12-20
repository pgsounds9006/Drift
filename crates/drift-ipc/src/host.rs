//! Window messages carry only integers. Authenticate on a worker before
//! returning a reply capability to the owner of the active tab.
use crate::{ACTIVATED, Endpoint, MAX_REPLY, MAX_REQUEST, message, peer::Peer};
use async_channel::{Receiver, Sender};
use drift_context::v1::{
    ContextResult, CurrentContextReply, ReadCurrentContext, ReadResource, read_resource::Query,
};
use prost::Message;
use std::{
    fs::{File, OpenOptions},
    io::{self, Read, Write},
    os::windows::{fs::OpenOptionsExt, io::AsRawHandle},
};
use windows::{
    Win32::{
        Foundation::{HANDLE, HWND, LPARAM, LRESULT, WPARAM},
        Storage::FileSystem::SECURITY_ANONYMOUS,
        System::{Performance::QueryPerformanceCounter, Pipes::GetNamedPipeServerProcessId},
        UI::{
            Shell::{DefSubclassProc, RemoveWindowSubclass, SetWindowSubclass},
            WindowsAndMessaging::*,
        },
    },
    core::GUID,
};

pub struct Request {
    endpoint: Endpoint,
    legacy: bool,
}

impl Request {
    /// Only 0.3 callers omit the query and always receive the active snapshot.
    pub fn connect(self) -> io::Result<(Option<Query>, Reply)> {
        let endpoint = self.endpoint;
        let denied = io::ErrorKind::PermissionDenied;
        let peer = Peer::plugin(endpoint.pid).ok_or(denied)?;
        let mut reply = endpoint.open_reply(self.legacy)?;
        if !peer.alive() {
            return Err(denied.into());
        }
        let query = if self.legacy {
            None
        } else {
            Some(reply.read_query()?)
        };
        Ok((query, reply))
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
    pub(super) fn read_query(&mut self) -> io::Result<Query> {
        let mut length = [0; 4];
        self.pipe.read_exact(&mut length)?;
        let mut bytes = [0; MAX_REQUEST];
        let message = bytes
            .get_mut(..u32::from_le_bytes(length) as usize)
            .ok_or(io::ErrorKind::InvalidData)?;
        self.pipe.read_exact(message)?;
        ReadResource::decode(&*message)?
            .query
            .ok_or_else(|| io::ErrorKind::InvalidData.into())
    }

    pub fn send(mut self, result: ContextResult) -> io::Result<()> {
        let reply = CurrentContextReply {
            request_id: self.request_id,
            result: Some(result),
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
            let _ = SetPropW(hwnd, ACTIVATED, Some(HANDLE(ticks as _)));
        }
    }
}

struct Listener {
    tx: Sender<Request>,
    legacy: u32,
}

pub fn listen(hwnd: HWND) -> Option<(String, Receiver<Request>)> {
    let id = message::<ReadResource>()? as usize;
    let legacy = message::<ReadCurrentContext>()?;
    let window_id = format!("{:032x}", GUID::new().ok()?.to_u128());
    let (tx, rx) = async_channel::bounded::<Request>(8);
    // SAFETY: the GUI thread owns this HWND. The subclass owns the sender
    // until WM_NCDESTROY, including when the window is closed to the tray.
    unsafe {
        let ptr = Box::into_raw(Box::new(Listener { tx, legacy }));
        if !SetWindowSubclass(hwnd, Some(receive), id, ptr as usize).as_bool() {
            drop(Box::from_raw(ptr));
            return None;
        }
        if GetForegroundWindow() == hwnd {
            activated(hwnd);
        }
    }
    Some((window_id, rx))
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
        let legacy = msg == (*listener).legacy;
        if msg as usize == id || legacy {
            if wp.0 == 0 || wp.0 > u32::MAX as usize || lp.0 == 0 {
                return LRESULT(0);
            }
            let _ = (*listener).tx.try_send(Request {
                legacy,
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
            let _ = RemovePropW(hwnd, ACTIVATED);
            let _ = RemoveWindowSubclass(hwnd, Some(receive), id);
            drop(Box::from_raw(listener));
        }
        DefSubclassProc(hwnd, msg, wp, lp)
    }
}
