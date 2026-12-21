use link::{Bytes, Result};

#[link::library(name = "media", version = 1)]
pub trait Media {
    fn media_pcm_to_flac(&mut self, pcm: Bytes, rate: u32, channels: u8) -> Result<Bytes>;
    fn media_gst_pcm_to_flac(&mut self, pcm: Bytes, rate: u32, channels: u8) -> Result<Bytes>;
    fn media_rgba_to_png(&mut self, rgba: Bytes, width: u32, height: u32) -> Result<Bytes>;
    fn media_rgba_to_video(
        &mut self,
        rgba: Bytes,
        width: u32,
        height: u32,
        fps: u32,
    ) -> Result<Bytes>;
}
