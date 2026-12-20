#![forbid(unsafe_code)]

use std::fs;
use std::io;
use std::path::Path;
use std::process::{Command, Output};

fn success(output: Output) -> Vec<u8> {
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    output.stdout
}

#[test]
fn cli_exports_and_compiles_a_standalone_consumer_offline() -> io::Result<()> {
    let example = Path::new(env!("CARGO_MANIFEST_DIR"));
    let workspace = example.join("../..").canonicalize()?;
    let target = workspace.join("target");
    fs::create_dir_all(&target)?;
    let scratch = tempfile::Builder::new()
        .prefix("portable-cli.")
        .tempdir_in(target)?;
    let host = scratch.path().join("build");
    let cargo = std::env::var_os("CARGO").unwrap_or_else(|| "cargo".into());
    let mut build = Command::new(&cargo);
    build.current_dir(&workspace).env("CARGO_TARGET_DIR", &host);
    success(
        build
            .args([
                "build",
                "--locked",
                "--offline",
                "-j2",
                "-p",
                "link-builder",
            ])
            .output()?,
    );
    let cli = host
        .join("debug")
        .join(format!("link-builder{}", std::env::consts::EXE_SUFFIX));
    let command = |action: &str| {
        let mut command = Command::new(&cli);
        command.current_dir(&workspace).arg(action);
        command
    };

    let artifact = scratch.path().join("users.json");
    let source = example.join("src/lib.rs");
    let exported = success(
        command("export")
            .arg(&source)
            .args(["Users", "1.0.0"])
            .output()?,
    );
    assert_eq!(
        exported,
        success(
            command("export")
                .arg(&source)
                .args(["Users", "1.0.0"])
                .output()?
        )
    );
    assert_eq!(
        link::serde_json::from_slice::<link::Value>(&exported)?,
        link::serde_json::from_slice::<link::Value>(include_bytes!("../users.golden.json"))?,
    );
    fs::write(&artifact, &exported)?;
    success(command("test").arg(&artifact).output()?);
    let provider = Path::new(env!("CARGO_BIN_EXE_link-portable-example"));
    let pin = link::digest(provider)?;
    success(
        command("test")
            .arg(&artifact)
            .arg(provider)
            .arg(&pin)
            .output()?,
    );
    assert!(!command("test")
        .arg(&artifact)
        .arg(provider)
        .arg("0".repeat(64))
        .output()?
        .status
        .success());

    let changed = scratch.path().join("changed.json");
    let mut model: link::Value = link::serde_json::from_slice(&exported)?;
    model["methods"][0]["params"]
        .as_array_mut()
        .unwrap()
        .swap(0, 1);
    fs::write(&changed, link::serde_json::to_vec(&model)?)?;
    let diff = command("diff").arg(&artifact).arg(&changed).output()?;
    assert!(!diff.status.success());
    assert!(String::from_utf8_lossy(&diff.stdout)
        .contains("breaking: method signature or argument order changed: lookup"));
    model["methods"][0]["output"] = link::json!({"kind": "primitive", "shape": "u64"});
    fs::write(&changed, link::serde_json::to_vec(&model)?)?;
    let mismatch = command("test")
        .arg(&changed)
        .arg(provider)
        .arg(&pin)
        .output()?;
    assert!(!mismatch.status.success());
    assert!(String::from_utf8_lossy(&mismatch.stderr).contains("signature mismatch: lookup"));

    let bindings = scratch.path().join("users.rs");
    fs::write(
        &bindings,
        success(command("generate").arg(&artifact).output()?),
    )?;
    fs::create_dir(scratch.path().join("src"))?;
    fs::write(
        scratch.path().join("Cargo.toml"),
        include_str!("../consumer/Cargo.toml").replace("../../../crates/link", "../../crates/link"),
    )?;
    fs::write(
        scratch.path().join("Cargo.lock"),
        include_bytes!("../consumer/Cargo.lock"),
    )?;
    fs::write(
        scratch.path().join("src/main.rs"),
        include_bytes!("../consumer/src/main.rs"),
    )?;
    let output = success(
        Command::new(&cargo)
            .current_dir(scratch.path())
            .env("CARGO_TARGET_DIR", &host)
            .env("LINK_PORTABLE_BINDINGS", &bindings)
            .args(["run", "--locked", "--offline", "-j2", "--"])
            .arg(provider)
            .arg(pin)
            .output()?,
    );
    assert!(String::from_utf8_lossy(&output).contains("portable generated consumer: Zoë / Table"));
    Ok(())
}
