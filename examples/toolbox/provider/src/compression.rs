use std::io::{Cursor, Read};

use brotli_decompressor::BrotliDecoderParameter;
use prebind::{Bytes, Result};

use crate::{bounded, Limited, INPUT, OUTPUT};

pub fn check(bytes: &[u8], limit: u32) -> Result<()> {
    bounded(bytes.len(), OUTPUT)?;
    bounded(limit as usize, OUTPUT)
}

pub fn zstd_compress(bytes: &[u8]) -> Result<Bytes> {
    bounded(bytes.len(), INPUT)?;
    let mut writer = zstd::stream::write::Encoder::new(Limited::default(), 1)?;
    writer.window_log(20)?;
    std::io::copy(&mut Cursor::new(bytes), &mut writer)?;
    Ok(writer.finish()?.0.into())
}

pub fn zstd_decompress(bytes: &[u8], limit: u32) -> Result<Bytes> {
    check(bytes, limit)?;
    if bytes.is_empty() {
        return Err(crate::bad("empty Zstandard stream"));
    }
    let mut reader = zstd::stream::read::Decoder::new(bytes)?;
    reader.window_log_max(20)?;
    read_limit(reader, limit)
}

pub fn brotli_compress(bytes: &[u8]) -> Result<Bytes> {
    bounded(bytes.len(), INPUT)?;
    let reader = brotli::CompressorReader::new(bytes, 8192, 5, 18);
    read_limit(reader, OUTPUT as u32)
}

pub fn brotli_decompress(bytes: &[u8], limit: u32) -> Result<Bytes> {
    check(bytes, limit)?;
    if bytes.is_empty() {
        return Err(crate::bad("empty Brotli stream"));
    }
    // Standard Brotli permits at most a 24-bit window; disallow large-window extensions.
    let mut reader = brotli::Decompressor::new(bytes, 8192);
    if !reader.set_parameter(BrotliDecoderParameter::BROTLI_DECODER_PARAM_LARGE_WINDOW, 0) {
        return Err(crate::bad("cannot disable Brotli large window"));
    }
    read_limit(reader, limit)
}

fn read_limit(reader: impl Read, limit: u32) -> Result<Bytes> {
    let mut writer = Limited::default();
    std::io::copy(&mut reader.take(u64::from(limit) + 1), &mut writer)?;
    bounded(writer.0.len(), limit as usize)?;
    Ok(writer.0.into())
}
