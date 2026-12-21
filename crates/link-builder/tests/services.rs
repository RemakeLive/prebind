#![forbid(unsafe_code)]

use std::fs;
use std::io;
use std::process::Command;

#[test]
fn prepared_services_aliases_run_from_a_micro_project() -> io::Result<()> {
    let temp = tempfile::tempdir()?;
    let root = temp.path().canonicalize()?;
    let app = root.join("client");
    let cli = |args: &[&str], in_app: bool| {
        let output = Command::new(env!("CARGO_BIN_EXE_link-builder"))
            .current_dir(if in_app { &app } else { &root })
            .env("CARGO_NET_OFFLINE", "true")
            .env("LINK_CACHE_DIR", root.join("cache"))
            .env("CARGO_TARGET_DIR", root.join("target"))
            .args(args)
            .output()?;
        assert!(
            output.status.success(),
            "{args:?}\n{}\n{}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        );
        Ok::<_, io::Error>(String::from_utf8_lossy(&output.stdout).into_owned())
    };
    cli(&["new", "client", "--profile", "micro"], false)?;
    for alias in ["photo", "localnet", "sqlx", "zipfile", "audio", "notify"] {
        let prepare = cli(&["prepare", alias], true)?;
        assert!(prepare.contains("provider=services"));
        assert_eq!(prepare.contains("provider_sha256="), alias == "photo");
    }
    cli(
        &[
            "add", "photo", "localnet", "sqlx", "zipfile", "audio", "notify", "services",
        ],
        true,
    )?;
    let info = cli(&["info", "photo"], true)?;
    assert!(info.contains("package_version=1.1.0"));
    assert!(info.contains("method=photo_thumbnail"));
    assert!(info.contains("method=photo_png_rgba"));
    assert!(!info.contains("method=http_local_echo"));
    fs::write(
        app.join("src/sample.png"),
        include_bytes!("../../../examples/resources/fixtures/sample.png"),
    )?;
    fs::write(
        app.join("src/main.rs"),
        r#"
include!("../.link/modules.rs");
fn main() -> link::Result<()> {
    let photo = include_bytes!("sample.png");
    photo::with(|api| {
        let thumbnail = api.photo_thumbnail_ref(photo, 2, 2)?;
        assert!(thumbnail.starts_with(b"\x89PNG\r\n\x1a\n"));
        assert!(api.photo_thumbnail_ref(photo, 257, 2).is_err());
        let pixel = b"\x89PNG\r\n\x1a\n\x00\x00\x00\x0dIHDR\x00\x00\x00\x01\x00\x00\x00\x01\x08\x06\x00\x00\x00\x1f\x15\xc4\x89\x00\x00\x00\x0dIDAT\x78\x9c\x63\x60\x64\x62\x4e\x01\x00\x00\x79\x00\x6b\x1e\x6d\x9b\x27\x00\x00\x00\x00IEND\xae\x42\x60\x82";
        assert_eq!(&api.photo_png_rgba_ref(pixel)?[..], &[1, 2, 3, 100]);
        assert!(api.photo_png_rgba_ref(&pixel[..pixel.len() - 12]).is_err());
        assert!(api.photo_png_rgba_ref(b"not a PNG").is_err());
        assert_eq!(localnet::with(|_| Ok(())).unwrap_err().kind(), std::io::ErrorKind::WouldBlock);
        Ok(())
    })?;
    let echoed = localnet::with(|api| api.http_local_echo_ref(b"micro"))?;
    assert_eq!(&echoed[..], b"micro");
    assert_eq!(sqlx::with(|api| api.sqlx_group_totals(vec![-1, 4, 4]))?, 7);
    let archive = zipfile::with(|api| api.zip_pack_ref("one.txt", b"bounded"))?;
    assert_eq!(&zipfile::with(|api| api.zip_read_ref(&archive, "one.txt"))?[..], b"bounded");
    assert!(audio::with(|api| api.audio_peak_ref(b"not WAV")).is_err());
    assert!(notify::with(|api| api.notify_roundtrip_ref(b"watched"))?);
    println!("prepared Micro Services passed");
    Ok(())
}
"#,
    )?;
    assert!(cli(&["run"], true)?.contains("prepared Micro Services passed"));
    assert!(cli(&["check"], true)?.contains("installation=verified"));
    Ok(())
}
