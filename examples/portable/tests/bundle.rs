#![forbid(unsafe_code)]

use std::ffi::OsStr;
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

fn failure(output: Output, reason: &str) {
    assert!(!output.status.success());
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(stderr.contains(reason), "expected {reason:?} in {stderr}");
}

fn modify(path: &Path, bytes: &[u8]) -> io::Result<()> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(path, fs::Permissions::from_mode(0o600))?;
    }
    fs::write(path, bytes)
}

fn pin_of(bytes: &[u8]) -> String {
    prebind::distribution::hash(bytes)
}

/// End-to-end bundled provider flow: CLI `add` with `--bundle-sha256`,
/// atomic install staging, lite runtime resolution with companion
/// verification, and rejection of a tampered companion before a later spawn.
#[test]
fn bundled_provider_installs_and_runs_with_verified_companions() -> io::Result<()> {
    let example = Path::new(env!("CARGO_MANIFEST_DIR"));
    let workspace = example.join("../..").canonicalize()?;
    let target = workspace.join("target");
    fs::create_dir_all(&target)?;
    let host = std::env::var_os("PREBIND_TEST_TARGET")
        .map(Into::into)
        .unwrap_or_else(|| target.join("test-consumers"));
    let cargo = std::env::var_os("CARGO").unwrap_or_else(|| "cargo".into());
    success(
        Command::new(&cargo)
            .current_dir(&workspace)
            .env("CARGO_TARGET_DIR", &host)
            .args([
                "build",
                "--locked",
                "--offline",
                "-j2",
                "-p",
                "prebind-builder",
            ])
            .output()?,
    );
    let cli = host
        .join("debug")
        .join(format!("prebind-builder{}", std::env::consts::EXE_SUFFIX));
    let scratch = tempfile::Builder::new()
        .prefix("bundle-install.")
        .tempdir_in(&target)?;
    let project = scratch.path().join("bundle-client");
    let run_cli = |args: &[&OsStr], dir: &Path| {
        let mut command = Command::new(&cli);
        command
            .current_dir(dir)
            .env("CARGO_NET_OFFLINE", "true")
            .env("PREBIND_CACHE_DIR", scratch.path().join("cache"))
            .env("CARGO_TARGET_DIR", &host)
            .args(args);
        command.output()
    };

    // Export the users portable contract and stage a bundled provider source:
    // the real provider binary plus two companions and the canonical manifest.
    let artifact = scratch.path().join("users.json");
    fs::write(
        &artifact,
        success(
            Command::new(&cli)
                .current_dir(&workspace)
                .arg("export")
                .arg(example.join("src/lib.rs"))
                .args(["Users", "1.0.0"])
                .output()?,
        ),
    )?;
    let provider = Path::new(env!("CARGO_BIN_EXE_prebind-portable-example"));
    let exe_pin = prebind::digest(provider)?;
    let bundle_source = scratch.path().join("bundle-source");
    fs::create_dir(&bundle_source)?;
    let staged_exe =
        bundle_source.join(provider.file_name().expect("provider executable file name"));
    fs::copy(provider, &staged_exe)?;
    assert_eq!(prebind::digest(&staged_exe)?, exe_pin);
    fs::write(bundle_source.join("libalpha.so"), b"alpha companion")?;
    fs::write(bundle_source.join("libbeta.so"), b"beta companion")?;
    let manifest_body = format!(
        "prebind-provider-bundle-v1\n{}\n{}\n{} libalpha.so\n{} libbeta.so\n",
        prebind::distribution::TARGET,
        exe_pin,
        pin_of(b"alpha companion"),
        pin_of(b"beta companion"),
    );
    fs::write(
        bundle_source.join(prebind::provider_bundle::FILE_NAME),
        &manifest_body,
    )?;
    let bundle_pin = pin_of(manifest_body.as_bytes());

    success(run_cli(
        &[
            OsStr::new("new"),
            project.as_os_str(),
            OsStr::new("--profile"),
            OsStr::new("lite"),
        ],
        scratch.path(),
    )?);
    let contract_arg = artifact.canonicalize()?;
    let exe_arg = staged_exe.canonicalize()?;
    let add = |extra: &[&str], bundle: Option<&str>| {
        let mut command = Command::new(&cli);
        command
            .current_dir(&project)
            .env("CARGO_NET_OFFLINE", "true")
            .env("PREBIND_CACHE_DIR", scratch.path().join("cache"))
            .env("CARGO_TARGET_DIR", &host)
            .arg("add")
            .arg("users")
            .arg("--contract")
            .arg(&contract_arg)
            .arg("--provider")
            .arg(&exe_arg)
            .arg("--sha256")
            .arg(&exe_pin)
            .args(extra);
        if let Some(pin) = bundle {
            command.arg("--bundle-sha256").arg(pin);
        }
        command.output()
    };
    // Negative paths: a wrong bundle pin and a non-hex bundle pin never save.
    let before = fs::read(project.join("Cargo.toml"))?;
    failure(add(&[], Some(&"0".repeat(64)))?, "pin mismatch");
    failure(add(&[], Some("not-a-pin"))?, "usage");
    assert_eq!(fs::read(project.join("Cargo.toml"))?, before);

    success(add(&[], Some(&bundle_pin))?);
    let configured = fs::read_to_string(project.join("Cargo.toml"))?;
    assert!(configured.contains(&format!("bundle_sha256 = \"{bundle_pin}\"")));

    // A symlinked artifact directory must never be accepted as an existing
    // staged bundle, even when it resolves to byte-correct content: install
    // refuses rather than reaching the provider handshake through it.
    #[cfg(unix)]
    {
        use std::os::unix::fs::symlink;
        use std::os::unix::fs::PermissionsExt;
        let target_dir = project
            .join(".prebind/artifacts")
            .join(prebind::distribution::TARGET);
        fs::create_dir_all(&target_dir)?;
        for dir in [
            project.join(".prebind"),
            project.join(".prebind/artifacts"),
            target_dir.clone(),
        ] {
            fs::set_permissions(dir, fs::Permissions::from_mode(0o700))?;
        }
        let correct = scratch.path().join("decoy-bundle");
        fs::create_dir(&correct)?;
        for name in ["libalpha.so", "libbeta.so", "provider.bundle"] {
            fs::copy(bundle_source.join(name), correct.join(name))?;
        }
        fs::copy(&staged_exe, correct.join("users-provider"))?;
        symlink(&correct, target_dir.join(&bundle_pin))?;
        failure(
            run_cli(&[OsStr::new("install")], &project)?,
            "bundled artifact directory is invalid",
        );
        fs::remove_dir_all(project.join(".prebind"))?;
    }

    success(run_cli(&[OsStr::new("install")], &project)?);
    success(run_cli(&[OsStr::new("doctor")], &project)?);

    // The artifact directory is keyed by the bundle pin and holds exactly
    // the executable, manifest and companions with locked-down permissions.
    let artifact_dir = project
        .join(".prebind/artifacts")
        .join(prebind::distribution::TARGET)
        .join(&bundle_pin);
    let mut entries: Vec<_> = fs::read_dir(&artifact_dir)?
        .map(|entry| entry.unwrap().file_name().into_string().unwrap())
        .collect();
    entries.sort();
    let provider_name = if cfg!(windows) {
        "users-provider.exe"
    } else {
        "users-provider"
    };
    assert_eq!(
        entries,
        [
            "libalpha.so",
            "libbeta.so",
            "provider.bundle",
            provider_name
        ]
    );
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = |name: &str| {
            fs::metadata(artifact_dir.join(name))
                .unwrap()
                .permissions()
                .mode()
                & 0o777
        };
        assert_eq!(mode(provider_name), 0o500);
        assert_eq!(mode("provider.bundle"), 0o400);
        assert_eq!(mode("libalpha.so"), 0o400);
        assert_eq!(mode("libbeta.so"), 0o400);
    }
    let modules = fs::read_to_string(project.join(".prebind/modules.rs"))?;
    assert!(
        modules.contains(&format!(
            "{exe_pin:?}, {:?}, {bundle_pin:?}, {:?}",
            modules_lock_pin(&project)?,
            prebind::distribution::TARGET
        )),
        "six-argument bundled session macro missing in {modules}"
    );

    // Drive the lite consumer end to end: resolution verifies the lock, the
    // pinned manifest and every companion before spawning.
    fs::write(
        project.join("src/main.rs"),
        r#"
include!("../.prebind/modules.rs");
fn main() -> prebind::Result<()> {
    let mut api = users::connect_with_timeout_excluding_env(
        std::time::Duration::from_secs(5),
        &["PREBIND_TEST_EXCLUDED"],
    )?;
    assert_eq!(api.lookup(42, 99)?.unwrap().id, 42);
    let product: users::Product = api.product(u64::MAX - 1)?;
    println!("bundled portable: {}", product.name);
    Ok(())
}
"#,
    )?;
    let run = || {
        Command::new(&cargo)
            .current_dir(&project)
            .env("CARGO_NET_OFFLINE", "true")
            .env("CARGO_TARGET_DIR", &host)
            .env("PREBIND_TEST_EXCLUDED", "excluded")
            .env("PREBIND_TEST_KEPT", "kept")
            .args(["run", "--locked", "--offline", "-j2"])
            .output()
    };
    assert!(String::from_utf8_lossy(&success(run()?)).contains("bundled portable: Table"));
    let program = host
        .join("debug")
        .join(format!("bundle-client{}", std::env::consts::EXE_SUFFIX));
    assert!(String::from_utf8_lossy(&success(
        Command::new(&program)
            .env("PREBIND_TEST_EXCLUDED", "excluded")
            .env("PREBIND_TEST_KEPT", "kept")
            .output()?
    ))
    .contains("bundled portable: Table"));

    // A tampered companion must fail the next spawn explicitly, and an
    // unexpected extra entry must fail closed as well.
    let companion = artifact_dir.join("libbeta.so");
    let original = fs::read(&companion)?;
    modify(&companion, b"tampered companion")?;
    failure(
        Command::new(&program)
            .env("PREBIND_TEST_EXCLUDED", "excluded")
            .env("PREBIND_TEST_KEPT", "kept")
            .output()?,
        "digest mismatch",
    );
    failure(
        run_cli(&[OsStr::new("doctor")], &project)?,
        "digest mismatch",
    );
    modify(&companion, &original)?;
    success(run_cli(&[OsStr::new("doctor")], &project)?);
    fs::write(artifact_dir.join("unexpected.so"), b"extra")?;
    failure(
        Command::new(&program)
            .env("PREBIND_TEST_EXCLUDED", "excluded")
            .env("PREBIND_TEST_KEPT", "kept")
            .output()?,
        "do not match the bundle",
    );
    fs::remove_file(artifact_dir.join("unexpected.so"))?;
    assert!(String::from_utf8_lossy(&success(
        Command::new(&program)
            .env("PREBIND_TEST_EXCLUDED", "excluded")
            .env("PREBIND_TEST_KEPT", "kept")
            .output()?
    ))
    .contains("bundled portable: Table"));

    // Packaging: the verified bundle directory travels with the application
    // and the bare packaged binary verifies it beside its own executable.
    let report = success(run_cli(
        &[
            OsStr::new("package"),
            OsStr::new("--bin"),
            OsStr::new("bundle-client"),
        ],
        &project,
    )?);
    let report = String::from_utf8(report).unwrap();
    let package_pin = report
        .lines()
        .find_map(|line| line.strip_prefix("index_sha256="))
        .expect("package index pin in stdout");
    let package = project.join("dist/bundle-client");
    let mut packaged: Vec<_> = fs::read_dir(package.join(format!(
        ".prebind/artifacts/{}/{bundle_pin}",
        prebind::distribution::TARGET
    )))?
    .map(|entry| entry.unwrap().file_name().into_string().unwrap())
    .collect();
    packaged.sort();
    assert_eq!(
        packaged,
        [
            "libalpha.so",
            "libbeta.so",
            "provider.bundle",
            provider_name
        ]
    );
    success(run_cli(
        &[
            OsStr::new("package"),
            OsStr::new("verify"),
            package.as_os_str(),
            OsStr::new(package_pin),
        ],
        scratch.path(),
    )?);
    let bare = || {
        Command::new(package.join(format!("bundle-client{}", std::env::consts::EXE_SUFFIX)))
            .current_dir(scratch.path())
            .env_remove("PREBIND_PACKAGED")
            .env("PREBIND_TEST_EXCLUDED", "excluded")
            .env("PREBIND_TEST_KEPT", "kept")
            .output()
    };
    assert!(
        String::from_utf8_lossy(&success(bare()?)).contains("bundled portable: Table"),
        "packaged app must run beside its own bundled .prebind tree"
    );
    let packaged_companion = package.join(format!(
        ".prebind/artifacts/{}/{bundle_pin}/libalpha.so",
        prebind::distribution::TARGET
    ));
    modify(&packaged_companion, b"beta!companion!")?; // same length as "alpha companion" so the digest check fires
    failure(bare()?, "digest mismatch");
    failure(
        run_cli(
            &[
                OsStr::new("package"),
                OsStr::new("verify"),
                package.as_os_str(),
                OsStr::new(package_pin),
            ],
            scratch.path(),
        )?,
        "digest mismatch",
    );

    // Regression: a corrupt companion in the OLD installed generation must
    // not block installing a replacement with a different bundle pin. The
    // prior lock is only read structurally for rollback comparison — nothing
    // is authorized or reused based on it, and the new staged generation is
    // verified independently during install.
    let prior_generation =
        prebind::distribution::Lock::read(&project, prebind::distribution::TARGET)?.generation;
    modify(&artifact_dir.join("libalpha.so"), b"corrupt old companion")?;
    success(run_cli(
        &[OsStr::new("remove"), OsStr::new("users")],
        &project,
    )?);
    fs::write(bundle_source.join("libalpha.so"), b"alpha companion v2")?;
    let manifest_body = format!(
        "prebind-provider-bundle-v1\n{}\n{}\n{} libalpha.so\n{} libbeta.so\n",
        prebind::distribution::TARGET,
        exe_pin,
        pin_of(b"alpha companion v2"),
        pin_of(b"beta companion"),
    );
    fs::write(
        bundle_source.join(prebind::provider_bundle::FILE_NAME),
        &manifest_body,
    )?;
    let bundle_pin_v2 = pin_of(manifest_body.as_bytes());
    assert_ne!(bundle_pin, bundle_pin_v2);
    success(add(&[], Some(&bundle_pin_v2))?);
    success(run_cli(&[OsStr::new("install")], &project)?);
    success(run_cli(&[OsStr::new("doctor")], &project)?);
    let new_generation =
        prebind::distribution::Lock::read(&project, prebind::distribution::TARGET)?.generation;
    assert_ne!(
        prior_generation, new_generation,
        "replacement install must produce a new generation"
    );

    // Regression (selective registry): with a mixed bundle/nonbundle
    // install, selecting the unbundled provider registers and executes it,
    // selecting the bundled one fails explicitly, a stale generation fails,
    // and the standard installed API still refuses the mixed lock wholesale.
    let math_contract = scratch.path().join("math.json");
    fs::write(
        &math_contract,
        success(
            Command::new(&cli)
                .current_dir(&workspace)
                .arg("export")
                .arg(example.join("src/math.rs"))
                .args(["Math", "1.0.0"])
                .output()?,
        ),
    )?;
    let math_provider = Path::new(env!("CARGO_BIN_EXE_prebind-exported-math"));
    let math_pin = prebind::digest(math_provider)?;
    success({
        let mut command = Command::new(&cli);
        command
            .current_dir(&project)
            .env("CARGO_NET_OFFLINE", "true")
            .env("PREBIND_CACHE_DIR", scratch.path().join("cache"))
            .env("CARGO_TARGET_DIR", &host)
            .arg("add")
            .arg("math")
            .arg("--contract")
            .arg(math_contract.canonicalize()?)
            .arg("--provider")
            .arg(math_provider)
            .arg("--sha256")
            .arg(&math_pin);
        command.output()?
    });
    success(run_cli(&[OsStr::new("install")], &project)?);
    let generation =
        prebind::distribution::Lock::read(&project, prebind::distribution::TARGET)?.generation;

    let registry =
        prebind::Registry::installed_for_selected(&project, &generation, |name| name == "math")?;
    registry.dynamic("math", 1, std::time::Duration::from_secs(5))?;

    let error =
        prebind::Registry::installed_for_selected(&project, &generation, |name| name == "users")
            .err()
            .expect("selecting the bundled provider must fail");
    assert!(
        error.to_string().contains("bundled providers require"),
        "selecting the bundled provider must fail explicitly: {error}"
    );
    let error = prebind::Registry::installed_for_selected(&project, &prior_generation, |_| true)
        .err()
        .expect("stale generation must fail");
    assert!(
        error.to_string().contains("generation changed"),
        "stale generation must fail: {error}"
    );
    let error = prebind::Registry::installed(&project)
        .err()
        .expect("mixed lock must refuse the standard installed API");
    assert!(
        error.to_string().contains("bundled providers require"),
        "the standard installed API behavior over a mixed lock is unchanged: {error}"
    );
    Ok(())
}

fn modules_lock_pin(project: &Path) -> io::Result<String> {
    Ok(pin_of(&fs::read(project.join(".prebind/prebind.lock"))?))
}
