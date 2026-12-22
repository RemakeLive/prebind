#![forbid(unsafe_code)]

mod contract;
mod engine;
mod pdf;
#[cfg(test)]
mod tests;

use std::io::{self, ErrorKind};

use prebind::{Bytes, Result};

use contract::{Media, MediaService};
use engine::{Engine, Format, Tool};

const MAX_INPUT: usize = 256 * 1024;

#[derive(Default)]
struct Provider {
    ffmpeg: Engine,
    gstreamer: Engine,
    pdfium: pdf::Session,
    opencv: Engine,
}

impl Media for Provider {
    fn media_pcm_to_flac(&mut self, pcm: Bytes, rate: u32, channels: u8) -> Result<Bytes> {
        validate_pcm(&pcm, rate, channels)?;
        self.ffmpeg.convert(pcm, Format::Flac { rate, channels })
    }

    fn media_gst_pcm_to_flac(&mut self, pcm: Bytes, rate: u32, channels: u8) -> Result<Bytes> {
        validate_pcm(&pcm, rate, channels)?;
        self.gstreamer
            .convert(pcm, Format::GstFlac { rate, channels })
    }

    fn media_rgba_to_png(&mut self, rgba: Bytes, width: u32, height: u32) -> Result<Bytes> {
        if !bounded(&rgba) || Some(rgba.len()) != frame_bytes(width, height) {
            return Err(invalid("expected exactly one bounded packed RGBA8 frame"));
        }
        self.ffmpeg.convert(rgba, Format::Png { width, height })
    }

    fn media_rgba_to_video(
        &mut self,
        rgba: Bytes,
        width: u32,
        height: u32,
        fps: u32,
    ) -> Result<Bytes> {
        if !bounded(&rgba)
            || !(1..=60).contains(&fps)
            || !frame_bytes(width, height).is_some_and(|size| {
                rgba.len().is_multiple_of(size) && (1..=120).contains(&(rgba.len() / size))
            })
        {
            return Err(invalid(
                "expected 1–120 bounded packed RGBA8 frames at 1–60 fps",
            ));
        }
        self.ffmpeg
            .convert(rgba, Format::Matroska { width, height, fps })
    }

    fn media_pdf_page_count(&mut self, pdf: Bytes) -> Result<u32> {
        self.pdfium.page_count(&pdf)
    }

    fn media_pdf_render_rgba(
        &mut self,
        pdf: Bytes,
        page: u32,
        width: u32,
        height: u32,
    ) -> Result<Bytes> {
        self.pdfium.render(&pdf, page, width, height).map(Bytes)
    }

    fn media_opencv_canny(
        &mut self,
        rgba: Bytes,
        width: u32,
        height: u32,
        low: u8,
        high: u8,
    ) -> Result<Bytes> {
        if !(1..=256).contains(&width)
            || !(1..=256).contains(&height)
            || rgba.len() != (width * height * 4) as usize
            || low >= high
        {
            return Err(invalid(
                "expected one packed 1–256 pixel RGBA8 frame with ordered Canny thresholds",
            ));
        }
        self.opencv.convert(
            rgba,
            Format::Canny {
                width,
                height,
                low,
                high,
            },
        )
    }
}

fn validate_pcm(pcm: &Bytes, rate: u32, channels: u8) -> Result<()> {
    if !bounded(pcm)
        || !(8_000..=96_000).contains(&rate)
        || !matches!(channels, 1 | 2)
        || !pcm.len().is_multiple_of(2 * usize::from(channels))
    {
        return Err(invalid(
            "expected bounded, aligned s16le PCM (mono/stereo at 8000–96000 Hz)",
        ));
    }
    Ok(())
}

fn frame_bytes(width: u32, height: u32) -> Option<usize> {
    ((1..=512).contains(&width) && (1..=512).contains(&height))
        .then(|| width * height * 4)
        .map(|bytes| bytes as usize)
}

fn bounded(data: &Bytes) -> bool {
    (1..=MAX_INPUT).contains(&data.len())
}

fn invalid(message: &'static str) -> io::Error {
    io::Error::new(ErrorKind::InvalidInput, message)
}

fn main() -> Result<()> {
    prebind::serve(MediaService(Provider {
        ffmpeg: Engine::configured(Tool::Ffmpeg),
        gstreamer: Engine::configured(Tool::GStreamer),
        pdfium: pdf::Session::configured(),
        opencv: Engine::configured(Tool::OpenCv),
    }))
}
