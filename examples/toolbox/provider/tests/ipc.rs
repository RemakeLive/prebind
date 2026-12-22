#![forbid(unsafe_code)]

#[path = "../src/contract.rs"]
pub mod contract;

use std::io::{self, Cursor, Write};
use std::net::{Ipv4Addr, TcpListener};
use std::path::Path;
use std::thread;
use std::time::{Duration, Instant};

use contract::ToolboxClient;
use prebind::{Runtime, Timestamp};
use tungstenite::Message;

fn provider() -> io::Result<ToolboxClient> {
    let exe = Path::new(env!("CARGO_BIN_EXE_prebind-toolbox-provider"));
    ToolboxClient::resolve(Runtime::spawn(
        exe,
        &prebind::digest(exe)?,
        Duration::from_secs(8),
    )?)
}

#[test]
fn typed_catalog_matches_known_parser_and_encoder_results() -> io::Result<()> {
    let mut api = provider()?;
    assert_eq!(
        api.csv_parse_ref("quoted,\"a,b\"\nx,y\n")?,
        [["quoted", "a,b"], ["x", "y"]]
    );
    assert!(api
        .markdown_render_ref("**bold**\n\n<script>alert(1)</script>")?
        .contains("&lt;script&gt;"));
    let xml = api.xml_summary_ref("<root><leaf/>text</root>")?;
    assert_eq!(
        (
            xml.root.as_str(),
            xml.elements,
            xml.max_depth,
            xml.text_bytes
        ),
        ("root", 2, 2, 4)
    );
    assert_eq!(api.html_text_ref("<p>A &amp; B <b>C</b></p>")?, "A & B C");
    assert_eq!(api.toml_to_json_ref("value = [1,2]")?, "{\"value\":[1,2]}");
    assert_eq!(
        api.json_normalize_ref("{\"b\": 1, \"a\": null}")?,
        "{\"a\":null,\"b\":1}"
    );
    let parts = api.url_parse_ref("https://example.test:8080/a?q=1#f")?;
    assert_eq!(
        (parts.host.as_deref(), parts.port),
        (Some("example.test"), Some(8080))
    );
    assert_eq!(
        api.url_resolve_ref("https://example.test/a/b", "../c")?,
        "https://example.test/c"
    );
    assert_eq!(api.mime_guess_ref(".txt")?.as_deref(), Some("text/plain"));
    let pre = api.date_parse_ref("1970-01-01T02:29:59.999+02:30")?;
    assert_eq!(pre, Timestamp(-1));
    assert_eq!(api.date_format(pre)?, "1969-12-31T23:59:59.999Z");
    assert!(api
        .date_parse_ref("2022-01-01T00:00:00.00000000001Z")
        .is_err());
    assert!(api.date_parse_ref("2016-12-31T23:59:60Z").is_err());
    assert_eq!(
        api.uuid_canonicalize_ref("550E8400E29B41D4A716446655440000")?,
        "550e8400-e29b-41d4-a716-446655440000"
    );
    assert_eq!(
        api.uuid_parse_ref("550e8400-e29b-41d4-a716-446655440000")?
            .as_bytes()[0],
        0x55
    );
    assert_eq!(api.hex_encode_ref(&[0, 255])?, "00ff");
    assert_eq!(&*api.hex_decode_ref("00ff")?, &[0, 255]);
    assert_eq!(api.base64_encode_ref(b"abc")?, "YWJj");
    assert_eq!(&*api.base64_decode_ref("YWJj")?, b"abc");
    let digest = api.blake3_digest_ref(b"")?;
    assert_eq!(
        api.hex_encode_ref(&digest)?,
        "af1349b9f5f9a1a6a0404dea36dcc9499bcb25c9adc112b7cc9a93cae41f3262"
    );
    assert_eq!(api.sha256_digest_ref(b"x")?.len(), 32);
    use contract::ByteStep::*;
    let encoded = api.pipeline_bytes_ref(b"typed IPC", vec![Brotli, Base64])?;
    assert_eq!(
        api.pipeline_bytes(encoded, vec![Unbase64, Unbrotli])?
            .as_ref(),
        b"typed IPC"
    );
    assert!(api.pipeline_bytes_ref(&[255], vec![Unhex]).is_err());
    let blob = api.brotli_compress_ref(b"abc")?;
    assert!(api.brotli_decompress_ref(&blob, 2).is_err());
    assert_eq!(&*api.brotli_decompress_ref(&blob, 3)?, b"abc");
    let blob = api.zstd_compress_ref(b"abc")?;
    assert_eq!(&*api.zstd_decompress_ref(&blob, 3)?, b"abc");
    let blob = api.gzip_compress_ref(b"abc")?;
    assert_eq!(&*api.gzip_decompress_ref(&blob, 3)?, b"abc");
    let mut archive = tar::Builder::new(Vec::new());
    let mut header = tar::Header::new_ustar();
    header.set_mode(0o600);
    header.set_size(3);
    archive.append_data(&mut header, "file.txt", &b"tar"[..])?;
    assert_eq!(api.tar_list_ref(&archive.into_inner()?)?, ["file.txt"]);
    let mut archive = zip::ZipWriter::new(Cursor::new(Vec::new()));
    let options =
        zip::write::SimpleFileOptions::default().compression_method(zip::CompressionMethod::Stored);
    archive
        .start_file("file.txt", options)
        .map_err(io::Error::other)?;
    archive.write_all(b"zip")?;
    assert_eq!(
        api.zip_list_ref(&archive.finish().map_err(io::Error::other)?.into_inner())?,
        ["file.txt"]
    );
    assert!(api.tar_list_ref(b"truncated").is_err());
    assert!(api.zip_list_ref(b"truncated").is_err());
    assert!(api.csv_parse_ref("still,ready").is_ok());
    Ok(())
}

#[test]
fn websocket_dials_only_literal_loopback_and_releases_connection_after_timeout() -> io::Result<()> {
    let mut api = provider()?;
    for endpoint in [
        "ws://localhost:80/",
        "ws://127.1:80/",
        "ws://192.0.2.1:80/",
        "ws://127.0.0.1:0/",
        "ws://127.0.0.1:1/path",
        "wss://127.0.0.1:1/",
    ] {
        let error = api
            .websocket_exchange_ref(endpoint, "hello", 10)
            .unwrap_err()
            .to_string();
        assert!(
            error.contains("expected") || error.contains("requires"),
            "{error}"
        );
    }
    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0))?;
    listener.set_nonblocking(true)?;
    let endpoint = format!("ws://{}/", listener.local_addr()?);
    let handle = thread::spawn(move || -> io::Result<()> {
        for exchange in 0..2 {
            let end = Instant::now() + Duration::from_secs(3);
            let stream = loop {
                match listener.accept() {
                    Ok((stream, _)) => break stream,
                    Err(error)
                        if error.kind() == io::ErrorKind::WouldBlock && Instant::now() < end =>
                    {
                        thread::sleep(Duration::from_millis(2))
                    }
                    Err(error) => return Err(error),
                }
            };
            stream.set_nonblocking(false)?;
            stream.set_read_timeout(Some(Duration::from_secs(2)))?;
            stream.set_write_timeout(Some(Duration::from_secs(2)))?;
            let mut socket = tungstenite::accept(stream).map_err(io::Error::other)?;
            assert_eq!(
                socket.read().map_err(io::Error::other)?,
                Message::Text("hello".into())
            );
            if exchange == 0 {
                assert!(
                    socket.read().is_err(),
                    "peer closed once its deadline expired"
                );
            } else {
                socket
                    .send(Message::Text("world".into()))
                    .map_err(io::Error::other)?;
                assert!(matches!(socket.read(), Ok(Message::Close(_)) | Err(_)));
            }
        }
        Ok(())
    });
    let start = Instant::now();
    assert!(api.websocket_exchange_ref(&endpoint, "hello", 250).is_err());
    assert!(start.elapsed() < Duration::from_secs(2));
    assert_eq!(
        api.websocket_exchange_ref(&endpoint, "hello", 1500)?,
        "world"
    );
    handle.join().unwrap()?;
    Ok(())
}
