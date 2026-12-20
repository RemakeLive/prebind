#![forbid(unsafe_code)]
//! Typed owned values over a local service or an explicitly trusted child process.
//!
//! ```compile_fail,E0308
//! use link::{library, Result};
//! #[library(name = "math", version = 1)]
//! pub trait Math { fn double(&mut self, n: u64) -> Result<u64>; }
//! fn wrong(api: &mut MathClient) { let _ = api.double(String::new()); }
//! ```

#[cfg(not(any(target_os = "linux", target_os = "windows")))]
compile_error!("link supports Linux and Windows");

mod contract;
mod registry;
mod runtime;
mod transport;

pub use contract::{Contract, Field, LinkType, Method, Service, Type};
pub use link_macros::{data, library, LinkType};
pub use registry::{Client, Registry};
pub use runtime::{digest, serve, serve_io, Runtime};
pub use serde;
pub use serde_json::{self, json, Value};
pub use transport::MAX_FRAME;

/// Version of the subprocess framing and handshake protocol.
pub const PROTOCOL_VERSION: u32 = transport::PROTOCOL;

#[doc(hidden)]
pub use contract::dto_schema;

/// Result returned by both generated clients and provider methods.
pub type Result<T> = std::io::Result<T>;

#[doc(hidden)]
pub fn to_wire<T: LinkType>(value: T) -> Result<Value> {
    if !value.valid_wire_value() {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidInput,
            "wire values must be finite and unambiguously nullable",
        ));
    }
    Ok(serde_json::to_value(value)?)
}
