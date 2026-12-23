#![forbid(unsafe_code)]
//! Synchronous pinned protocol 2 calls using ahead-of-time Rust bindings.

#[doc(hidden)]
pub mod codec;
#[cfg(any(feature = "standard-hello", feature = "micro"))]
pub mod dev;
#[cfg(any(
    feature = "standard-hello",
    all(feature = "micro", feature = "fast-pin")
))]
#[path = "../../prebind/src/digest.rs"]
mod digest;
#[path = "../../prebind/src/frame_limit.rs"]
mod frame_limit;
#[cfg(any(feature = "standard-hello", feature = "micro", test))]
mod hello;
#[cfg(any(
    all(
        feature = "micro",
        not(any(feature = "standard-hello", feature = "fast-pin"))
    ),
    test
))]
mod micro_digest;
#[cfg(any(feature = "standard-hello", feature = "micro"))]
#[path = "../../prebind/src/process.rs"]
mod process;

use std::io::{self, ErrorKind};
#[cfg(any(feature = "standard-hello", feature = "micro"))]
use std::path::Path;

#[cfg(any(feature = "standard-hello", feature = "micro"))]
use codec::{Reader, Writer};
#[cfg(any(feature = "standard-hello", feature = "micro"))]
use process::{Packet, Remote};

#[cfg(any(feature = "standard-hello", feature = "micro"))]
mod installed;
#[cfg(any(feature = "standard-hello", feature = "micro"))]
#[path = "../../prebind/src/provider_bundle.rs"]
mod provider_bundle;
#[cfg(any(feature = "standard-hello", feature = "micro"))]
#[doc(hidden)]
pub use installed::{dev_runtime, installed_bundled_provider, installed_provider};

mod scalars {
    include!("../../prebind/src/scalar_values.rs");
    scalar_values!();
}

#[cfg(any(
    feature = "standard-hello",
    all(feature = "micro", feature = "fast-pin")
))]
pub use digest::digest;
#[cfg(any(
    feature = "standard-hello",
    all(feature = "micro", feature = "fast-pin")
))]
pub(crate) use digest::hash_bytes;
pub use frame_limit::MAX_FRAME;
#[cfg(all(
    feature = "micro",
    not(any(feature = "standard-hello", feature = "fast-pin"))
))]
pub use micro_digest::digest;
#[cfg(all(
    feature = "micro",
    not(any(feature = "standard-hello", feature = "fast-pin"))
))]
pub(crate) use micro_digest::hash_bytes;
pub use scalars::{Date, Duration, Timestamp, Uuid};

pub type Result<T> = io::Result<T>;
pub type Outcome<T, E> = std::result::Result<T, E>;
pub const MAX_BATCH: usize = 8192;

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Bytes(pub Vec<u8>);

impl From<Vec<u8>> for Bytes {
    fn from(data: Vec<u8>) -> Self {
        Self(data)
    }
}

impl From<Bytes> for Vec<u8> {
    fn from(data: Bytes) -> Self {
        data.0
    }
}

impl AsRef<[u8]> for Bytes {
    fn as_ref(&self) -> &[u8] {
        &self.0
    }
}

impl std::ops::Deref for Bytes {
    type Target = [u8];

    fn deref(&self) -> &[u8] {
        &self.0
    }
}

/// Owns one verified provider and its reusable request and reply storage.
#[cfg(any(feature = "standard-hello", feature = "micro"))]
pub struct Runtime {
    remote: Remote<()>,
    contract: hello::Contract,
    request: Vec<u8>,
    reply: Vec<u8>,
    closed: bool,
}

#[cfg(any(feature = "standard-hello", feature = "micro"))]
impl Runtime {
    /// Check the explicit executable pin, then start the process with ordinary OS permissions.
    /// The deadline covers blocking pipe writes and reads. A pin is not a sandbox.
    pub fn spawn(path: &Path, pin: &str, timeout: std::time::Duration) -> Result<Self> {
        Self::from_remote(Remote::spawn(path, pin, timeout, None)?)
    }

    /// As `spawn`, but selected variable names are removed from the new
    /// child's inherited environment; not a sandbox.
    pub fn spawn_excluding_env(
        path: &Path,
        pin: &str,
        timeout: std::time::Duration,
        excluded: &[&str],
    ) -> Result<Self> {
        if excluded.is_empty() {
            return Self::spawn(path, pin, timeout);
        }
        process::check_timeout(timeout)?;
        let path = process::verified_path(path, pin)?;
        let mut command = process::spawn_command_excluding_env(&path, excluded);
        Self::from_remote(Remote::from_child(
            process::spawn_piped(&mut command)?,
            timeout,
        )?)
    }

    fn from_remote(mut remote: Remote<()>) -> Result<Self> {
        let hello = (|| {
            let Packet::Json(reply) = remote.receive()? else {
                return Err(invalid("expected a protocol hello"));
            };
            let contract = hello::parse(&reply)?;
            Ok((contract, reply))
        })();
        match hello {
            Ok((contract, reply)) => Ok(Self {
                remote,
                contract,
                request: Vec::new(),
                reply,
                closed: false,
            }),
            Err(error) => {
                remote.stop(false);
                Err(error)
            }
        }
    }

    #[doc(hidden)]
    pub fn bind<const N: usize>(&self, schema: &str, names: [&str; N]) -> Result<[u32; N]> {
        let required = hello::Contract::from_json(schema.as_bytes())?;
        self.contract.bind(&required, names)
    }

    #[doc(hidden)]
    pub fn invoke<T>(
        &mut self,
        id: u32,
        batch: bool,
        encode: impl FnOnce(&mut Writer<'_>) -> Result<()>,
        decode: impl FnOnce(&mut Reader<'_>) -> Result<T>,
    ) -> Result<T> {
        if self.closed {
            return Err(ErrorKind::BrokenPipe.into());
        }
        self.request.clear();
        self.request.push(u8::from(batch));
        self.request.extend_from_slice(&id.to_le_bytes());
        encode(&mut Writer(&mut self.request))?;
        let result = (|| {
            let (packet, request) = self.remote.exchange_reusing(
                Packet::Binary(std::mem::take(&mut self.request)),
                std::mem::take(&mut self.reply),
                None,
            )?;
            self.request = request;
            let Packet::Binary(reply) = packet else {
                return Err(invalid("expected a typed reply"));
            };
            self.reply = reply;
            match self.reply.as_slice() {
                [0, body @ ..] => {
                    let mut reader = Reader::new(body);
                    let result = decode(&mut reader)?;
                    reader.end()?;
                    Ok(Ok(result))
                }
                [1, message @ ..] => {
                    let message = std::str::from_utf8(message)
                        .map_err(|_| invalid("invalid UTF-8 call error"))?;
                    Ok(Err(io::Error::other(message)))
                }
                _ => Err(invalid("invalid typed reply tag")),
            }
        })();
        match result {
            Ok(value) => value,
            Err(err) => {
                self.closed = true;
                self.remote.stop(false);
                Err(err)
            }
        }
    }
}

fn invalid(message: impl Into<String>) -> io::Error {
    io::Error::new(ErrorKind::InvalidData, message.into())
}
