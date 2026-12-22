use std::io::{Cursor, Read, Write};

use super::*;

#[test]
fn byte_pipeline_roundtrips_and_stops_at_the_first_invalid_step() -> Result<()> {
    use ByteStep::*;
    let mut toolbox = Adapters(prebind_common::direct());
    let input = Bytes([0, 1, 2, 255, 3].repeat(8000));
    let encoded = toolbox.pipeline_bytes(input.clone(), vec![Gzip, Base64, Zstd, Brotli, Hex])?;
    let decoded =
        toolbox.pipeline_bytes(encoded, vec![Unhex, Unbrotli, Unzstd, Unbase64, Gunzip])?;
    assert_eq!(decoded, input);
    let sha = toolbox.sha256_digest(input.clone())?;
    assert_eq!(
        toolbox.pipeline_bytes(input.clone(), vec![Sha256, Blake3])?,
        toolbox.blake3_digest(sha)?,
    );
    assert!(toolbox.pipeline_bytes(input.clone(), vec![]).is_err());
    assert!(toolbox.pipeline_bytes(input, vec![Hex; 17]).is_err());
    assert!(toolbox
        .pipeline_bytes(Bytes(vec![255]), vec![Unbase64, Blake3])
        .is_err());
    assert!(toolbox
        .pipeline_bytes(Bytes(b"no gzip".to_vec()), vec![Gunzip, Hex])
        .is_err());
    assert!(toolbox
        .pipeline_bytes(Bytes(vec![0; INPUT]), vec![Base64, Unbase64])
        .is_err());
    let compressed = zstd::stream::encode_all(&vec![0; INPUT + 1][..], 1)?;
    assert!(toolbox
        .pipeline_bytes(compressed.into(), vec![Unzstd, Sha256])
        .is_err());
    Ok(())
}

#[test]
fn structured_input_budgets_reject_before_returning_values() -> Result<()> {
    let over = "<r>".repeat(DEPTH as usize + 1) + &"</r>".repeat(DEPTH as usize + 1);
    assert!(text::xml(&over).is_err());
    for bad in [
        "<!DOCTYPE r><r/>",
        "<r>&amp;</r>",
        "<r a='&amp;'/>",
        "<r><b></r>",
        "<r/><s/>",
        "<r>",
    ] {
        assert!(text::xml(bad).is_err(), "{bad}");
    }
    assert_eq!(text::xml("<r><b />xyz</r>")?.text_bytes, 3);
    assert!(text::csv(&"x\n".repeat(1025)).is_err());
    assert!(text::csv("x,y\nx\n").is_err());
    assert!(text::toml("value = nan").is_err());
    assert!(text::json(&format!("{}0{}", "[".repeat(60), "]".repeat(60))).is_err());
    assert!(text::html(&"x".repeat(INPUT + 1)).is_err());
    assert!(text::markdown(&"&".repeat(INPUT)).is_err());
    assert_eq!(text::html("a<script>wrong</script> <b>b</b>")?, "a b");
    Ok(())
}

fn zip_fixture(name: &str, link: bool) -> Result<Vec<u8>> {
    let mut archive = zip::ZipWriter::new(Cursor::new(Vec::new()));
    let options =
        zip::write::SimpleFileOptions::default().compression_method(zip::CompressionMethod::Stored);
    if link {
        archive
            .add_symlink(name, "elsewhere", options)
            .map_err(parse_error)?;
    } else {
        archive.start_file(name, options).map_err(parse_error)?;
        archive.write_all(b"body")?;
    }
    Ok(archive.finish().map_err(parse_error)?.into_inner())
}

#[test]
fn archives_only_list_bounded_regular_names() -> Result<()> {
    assert_eq!(
        archive::zip(&zip_fixture("inside/x.txt", false)?)?,
        ["inside/x.txt"]
    );
    for name in [
        "../outside",
        "/absolute",
        "C:/absolute",
        "d\\outside",
        "dir/../a",
    ] {
        assert!(archive::zip(&zip_fixture(name, false)?).is_err(), "{name}");
    }
    assert!(archive::zip(&zip_fixture("prebind", true)?).is_err());
    let mut zip = zip::ZipWriter::new(Cursor::new(Vec::new()));
    let options =
        zip::write::SimpleFileOptions::default().compression_method(zip::CompressionMethod::Stored);
    for number in 0..257 {
        zip.start_file(format!("{number}"), options)
            .map_err(parse_error)?;
    }
    assert!(archive::zip(&zip.finish().map_err(parse_error)?.into_inner()).is_err());

    let mut builder = tar::Builder::new(Vec::new());
    let mut file = tar::Header::new_ustar();
    file.set_mode(0o600);
    file.set_size(1);
    builder.append_data(&mut file, "file", &b"a"[..])?;
    let bytes = builder.into_inner()?;
    assert_eq!(archive::tar(&bytes)?, ["file"]);
    assert!(archive::tar(&bytes[..512]).is_err());
    let mut builder = tar::Builder::new(Vec::new());
    let mut link = tar::Header::new_ustar();
    link.set_entry_type(tar::EntryType::Symlink);
    link.set_mode(0o600);
    link.set_size(0);
    builder.append_link(&mut link, "prebind", "file")?;
    assert!(archive::tar(&builder.into_inner()?).is_err());
    Ok(())
}

#[test]
fn compressed_outputs_are_bounded_and_errors_leave_adapter_usable() -> Result<()> {
    let mut api = Adapters(prebind_common::direct());
    for (compress, decompress, cap) in [
        (
            Adapters::zstd_compress as fn(&mut Adapters, Bytes) -> Result<Bytes>,
            Adapters::zstd_decompress as fn(&mut Adapters, Bytes, u32) -> Result<Bytes>,
            INPUT,
        ),
        (
            Adapters::brotli_compress,
            Adapters::brotli_decompress,
            INPUT,
        ),
        (Adapters::gzip_compress, Adapters::gzip_decompress, GZIP),
    ] {
        let input = vec![41; cap];
        let mut encoded = compress(&mut api, input.clone().into())?;
        assert!(decompress(&mut api, encoded.clone(), 1024).is_err());
        assert_eq!(&*decompress(&mut api, encoded.clone(), cap as u32)?, &input);
        encoded.0.truncate(encoded.len() / 2);
        assert!(decompress(&mut api, encoded, cap as u32).is_err());
        let empty = compress(&mut api, Bytes::default())?;
        assert!(decompress(&mut api, empty, 0)?.is_empty());
        assert!(compress(&mut api, vec![0; cap + 1].into()).is_err());
    }
    Ok(())
}

#[test]
fn brotli_rejects_a_valid_large_window_stream_and_accepts_standard_brotli() -> Result<()> {
    let input = b"Brotli strict window regression";
    let limit = input.len() as u32;
    let options = brotli::enc::BrotliEncoderParams {
        quality: 5,
        lgwin: 25,
        large_window: true,
        ..Default::default()
    };
    let mut large = Vec::new();
    brotli::CompressorReader::with_params(&input[..], 8192, &options).read_to_end(&mut large)?;
    let mut permissive = brotli::Decompressor::new(large.as_slice(), 8192);
    let mut decoded = Vec::new();
    permissive.read_to_end(&mut decoded)?;
    assert_eq!(decoded, input);
    assert!(compression::brotli_decompress(&large, limit).is_err());

    let standard = compression::brotli_compress(input)?;
    assert_eq!(&*compression::brotli_decompress(&standard, limit)?, input);
    Ok(())
}
