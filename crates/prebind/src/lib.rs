#![forbid(unsafe_code)]
//! Typed owned values over a local service or an explicitly trusted child process.
#![cfg_attr(
    feature = "macros",
    doc = r#"
Declare the interface once and use the same generated client against a
trusted local service or an explicitly pinned process. The client resolves
method names and types before dispatching.

```
use prebind::{library, Result, Runtime};

#[library(name = "labels", version = 1)]
pub trait Labels {
    fn label(&mut self, counter: u64) -> Result<String>;
    #[deprecated(note = "Use label instead")]
    fn old_label(&mut self, counter: u64) -> Result<String>;
}

struct App;
impl Labels for App {
    fn label(&mut self, counter: u64) -> Result<String> { Ok(format!("run-{counter}")) }
    fn old_label(&mut self, counter: u64) -> Result<String> { self.label(counter) }
}

# fn main() -> Result<()> {
let mut client = LabelsClient::resolve(Runtime::local(LabelsService(App)))?;
assert_eq!(client.label(7)?, "run-7");
# Ok(())
# }
```

```compile_fail,E0308
use prebind::{library, Result};
#[library(name = "math", version = 1)]
pub trait Math { fn double(&mut self, n: u64) -> Result<u64>; }
fn wrong(api: &mut MathClient) { let _ = api.double(String::new()); }
```

```compile_fail,E0308
use prebind::{library, Result};
#[library(name = "math", version = 1)]
pub trait Math { fn double(&mut self, n: u64) -> Result<u64>; }
fn wrong(api: &mut MathClient) { let _ = api.double_many(vec![7_u64]); }
```

```compile_fail
#[prebind::exports(name = "math", version = 1, api = Math)]
pub mod math {
    #[prebind::export]
    pub fn echo<T>(value: T) -> T { value }
}
```

```compile_fail
#[prebind::exports(name = "math", version = 1, api = Math)]
pub mod math {
    #[prebind::export(name = echo_u64, ty = u64)]
    #[prebind::export(name = echo_u64, ty = String)]
    pub fn echo<T>(value: T) -> T { value }
}
```
"#
)]

#[cfg(not(any(target_os = "linux", target_os = "windows")))]
compile_error!("prebind supports Linux and Windows");

#[doc(hidden)]
pub mod binary;
mod bytes;
mod contract;
mod digest;
#[doc(hidden)]
#[cfg(feature = "distribution")]
pub mod distribution;
mod frame_limit;
mod metrics;
#[cfg(feature = "mux")]
pub mod mux;
mod process;
pub mod provider_bundle;
mod registry;
mod runtime;
mod scalars;
pub mod supervisor;
mod transport;

pub use binary::{dispatch_binary, BinaryDispatcher, BinaryTransport, MAX_BATCH};
pub use bytes::Bytes;
#[doc(hidden)]
pub use bytes::BytesRef;
use contract::invalid;
pub use contract::{Contract, Field, LinkType, Method, Service, Type, Variant};
pub use digest::digest;
pub(crate) use digest::hash_bytes;
#[cfg(feature = "distribution")]
pub use distribution::installed_bindings;
pub use frame_limit::MAX_FRAME;
pub use metrics::{
    CallTrace, MethodSnapshot, RuntimeMetrics, RuntimeSnapshot, LATENCY_THRESHOLDS_US,
};
#[cfg(feature = "macros")]
pub use prebind_macros::{data, error, exports, library, LinkType};
pub use registry::{Client, Registry};
pub use runtime::{serve, serve_io, Runtime};
pub use scalars::{Date, Duration, Timestamp, Uuid};
pub use serde;
pub use serde_json::{self, json, Value};
pub use supervisor::{RestartPolicy, Supervisor};

/// Version of the subprocess framing and handshake protocol.
pub const PROTOCOL_VERSION: u32 = transport::PROTOCOL;

/// Common types and macros for Rust Prebind applications.
pub mod prelude {
    #[cfg(all(feature = "distribution", feature = "macros"))]
    pub use crate::import;
    pub use crate::{Bytes, Date, Duration, Outcome, Result, Timestamp, Uuid};
}

/// Include one installed provider, or all provider modules and aliases with no arguments.
#[cfg(all(feature = "distribution", feature = "macros"))]
#[macro_export]
macro_rules! import {
    () => {
        include!(env!("PREBIND_BINDING_MODULES"));
    };
    ($name:ident) => {
        pub mod $name {
            include!(env!(concat!("PREBIND_BINDING_", stringify!($name))));
        }
    };
}

#[doc(hidden)]
#[cfg(all(feature = "distribution", feature = "macros"))]
#[macro_export]
macro_rules! __installed_session {
    ($client:ident) => {
        ::std::thread_local! {
            static __PREBIND_SESSION: ::std::cell::RefCell<::std::option::Option<$client>> =
                const { ::std::cell::RefCell::new(None) };
        }

        /// Open the same installed generation used to compile these bindings.
        pub fn installed(root: &::std::path::Path) -> $crate::Result<$crate::Registry> {
            $crate::Registry::installed_for(root, env!("PREBIND_BINDING_GENERATION"))
        }

        /// Launch a new, independently owned provider session.
        pub fn connect() -> $crate::Result<$client> {
            connect_with_timeout(::std::time::Duration::from_secs(5))
        }

        /// Launch a new session with a caller-chosen deadline covering the
        /// handshake and every call. Use a longer deadline for providers whose
        /// cold start legitimately exceeds the default, such as the first
        /// native WebView startup on a machine.
        pub fn connect_with_timeout(timeout: ::std::time::Duration) -> $crate::Result<$client> {
            let dev_root = if env!("PREBIND_BINDING_PACKAGED") == "1" {
                None
            } else {
                option_env!("PREBIND_BINDING_DEV_ROOT")
            };
            $crate::distribution::application_registry(
                dev_root,
                env!("PREBIND_BINDING_GENERATION"),
            )?
            .resolve(timeout)
        }

        /// Use the lazily initialized session on this thread, without retrying calls.
        pub fn with<R>(call: impl FnOnce(&mut $client) -> $crate::Result<R>) -> $crate::Result<R> {
            __PREBIND_SESSION.with(|cell| {
                let mut session = cell.try_borrow_mut().map_err(|_| {
                    ::std::io::Error::new(
                        ::std::io::ErrorKind::WouldBlock,
                        "Prebind session is already in use on this thread",
                    )
                })?;
                if session.is_none() {
                    *session = Some(connect()?);
                }
                call(session.as_mut().expect("initialized Prebind session"))
            })
        }

        /// Close this thread's cached session; the next `with` starts a new one.
        pub fn reset() -> $crate::Result<()> {
            __PREBIND_SESSION.with(|cell| {
                let old = cell
                    .try_borrow_mut()
                    .map_err(|_| {
                        ::std::io::Error::new(
                            ::std::io::ErrorKind::WouldBlock,
                            "Prebind session is already in use on this thread",
                        )
                    })?
                    .take();
                drop(old);
                Ok(())
            })
        }
    };
}

#[doc(hidden)]
#[cfg(feature = "macros")]
pub use contract::dto_schema;

/// Result returned by both generated clients and provider methods.
pub type Result<T> = std::io::Result<T>;

/// A typed application outcome carried inside a successful Prebind call.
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
