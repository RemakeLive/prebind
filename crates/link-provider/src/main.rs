#![forbid(unsafe_code)]

use std::ffi::OsStr;
use std::fs::{self, File};
use std::io::{self, ErrorKind, Read, Write};
use std::path::Path;
use std::time::{SystemTime, UNIX_EPOCH};

use base64::{engine::general_purpose::STANDARD, Engine};
use flate2::{read::MultiGzDecoder, write::GzEncoder, Compression};
use link::Result;
use link_catalog::{Catalog, CatalogService, SystemFamily, SystemInfo};
use percent_encoding::{percent_decode, percent_encode, AsciiSet, NON_ALPHANUMERIC};
use sha2::{Digest, Sha256};

const MAX_BYTES: u32 = 128 * 1024;
const URL_ESCAPE: &AsciiSet = &NON_ALPHANUMERIC
    .remove(b'-')
    .remove(b'.')
    .remove(b'_')
    .remove(b'~');

struct Common;

fn component(path: &str, select: fn(&Path) -> Option<&OsStr>) -> Option<String> {
    select(Path::new(path)).map(|piece| piece.to_string_lossy().into_owned())
}

fn limit_bytes(limit: u32) -> Result<usize> {
    if limit > MAX_BYTES {
        return Err(io::Error::new(
            ErrorKind::InvalidInput,
            "byte limit exceeds 128 KiB",
        ));
    }
    Ok(limit as usize)
}

impl Catalog for Common {
    fn path_basename(&mut self, path: String) -> Result<Option<String>> {
        Ok(component(&path, linux_link::path::basename))
    }
    fn path_basenames(&mut self, paths: Vec<String>) -> Result<Vec<Option<String>>> {
        Ok(linux_link::path::basenames(&paths))
    }
    fn path_extension(&mut self, path: String) -> Result<Option<String>> {
        Ok(component(&path, Path::extension))
    }
    fn path_parent(&mut self, path: String) -> Result<Option<String>> {
        Ok(component(&path, |path| path.parent().map(Path::as_os_str)))
    }
    fn path_stem(&mut self, path: String) -> Result<Option<String>> {
        Ok(component(&path, Path::file_stem))
    }
    fn fs_read(&mut self, path: String, offset: u64, limit: u32) -> Result<Vec<u8>> {
        if offset > i64::MAX as u64 {
            return Err(io::Error::new(
                ErrorKind::InvalidInput,
                "file offset exceeds signed range",
            ));
        }
        let mut bytes = vec![0; limit_bytes(limit)?];
        let count = linux_link::fs::read_at(&File::open(path)?, &mut bytes, offset)?;
        bytes.truncate(count);
        Ok(bytes)
    }
    fn fs_size(&mut self, path: String) -> Result<u64> {
        Ok(fs::metadata(path)?.len())
    }
    fn text_upper(&mut self, text: String) -> Result<String> {
        Ok(text.to_uppercase())
    }
    fn text_lower(&mut self, text: String) -> Result<String> {
        Ok(text.to_lowercase())
    }
    fn text_trim(&mut self, text: String) -> Result<String> {
        Ok(text.trim().into())
    }
    fn bytes_reverse(&mut self, mut bytes: Vec<u8>) -> Result<Vec<u8>> {
        bytes.reverse();
        Ok(bytes)
    }
    fn bytes_len(&mut self, bytes: Vec<u8>) -> Result<u64> {
        Ok(bytes.len() as u64)
    }
    fn hex_encode(&mut self, bytes: Vec<u8>) -> Result<String> {
        Ok(hex::encode(bytes))
    }
    fn hex_decode(&mut self, text: String) -> Result<Vec<u8>> {
        hex::decode(text).map_err(|e| io::Error::new(ErrorKind::InvalidInput, e))
    }
    fn base64_encode(&mut self, bytes: Vec<u8>) -> Result<String> {
        Ok(STANDARD.encode(bytes))
    }
    fn base64_decode(&mut self, text: String) -> Result<Vec<u8>> {
        STANDARD
            .decode(text)
            .map_err(|e| io::Error::new(ErrorKind::InvalidInput, e))
    }
    fn sha256(&mut self, bytes: Vec<u8>) -> Result<Vec<u8>> {
        Ok(Sha256::digest(bytes).to_vec())
    }
    fn gzip(&mut self, bytes: Vec<u8>) -> Result<Vec<u8>> {
        let size = u32::try_from(bytes.len()).map_err(|_| ErrorKind::InvalidInput)?;
        limit_bytes(size)?;
        let mut encoder = GzEncoder::new(Vec::new(), Compression::default());
        encoder.write_all(&bytes)?;
        encoder.finish()
    }
    fn gunzip(&mut self, bytes: Vec<u8>, limit: u32) -> Result<Vec<u8>> {
        let limit = limit_bytes(limit)?;
        let mut decoded = Vec::new();
        MultiGzDecoder::new(bytes.as_slice())
            .take(limit as u64 + 1)
            .read_to_end(&mut decoded)?;
        if decoded.len() > limit {
            return Err(io::Error::new(
                ErrorKind::InvalidData,
                "decompressed data exceeds limit",
            ));
        }
        Ok(decoded)
    }
    fn json_basenames(&mut self, text: String) -> Result<String> {
        linux_link::basenames_json(&text)
            .map_err(|e| io::Error::new(ErrorKind::InvalidInput, e.to_string()))
    }
    fn time_unix_ms(&mut self) -> Result<u64> {
        let elapsed = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_err(io::Error::other)?;
        u64::try_from(elapsed.as_millis()).map_err(io::Error::other)
    }
    fn os_name(&mut self) -> Result<String> {
        Ok(std::env::consts::OS.into())
    }
    fn arch_name(&mut self) -> Result<String> {
        Ok(std::env::consts::ARCH.into())
    }
    fn system_info(&mut self) -> Result<SystemInfo> {
        Ok(SystemInfo {
            #[cfg(target_os = "linux")]
            family: SystemFamily::Linux,
            #[cfg(target_os = "windows")]
            family: SystemFamily::Windows,
            architecture: self.arch_name()?,
        })
    }
    fn url_encode(&mut self, bytes: Vec<u8>) -> Result<String> {
        Ok(percent_encode(&bytes, URL_ESCAPE).to_string())
    }
    fn url_decode(&mut self, text: String) -> Result<Vec<u8>> {
        let bytes = text.as_bytes();
        for (index, &byte) in bytes.iter().enumerate() {
            if byte == b'%'
                && !bytes
                    .get(index + 1..index + 3)
                    .is_some_and(|pair| pair.iter().all(u8::is_ascii_hexdigit))
            {
                return Err(io::Error::new(
                    ErrorKind::InvalidInput,
                    "invalid percent escape",
                ));
            }
        }
        Ok(percent_decode(bytes).collect())
    }
}

fn main() -> Result<()> {
    link::serve(CatalogService(Common))
}
