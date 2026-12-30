//! Authenticated per-request transport between the stdio bridge and a Drift window.
//! Nothing on the wire depends on either product's release version.
#![cfg(any(feature = "host", feature = "client"))]

mod peer;
#[cfg(feature = "host")]
mod plugin;
pub use peer::process_image;

#[cfg(feature = "client")]
mod client;
#[cfg(feature = "client")]
pub use client::{Catalog, catalog, exchange};
#[cfg(feature = "host")]
mod host;
#[cfg(feature = "host")]
pub use host::{Incoming, Reply, Request, listen, mcp_reply_fits};

use windows::{
    Win32::UI::WindowsAndMessaging::RegisterWindowMessageW,
    core::{PCWSTR, w},
};

// Separate rendezvous from legacy same-directory bridges, even in debug builds.
const ACTIVATED: PCWSTR = w!("Drift.CurrentContextReply.Activated.v1");
// Discovery and rendezvous must agree on the framing protocol. An older
// window still participates in active-window selection but cannot accept a call.
const CATALOG: PCWSTR = w!("Drift.Mcp.Catalog.v2");
const MAX_REPLY: usize = 2 * 1024 * 1024;
const MAX_REQUEST: usize = 256 * 1024;

fn mcp_message() -> Option<u32> {
    // SAFETY: the protocol name is a static, nul-terminated string.
    let id = unsafe { RegisterWindowMessageW(CATALOG) };
    (id != 0).then_some(id)
}

struct Endpoint {
    hwnd: usize,
    pid: u32,
    nonce: usize,
}

impl Endpoint {
    fn pipe_name(&self) -> String {
        format!(
            r"\\.\pipe\Drift.CurrentContext.{}.{}.{}",
            self.pid, self.hwnd, self.nonce
        )
    }
}
