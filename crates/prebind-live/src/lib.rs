#![forbid(unsafe_code)]
//! An asynchronous client owner and transactional replacement for pinned Prebind providers.
//!
//! A command must accept mutable state and return `prebind::Result<()>`:
//!
//! ```compile_fail
//! #[prebind_live::hot]
//! fn wrong(state: &mut u64, command: String) -> u64 { *state }
//! ```

extern crate self as prebind_live;

pub mod bulk;
pub mod channel;
mod live;
pub mod modules;
mod worker;

pub use live::{
    Hot, Live, LiveClient, LiveHost, LiveService, Module, ProviderObservation, Snapshot, State,
    View, MAX_STATE,
};
pub use prebind_live_macros::{hot, state, view};
pub use worker::{Event, Subscription, Worker};
