//! Drift's deterministic transitions. No filesystem, clock or OS callbacks.
#![forbid(unsafe_code)]

mod action;
mod analysis;
mod directory;
mod folder_size;
mod index;
mod internal_uri;
mod item;
mod keyboard;
mod location;
mod menu;
mod placement;
mod recent;
mod search;
mod selection;
mod session;
mod shortcuts;
mod update;

pub use internal_uri::{InternalPage, InternalUri};
pub use shortcuts::edit_shortcuts;
pub use update::version as update_version;

pub mod v1 {
    pub use drift_context::v1::*;
    include!(concat!(env!("OUT_DIR"), "/drift.v1.rs"));
}

use v1::{Event, Outcome, SessionState, Transition};

/// Consume one state and event. All allocations, including request IDs, are local
/// to the input. The caller commits the returned state before dispatching effects.
#[must_use]
pub fn transition(mut state: SessionState, event: Event) -> Transition {
    let result = session::apply(&mut state, event);
    let (outcome, effects) = match result {
        Ok(effects) => (Outcome::Applied, effects),
        Err(reason) => (reason, Vec::new()),
    };

    Transition {
        state: Some(state),
        effects,
        outcome: outcome.into(),
    }
}
