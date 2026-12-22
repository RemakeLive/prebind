//! Bounded bulk transforms over pinned process IPC.

mod client;
mod provider;
#[cfg(target_os = "linux")]
mod shared;

use std::fs::{self, File, OpenOptions};
use std::io::{self, ErrorKind, Read, Write};
use std::path::Path;

use prebind::{Bytes, Result};

pub use client::{Session, Transfer};
pub use provider::{serve, Engine, Output, Provider};

/// Maximum input or output bytes in any transfer.
pub const MAX_VALUE: usize = 32 * 1024 * 1024;
/// Exact size of a chunk, except for the final remainder.
pub const CHUNK_SIZE: usize = 64 * 1024;
/// Maximum input that can use the inline path.
pub const MAX_INLINE_INPUT: usize = 512 * 1024;
/// Maximum output of a negotiated inline call.
pub const MAX_INLINE_OUTPUT: usize = 768 * 1024;
const SMALL: usize = 4096;

/// Portable typed frames by default; shared input requires explicit approval at both ends.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Policy {
    #[default]
    Portable,
    Shared,
}

impl Policy {
    fn check(self) -> Result<()> {
        if self == Self::Shared && !cfg!(target_os = "linux") {
            return Err(io::Error::new(
                ErrorKind::Unsupported,
                "shared bulk input requires Linux",
            ));
        }
        Ok(())
    }
}

/// An owned, bounded local buffer. Local paths are never sent to a provider.
#[derive(Debug, Default)]
pub struct Buffer(Vec<u8>);

impl Buffer {
    pub fn from_bytes(bytes: impl AsRef<[u8]>) -> Result<Self> {
        let bytes = bytes.as_ref();
        value_len(bytes.len())?;
        Ok(Self(bytes.to_vec()))
    }

    pub fn from_file(path: &Path) -> Result<Self> {
        if !fs::symlink_metadata(path)?.is_file() {
            return Err(input("bulk input must be a regular local file"));
        }
        #[cfg(target_os = "linux")]
        let file = {
            use rustix::fs::{open, Mode, OFlags};
            File::from(open(
                path,
                OFlags::RDONLY
                    | OFlags::NONBLOCK
                    | OFlags::NOFOLLOW
                    | OFlags::CLOEXEC
                    | OFlags::NOCTTY,
                Mode::empty(),
            )?)
        };
        #[cfg(not(target_os = "linux"))]
        let file = File::open(path)?;
        let metadata = file.metadata()?;
        if !metadata.is_file() || metadata.len() > MAX_VALUE as u64 {
            return Err(input("bulk input must be a regular file of at most 32 MiB"));
        }
        let mut bytes = Vec::new();
        file.take(MAX_VALUE as u64 + 1).read_to_end(&mut bytes)?;
        value_len(bytes.len())?;
        Ok(Self(bytes))
    }

    /// Write a new file. Never overwrite an existing path.
    pub fn save(&self, path: &Path) -> Result<()> {
        let mut file = OpenOptions::new().create_new(true).write(true).open(path)?;
        file.write_all(&self.0)?;
        file.flush()
    }

    pub fn into_vec(self) -> Vec<u8> {
        self.0
    }
}

impl AsRef<[u8]> for Buffer {
    fn as_ref(&self) -> &[u8] {
        &self.0
    }
}

#[prebind::data]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Limits {
    pub value: u32,
    pub chunk: u32,
    pub inline_input: u32,
    pub shared: bool,
}

#[prebind::data]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TransferId {
    pub session: [u8; 16],
    pub sequence: u64,
}

#[prebind::data]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Download {
    pub id: TransferId,
    pub length: u32,
}

#[prebind::library(name = "bulk", version = 1)]
pub trait Bulk {
    fn limits(&mut self) -> Result<Limits>;
    fn inline(&mut self, bytes: Bytes) -> Result<Bytes>;
    fn begin(&mut self, length: u32) -> Result<TransferId>;
    fn push(&mut self, id: TransferId, offset: u32, bytes: Bytes) -> Result<()>;
    fn finish(&mut self, id: TransferId) -> Result<Download>;
    fn pull(&mut self, id: TransferId, offset: u32) -> Result<Bytes>;
    fn close(&mut self, id: TransferId) -> Result<()>;
    fn cancel(&mut self, id: TransferId) -> Result<()>;
    fn shared(&mut self, fd: u32, length: u32, digest: [u8; 32]) -> Result<Download>;
}

fn value_len(length: usize) -> Result<u32> {
    if length > MAX_VALUE {
        return Err(input("bulk value exceeds 32 MiB"));
    }
    Ok(length as u32)
}

fn chunk_len(total: usize, offset: usize) -> Result<usize> {
    match total.checked_sub(offset) {
        Some(left) if left != 0 => Ok(left.min(CHUNK_SIZE)),
        _ => Err(input("bulk chunk starts beyond the remaining value")),
    }
}

fn input(message: &'static str) -> io::Error {
    io::Error::new(ErrorKind::InvalidInput, message)
}

fn invalid(message: &'static str) -> io::Error {
    io::Error::new(ErrorKind::InvalidData, message)
}

fn extend(bytes: &mut Vec<u8>, chunk: &[u8], limit: usize) -> Result<()> {
    let next = bytes
        .len()
        .checked_add(chunk.len())
        .filter(|next| *next <= limit)
        .ok_or_else(|| input("bulk buffer limit exceeded"))?;
    if next > bytes.capacity() {
        let target = next.max(bytes.capacity().saturating_mul(2)).min(limit);
        bytes
            .try_reserve_exact(target - bytes.len())
            .map_err(io::Error::other)?;
    }
    bytes.extend_from_slice(chunk);
    Ok(())
}
