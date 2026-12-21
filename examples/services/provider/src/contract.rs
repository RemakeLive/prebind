use link::{Bytes, Result};

/// Bounded local service operations; no external destinations or user paths.
#[link::library(name = "services", version = 1)]
pub trait Services {
    /// Echo the body through a disposable loopback-only HTTP endpoint.
    fn http_local_echo(&mut self, body: Bytes) -> Result<Bytes>;
    /// Sum groups of values in an isolated SQLite transaction.
    fn sqlx_group_totals(&mut self, values: Vec<i32>) -> Result<i64>;
    /// Fit a JPEG, PNG, or WebP inside the requested box and return PNG.
    fn photo_thumbnail(&mut self, data: Bytes, width: u32, height: u32) -> Result<Bytes>;
    /// Decode one PNG up to 256×256 to tightly packed, row-major RGBA8.
    fn photo_png_rgba(&mut self, png: Bytes) -> Result<Bytes>;
    /// Store one regular file in an in-memory ZIP.
    fn zip_pack(&mut self, name: String, data: Bytes) -> Result<Bytes>;
    /// Read one stored regular file from an in-memory ZIP, without extracting it.
    fn zip_read(&mut self, data: Bytes, name: String) -> Result<Bytes>;
    /// Decode WAV samples and return the largest absolute value. Does not play audio.
    fn audio_peak(&mut self, wav: Bytes) -> Result<f32>;
    /// Write a fixture in a private temporary directory and wait for its file event.
    fn notify_roundtrip(&mut self, data: Bytes) -> Result<bool>;
}
