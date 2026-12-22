#![forbid(unsafe_code)]

use std::ffi::OsStr;
use std::fs;
use std::io;
use std::path::Path;
use std::process::{Command, Output};

#[path = "../src/math.rs"]
mod math_source;
use math_source::math;

#[path = "fixtures/math_calls.rs"]
mod math_calls;

#[test]
fn exported_functions_share_direct_and_pinned_behavior() -> io::Result<()> {
    let mut direct = math::MathDirect(math::MathProvider);
    math_calls::check!(direct);
    let provider = Path::new(env!("CARGO_BIN_EXE_prebind-exported-math"));
    let mut remote = math::MathClient::resolve(prebind::Runtime::spawn(
        provider,
        &prebind::digest(provider)?,
        std::time::Duration::from_secs(5),
    )?)?;
    math_calls::check!(remote);
    Ok(())
}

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

#[test]
fn cli_exports_and_compiles_a_standalone_consumer_offline() -> io::Result<()> {
    let example = Path::new(env!("CARGO_MANIFEST_DIR"));
    let workspace = example.join("../..").canonicalize()?;
    let target = workspace.join("target");
    fs::create_dir_all(&target)?;
    let scratch = tempfile::Builder::new()
        .prefix("portable-cli.")
        .tempdir_in(&target)?;
    let host = std::env::var_os("PREBIND_TEST_TARGET")
        .map(Into::into)
        .unwrap_or_else(|| target.join("test-consumers"));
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
                "prebind-builder",
            ])
            .output()?,
    );
    let cli = host
        .join("debug")
        .join(format!("prebind-builder{}", std::env::consts::EXE_SUFFIX));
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
        prebind::serde_json::from_slice::<prebind::Value>(&exported)?,
        prebind::serde_json::from_slice::<prebind::Value>(include_bytes!("../users.golden.json"))?,
    );
    fs::write(&artifact, &exported)?;
    success(command("test").arg(&artifact).output()?);
    let provider = Path::new(env!("CARGO_BIN_EXE_prebind-portable-example"));
    let pin = prebind::digest(provider)?;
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
    let mut model: prebind::Value = prebind::serde_json::from_slice(&exported)?;
    model["methods"][0]["params"]
        .as_array_mut()
        .unwrap()
        .swap(0, 1);
    fs::write(&changed, prebind::serde_json::to_vec(&model)?)?;
    let diff = command("diff").arg(&artifact).arg(&changed).output()?;
    assert!(!diff.status.success());
    assert!(String::from_utf8_lossy(&diff.stdout)
        .contains("breaking: method signature or argument order changed: lookup"));
    model["methods"][0]["output"] = prebind::json!({"kind": "primitive", "shape": "u64"});
    fs::write(&changed, prebind::serde_json::to_vec(&model)?)?;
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
        include_str!("../consumer/Cargo.toml")
            .replace("../../../crates/prebind", "../../crates/prebind"),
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
            .env("PREBIND_PORTABLE_BINDINGS", &bindings)
            .args(["run", "--locked", "--offline", "-j2", "--"])
            .arg(provider)
            .arg(&pin)
            .output()?,
    );
    assert!(String::from_utf8_lossy(&output).contains("portable generated consumer: Zoë / Table"));
    exported_module_round_trip(&command, &cargo, &host, scratch.path(), example)?;
    lite_round_trip(
        &command,
        &cargo,
        &host,
        scratch.path(),
        &workspace,
        provider,
        &pin,
    )?;
    install_round_trip(
        &command,
        &cargo,
        &host,
        scratch.path(),
        &artifact,
        provider,
        &pin,
    )
}

fn lite_round_trip(
    command: &impl Fn(&str) -> Command,
    cargo: &OsStr,
    host: &Path,
    project: &Path,
    workspace: &Path,
    users_provider: &Path,
    users_pin: &str,
) -> io::Result<()> {
    let math = project.join("math-lite.rs");
    let users = project.join("users-lite.rs");
    let studio = project.join("studio-lite.rs");
    for (artifact, output) in [("math.json", &math), ("users.json", &users)] {
        fs::write(
            output,
            success(
                command("generate")
                    .arg(project.join(artifact))
                    .arg("--lite")
                    .output()?,
            ),
        )?;
    }
    fs::write(
        &studio,
        success(
            command("recipe")
                .args(["recipes/studio.toml", "client", "--lite"])
                .output()?,
        ),
    )?;
    let cargo_cmd = |action: &str, manifest: &str| {
        let mut cmd = Command::new(cargo);
        cmd.current_dir(workspace)
            .env("CARGO_TARGET_DIR", host)
            .env("PREBIND_LITE_MATH", &math)
            .env("PREBIND_LITE_USERS", &users)
            .env("PREBIND_LITE_STUDIO", &studio)
            .arg(action)
            .arg("--manifest-path")
            .arg(manifest);
        cmd
    };
    success(
        cargo_cmd("build", "examples/recipes/provider/Cargo.toml")
            .args([
                "--locked",
                "--offline",
                "-j2",
                "--bin",
                "prebind-studio-provider",
            ])
            .output()?,
    );
    let studio_provider = host.join("debug").join(format!(
        "prebind-studio-provider{}",
        std::env::consts::EXE_SUFFIX
    ));
    let math_provider = Path::new(env!("CARGO_BIN_EXE_prebind-exported-math"));
    let manifest = "examples/lite/Cargo.toml";
    let math_pin = prebind::digest(math_provider)?;
    let studio_pin = prebind::digest(&studio_provider)?;
    let micro = ["--no-default-features", "--features", "micro"];
    for features in [micro.as_slice(), &[]] {
        let output = success(
            cargo_cmd("run", manifest)
                .args(["--locked", "--offline", "-j2"])
                .args(features)
                .arg("--")
                .arg(math_provider)
                .arg(&math_pin)
                .arg(users_provider)
                .arg(users_pin)
                .arg(&studio_provider)
                .arg(&studio_pin)
                .output()?,
        );
        assert_eq!(
            String::from_utf8_lossy(&output).trim(),
            "Lite IPC: Math, Users, SQLite and PNG passed"
        );
        success(
            cargo_cmd("test", manifest)
                .args(["--locked", "--offline", "-j2", "--test", "runtime"])
                .args(features)
                .output()?,
        );
    }
    let tree = success(
        cargo_cmd("tree", manifest)
            .args([
                "--locked",
                "--offline",
                "-e",
                "normal,build",
                "--prefix",
                "none",
            ])
            .args(micro)
            .output()?,
    );
    let packages: Vec<_> = std::str::from_utf8(&tree)
        .unwrap()
        .lines()
        .map(|line| {
            line.split_whitespace()
                .take(2)
                .collect::<Vec<_>>()
                .join(" ")
        })
        .collect();
    assert_eq!(
        packages,
        [
            "prebind-lite-example v0.1.0",
            "prebind-lite v0.1.0",
            "hmac-sha256 v1.1.15"
        ]
    );

    let tree = success(
        cargo_cmd("tree", manifest)
            .args(["--locked", "--offline", "-e", "normal,build"])
            .output()?,
    );
    let tree = String::from_utf8_lossy(&tree);
    for unwanted in [
        "prebind v",
        "prebind-codegen",
        "prebind-macros",
        "serde_derive",
        "proc-macro2",
        "syn v",
        "quote v",
        "futures",
        "sqlite",
        "png",
        "hmac-sha256",
    ] {
        assert!(!tree.contains(unwanted), "{unwanted} in {tree}");
    }
    Ok(())
}

fn exported_module_round_trip(
    command: &impl Fn(&str) -> Command,
    cargo: &OsStr,
    host: &Path,
    project: &Path,
    example: &Path,
) -> io::Result<()> {
    let artifact = project.join("math.json");
    let json = success(
        command("export")
            .arg(example.join("src/math.rs"))
            .args(["Math", "1.0.0"])
            .output()?,
    );
    assert!(!String::from_utf8_lossy(&json).contains("saturating_add"));
    fs::write(&artifact, json)?;
    let provider = Path::new(env!("CARGO_BIN_EXE_prebind-exported-math"));
    let pin = prebind::digest(provider)?;
    success(
        command("test")
            .arg(&artifact)
            .arg(provider)
            .arg(&pin)
            .output()?,
    );
    let generated = success(command("generate").arg(&artifact).output()?);
    let math = project.join("src/math.rs");
    fs::write(&math, generated)?;
    fs::write(
        project.join("src/math_calls.rs"),
        include_bytes!("fixtures/math_calls.rs"),
    )?;
    fs::write(
        project.join("src/main.rs"),
        r#"
#![forbid(unsafe_code)]
pub mod math;
mod math_calls;

fn main() -> prebind::Result<()> {
    let args: Vec<_> = std::env::args_os().skip(1).collect();
    let mut consumer = math::MathClient::resolve(prebind::Runtime::spawn(
        std::path::Path::new(&args[0]), args[1].to_str().unwrap(), std::time::Duration::from_secs(5),
    )?)?;
    math_calls::check!(consumer);
    println!("offline generated Math client passed");
    Ok(())
}
"#,
    )?;
    let run = success(
        Command::new(cargo)
            .current_dir(project)
            .env("CARGO_TARGET_DIR", host)
            .args(["run", "--locked", "--offline", "-j2", "--"])
            .arg(provider)
            .arg(pin)
            .output()?,
    );
    assert_eq!(
        String::from_utf8_lossy(&run).trim(),
        "offline generated Math client passed"
    );
    Ok(())
}

fn install_round_trip(
    command: &impl Fn(&str) -> Command,
    cargo: &OsStr,
    host: &Path,
    project: &Path,
    artifact: &Path,
    provider: &Path,
    pin: &str,
) -> io::Result<()> {
    let original = include_str!("../consumer/Cargo.toml")
        .replace("../../../crates/prebind", "../../crates/prebind")
        .replace(", default-features = false, features = [\"macros\"]", "")
        + "\n# The build script only needs the SDK's distribution reader.\n[build-dependencies]\nprebind = { path = \"../../crates/prebind\", default-features = false, features = [\"distribution\"] }\n\n[package.metadata.other] # keep this comment\nvalue = 42 # keep this value\n";
    let manifest = project.join("Cargo.toml");
    fs::write(&manifest, &original)?;
    let add = |path: &Path, pin: &str, names: Option<&str>| {
        let mut cli = command("add");
        cli.arg("users")
            .arg("--manifest-path")
            .arg(&manifest)
            .arg("--contract")
            .arg(artifact)
            .arg("--provider")
            .arg(path)
            .arg("--sha256")
            .arg(pin);
        if let Some(names) = names {
            cli.args(["--methods", names]);
        }
        cli.output()
    };
    let cli = |action: &str| {
        command(action)
            .arg("--manifest-path")
            .arg(&manifest)
            .output()
    };
    let remove = || {
        command("remove")
            .arg("users")
            .arg("--manifest-path")
            .arg(&manifest)
            .output()
    };
    let fake = project.join("not-an-executable");
    fs::write(
        &fake,
        b"local file for verifying that add does not execute the provider",
    )?;
    success(add(&fake, &prebind::digest(&fake)?, None)?);
    assert!(!project.join(".prebind").exists());
    success(remove()?);
    let empty_manifest = fs::read(&manifest)?;
    failure(
        add(provider, &"0".repeat(64), None)?,
        "configured pin mismatch",
    );
    assert_eq!(fs::read(&manifest)?, empty_manifest);

    let artifact_bytes = fs::read(artifact)?;
    failure(
        add(provider, pin, Some("lookup,lookup"))?,
        "duplicate selected method",
    );
    failure(
        add(provider, pin, Some("unknown"))?,
        "unknown selected method",
    );
    assert_eq!(fs::read(&manifest)?, empty_manifest);
    success(add(provider, pin, Some("product,lookup"))?);
    let manifest_text = fs::read_to_string(&manifest)?;
    assert!(manifest_text
        .contains("[package.metadata.other] # keep this comment\nvalue = 42 # keep this value"));
    assert!(
        manifest_text.starts_with(&original[..original.find("[package.metadata.other]").unwrap()])
    );
    let first = fs::read(&manifest)?;
    failure(
        add(provider, pin, Some("lookup,product"))?,
        "already configured",
    );
    assert_eq!(fs::read(&manifest)?, first);
    success(cli("install")?);
    success(cli("doctor")?);

    let lock_file = project.join(".prebind/prebind.lock");
    let lock: prebind::Value = prebind::serde_json::from_slice(&fs::read(&lock_file)?)?;
    let generation = lock["generation"].as_str().unwrap();
    let bindings = project.join(".prebind/bindings").join(generation);
    let installed_contract = bindings.join("users.portable.json");
    let source = bindings.join("users.rs");
    let provider_copy = project
        .join(".prebind")
        .join(lock["index"]["entries"][0]["path"].as_str().unwrap());
    assert_eq!(fs::read(&installed_contract)?, artifact_bytes);
    assert_eq!(
        lock["index"]["entries"][0]["contract_sha256"],
        prebind::distribution::hash(&artifact_bytes),
    );
    let generated = fs::read_to_string(&source)?;
    assert!(generated.contains("pub type UserId") && generated.contains("pub struct Product"));
    assert!(generated.contains("requested: UserId, fallback: UserId"));
    assert!(!generated.contains("fn selection"));
    assert!(!generated.contains("pub struct Appointment"));
    let cli_generated = success(
        command("generate")
            .arg(artifact)
            .args(["--methods", "product,lookup"])
            .output()?,
    );
    assert_eq!(generated.as_bytes(), cli_generated);
    let reduced = success(
        command("generate")
            .arg(artifact)
            .args(["--methods", "lookup,product", "--lite"])
            .output()?,
    );
    let reduced = String::from_utf8(reduced).unwrap();
    assert!(reduced.contains("pub fn lookup("));
    assert!(!reduced.contains("fn appointment"));

    fs::write(
        project.join("build.rs"),
        include_str!("../../installed/build.rs"),
    )?;
    let main = r#"
#![forbid(unsafe_code)]
prebind::import!(users);

fn main() -> prebind::Result<()> {
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR"));
    let mut api = users::installed(root)?.resolve::<users::UsersClient>(std::time::Duration::from_secs(5))?;
    assert_eq!(api.lookup(42, 99)?.unwrap().id, 42);
    assert_eq!(api.lookup(0, 0)?, Err(users::LookupError::Missing));
    let product: users::Product = api.product(7)?;
    println!("installed portable: {}", product.name);
    Ok(())
}
"#;
    fs::write(project.join("src/main.rs"), main)?;
    let run = || {
        Command::new(cargo)
            .current_dir(project)
            .env("CARGO_TARGET_DIR", host)
            .args(["run", "--locked", "--offline", "-j2"])
            .output()
    };
    assert!(String::from_utf8_lossy(&success(run()?)).contains("installed portable: Table"));
    let program = host.join("debug").join(format!(
        "prebind-portable-consumer{}",
        std::env::consts::EXE_SUFFIX
    ));

    fs::write(artifact, b"changed portable source")?;
    failure(cli("doctor")?, "portable contract pin mismatch");
    failure(cli("install")?, "portable contract pin mismatch");
    fs::write(artifact, &artifact_bytes)?;
    for path in [&installed_contract, &source] {
        let original = fs::read(path)?;
        let permissions = fs::metadata(path)?.permissions();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            fs::set_permissions(path, fs::Permissions::from_mode(0o600))?;
        }
        fs::write(path, b"tampered installed asset")?;
        failure(cli("doctor")?, "installed file digest mismatch");
        failure(
            Command::new(&program).output()?,
            "installed file digest mismatch",
        );
        fs::write(path, original)?;
        fs::set_permissions(path, permissions)?;
    }
    fs::write(&manifest, manifest_text.replace(pin, &"0".repeat(64)))?;
    failure(cli("doctor")?, "configured pin mismatch");
    fs::write(&manifest, &manifest_text)?;
    success(cli("doctor")?);
    fs::write(
        &manifest,
        manifest_text.replace(r#"["lookup", "product"]"#, r#"["lookup"]"#),
    )?;
    failure(cli("doctor")?, "installed wire schema differs");
    fs::write(&manifest, &manifest_text)?;

    success(remove()?);
    assert!(fs::read_to_string(&manifest)?.contains("[package.metadata.prebind]"));
    failure(cli("doctor")?, "installed names differ");
    success(cli("install")?);
    success(cli("doctor")?);
    assert!(provider_copy.exists());
    failure(
        Command::new(&program).output()?,
        "installed generation changed",
    );
    fs::write(
        project.join("src/main.rs"),
        r#"
fn main() -> prebind::Result<()> {
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR"));
    let registry = prebind::Registry::installed(root)?;
    let result = registry.dynamic("users", 1, std::time::Duration::from_secs(1));
    assert!(matches!(result, Err(err) if err.kind() == std::io::ErrorKind::NotFound));
    Ok(())
}
"#,
    )?;
    success(run()?);
    Ok(())
}
