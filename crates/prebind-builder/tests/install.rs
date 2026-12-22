#![forbid(unsafe_code)]

use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

use prebind::distribution::{self, Lock};

const MANIFEST: &str = include_str!("../../../examples/installed/Cargo.toml");
const BUILD: &str = include_str!("../../../examples/installed/build.rs");
const MAIN: &str = include_str!("../../../examples/installed/src/main.rs");
const CARGO_LOCK: &str = include_str!("../../../examples/installed/Cargo.lock");

fn cli(command: &str, manifest: &Path) -> io::Result<Output> {
    Command::new(env!("CARGO_BIN_EXE_prebind-builder"))
        .args([command, "--manifest-path"])
        .arg(manifest)
        .output()
}

fn passed(output: Output) -> String {
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8(output.stdout).unwrap()
}

fn failed(output: Output, reason: &str) {
    assert!(
        !output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stdout)
    );
    assert!(
        String::from_utf8_lossy(&output.stderr).contains(reason),
        "missing {reason:?} in {}",
        String::from_utf8_lossy(&output.stderr)
    );
}

fn modify(path: &Path, bytes: &[u8]) -> io::Result<()> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(path, fs::Permissions::from_mode(0o600))?;
    }
    fs::write(path, bytes)
}

#[test]
#[ignore = "requires a catalog executable built locally with cargo prebind build and its pin"]
fn installs_compiles_and_rejects_bad_or_tampered_generations() -> io::Result<()> {
    let provider =
        PathBuf::from(std::env::var_os("PREBIND_INSTALL_TEST_PATH").expect("local provider path"));
    let pin = std::env::var("PREBIND_INSTALL_TEST_SHA256").expect("local provider pin");
    let workspace = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../..")
        .canonicalize()?;
    let target = workspace.join("target");
    fs::create_dir_all(&target)?;
    let temp = tempfile::Builder::new()
        .prefix("installed-consumer.")
        .tempdir_in(target)?;
    let root = temp.path();
    fs::create_dir(root.join("src"))?;
    fs::write(root.join("src/main.rs"), MAIN)?;
    fs::write(root.join("build.rs"), BUILD)?;
    fs::write(root.join("Cargo.lock"), CARGO_LOCK)?;
    let manifest = root.join("Cargo.toml");
    let text = MANIFEST
        .replace("REPLACE_WITH_HOST_TRIPLE", distribution::TARGET)
        .replace(
            "REPLACE_WITH_ARTIFACT_PATH",
            provider.to_str().expect("UTF-8 test path"),
        )
        .replace("REPLACE_WITH_SHA256", &pin);
    fs::write(&manifest, &text)?;
    failed(cli("doctor", &manifest)?, "NotFound");
    assert!(passed(cli("install", &manifest)?).contains("installed=1"));
    assert!(passed(cli("doctor", &manifest)?).contains("installation=verified"));
    let lock_path = root.join(".prebind/prebind.lock");
    let first_lock = fs::read(&lock_path)?;
    let first = Lock::read(root, distribution::TARGET)?;
    let stage = distribution::asset(root, Path::new(&first.index.entries[0].path))?;
    assert_eq!(prebind::digest(&stage)?, pin);
    passed(cli("install", &manifest)?);
    assert_eq!(fs::read(&lock_path)?, first_lock);

    let output_dir = root.join("output");
    let build = || {
        Command::new(std::env::var_os("CARGO").unwrap_or_else(|| "cargo".into()))
            .current_dir(root)
            .env("CARGO_TARGET_DIR", &output_dir)
            .args(["run", "--locked", "--offline", "-j2"])
            .output()
    };
    assert!(passed(build()?).contains("installed catalog: STRASSE"));

    let different_pin = format!(
        "{}{}",
        if pin.starts_with('0') { "1" } else { "0" },
        &pin[1..]
    );
    for (broken, reason) in [
        (
            text.replace(
                &format!("sha256 = \"{pin}\""),
                &format!("sha256 = \"{different_pin}\""),
            ),
            "configured pin mismatch",
        ),
        (
            text.replace("version = 2", "version = 9"),
            "advertised catalog v2",
        ),
        (text.replace(distribution::TARGET, "fake-host"), "no target"),
        (
            format!("{text}\n[package.metadata.prebind.catalog]\nversion = 2\n"),
            "offline Cargo metadata failed",
        ),
    ] {
        fs::write(&manifest, broken)?;
        failed(cli("install", &manifest)?, reason);
        assert_eq!(fs::read(&lock_path)?, first_lock);
    }

    fs::write(
        &manifest,
        text.replace("api = \"Catalog\"", "api = \"Updated\""),
    )?;
    failed(cli("doctor", &manifest)?, "stale installation");
    passed(cli("install", &manifest)?);
    assert_ne!(fs::read(&lock_path)?, first_lock);
    assert!(root
        .join(".prebind")
        .join(first.bindings())
        .join("catalog.rs")
        .is_file());
    let program = output_dir.join("debug").join(format!(
        "prebind-installed-example{}",
        std::env::consts::EXE_SUFFIX
    ));
    failed(
        Command::new(&program).output()?,
        "installed generation changed",
    );
    fs::write(
        root.join("src/main.rs"),
        MAIN.replace("CatalogClient", "UpdatedClient"),
    )?;
    assert!(passed(build()?).contains("installed catalog: STRASSE"));

    let active = Lock::read(root, distribution::TARGET)?;
    let source = root
        .join(".prebind")
        .join(active.bindings())
        .join("catalog.rs");
    let original = fs::read(&source)?;
    modify(&source, b"modified bindings")?;
    failed(cli("doctor", &manifest)?, "installed file digest mismatch");
    failed(
        Command::new(&program).output()?,
        "installed file digest mismatch",
    );
    modify(&source, &original)?;
    modify(&stage, b"modified provider")?;
    failed(
        cli("doctor", &manifest)?,
        "installed artifact digest mismatch",
    );
    failed(Command::new(&program).output()?, "executable pin mismatch");
    Ok(())
}
