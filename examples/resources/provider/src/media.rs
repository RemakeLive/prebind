use std::io::{self, Cursor, Write};

use hound::{SampleFormat, WavReader, WavSpec, WavWriter};
use image::{
    codecs::png::{PngDecoder, PngEncoder},
    DynamicImage, ExtendedColorType, ImageDecoder, ImageEncoder, Limits, RgbaImage,
};
use prebind::{Bytes, Result};

use crate::{input, invalid_data, MAX_BODY};

const MAX_AXIS: u32 = 1024;
const MAX_PIXELS: u64 = 256 * 1024;
const MAX_SAMPLES: u32 = 128 * 1024;

pub fn image_bytes(width: u32, height: u32) -> Result<usize> {
    let pixels = u64::from(width) * u64::from(height);
    if width > MAX_AXIS || height > MAX_AXIS || pixels == 0 || pixels > MAX_PIXELS {
        return Err(input(
            "image dimensions exceed 1024 per axis or 262144 total pixels",
        ));
    }
    Ok(pixels as usize * 4)
}

pub fn decode_png(
    png: Bytes,
    admit: impl FnOnce(usize) -> Result<()>,
) -> Result<(RgbaImage, usize)> {
    if png.len() > MAX_BODY {
        return Err(input("PNG input exceeds 512 KiB"));
    }
    let mut limits = Limits::default();
    limits.max_image_width = Some(MAX_AXIS);
    limits.max_image_height = Some(MAX_AXIS);
    limits.max_alloc = Some(4 * 1024 * 1024);
    let decoder =
        PngDecoder::with_limits(Cursor::new(png.as_ref()), limits).map_err(invalid_data)?;
    let (width, height) = decoder.dimensions();
    let bytes = image_bytes(width, height)?;
    admit(bytes)?;
    let image = DynamicImage::from_decoder(decoder)
        .map_err(invalid_data)?
        .into_rgba8();
    Ok((image, bytes))
}

pub fn encode_png(image: &RgbaImage) -> Result<Bytes> {
    struct Output(Vec<u8>);
    impl Write for Output {
        fn write(&mut self, bytes: &[u8]) -> Result<usize> {
            if bytes.len() > MAX_BODY - self.0.len() {
                return Err(invalid_data("PNG output exceeds 512 KiB"));
            }
            self.0.extend_from_slice(bytes);
            Ok(bytes.len())
        }
        fn flush(&mut self) -> Result<()> {
            Ok(())
        }
    }

    let mut out = Output(Vec::new());
    PngEncoder::new(&mut out)
        .write_image(
            image.as_raw(),
            image.width(),
            image.height(),
            ExtendedColorType::Rgba8,
        )
        .map_err(io::Error::other)?;
    Ok(Bytes(out.0))
}

pub struct Audio {
    spec: WavSpec,
    samples: Vec<i16>,
}

impl Audio {
    pub fn decode(wav: Bytes, admit: impl FnOnce(usize) -> Result<()>) -> Result<(Self, usize)> {
        if wav.len() > MAX_BODY {
            return Err(input("WAV input exceeds 512 KiB"));
        }
        let mut reader = WavReader::new(Cursor::new(wav.as_ref())).map_err(invalid_data)?;
        let spec = reader.spec();
        let count = reader.duration();
        if spec.channels != 1
            || spec.bits_per_sample != 16
            || spec.sample_format != SampleFormat::Int
            || !(8_000..=96_000).contains(&spec.sample_rate)
            || count > MAX_SAMPLES
        {
            return Err(input(
                "expected mono 16-bit PCM WAV, 8–96 kHz, with at most 131072 samples",
            ));
        }
        let bytes = count as usize * 2;
        if bytes > wav.len() {
            return Err(invalid_data("truncated WAV samples"));
        }
        admit(bytes)?;
        let mut samples = Vec::with_capacity(count as usize);
        for sample in reader.samples::<i16>() {
            samples.push(sample.map_err(invalid_data)?);
        }
        if samples.len() != count as usize {
            return Err(invalid_data("WAV sample count mismatch"));
        }
        Ok((Self { spec, samples }, bytes))
    }

    pub fn gain(&mut self, factor: f32) -> Result<()> {
        if !factor.is_finite() || !(0.0..=8.0).contains(&factor) {
            return Err(input("gain must be finite and between 0 and 8"));
        }
        for sample in &mut self.samples {
            *sample = (f32::from(*sample) * factor)
                .round()
                .clamp(f32::from(i16::MIN), f32::from(i16::MAX)) as i16;
        }
        Ok(())
    }

    pub fn encode(&self) -> Result<Bytes> {
        let mut out = Vec::with_capacity(44 + self.samples.len() * 2);
        let mut writer =
            WavWriter::new(Cursor::new(&mut out), self.spec).map_err(io::Error::other)?;
        for &sample in &self.samples {
            writer.write_sample(sample).map_err(io::Error::other)?;
        }
        writer.finalize().map_err(io::Error::other)?;
        Ok(Bytes(out))
    }
}
