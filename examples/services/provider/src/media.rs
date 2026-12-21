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

pub fn png_rgba(png: &[u8]) -> io::Result<Vec<u8>> {
    bounded(png.len())?;
    if !png.starts_with(b"\x89PNG\r\n\x1a\n\x00\x00\x00\rIHDR") || png.len() < 33 {
        return Err(invalid("expected a PNG header"));
    }
    let width = u32::from_be_bytes(png[16..20].try_into().expect("PNG width"));
    let height = u32::from_be_bytes(png[20..24].try_into().expect("PNG height"));
    if !(1..=256).contains(&width) || !(1..=256).contains(&height) {
        return Err(invalid("PNG width and height must each be 1–256"));
    }
    bounded(width as usize * height as usize * 4)?;
    let mut chunks = &png[8..];
    let mut first = true;
    loop {
        if chunks.len() < 12 {
            return Err(invalid("incomplete PNG"));
        }
        let size = u32::from_be_bytes(chunks[..4].try_into().expect("PNG chunk size")) as usize;
        if size > chunks.len() - 12 {
            return Err(invalid("truncated PNG chunk"));
        }
        let (chunk, rest) = chunks.split_at(12 + size);
        let (data, crc) = chunk[4..].split_at(4 + size);
        if crc32fast::hash(data).to_be_bytes() != crc {
            return Err(invalid("incorrect PNG chunk checksum"));
        }
        match &chunks[4..8] {
            b"IHDR" if first => (),
            b"IEND" if size == 0 && rest.is_empty() => break,
            b"IEND" | b"IHDR" | b"acTL" | b"fcTL" | b"fdAT" => {
                return Err(invalid("expected a single complete PNG image"));
            }
            _ => (),
        }
        first = false;
        chunks = rest;
    }
    let mut reader = ImageReader::with_format(Cursor::new(png), ImageFormat::Png);
    let mut limits = Limits::default();
    limits.max_image_width = Some(256);
    limits.max_image_height = Some(256);
    limits.max_alloc = Some(8 * 1024 * 1024);
    reader.limits(limits);
    let image = reader.decode().map_err(external)?.into_rgba8();
    bounded(image.as_raw().len())?;
    Ok(image.into_raw())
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
    let samples = wav_samples(wav)?.samples;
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

pub(crate) struct Wav {
    pub encoding: u16,
    pub bits: u16,
    pub channels: u16,
    pub sample_rate: u32,
    pub samples: usize,
}

pub(crate) fn wav_samples(wav: &[u8]) -> io::Result<Wav> {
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
                format = Some((
                    Wav {
                        encoding,
                        bits,
                        channels,
                        sample_rate,
                        samples: 0,
                    },
                    usize::from(frame_bytes),
                ));
            }
            b"data" if format.is_some() && data.is_none() => data = Some(size),
            b"fmt " | b"data" => {
                return Err(invalid("missing, duplicate, or unordered WAV metadata"))
            }
            _ => {}
        }
        input = &input[8 + padded..];
    }
    let (mut format, frame_bytes) = format.ok_or_else(|| invalid("missing WAV format"))?;
    let data = data
        .filter(|&size| size != 0 && size % frame_bytes == 0)
        .ok_or_else(|| invalid("missing or incomplete WAV sample data"))?;
    format.samples = data / usize::from(format.bits / 8);
    Ok(format)
}
