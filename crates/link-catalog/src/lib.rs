#![forbid(unsafe_code)]
//! Consumer-only contract for the standalone catalog provider.

use link::{data, library, Result};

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

#[library(name = "catalog", version = 1)]
pub trait Catalog {
    fn path_basename(&mut self, path: String) -> Result<Option<String>>;
    fn path_basenames(&mut self, paths: Vec<String>) -> Result<Vec<Option<String>>>;
    fn path_extension(&mut self, path: String) -> Result<Option<String>>;
    fn path_parent(&mut self, path: String) -> Result<Option<String>>;
    fn path_stem(&mut self, path: String) -> Result<Option<String>>;
    fn fs_read(&mut self, path: String, offset: u64, limit: u32) -> Result<Vec<u8>>;
    fn fs_size(&mut self, path: String) -> Result<u64>;
    fn read_request(&mut self, request: ReadRequest) -> Result<Vec<u8>> {
        self.fs_read(request.path, request.offset, request.limit)
    }
    fn text_upper(&mut self, text: String) -> Result<String>;
    fn text_lower(&mut self, text: String) -> Result<String>;
    fn text_trim(&mut self, text: String) -> Result<String>;
    fn bytes_reverse(&mut self, bytes: Vec<u8>) -> Result<Vec<u8>>;
    fn bytes_len(&mut self, bytes: Vec<u8>) -> Result<u64>;
    fn hex_encode(&mut self, bytes: Vec<u8>) -> Result<String>;
    fn hex_decode(&mut self, text: String) -> Result<Vec<u8>>;
    fn base64_encode(&mut self, bytes: Vec<u8>) -> Result<String>;
    fn base64_decode(&mut self, text: String) -> Result<Vec<u8>>;
    fn sha256(&mut self, bytes: Vec<u8>) -> Result<Vec<u8>>;
    fn gzip(&mut self, bytes: Vec<u8>) -> Result<Vec<u8>>;
    fn gunzip(&mut self, bytes: Vec<u8>, limit: u32) -> Result<Vec<u8>>;
    fn json_basenames(&mut self, text: String) -> Result<String>;
    fn time_unix_ms(&mut self) -> Result<u64>;
    fn os_name(&mut self) -> Result<String>;
    fn arch_name(&mut self) -> Result<String>;
    fn system_info(&mut self) -> Result<SystemInfo>;
    fn url_encode(&mut self, bytes: Vec<u8>) -> Result<String>;
    fn url_decode(&mut self, text: String) -> Result<Vec<u8>>;
}
