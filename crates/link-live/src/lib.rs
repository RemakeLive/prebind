#![forbid(unsafe_code)]
//! An asynchronous client owner and transactional replacement for pinned Link providers.
//!
//! A command must accept mutable state and return `link::Result<()>`:
//!
//! ```compile_fail
//! #[link_live::hot]
//! fn wrong(state: &mut u64, command: String) -> u64 { *state }
//! ```

extern crate self as link_live;

pub mod bulk;
pub mod channel;
mod live;
pub mod modules;
mod worker;

pub use link_live_macros::{hot, state, view};
pub use live::{
    Hot, Live, LiveClient, LiveHost, LiveService, Module, ProviderObservation, Snapshot, State,
    View, MAX_STATE,
};
pub use worker::{Event, Subscription, Worker};
