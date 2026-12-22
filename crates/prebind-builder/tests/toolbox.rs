#![forbid(unsafe_code)]

mod common;

use common::consumer_target;
use std::fs;
use std::io;
use std::process::{Command, Output};

fn success(output: Output) -> String {
    assert!(
        output.status.success(),
        "stdout:\n{}\nstderr:\n{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8(output.stdout).unwrap()
}

#[test]
fn prepared_toolbox_aliases_use_one_pin_and_thread_local_session() -> io::Result<()> {
    let temp = tempfile::tempdir()?;
    let root = temp.path().canonicalize()?;
    let project = root.join("toolbox-app");
    let cli = |args: &[&str], in_app| {
        Command::new(env!("CARGO_BIN_EXE_prebind-builder"))
            .current_dir(if in_app { &project } else { &root })
            .env("PREBIND_CACHE_DIR", root.join("cache"))
            .env("CARGO_TARGET_DIR", consumer_target())
            .env("CARGO_NET_OFFLINE", "true")
            .args(args)
            .output()
    };
    success(cli(&["new", "toolbox-app"], false)?);
    let prepared = success(cli(&["prepare", "csv"], true)?);
    assert!(prepared.contains("provider=toolbox"));
    success(cli(&["add", "csv"], true)?);
    let next = success(cli(&["prepare", "markdown"], true)?);
    assert!(next.contains("provider=toolbox"));
    assert!(
        !next.contains("provider_sha256="),
        "alias should reuse prepared provider"
    );
    success(cli(&["add", "markdown"], true)?);
    success(cli(&["prepare", "pipeline"], true)?);
    success(cli(&["add", "pipeline"], true)?);
    let metadata = fs::read_to_string(project.join("Cargo.toml"))?;
    assert!(metadata.contains("package.metadata.prebind.toolbox"));
    assert!(metadata.contains("csv_parse"));
    assert!(metadata.contains("markdown_render"));
    assert!(metadata.contains("pipeline_bytes"));
    assert!(!metadata.contains("package.metadata.prebind.csv"));
    assert!(!metadata.contains("package.metadata.prebind.markdown"));
    let info = success(cli(&["info", "csv"], true)?);
    assert!(info.contains("method=csv_parse"));
    assert!(info.contains("package_version=1.1.0"));
    assert!(!info.contains("method=markdown_render"));
    let fetch = cli(&["fetch", "markdown"], true)?;
    assert!(!fetch.status.success());
    assert!(String::from_utf8_lossy(&fetch.stderr).contains("explicit GitHub release settings"));
    let missing = cli(&["prepare", "not_an_adapter"], true)?;
    assert!(String::from_utf8_lossy(&missing.stderr).contains("PREBIND-E106"));
    fs::write(
        project.join("src/main.rs"),
        r#"
use prebind::prelude::*;
prebind::import!();

fn main() -> Result<()> {
    csv::with(|api| {
        assert_eq!(api.csv_parse_ref("name,value\n")?, [["name", "value"]]);
        assert_eq!(markdown::with(|_| Ok(())).unwrap_err().kind(), std::io::ErrorKind::WouldBlock);
        Ok(())
    })?;
    let rendered = markdown::with(|api| api.markdown_render_ref("**ready**"))?;
    assert!(rendered.contains("<strong>ready</strong>"));
    use pipeline::ByteStep::{Base64, Gzip, Gunzip, Unbase64};
    let compressed = pipeline::with(|api| api.pipeline_bytes_ref(b"one session", vec![Gzip, Base64]))?;
    let restored = pipeline::with(|api| api.pipeline_bytes(compressed, vec![Unbase64, Gunzip]))?;
    assert_eq!(restored.as_ref(), b"one session");
    csv::reset()?;
    println!("one Toolbox session for the prepared aliases");
    Ok(())
}
"#,
    )?;
    let run = success(cli(&["run"], true)?);
    assert!(run.contains("one Toolbox session"));
    assert!(success(cli(&["check"], true)?).contains("installation=verified"));
    Ok(())
}
