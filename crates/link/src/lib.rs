#![forbid(unsafe_code)]
//! Typed owned values over a local service or an explicitly trusted child process.
#![cfg_attr(
    feature = "macros",
    doc = r#"
```compile_fail,E0308
use link::{library, Result};
#[library(name = "math", version = 1)]
pub trait Math { fn double(&mut self, n: u64) -> Result<u64>; }
fn wrong(api: &mut MathClient) { let _ = api.double(String::new()); }
```

```compile_fail,E0308
use link::{library, Result};
#[library(name = "math", version = 1)]
pub trait Math { fn double(&mut self, n: u64) -> Result<u64>; }
fn wrong(api: &mut MathClient) { let _ = api.double_many(vec![7_u64]); }
```

```compile_fail
#[link::exports(name = "math", version = 1, api = Math)]
pub mod math {
    #[link::export]
    pub fn echo<T>(value: T) -> T { value }
}
```

```compile_fail
#[link::exports(name = "math", version = 1, api = Math)]
pub mod math {
    #[link::export(name = echo_u64, ty = u64)]
    #[link::export(name = echo_u64, ty = String)]
    pub fn echo<T>(value: T) -> T { value }
}
```
"#
)]

#[cfg(not(any(target_os = "linux", target_os = "windows")))]
compile_error!("link supports Linux and Windows");

#[doc(hidden)]
pub mod binary;
mod bytes;
mod contract;
#[doc(hidden)]
#[cfg(feature = "distribution")]
pub mod distribution;
mod process;
mod registry;
mod runtime;
mod scalars;
mod transport;

pub use binary::{dispatch_binary, BinaryDispatcher, BinaryTransport, MAX_BATCH};
pub use bytes::Bytes;
#[doc(hidden)]
pub use bytes::BytesRef;
use contract::invalid;
pub use contract::{Contract, Field, LinkType, Method, Service, Type, Variant};
#[cfg(feature = "distribution")]
pub use distribution::installed_bindings;
#[cfg(feature = "macros")]
pub use link_macros::{data, error, exports, library, LinkType};
pub use process::{digest, MAX_FRAME};
pub use registry::{Client, Registry};
pub use runtime::{serve, serve_io, Runtime};
pub use scalars::{Date, Duration, Timestamp, Uuid};
pub use serde;
pub use serde_json::{self, json, Value};

/// Version of the subprocess framing and handshake protocol.
pub const PROTOCOL_VERSION: u32 = transport::PROTOCOL;

/// Include a provider module selected by [`installed_bindings`] in the build script.
#[cfg(all(feature = "distribution", feature = "macros"))]
#[macro_export]
macro_rules! import {
    ($name:ident) => {
        pub mod $name {
            include!(env!(concat!("LINK_BINDING_", stringify!($name))));
            /// Open the same installed generation used to compile these bindings.
            pub fn installed(root: &::std::path::Path) -> $crate::Result<$crate::Registry> {
                $crate::Registry::installed_for(root, env!("LINK_BINDING_GENERATION"))
            }
        }
    };
}

#[doc(hidden)]
#[cfg(feature = "macros")]
pub use contract::dto_schema;

/// Result returned by both generated clients and provider methods.
pub type Result<T> = std::io::Result<T>;

/// A typed application outcome carried inside a successful Link call.
pub type Outcome<T, E> = std::result::Result<T, E>;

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
