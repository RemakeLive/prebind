#![forbid(unsafe_code)]

use std::fs;
use std::io;
use std::process::{Command, Output};

fn app() -> Command {
    let mut command = Command::new(env!("CARGO_BIN_EXE_prebind-studio"));
    if cfg!(feature = "direct") {
        command
            .env_remove("PREBIND_STUDIO_PROVIDER")
            .env_remove("PREBIND_STUDIO_PIN");
    }
    if cfg!(any(feature = "direct", feature = "composed")) {
        command
            .env_remove("PREBIND_CATALOG_PROVIDER")
            .env_remove("PREBIND_CATALOG_PIN");
    }
    command
        .env_remove("PREBIND_WEBVIEW_PROVIDER")
        .env_remove("PREBIND_WEBVIEW_PIN")
        .env_remove("PREBIND_LIVE_V1_PROVIDER")
        .env_remove("PREBIND_LIVE_V2_PROVIDER");
    command
}

fn report(output: Output) -> prebind::Value {
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    prebind::serde_json::from_slice(&output.stdout).unwrap()
}

#[test]
#[cfg_attr(
    not(any(feature = "direct", feature = "composed")),
    ignore = "requires explicitly pinned Studio and catalog providers"
)]
#[cfg_attr(
    all(not(feature = "direct"), feature = "composed"),
    ignore = "requires an explicitly pinned Workbench provider"
)]
fn smoke_runs_headless_and_persists_history_without_overwriting_exports() -> io::Result<()> {
    let dir = tempfile::tempdir()?;
    let image = dir.path().join("custom.png");
    let db = dir.path().join("history.sqlite");
    let export = dir.path().join("preview.png.gz");
    fs::write(
        &image,
        include_bytes!("../../resources/fixtures/sample.png"),
    )?;
    let run = |export_path: bool| {
        let mut command = app();
        command
            .arg("--smoke")
            .arg("--db")
            .arg(&db)
            .arg("--input")
            .arg(&image);
        if export_path {
            command.arg("--export").arg(&export);
        }
        command.output()
    };
    let first = report(run(true)?);
    assert_eq!(first["name"], "custom.png");
    assert_eq!(first["width"], 192);
    assert_eq!(first["height"], 144);
    assert_eq!(first["history_rows"], 1);
    let archive = fs::read(&export)?;
    assert!(archive.starts_with(&[0x1f, 0x8b, 0x08]));
    assert_eq!(first["gzip_bytes"], archive.len());
    assert_eq!(&fs::read(&db)?[..16], b"SQLite format 3\0");
    let second = report(run(false)?);
    assert_eq!(second["history_rows"], 2);
    assert_eq!(first["gzip_bytes"], second["gzip_bytes"]);
    let duplicate = run(true)?;
    assert!(!duplicate.status.success());
    assert_eq!(archive, fs::read(export)?);
    Ok(())
}

#[test]
fn rejects_non_png_before_requiring_any_provider() -> io::Result<()> {
    let dir = tempfile::tempdir()?;
    let bad = dir.path().join("bad.png");
    fs::write(&bad, b"not an image")?;
    let output = app().arg("--smoke").arg("--input").arg(bad).output()?;
    assert!(!output.status.success());
    assert!(String::from_utf8_lossy(&output.stderr).contains("expected a bounded PNG"));
    Ok(())
}
