#![forbid(unsafe_code)]
//! Common catalog operations shared by direct users and the subprocess provider.

use std::ffi::OsStr;
use std::fs::{self, File};
use std::io::{self, ErrorKind, Read};
use std::path::Path;
use std::time::{SystemTime, UNIX_EPOCH};

use base64_simd::STANDARD;
use flate2::{read::MultiGzDecoder, Compress, Compression, FlushCompress, Status};
use percent_encoding::{percent_decode, percent_encode, AsciiSet, NON_ALPHANUMERIC};
use prebind::{Bytes, Result};
use prebind_catalog::{Catalog, CatalogDirect, SystemFamily, SystemInfo};
use sha2::{Digest, Sha256};

const MAX_BYTES: u32 = 128 * 1024;
const MAX_BATCH_BYTES: usize = 512 * 1024;
const MAX_BATCH_RECORDS: usize = 8192;
const URL_ESCAPE: &AsciiSet = &NON_ALPHANUMERIC
    .remove(b'-')
    .remove(b'.')
    .remove(b'_')
    .remove(b'~');

#[derive(Default)]
pub struct Common {
    gzip: Option<Compress>,
}

/// Call the catalog using ordinary Rust values with no transport or serialization.
pub fn direct() -> Direct {
    CatalogDirect(Common::default())
}

pub type Direct = CatalogDirect<Common>;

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

fn batch_limit() -> io::Error {
    io::Error::new(
        ErrorKind::InvalidInput,
        "batch exceeds 8192 records or 512 KiB",
    )
}

impl Catalog for Common {
    fn path_basename(&mut self, path: String) -> Result<Option<String>> {
        Ok(component(&path, prebind_util::path::basename))
    }
    fn path_basenames(&mut self, paths: Vec<String>) -> Result<Vec<Option<String>>> {
        Ok(prebind_util::path::basenames(&paths))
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
    fn fs_read(&mut self, path: String, offset: u64, limit: u32) -> Result<Bytes> {
        if offset > i64::MAX as u64 {
            return Err(io::Error::new(
                ErrorKind::InvalidInput,
                "file offset exceeds signed range",
            ));
        }
        let mut bytes = vec![0; limit_bytes(limit)?];
        let count = prebind_util::fs::read_at(&File::open(path)?, &mut bytes, offset)?;
        bytes.truncate(count);
        Ok(bytes.into())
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
    fn bytes_reverse(&mut self, mut bytes: Bytes) -> Result<Bytes> {
        bytes.0.reverse();
        Ok(bytes)
    }
    fn bytes_len(&mut self, bytes: Bytes) -> Result<u64> {
        Ok(bytes.len() as u64)
    }
    fn hex_encode(&mut self, bytes: Bytes) -> Result<String> {
        Ok(hex::encode(bytes))
    }
    fn hex_decode(&mut self, text: String) -> Result<Bytes> {
        hex::decode(text)
            .map(Bytes)
            .map_err(|e| io::Error::new(ErrorKind::InvalidInput, e))
    }
    fn base64_encode(&mut self, bytes: Bytes) -> Result<String> {
        Ok(STANDARD.encode_to_string(bytes))
    }
    fn base64_decode(&mut self, text: String) -> Result<Bytes> {
        STANDARD
            .decode_to_vec(text)
            .map(Bytes)
            .map_err(|e| io::Error::new(ErrorKind::InvalidInput, e))
    }
    fn sha256(&mut self, bytes: Bytes) -> Result<Bytes> {
        Ok(Bytes(Sha256::digest(bytes).to_vec()))
    }
    fn sha256_batch(&mut self, records: Vec<Bytes>) -> Result<Vec<Bytes>> {
        if records.len() > MAX_BATCH_RECORDS {
            return Err(batch_limit());
        }
        records
            .iter()
            .try_fold(MAX_BATCH_BYTES, |remaining, record| {
                remaining.checked_sub(record.len()).ok_or_else(batch_limit)
            })?;
        Ok(records
            .into_iter()
            .map(|record| Bytes(Sha256::digest(record).to_vec()))
            .collect())
    }
    fn sha256_packed(&mut self, records: Bytes, width: u32) -> Result<Bytes> {
        let width = usize::try_from(width).map_err(|_| ErrorKind::InvalidInput)?;
        if width == 0 || !records.len().is_multiple_of(width) {
            return Err(io::Error::new(
                ErrorKind::InvalidInput,
                "packed records require a nonzero width that divides the input",
            ));
        }
        let count = records.len() / width;
        if count > MAX_BATCH_RECORDS || records.len() > MAX_BATCH_BYTES {
            return Err(batch_limit());
        }
        let mut digests = Vec::with_capacity(count * 32);
        for record in records.chunks_exact(width) {
            digests.extend_from_slice(&Sha256::digest(record));
        }
        Ok(Bytes(digests))
    }
    fn gzip(&mut self, bytes: Bytes) -> Result<Bytes> {
        let size = u32::try_from(bytes.len()).map_err(|_| ErrorKind::InvalidInput)?;
        let len = limit_bytes(size)?;
        if let Some(encoder) = &mut self.gzip {
            encoder.reset();
        }
        let encoder = self
            .gzip
            .get_or_insert_with(|| Compress::new_gzip(Compression::default(), 15));
        let mut out = Vec::with_capacity(len + len / 8 + 128);
        let status = encoder
            .compress_vec(&bytes, &mut out, FlushCompress::Finish)
            .map_err(io::Error::other)?;
        if status != Status::StreamEnd || encoder.total_in() != u64::from(size) {
            return Err(io::Error::other("gzip stream did not finish"));
        }
        Ok(Bytes(out))
    }
    fn gunzip(&mut self, bytes: Bytes, limit: u32) -> Result<Bytes> {
        let limit = limit_bytes(limit)?;
        let mut decoded = Vec::new();
        MultiGzDecoder::new(bytes.as_ref())
            .take(limit as u64 + 1)
            .read_to_end(&mut decoded)?;
        if decoded.len() > limit {
            return Err(io::Error::new(
                ErrorKind::InvalidData,
                "decompressed data exceeds limit",
            ));
        }
        Ok(Bytes(decoded))
    }
    fn json_basenames(&mut self, text: String) -> Result<String> {
        prebind_util::basenames_json(&text)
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
    fn url_encode(&mut self, bytes: Bytes) -> Result<String> {
        Ok(percent_encode(&bytes, URL_ESCAPE).to_string())
    }
    fn url_decode(&mut self, text: String) -> Result<Bytes> {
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
        Ok(Bytes(percent_decode(bytes).collect()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn packed_and_batch_hashes_match_single_record_hashes_in_order() {
        let mut api = direct();
        let records: [&[u8]; 3] = [b"abc", b"xyz", b"abc"];
        let expected: Vec<_> = records
            .iter()
            .map(|record| api.sha256(record.to_vec().into()).unwrap())
            .collect();
        let batch = records
            .iter()
            .map(|record| record.to_vec().into())
            .collect();
        let packed = records.concat().into();
        assert_eq!(api.sha256_batch(batch).unwrap(), expected);
        assert_eq!(
            api.sha256_packed(packed, 3).unwrap().0,
            expected.into_iter().flat_map(Vec::from).collect::<Vec<_>>()
        );
        assert!(api.sha256_batch(vec![]).unwrap().is_empty());
        assert!(api
            .sha256_packed(Bytes::default(), u32::MAX)
            .unwrap()
            .is_empty());
        assert_eq!(
            api.sha256_batch(vec![Bytes::default()]).unwrap(),
            [api.sha256(Bytes::default()).unwrap()]
        );
    }

    #[test]
    fn batch_and_packed_hashes_enforce_count_byte_and_width_limits() {
        let mut api = direct();
        let packed = Bytes(vec![0; MAX_BATCH_BYTES]);
        assert_eq!(
            api.sha256_packed(packed, 64).unwrap().len(),
            MAX_BATCH_RECORDS * 32
        );
        assert_eq!(
            api.sha256_batch(vec![Bytes(vec![0; MAX_BATCH_BYTES])])
                .unwrap()
                .len(),
            1
        );
        for error in [
            api.sha256_batch(vec![Bytes::default(); MAX_BATCH_RECORDS + 1])
                .unwrap_err(),
            api.sha256_batch(vec![Bytes(vec![0; MAX_BATCH_BYTES]), Bytes(vec![1])])
                .unwrap_err(),
            api.sha256_packed(Bytes::default(), 0).unwrap_err(),
            api.sha256_packed(Bytes(vec![1, 2, 3]), 2).unwrap_err(),
            api.sha256_packed(Bytes(vec![1]), u32::MAX).unwrap_err(),
            api.sha256_packed(Bytes(vec![0; MAX_BATCH_RECORDS + 1]), 1)
                .unwrap_err(),
            api.sha256_packed(
                Bytes(vec![0; MAX_BATCH_BYTES + 1]),
                (MAX_BATCH_BYTES + 1) as u32,
            )
            .unwrap_err(),
        ] {
            assert_eq!(error.kind(), ErrorKind::InvalidInput);
        }
    }

    #[test]
    fn gzip_round_trips_with_bounds_and_rejects_corrupt_members() {
        let mut api = direct();
        let bytes = Bytes(vec![b'a'; MAX_BYTES as usize]);
        let compressed = api.gzip(bytes.clone()).unwrap();
        assert_eq!(api.gunzip(compressed.clone(), MAX_BYTES).unwrap(), bytes);
        assert_eq!(
            api.gunzip(compressed.clone(), MAX_BYTES - 1)
                .unwrap_err()
                .kind(),
            ErrorKind::InvalidData
        );
        assert_eq!(
            api.gunzip(compressed.clone(), MAX_BYTES + 1)
                .unwrap_err()
                .kind(),
            ErrorKind::InvalidInput
        );
        assert_eq!(
            api.gzip(Bytes(vec![0; MAX_BYTES as usize + 1]))
                .unwrap_err()
                .kind(),
            ErrorKind::InvalidInput
        );

        let mut damaged = compressed;
        let crc = damaged.len() - 8;
        damaged.0[crc] ^= 1;
        assert!(api.gunzip(damaged.clone(), MAX_BYTES).is_err());
        damaged.0.truncate(crc + 1);
        assert!(api.gunzip(damaged, MAX_BYTES).is_err());
        assert!(api.gunzip(Bytes(b"not gzip".to_vec()), MAX_BYTES).is_err());
    }

    #[test]
    fn gunzip_reads_standard_concatenated_members_and_empty_payloads() {
        let mut api = direct();
        let member = hex::decode("1f8b0800000000000203cb48cdc9c9070086a6103605000000").unwrap();
        assert_eq!(
            &*api
                .gunzip([member.clone(), member].concat().into(), 10)
                .unwrap(),
            b"hellohello"
        );
        let compressed = api.gzip(Bytes::default()).unwrap();
        assert!(api.gunzip(compressed, 0).unwrap().is_empty());
    }

    #[test]
    fn reused_compressor_writes_independent_members_before_and_after_a_limit_error() {
        let mut api = direct();
        let mut seed = 0x1234_5678u32;
        let incompressible: Vec<_> = (0..MAX_BYTES)
            .map(|_| {
                seed ^= seed << 13;
                seed ^= seed >> 17;
                seed ^= seed << 5;
                seed as u8
            })
            .collect();
        let check = |api: &mut CatalogDirect<Common>, payload: &[u8]| {
            let member = api.gzip(payload.to_vec().into()).unwrap();
            let mut decoded = Vec::new();
            MultiGzDecoder::new(member.as_ref())
                .read_to_end(&mut decoded)
                .unwrap();
            assert_eq!(decoded, payload);
            member.len()
        };
        check(&mut api, b"");
        assert!(check(&mut api, &incompressible) > incompressible.len());
        check(&mut api, b"a short payload");
        assert_eq!(
            api.gzip(Bytes(vec![0; MAX_BYTES as usize + 1]))
                .unwrap_err()
                .kind(),
            ErrorKind::InvalidInput
        );
        check(&mut api, b"after the limit error");
    }
}
