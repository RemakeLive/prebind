use std::io::{self, Cursor, Write};

use image::{codecs::png::PngEncoder, ImageEncoder, ImageFormat, ImageReader, Limits};
use rodio::Decoder;

use crate::{bounded, external, invalid};

pub fn thumbnail(data: &[u8], width: u32, height: u32) -> io::Result<Vec<u8>> {
    if !(1..=256).contains(&width) || !(1..=256).contains(&height) {
        return Err(invalid("thumbnail width and height must each be 1–256"));
    }
    let format = image::guess_format(data).map_err(external)?;
    if !matches!(
        format,
        ImageFormat::Jpeg | ImageFormat::Png | ImageFormat::WebP
    ) {
        return Err(invalid("expected JPEG, PNG, or WebP"));
    }
    let mut reader = ImageReader::with_format(Cursor::new(data), format);
    let mut limits = Limits::default();
    limits.max_image_width = Some(2048);
    limits.max_image_height = Some(2048);
    limits.max_alloc = Some(32 * 1024 * 1024);
    reader.limits(limits);
    let image = reader
        .decode()
        .map_err(external)?
        .thumbnail(width, height)
        .into_rgba8();
    let mut output = Output::default();
    PngEncoder::new(&mut output)
        .write_image(
            image.as_raw(),
            image.width(),
            image.height(),
            image::ExtendedColorType::Rgba8,
        )
        .map_err(external)?;
    Ok(output.0)
}

#[derive(Default)]
struct Output(Vec<u8>);

impl Write for Output {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        bounded(self.0.len().saturating_add(buf.len()))?;
        self.0.extend_from_slice(buf);
        Ok(buf.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

pub fn peak(wav: &[u8]) -> io::Result<f32> {
    let samples = wav_samples(wav)?;
    let decoder = Decoder::new_wav(Cursor::new(wav.to_vec())).map_err(external)?;
    let mut peak = 0.0_f32;
    let mut count = 0;
    for sample in decoder.take(samples + 1) {
        count += 1;
        if count > samples || !sample.is_finite() {
            return Err(invalid("WAV has extra samples or a nonfinite sample"));
        }
        peak = peak.max(sample.abs());
    }
    if count != samples {
        return Err(invalid("WAV decoded sample count differs from its header"));
    }
    Ok(peak)
}

fn wav_samples(wav: &[u8]) -> io::Result<usize> {
    if !wav.starts_with(b"RIFF") || wav.get(8..12) != Some(b"WAVE") {
        return Err(invalid("expected a RIFF/WAVE stream"));
    }
    let declared = u32::from_le_bytes(wav[4..8].try_into().expect("RIFF header"));
    if u64::from(declared) + 8 != wav.len() as u64 {
        return Err(invalid("WAV size differs from its RIFF header"));
    }
    let mut input = &wav[12..];
    let mut format = None;
    let mut data = None;
    while !input.is_empty() {
        if input.len() < 8 {
            return Err(invalid("truncated WAV chunk header"));
        }
        let size = u32::from_le_bytes(input[4..8].try_into().expect("WAV chunk size")) as usize;
        let padded = size
            .checked_add(size & 1)
            .ok_or_else(|| invalid("WAV chunk size overflow"))?;
        if padded > input.len() - 8 {
            return Err(invalid("WAV chunk exceeds the input"));
        }
        match &input[..4] {
            b"fmt " if format.is_none() && data.is_none() && size >= 16 => {
                let header = &input[8..24];
                let word = |i| u16::from_le_bytes([header[i], header[i + 1]]);
                let encoding = word(0);
                let channels = word(2);
                let sample_rate =
                    u32::from_le_bytes(header[4..8].try_into().expect("WAV sample rate"));
                let bytes_per_second =
                    u32::from_le_bytes(header[8..12].try_into().expect("WAV byte rate"));
                let frame_bytes = word(12);
                let bits = word(14);
                if !matches!((encoding, bits), (1, 8 | 16 | 24 | 32) | (3, 32))
                    || !(1..=8).contains(&channels)
                    || !(1..=192_000).contains(&sample_rate)
                    || frame_bytes != channels * (bits / 8)
                    || bytes_per_second != sample_rate * u32::from(frame_bytes)
                {
                    return Err(invalid(
                        "unsupported WAV encoding or inconsistent sample metadata",
                    ));
                }
                format = Some((usize::from(frame_bytes), usize::from(bits / 8)));
            }
            b"data" if format.is_some() && data.is_none() => data = Some(size),
            b"fmt " | b"data" => {
                return Err(invalid("missing, duplicate, or unordered WAV metadata"))
            }
            _ => {}
        }
        input = &input[8 + padded..];
    }
    let (frame_bytes, sample_bytes) = format.ok_or_else(|| invalid("missing WAV format"))?;
    let data = data
        .filter(|&size| size != 0 && size % frame_bytes == 0)
        .ok_or_else(|| invalid("missing or incomplete WAV sample data"))?;
    Ok(data / sample_bytes)
}
