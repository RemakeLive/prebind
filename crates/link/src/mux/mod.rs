//! Explicit multiplexed typed IPC. This is a separate negotiation from `Runtime::spawn`.

mod pool;
mod server;
mod wire;

pub use pool::{CallOptions, Config, Pending, Pool, Priority, Stats};
pub use server::{cancelled, serve, serve_io, ServeOptions};
