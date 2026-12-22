#![forbid(unsafe_code)]

mod archive;
mod compression;
pub mod contract;
#[cfg(test)]
mod tests;
mod text;
mod websocket;

use std::io::{self, Write};

use chrono::{DateTime, SecondsFormat, Utc};
use prebind::{Bytes, Result, Timestamp, Uuid};

use contract::{ByteStep, Toolbox, ToolboxService, UrlParts, XmlSummary};

const INPUT: usize = 256 * 1024;
const OUTPUT: usize = 384 * 1024;
const DEPTH: u32 = 48;
const ITEMS: usize = 8192;
const GZIP: usize = 128 * 1024;

fn bad(message: &'static str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidInput, message)
}

fn parse_error(error: impl std::fmt::Display) -> io::Error {
    let message = error.to_string();
    io::Error::new(
        io::ErrorKind::InvalidData,
        message.chars().take(256).collect::<String>(),
    )
}

fn bounded(size: usize, limit: usize) -> Result<()> {
    if size > limit {
        return Err(bad("Toolbox size limit exceeded"));
    }
    Ok(())
}

#[derive(Default)]
struct Limited(Vec<u8>);

impl Write for Limited {
    fn write(&mut self, bytes: &[u8]) -> Result<usize> {
        bounded(self.0.len().saturating_add(bytes.len()), OUTPUT)?;
        self.0.extend_from_slice(bytes);
        Ok(bytes.len())
    }

    fn flush(&mut self) -> Result<()> {
        Ok(())
    }
}

struct Adapters(prebind_common::Direct);

impl Toolbox for Adapters {
    fn csv_parse(&mut self, text: String) -> Result<Vec<Vec<String>>> {
        text::csv(&text)
    }
    fn markdown_render(&mut self, text: String) -> Result<String> {
        text::markdown(&text)
    }
    fn xml_summary(&mut self, text: String) -> Result<XmlSummary> {
        text::xml(&text)
    }
    fn html_text(&mut self, document: String) -> Result<String> {
        text::html(&document)
    }
    fn toml_to_json(&mut self, text: String) -> Result<String> {
        text::toml(&text)
    }
    fn url_parse(&mut self, text: String) -> Result<UrlParts> {
        let url = parsed_url(&text)?;
        Ok(UrlParts {
            scheme: url.scheme().into(),
            host: url.host_str().map(str::to_owned),
            port: url.port(),
            path: url.path().into(),
            query: url.query().map(str::to_owned),
            fragment: url.fragment().map(str::to_owned),
        })
    }
    fn url_resolve(&mut self, base: String, relative: String) -> Result<String> {
        bounded(relative.len(), 8192)?;
        let url = parsed_url(&base)?.join(&relative).map_err(parse_error)?;
        bounded(url.as_str().len(), 8192)?;
        Ok(url.into())
    }
    fn mime_guess(&mut self, extension: String) -> Result<Option<String>> {
        let extension = extension.strip_prefix('.').unwrap_or(&extension);
        if extension.is_empty()
            || extension.len() > 32
            || !extension.bytes().all(|b| b.is_ascii_alphanumeric())
        {
            return Err(bad("expected one short alphanumeric extension"));
        }
        Ok(mime_guess::from_ext(extension)
            .first_raw()
            .map(str::to_owned))
    }
    fn date_parse(&mut self, text: String) -> Result<Timestamp> {
        bounded(text.len(), 64)?;
        let date = DateTime::parse_from_rfc3339(&text).map_err(parse_error)?;
        let precision = text.split_once('.').map(|(_, fraction)| {
            fraction
                .bytes()
                .take_while(u8::is_ascii_digit)
                .skip(3)
                .any(|byte| byte != b'0')
        });
        if precision == Some(true) || date.timestamp_subsec_nanos() >= 1_000_000_000 {
            return Err(bad(
                "RFC3339 leap seconds and sub-millisecond precision are unsupported",
            ));
        }
        Ok(Timestamp(date.timestamp_millis()))
    }
    fn date_format(&mut self, value: Timestamp) -> Result<String> {
        let date = DateTime::<Utc>::from_timestamp_millis(value.0)
            .filter(|date| {
                chrono::Datelike::year(date) >= 0 && chrono::Datelike::year(date) <= 9999
            })
            .ok_or_else(|| bad("milliseconds outside RFC3339 year range"))?;
        Ok(date.to_rfc3339_opts(SecondsFormat::Millis, true))
    }
    fn uuid_parse(&mut self, text: String) -> Result<Uuid> {
        bounded(text.len(), 64)?;
        Ok(Uuid::from_bytes(
            *uuid::Uuid::parse_str(&text)
                .map_err(parse_error)?
                .as_bytes(),
        ))
    }
    fn uuid_canonicalize(&mut self, text: String) -> Result<String> {
        Ok(self.uuid_parse(text)?.to_string())
    }
    fn zstd_compress(&mut self, bytes: Bytes) -> Result<Bytes> {
        compression::zstd_compress(&bytes)
    }
    fn zstd_decompress(&mut self, bytes: Bytes, limit: u32) -> Result<Bytes> {
        compression::zstd_decompress(&bytes, limit)
    }
    fn brotli_compress(&mut self, bytes: Bytes) -> Result<Bytes> {
        compression::brotli_compress(&bytes)
    }
    fn brotli_decompress(&mut self, bytes: Bytes, limit: u32) -> Result<Bytes> {
        compression::brotli_decompress(&bytes, limit)
    }
    fn zip_list(&mut self, bytes: Bytes) -> Result<Vec<String>> {
        archive::zip(&bytes)
    }
    fn tar_list(&mut self, bytes: Bytes) -> Result<Vec<String>> {
        archive::tar(&bytes)
    }
    fn hex_encode(&mut self, bytes: Bytes) -> Result<String> {
        bounded(bytes.len(), OUTPUT / 2)?;
        self.0.hex_encode(bytes)
    }
    fn hex_decode(&mut self, text: String) -> Result<Bytes> {
        bounded(text.len(), INPUT)?;
        self.0.hex_decode(text)
    }
    fn blake3_digest(&mut self, bytes: Bytes) -> Result<Bytes> {
        bounded(bytes.len(), INPUT)?;
        Ok(blake3::hash(&bytes).as_bytes().to_vec().into())
    }
    fn gzip_compress(&mut self, bytes: Bytes) -> Result<Bytes> {
        bounded(bytes.len(), GZIP)?;
        self.0.gzip(bytes)
    }
    fn gzip_decompress(&mut self, bytes: Bytes, limit: u32) -> Result<Bytes> {
        compression::check(&bytes, limit)?;
        bounded(limit as usize, GZIP)?;
        self.0.gunzip(bytes, limit)
    }
    fn base64_encode(&mut self, bytes: Bytes) -> Result<String> {
        bounded(bytes.len(), INPUT)?;
        self.0.base64_encode(bytes)
    }
    fn base64_decode(&mut self, text: String) -> Result<Bytes> {
        bounded(text.len(), INPUT)?;
        self.0.base64_decode(text)
    }
    fn sha256_digest(&mut self, bytes: Bytes) -> Result<Bytes> {
        bounded(bytes.len(), INPUT)?;
        self.0.sha256(bytes)
    }
    fn json_normalize(&mut self, text: String) -> Result<String> {
        text::json(&text)
    }
    fn websocket_exchange(
        &mut self,
        endpoint: String,
        message: String,
        timeout_ms: u32,
    ) -> Result<String> {
        websocket::exchange(&endpoint, message, timeout_ms)
    }
    fn pipeline_bytes(&mut self, mut bytes: Bytes, steps: Vec<ByteStep>) -> Result<Bytes> {
        if !(1..=16).contains(&steps.len()) {
            return Err(bad("expected one to sixteen pipeline steps"));
        }
        bounded(bytes.len(), INPUT)?;
        let text = |bytes: Bytes| String::from_utf8(bytes.0).map_err(parse_error);
        for step in steps {
            bytes = match step {
                ByteStep::Gzip => self.gzip_compress(bytes)?,
                ByteStep::Gunzip => self.gzip_decompress(bytes, GZIP as u32)?,
                ByteStep::Zstd => self.zstd_compress(bytes)?,
                ByteStep::Unzstd => self.zstd_decompress(bytes, INPUT as u32)?,
                ByteStep::Brotli => self.brotli_compress(bytes)?,
                ByteStep::Unbrotli => self.brotli_decompress(bytes, INPUT as u32)?,
                ByteStep::Base64 => self.base64_encode(bytes)?.into_bytes().into(),
                ByteStep::Unbase64 => self.base64_decode(text(bytes)?)?,
                ByteStep::Hex => self.hex_encode(bytes)?.into_bytes().into(),
                ByteStep::Unhex => self.hex_decode(text(bytes)?)?,
                ByteStep::Sha256 => self.sha256_digest(bytes)?,
                ByteStep::Blake3 => self.blake3_digest(bytes)?,
            };
            bounded(bytes.len(), INPUT)?;
        }
        Ok(bytes)
    }
}

fn parsed_url(text: &str) -> Result<url::Url> {
    bounded(text.len(), 8192)?;
    let url = url::Url::parse(text).map_err(parse_error)?;
    bounded(url.as_str().len(), 8192)?;
    Ok(url)
}

fn main() -> Result<()> {
    prebind::serve(ToolboxService(Adapters(prebind_common::direct())))
}
