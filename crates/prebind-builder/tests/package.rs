#![forbid(unsafe_code)]

use std::fs::{self, File};
use std::io::{self, Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

use prebind::serde_json::{self, Value};

const CLI: &str = env!("CARGO_BIN_EXE_prebind-builder");
const INTERFACE: &str = r#"
#[prebind::library(name = "echo", version = 1)]
pub trait Echo {
    fn increment(&mut self, value: u64) -> prebind::Result<u64>;
}
"#;
const PROVIDER: &str = r#"
include!("interface.rs");
struct Provider;
impl Echo for Provider {
    fn increment(&mut self, value: u64) -> prebind::Result<u64> { Ok(value + 1) }
}
fn main() -> prebind::Result<()> { prebind::serve(EchoService(Provider)) }
"#;

fn cli(directory: &Path, args: &[&str]) -> io::Result<Output> {
    Command::new(CLI)
        .current_dir(directory)
        .args(args)
        .env("CARGO_NET_OFFLINE", "true")
        .output()
}

fn passed(output: Output) -> String {
    assert!(
        output.status.success(),
        "stdout:\n{}\nstderr:\n{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8(output.stdout).unwrap()
}

fn rejected(output: Output, message: &str) {
    assert!(!output.status.success());
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        stderr.contains("PREBIND-E109") && stderr.contains(message),
        "{stderr}"
    );
}

fn sha(output: &str) -> &str {
    output
        .lines()
        .find_map(|line| line.strip_prefix("index_sha256="))
        .expect("package index pin in stdout")
}

fn exe(name: &str) -> String {
    format!("{name}{}", std::env::consts::EXE_SUFFIX)
}

fn fixture(root: &Path, project: &Path) -> io::Result<(PathBuf, PathBuf, String)> {
    let fixture = root.join("fixture");
    fs::create_dir(&fixture)?;
    fs::create_dir(fixture.join("src"))?;
    let checkout = Path::new(env!("CARGO_MANIFEST_DIR"))
        .ancestors()
        .nth(2)
        .unwrap();
    fs::write(fixture.join("Cargo.toml"), format!("[package]\nname=\"echo-fixture\"\nversion=\"1.0.0\"\nedition=\"2021\"\n[workspace]\n[dependencies]\nprebind={{ path={:?} }}\n",
        checkout.join("crates/prebind").to_str().unwrap()))?;
    let source = fixture.join("src/interface.rs");
    fs::write(&source, INTERFACE)?;
    fs::write(fixture.join("src/main.rs"), PROVIDER)?;
    let cargo = std::env::var_os("CARGO").unwrap_or_else(|| "cargo".into());
    let target = root.join("fixture-build");
    let command = |args: &[&str]| {
        Command::new(&cargo)
            .current_dir(&fixture)
            .env("CARGO_TARGET_DIR", &target)
            .env("CARGO_NET_OFFLINE", "true")
            .args(args)
            .output()
    };
    passed(command(&["generate-lockfile", "--offline"])?);
    passed(command(&["build", "--offline", "--locked", "-j2"])?);
    let provider = target.join("debug").join(exe("echo-fixture"));
    let contract = project.join("echo.json");
    fs::write(
        &contract,
        passed(cli(
            root,
            &["export", source.to_str().unwrap(), "Echo", "1.0.0"],
        )?),
    )?;
    let pin = prebind::digest(&provider)?;
    let local = project.join(exe("echo-fixture"));
    fs::copy(provider, &local)?;
    Ok((contract, local, pin))
}

#[test]
fn release_package_is_relocatable_and_fails_closed_on_tampering() -> io::Result<()> {
    let tmp = tempfile::tempdir()?;
    let root = tmp.path().canonicalize()?;
    passed(cli(&root, &["new", "app"])?);
    let project = root.join("app");
    let (contract, provider, pin) = fixture(&root, &project)?;
    passed(cli(
        &project,
        &[
            "add",
            "echo",
            "--contract",
            contract.to_str().unwrap(),
            "--provider",
            provider.to_str().unwrap(),
            "--sha256",
            &pin,
        ],
    )?);
    let mut manifest = fs::read_to_string(project.join("Cargo.toml"))?;
    manifest = manifest.replacen(
        "edition = \"2021\"",
        "edition = \"2021\"\nlicense = \"MIT\"",
        1,
    );
    manifest.push_str("\n[package.metadata.prebind_package]\nresources = [\"assets/note.txt\"]\n");
    fs::write(project.join("Cargo.toml"), manifest)?;
    fs::create_dir(project.join("assets"))?;
    fs::write(project.join("assets/note.txt"), "portable resource")?;
    fs::write(project.join("assets/excluded.txt"), "not selected")?;
    fs::write(
        project.join("src/main.rs"),
        r#"
use prebind::prelude::*;
prebind::import!();
fn main() -> Result<()> {
    println!("echo={}", echo::with(|api| api.increment(41))?);
    Ok(())
}
"#,
    )?;
    let first = passed(cli(&project, &["package", "--release", "--bin", "app"])?);
    let pin = sha(&first);
    let first = project.join("dist/app");
    fs::write(project.join(".prebind/stale.txt"), "not in the lock")?;
    let second = root.join("second");
    let out = passed(cli(
        &root,
        &[
            "package",
            "--release",
            "--out",
            second.to_str().unwrap(),
            "--manifest-path",
            project.join("Cargo.toml").to_str().unwrap(),
        ],
    )?);
    assert_eq!(pin, sha(&out));
    assert_eq!(
        fs::read(first.join("bundle.json"))?,
        fs::read(second.join("bundle.json"))?
    );
    assert!(!second.join(".prebind/stale.txt").exists());
    assert_eq!(
        fs::read_to_string(second.join("assets/note.txt"))?,
        "portable resource"
    );
    assert!(!second.join("assets/excluded.txt").exists());
    assert!(!second.join("Cargo.toml").exists());
    assert!(!second.join("echo.json").exists());
    let moved = root.join("relocated");
    fs::rename(second, &moved)?;
    let verify = |pin: &str| cli(&root, &["package", "verify", moved.to_str().unwrap(), pin]);
    passed(verify(pin)?);
    let run = || {
        Command::new(moved.join(exe("app")))
            .current_dir(&root)
            .output()
    };
    assert_eq!(passed(run()?).trim(), "echo=42");
    let data: Value = serde_json::from_slice(&fs::read(moved.join("inventory.json"))?)?;
    let executables = data["executables"].as_array().unwrap();
    let app = executables
        .iter()
        .find(|entry| entry["role"] == "application")
        .unwrap();
    assert!(!app["native_imports"].as_array().unwrap().is_empty());
    let provider = executables
        .iter()
        .find(|entry| entry["role"] == "provider")
        .unwrap();
    assert_eq!(provider["dependency_graph"], "opaque");
    assert_eq!(provider["name"], "echo");
    assert!(provider["contract_sha256"].is_string());
    let provider = moved.join(provider["path"].as_str().unwrap());
    let sbom = fs::read_to_string(moved.join("sbom.cdx.json"))?;
    assert!(
        sbom.contains("CycloneDX")
            && sbom.contains("MIT")
            && sbom.contains("prebind-provider-echo")
    );
    assert!(!sbom.contains(root.to_str().unwrap()));
    assert!(!data.to_string().contains(root.to_str().unwrap()));

    rejected(verify(&"0".repeat(64))?, "SHA-256 mismatch");
    let index_path = moved.join("bundle.json");
    let original = fs::read(&index_path)?;
    let mut wrong_target: Value = serde_json::from_slice(&original)?;
    wrong_target["target"] = Value::String("wrong-target".into());
    let wrong_target = serde_json::to_vec(&wrong_target)?;
    fs::write(&index_path, &wrong_target)?;
    rejected(
        verify(&prebind::distribution::hash(&wrong_target))?,
        "unsupported package format, target",
    );
    fs::remove_file(&index_path)?;
    rejected(verify(pin)?, "NotFound");
    fs::write(&index_path, &original)?;
    let extra = moved.join("unexpected");
    fs::create_dir(&extra)?;
    rejected(verify(pin)?, "unexpected package file or directory");
    fs::remove_dir(extra)?;

    let original_mode = fs::metadata(&provider)?.permissions();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(&provider, fs::Permissions::from_mode(0o600))?;
        rejected(verify(pin)?, "unexpected package file permissions");
    }
    let mut file = File::options().read(true).write(true).open(&provider)?;
    let mut byte = [0; 1];
    file.read_exact(&mut byte)?;
    file.seek(SeekFrom::Start(0))?;
    file.write_all(&[byte[0] ^ 1])?;
    file.flush()?;
    fs::set_permissions(&provider, original_mode.clone())?;
    rejected(verify(pin)?, "file digest mismatch");
    file.seek(SeekFrom::Start(0))?;
    file.write_all(&byte)?;
    file.flush()?;
    drop(file);

    #[cfg(unix)]
    {
        let original = root.join("saved-provider");
        fs::rename(&provider, &original)?;
        std::os::unix::fs::symlink(&original, &provider)?;
        rejected(verify(pin)?, "unexpected package file or directory");
        fs::remove_file(&provider)?;
        fs::rename(original, &provider)?;
    }
    fs::rename(moved.join(".prebind"), root.join("saved-prebind"))?;
    assert!(project.join(".prebind/prebind.lock").is_file());
    assert!(
        !run()?.status.success(),
        "packaged app must not fall back to installed development paths"
    );
    rejected(verify(pin)?, "NotFound");
    Ok(())
}

#[test]
fn blank_app_packaging_rejects_overwrite_and_invalid_explicit_resources() -> io::Result<()> {
    let tmp = tempfile::tempdir()?;
    let root = tmp.path().canonicalize()?;
    passed(cli(&root, &["new", "blank"])?);
    let project = root.join("blank");
    let report = passed(cli(&project, &["package"])?);
    let pin = sha(&report);
    let out = project.join("dist/blank");
    assert!(!out.join(".prebind").exists());
    let index: Value = serde_json::from_slice(&fs::read(out.join("bundle.json"))?)?;
    assert!(index["generation"].is_null());
    passed(cli(
        &project,
        &["package", "verify", out.to_str().unwrap(), pin],
    )?);
    assert!(passed(
        Command::new(out.join(exe("blank")))
            .current_dir(&root)
            .output()?
    )
    .contains("Prebind project ready"));
    rejected(cli(&project, &["package"])?, "already exists");
    let manifest = project.join("Cargo.toml");
    let mut text = fs::read_to_string(&manifest)?;
    text.push_str("\n[package.metadata.prebind_package]\nresources = [\"../untrusted\"]\n");
    fs::write(manifest, text)?;
    let absent = root.join("not-published");
    rejected(
        cli(&project, &["package", "--out", absent.to_str().unwrap()])?,
        "portable ASCII",
    );
    assert!(!absent.exists());
    Ok(())
}
