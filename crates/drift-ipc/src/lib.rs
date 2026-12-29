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
pub use host::{Incoming, Request, listen};

#[cfg(feature = "host")]
use drift_context::v1::CurrentContextReply;
use drift_context::v1::{McpReply, McpRequest};
use prost::Name;
use windows::{
    Win32::UI::WindowsAndMessaging::RegisterWindowMessageW,
    core::{HSTRING, PCWSTR, w},
};

// Separate rendezvous from legacy same-directory bridges, even in debug builds.
const ACTIVATED: PCWSTR = w!("Drift.CurrentContextReply.Activated.v1");
// Old clients still need ACTIVATED. Never skip the newest window simply
// because it lacks this second, discovery-only property.
const CATALOG: PCWSTR = w!("Drift.McpReply.Catalog.v1");
const MAX_REPLY: usize = 2 * 1024 * 1024;
const MAX_REQUEST: usize = 256;

fn message<T: Name, R: Name>() -> Option<u32> {
    let name = HSTRING::from(format!("{}:{}", T::full_name(), R::full_name()));
    // SAFETY: name remains live for the call.
    let id = unsafe { RegisterWindowMessageW(&name) };
    (id != 0).then_some(id)
}

fn mcp_message() -> Option<u32> {
    message::<McpRequest, McpReply>()
}

#[cfg(feature = "host")]
fn legacy_message<T: Name>() -> Option<u32> {
    message::<T, CurrentContextReply>()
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
