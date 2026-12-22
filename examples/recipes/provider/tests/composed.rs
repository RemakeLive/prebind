#![forbid(unsafe_code)]
#![cfg(feature = "composed")]

use std::path::Path;
use std::time::Duration;

use prebind::{Bytes, Result};
use prebind_studio_provider::{
    direct, Image, ImagePipeline, ImageStep, PreviewOutput, Studio, StudioClient,
};

const PNG: &[u8] = include_bytes!("../../../resources/fixtures/sample.png");

fn connect() -> Result<StudioClient> {
    let path = Path::new(env!("CARGO_BIN_EXE_prebind-studio-provider"));
    StudioClient::resolve(prebind::Runtime::spawn(
        path,
        &prebind::digest(path)?,
        Duration::from_secs(10),
    )?)
}

#[test]
fn one_pinned_contract_composes_ordinary_operations_and_a_typed_pipeline() -> Result<()> {
    let expected = exercise(&mut direct())?;
    assert_eq!(exercise(&mut connect()?)?, expected);
    Ok(())
}

fn exercise(api: &mut impl Studio) -> Result<PreviewOutput> {
    let mut image = Image::load(api, PNG.to_vec().into())?;
    image.resize(16, 12)?;
    image.blur(0.75)?;
    let png = image.encode()?;
    image.close()?;
    let gzip = api.gzip(png.clone())?;
    let output = ImagePipeline::load(PNG.to_vec().into())
        .resize(16, 12)
        .blur(0.75)
        .execute(api)?;
    assert_eq!(output, PreviewOutput { png, gzip });
    assert_eq!(
        api.gunzip(output.gzip.clone(), output.png.len().try_into().unwrap())?,
        output.png
    );

    let binary = Bytes(vec![0, 255]);
    assert_eq!(api.base64_encode(binary.clone())?, "AP8=");
    assert_eq!(api.base64_decode("AP8=".into())?, binary);
    let hash = api.sha256(b"abc".to_vec().into())?;
    assert_eq!(
        api.hex_encode(hash)?,
        "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
    );
    assert_eq!(
        api.json_basenames(r#"{"paths":["./example.png", "/"]}"#.into())?,
        r#"{"names":["example.png",null]}"#
    );
    Ok(output)
}

#[test]
fn preflight_rejects_invalid_plans_and_pipeline_slots_are_recycled() -> Result<()> {
    let mut api = connect()?;
    let mut ids = (0..prebind_resources::MAX_RESOURCES)
        .map(|_| api.image_load(PNG.to_vec().into()))
        .collect::<Result<Vec<_>>>()?;
    let png = || Bytes(PNG.to_vec());
    for (steps, expected) in [
        (
            vec![
                ImageStep::Blur(0.5),
                ImageStep::Resize {
                    width: 0,
                    height: 12,
                },
            ],
            "resize dimensions",
        ),
        (vec![ImageStep::Blur(0.0); 9], "eight steps"),
        (vec![ImageStep::Blur(8.0); 2], "work budget"),
        (vec![ImageStep::Blur(8.1)], "blur sigma"),
    ] {
        let err = api.image_pipeline(png(), steps).unwrap_err();
        assert!(err.to_string().contains(expected), "{err}");
    }
    assert!(api
        .image_pipeline(png(), vec![ImageStep::Blur(f32::NAN)])
        .is_err());
    assert!(direct()
        .image_pipeline(png(), vec![ImageStep::Blur(f32::NAN)])
        .is_err());
    assert!(api
        .image_pipeline(png(), vec![])
        .unwrap_err()
        .to_string()
        .contains("no available slots"));
    api.image_close(ids.pop().unwrap())?;

    let mut noisy = Vec::new();
    let mut state = 0x6a09e667u32;
    let pixels: Vec<_> = (0..256 * 256 * 4)
        .map(|_| {
            state ^= state << 13;
            state ^= state >> 17;
            state ^= state << 5;
            state as u8
        })
        .collect();
    image::ImageEncoder::write_image(
        image::codecs::png::PngEncoder::new(&mut noisy),
        &pixels,
        256,
        256,
        image::ExtendedColorType::Rgba8,
    )
    .map_err(std::io::Error::other)?;
    assert!(api
        .image_pipeline(noisy.into(), vec![])
        .unwrap_err()
        .to_string()
        .contains("128 KiB"));
    let invalid = Bytes(vec![0, 255]);
    assert!(api.image_pipeline(invalid, vec![]).is_err());
    for _ in 0..prebind_resources::MAX_RESOURCES + 1 {
        let output = ImagePipeline::load(png()).resize(8, 8).execute(&mut api)?;
        assert_eq!(&output.png[16..24], &[0, 0, 0, 8, 0, 0, 0, 8]);
    }
    for id in ids {
        api.image_close(id)?;
    }
    Ok(())
}
