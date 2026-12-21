use std::io::{Cursor, Write};

use image::{DynamicImage, GenericImageView, ImageFormat};
use zip::{write::SimpleFileOptions, ZipWriter};

use super::*;

#[path = "../tests/fixtures/mod.rs"]
mod fixtures;

#[test]
fn photo_accepts_three_formats_and_rejects_dimensions_before_decoding() -> Result<()> {
    let mut api = Adapters::default();
    for format in [ImageFormat::Jpeg, ImageFormat::Png, ImageFormat::WebP] {
        let mut bytes = Cursor::new(Vec::new());
        DynamicImage::new_rgb8(40, 20)
            .write_to(&mut bytes, format)
            .map_err(external)?;
        let thumb = api.photo_thumbnail(bytes.into_inner().into(), 8, 8)?;
        assert_eq!(
            image::guess_format(&thumb).map_err(external)?,
            ImageFormat::Png
        );
        assert_eq!(
            image::load_from_memory(&thumb)
                .map_err(external)?
                .dimensions(),
            (8, 4)
        );
    }
    let mut bytes = Cursor::new(Vec::new());
    DynamicImage::new_rgb8(2049, 1)
        .write_to(&mut bytes, ImageFormat::Png)
        .map_err(external)?;
    assert!(api
        .photo_thumbnail(bytes.into_inner().into(), 8, 8)
        .is_err());
    assert!(api.photo_thumbnail(Bytes(vec![1, 2]), 257, 4).is_err());
    assert!(api.photo_thumbnail(Bytes(vec![1, 2]), 1, 4).is_err());
    Ok(())
}

#[test]
fn photo_decodes_bounded_static_png_to_exact_rgba() -> Result<()> {
    let pixels = [12, 34, 56, 78, 90, 123, 210, 0];
    let fixture = || -> Result<Vec<u8>> {
        let mut png = Cursor::new(Vec::new());
        DynamicImage::ImageRgba8(image::RgbaImage::from_raw(2, 1, pixels.to_vec()).unwrap())
            .write_to(&mut png, ImageFormat::Png)
            .map_err(external)?;
        Ok(png.into_inner())
    };
    let mut api = Adapters::default();
    let png = fixture()?;
    assert_eq!(api.photo_png_rgba(png.clone().into())?.as_ref(), pixels);
    let mut junk = png.clone();
    junk.push(0);
    let mut wrong_width = png.clone();
    wrong_width[16..20].copy_from_slice(&257_u32.to_be_bytes());
    let mut bad_crc = png.clone();
    bad_crc[29] ^= 1;
    let mut gif = png.clone();
    gif[..6].copy_from_slice(b"GIF89a");
    for bad in [
        gif,
        png[..png.len() - 12].to_vec(),
        junk,
        wrong_width,
        bad_crc,
        vec![0; MAX_BYTES + 1],
    ] {
        assert!(api.photo_png_rgba(bad.into()).is_err());
    }
    Ok(())
}

#[test]
fn strict_zip_rejects_unsafe_names_links_and_extra_entries() -> Result<()> {
    let mut api = Adapters::default();
    let zip = api.zip_pack("one.txt".into(), Bytes(vec![0, 1, 2]))?;
    assert_eq!(
        api.zip_read(zip.clone(), "one.txt".into())?.as_ref(),
        &[0, 1, 2]
    );
    assert!(api.zip_read(zip.clone(), "two.txt".into()).is_err());
    for name in ["../test", "/", "a\\b", "..", "", "ünicode"] {
        assert!(api.zip_pack(name.into(), Bytes(vec![0])).is_err());
        assert!(api.zip_read(zip.clone(), name.into()).is_err());
    }
    let options = SimpleFileOptions::default().compression_method(zip::CompressionMethod::Stored);
    let mut writer = ZipWriter::new(Cursor::new(Vec::new()));
    writer
        .add_symlink("one.txt", "target", options)
        .map_err(external)?;
    assert!(api
        .zip_read(
            writer.finish().map_err(external)?.into_inner().into(),
            "one.txt".into()
        )
        .is_err());
    let mut writer = ZipWriter::new(Cursor::new(Vec::new()));
    for name in ["one.txt", "two.txt"] {
        writer.start_file(name, options).map_err(external)?;
        writer.write_all(b"entry")?;
    }
    assert!(api
        .zip_read(
            writer.finish().map_err(external)?.into_inner().into(),
            "one.txt".into()
        )
        .is_err());
    let mut corrupt = zip.0;
    let content = 30 + "one.txt".len();
    corrupt[content] ^= 1;
    assert!(api.zip_read(corrupt.into(), "one.txt".into()).is_err());
    assert!(api
        .zip_pack("oversize.txt".into(), Bytes(vec![0; MAX_BYTES]))
        .is_err());
    Ok(())
}

#[test]
fn local_operations_and_bad_inputs_are_bounded() -> Result<()> {
    let mut api = Adapters::default();
    assert_eq!(
        api.http_local_echo(Bytes(vec![20; MAX_BYTES]))?.len(),
        MAX_BYTES
    );
    assert_eq!(
        api.sqlx_group_totals(vec![i32::MAX; MAX_VALUES])?,
        i64::from(i32::MAX) * 1024
    );
    assert_eq!(api.sqlx_group_totals(vec![])?, 0);
    assert!(api.sqlx_group_totals(vec![0; MAX_VALUES + 1]).is_err());
    assert!(api.notify_roundtrip(Bytes(vec![1, 0]))?);
    let over = Bytes(vec![0; MAX_BYTES + 1]);
    assert!(api.http_local_echo(over.clone()).is_err());
    assert!(api.notify_roundtrip(over.clone()).is_err());
    assert!(api.zip_read(over.clone(), "x".into()).is_err());
    assert!(api.photo_thumbnail(over.clone(), 1, 1).is_err());
    assert!(api.audio_peak(over).is_err());
    assert!(api.audio_peak(Bytes(b"not WAV".to_vec())).is_err());
    Ok(())
}

#[test]
fn malformed_wav_cannot_supply_out_of_range_metadata_or_partial_samples() -> Result<()> {
    let mut api = Adapters::default();
    let original = fixtures::wav();
    let peak = api.audio_peak(Bytes(original.clone()))?;
    assert_eq!(peak, 0.5);
    let mut wav = original.clone();
    wav.pop();
    assert!(api.audio_peak(wav.into()).is_err());
    let mut wav = original;
    wav[22..24].copy_from_slice(&0_u16.to_le_bytes());
    assert!(api.audio_peak(wav.into()).is_err());
    Ok(())
}
