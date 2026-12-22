#![forbid(unsafe_code)]
//! Consumer-only contract for the standalone catalog provider.

use prebind::{data, library, Bytes, Result};

#[data]
#[derive(Debug, PartialEq, Eq)]
pub enum SystemFamily {
    Linux,
    Windows,
}

#[data]
#[derive(Debug, PartialEq, Eq)]
pub struct SystemInfo {
    pub family: SystemFamily,
    pub architecture: String,
}

#[data]
#[derive(Debug, PartialEq, Eq)]
pub struct ReadRequest {
    pub path: String,
    pub offset: u64,
    pub limit: u32,
}

#[library(name = "catalog", version = 2)]
pub trait Catalog {
    fn path_basename(&mut self, path: String) -> Result<Option<String>>;
    fn path_basenames(&mut self, paths: Vec<String>) -> Result<Vec<Option<String>>>;
    fn path_extension(&mut self, path: String) -> Result<Option<String>>;
    fn path_parent(&mut self, path: String) -> Result<Option<String>>;
    fn path_stem(&mut self, path: String) -> Result<Option<String>>;
    fn fs_read(&mut self, path: String, offset: u64, limit: u32) -> Result<Bytes>;
    fn fs_size(&mut self, path: String) -> Result<u64>;
    fn read_request(&mut self, request: ReadRequest) -> Result<Bytes> {
        self.fs_read(request.path, request.offset, request.limit)
    }
    fn text_upper(&mut self, text: String) -> Result<String>;
    fn text_lower(&mut self, text: String) -> Result<String>;
    fn text_trim(&mut self, text: String) -> Result<String>;
    fn bytes_reverse(&mut self, bytes: Bytes) -> Result<Bytes>;
    fn bytes_len(&mut self, bytes: Bytes) -> Result<u64>;
    fn hex_encode(&mut self, bytes: Bytes) -> Result<String>;
    fn hex_decode(&mut self, text: String) -> Result<Bytes>;
    fn base64_encode(&mut self, bytes: Bytes) -> Result<String>;
    fn base64_decode(&mut self, text: String) -> Result<Bytes>;
    fn sha256(&mut self, bytes: Bytes) -> Result<Bytes>;
    /// Hash up to 8192 records with at most 512 KiB of combined input.
    fn sha256_batch(&mut self, records: Vec<Bytes>) -> Result<Vec<Bytes>>;
    /// Hash fixed-width records under the same limits; return consecutive 32-byte digests.
    fn sha256_packed(&mut self, records: Bytes, width: u32) -> Result<Bytes>;
    fn gzip(&mut self, bytes: Bytes) -> Result<Bytes>;
    fn gunzip(&mut self, bytes: Bytes, limit: u32) -> Result<Bytes>;
    fn json_basenames(&mut self, text: String) -> Result<String>;
    fn time_unix_ms(&mut self) -> Result<u64>;
    fn os_name(&mut self) -> Result<String>;
    fn arch_name(&mut self) -> Result<String>;
    fn system_info(&mut self) -> Result<SystemInfo>;
    fn url_encode(&mut self, bytes: Bytes) -> Result<String>;
    fn url_decode(&mut self, text: String) -> Result<Bytes>;
}
