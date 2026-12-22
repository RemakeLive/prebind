use prebind::{Bytes, Result, Timestamp, Uuid};

#[prebind::data]
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct XmlSummary {
    pub root: String,
    pub elements: u32,
    pub max_depth: u32,
    pub text_bytes: u32,
}

#[prebind::data]
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct UrlParts {
    pub scheme: String,
    pub host: Option<String>,
    pub port: Option<u16>,
    pub path: String,
    pub query: Option<String>,
    pub fragment: Option<String>,
}

/// One operation in a bounded byte pipeline.
#[prebind::data]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ByteStep {
    Gzip,
    Gunzip,
    Zstd,
    Unzstd,
    Brotli,
    Unbrotli,
    Base64,
    Unbase64,
    Hex,
    Unhex,
    Sha256,
    Blake3,
}

/// Bounded parsers, encoders and local protocol adapters.
#[prebind::library(name = "toolbox", version = 1)]
pub trait Toolbox {
    fn csv_parse(&mut self, text: String) -> Result<Vec<Vec<String>>>;
    fn markdown_render(&mut self, text: String) -> Result<String>;
    fn xml_summary(&mut self, text: String) -> Result<XmlSummary>;
    fn html_text(&mut self, document: String) -> Result<String>;
    fn toml_to_json(&mut self, text: String) -> Result<String>;
    fn url_parse(&mut self, text: String) -> Result<UrlParts>;
    fn url_resolve(&mut self, base: String, relative: String) -> Result<String>;
    fn mime_guess(&mut self, extension: String) -> Result<Option<String>>;
    fn date_parse(&mut self, text: String) -> Result<Timestamp>;
    fn date_format(&mut self, value: Timestamp) -> Result<String>;
    fn uuid_parse(&mut self, text: String) -> Result<Uuid>;
    fn uuid_canonicalize(&mut self, text: String) -> Result<String>;
    fn zstd_compress(&mut self, bytes: Bytes) -> Result<Bytes>;
    fn zstd_decompress(&mut self, bytes: Bytes, limit: u32) -> Result<Bytes>;
    fn brotli_compress(&mut self, bytes: Bytes) -> Result<Bytes>;
    fn brotli_decompress(&mut self, bytes: Bytes, limit: u32) -> Result<Bytes>;
    fn zip_list(&mut self, archive: Bytes) -> Result<Vec<String>>;
    fn tar_list(&mut self, archive: Bytes) -> Result<Vec<String>>;
    fn hex_encode(&mut self, bytes: Bytes) -> Result<String>;
    fn hex_decode(&mut self, text: String) -> Result<Bytes>;
    fn blake3_digest(&mut self, bytes: Bytes) -> Result<Bytes>;
    fn gzip_compress(&mut self, bytes: Bytes) -> Result<Bytes>;
    fn gzip_decompress(&mut self, bytes: Bytes, limit: u32) -> Result<Bytes>;
    fn base64_encode(&mut self, bytes: Bytes) -> Result<String>;
    fn base64_decode(&mut self, text: String) -> Result<Bytes>;
    fn sha256_digest(&mut self, bytes: Bytes) -> Result<Bytes>;
    fn json_normalize(&mut self, text: String) -> Result<String>;
    /// Exchange one bounded text message at `ws://IP:PORT/` on loopback only.
    fn websocket_exchange(
        &mut self,
        endpoint: String,
        message: String,
        timeout_ms: u32,
    ) -> Result<String>;
    /// Apply one to sixteen operations in order, stopping at the first error.
    fn pipeline_bytes(&mut self, bytes: Bytes, steps: Vec<ByteStep>) -> Result<Bytes>;
}
