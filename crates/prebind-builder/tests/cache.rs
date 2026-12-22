#![forbid(unsafe_code)]

use std::env;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};

use prebind::distribution::{self, hash, Lock};
use prebind::Value;

const SOURCE: &str = r#"
#[prebind::library(name = "echo", version = 1)]
pub trait Echo {
    fn echo(&mut self, text: String) -> prebind::Result<String>;
}
"#;
const FIXTURE: &str = r#"
use std::io::{self, Read, Write};
fn frame(out: &mut impl Write, flag: u32, bytes: &[u8]) -> io::Result<()> {
    out.write_all(&(flag | bytes.len() as u32).to_le_bytes())?;
    out.write_all(bytes)?;
    out.flush()
}
fn main() -> io::Result<()> {
    if std::env::current_exe()?.file_stem().unwrap() == "gh" {
        let args = std::env::args().skip(1).collect::<Vec<_>>();
        let words = args.iter().map(String::as_str).collect::<Vec<_>>();
        if let Some(index) = std::env::var_os("MOCK_INDEX") {
            let mut log = std::fs::OpenOptions::new().append(true).create(true).open(std::env::var_os("MOCK_LOG").unwrap())?;
            let index_asset = std::env::var("MOCK_INDEX_ASSET").unwrap();
            let contract_asset = std::env::var("MOCK_CONTRACT_ASSET").unwrap();
            let provider_asset = std::env::var("MOCK_PROVIDER_ASSET").unwrap();
            return match words.as_slice() {
                ["release", "download", "v1", "--repo", "test/fixture", "--pattern", asset, "--output", "-"] => {
                    writeln!(log, "download:{asset}")?;
                    let source = if *asset == index_asset {
                        index
                    } else if *asset == contract_asset {
                        std::env::var_os("MOCK_CONTRACT").unwrap()
                    } else if *asset == provider_asset {
                        std::env::var_os("MOCK_PROVIDER").unwrap()
                    } else {
                        panic!("unexpected catalog release asset");
                    };
                    io::copy(&mut std::fs::File::open(source)?, &mut io::stdout())?;
                    Ok(())
                }
                ["attestation", "verify", path, "--repo", "test/fixture"] => {
                    let file = std::path::Path::new(path).file_name().unwrap().to_str().unwrap();
                    writeln!(log, "attest:{file}")?;
                    if std::env::var("MOCK_REJECT").as_deref() == Ok(file) {
                        return Err(io::Error::other("mocked attestation failure"));
                    }
                    if std::env::var("MOCK_TAMPER").as_deref() == Ok(file) {
                        std::fs::OpenOptions::new().append(true).open(path)?.write_all(b"!")?;
                    }
                    Ok(())
                }
                _ => panic!("unexpected catalog gh invocation"),
            };
        }
        return match words.as_slice() {
            ["release", "download", "v1", "--repo", "test/fixture", "--pattern", asset, "--output", "-"] => {
                let src = match *asset {
                    "contract.json" => "MOCK_CONTRACT",
                    "provider.bin" => "MOCK_PROVIDER",
                    _ => panic!("unexpected asset"),
                };
                io::copy(&mut std::fs::File::open(std::env::var_os(src).unwrap())?, &mut io::stdout())?;
                Ok(())
            }
            ["attestation", "verify", file, "--repo", "test/fixture"] => {
                let file = std::path::Path::new(file).file_name().unwrap();
                let mut log = std::fs::OpenOptions::new().append(true).create(true).open(std::env::var_os("MOCK_LOG").unwrap())?;
                writeln!(log, "{}", file.to_string_lossy())?;
                if file == "provider" && std::env::var_os("MOCK_REJECT").is_some() {
                    return Err(io::Error::other("private gh stderr must not be forwarded"));
                }
                Ok(())
            }
            _ => panic!("unexpected gh invocation"),
        };
    }
    if let Some(path) = std::env::var_os("ECHO_STARTS") {
        let mut log = std::fs::OpenOptions::new().append(true).create(true).open(path)?;
        writeln!(log, "{}", std::process::id())?;
    }
    let mut out = io::stdout().lock();
    let mut input = io::stdin().lock();
    frame(&mut out, 0, env!("MOCK_HELLO").as_bytes())?;
    let mut counter = 0u64;
    loop {
        let mut header = [0; 4];
        match input.read_exact(&mut header) {
            Err(error) if error.kind() == io::ErrorKind::UnexpectedEof => return Ok(()),
            other => other?,
        }
        let size = u32::from_le_bytes(header);
        assert_eq!(size >> 31, 1);
        let mut body = vec![0; (size & 0x7fff_ffff) as usize];
        input.read_exact(&mut body)?;
        assert_eq!(body[..6], [0, 0, 0, 0, 0, 0x91]);
        if &body[6..] == b"\xaa__dev_tick" {
            counter += 1;
            let answer = format!("{}:{counter}", std::process::id());
            let mut reply = vec![0, 0xa0 | answer.len() as u8];
            reply.extend_from_slice(answer.as_bytes());
            frame(&mut out, 1 << 31, &reply)?;
            continue;
        }
        body[5] = 0;
        frame(&mut out, 1 << 31, &body[5..])?;
    }
}
"#;

struct Fixture {
    _temp: tempfile::TempDir,
    root: PathBuf,
    provider: PathBuf,
    contract: PathBuf,
    pin: String,
    contract_pin: String,
}

impl Fixture {
    fn new() -> io::Result<Self> {
        Self::with_contract(SOURCE, "1.0.0")
    }

    fn with_contract(declaration: &str, version: &str) -> io::Result<Self> {
        Self::with_program(declaration, version, FIXTURE)
    }

    fn with_program(declaration: &str, version: &str, program: &str) -> io::Result<Self> {
        let temp = tempfile::tempdir()?;
        let root = temp.path().canonicalize()?;
        let source = root.join("provider.rs");
        let contract = root.join("contract.json");
        let provider = root.join(format!("echo{}", env::consts::EXE_SUFFIX));
        let artifact = prebind_codegen::export(declaration, "Echo", version)?;
        let named = prebind::serde_json::to_vec(&artifact)?;
        fs::write(&source, program)?;
        fs::write(&contract, &named)?;
        let hello = prebind::serde_json::json!({
            "kind":"hello", "protocol":prebind::PROTOCOL_VERSION, "contract": artifact.contract()?
        });
        ok(
            Command::new(env::var_os("RUSTC").unwrap_or_else(|| "rustc".into()))
                .arg(&source)
                .arg("-o")
                .arg(&provider)
                .env("MOCK_HELLO", hello.to_string())
                .output()?,
        );
        let pin = prebind::digest(&provider)?;
        Ok(Self {
            _temp: temp,
            root,
            provider,
            contract,
            pin,
            contract_pin: hash(&named),
        })
    }

    fn project(&self, name: &str) -> io::Result<PathBuf> {
        let project = self.root.join(name);
        fs::create_dir(&project)?;
        fs::write(project.join("Cargo.toml"), format!(
            "[package]\nname = \"{name}\"\nversion = \"0.1.0\" # preserve\nedition = \"2021\"\n[workspace]\n[lib]\npath = \"lib.rs\"\n"
        ))?;
        fs::write(project.join("lib.rs"), "")?;
        fs::write(
            project.join("Cargo.lock"),
            format!("version = 4\n[[package]]\nname = \"{name}\"\nversion = \"0.1.0\"\n"),
        )?;
        Ok(project)
    }

    fn cache(&self) -> PathBuf {
        self.root.join("cache")
    }

    fn cli(&self, at: &Path) -> Command {
        let mut command = Command::new(env!("CARGO_BIN_EXE_prebind-builder"));
        command
            .current_dir(at)
            .env("PREBIND_CACHE_DIR", self.cache())
            .env("CARGO_NET_OFFLINE", "true");
        command
    }

    fn put(&self) -> Command {
        let mut command = self.cli(&self.root);
        command
            .args(["cache", "put"])
            .arg(&self.contract)
            .arg(&self.provider)
            .arg(&self.pin);
        command
    }

    fn add(&self, project: &Path) -> Command {
        let mut command = self.cli(project);
        command.args([
            "add",
            "echo",
            "--cached",
            &self.contract_pin,
            &self.pin,
            "--methods",
            "echo",
        ]);
        command
    }

    fn clean(&self, apply: bool) -> Command {
        let mut command = self.cli(&self.root);
        command.args(["cache", "remove", &self.contract_pin, &self.pin]);
        if apply {
            command.arg("--apply");
        }
        command
    }

    fn entry(&self) -> PathBuf {
        self.cache()
            .join(distribution::TARGET)
            .join(&self.contract_pin)
            .join(&self.pin)
    }

    fn catalog(&self, project: &Path, target: &str, release: &str) -> io::Result<()> {
        fs::write(project.join("Prebind.toml"), format!(
            "[providers.echo.targets.{target}]\ncontract_sha256 = \"{}\"\nprovider_sha256 = \"{}\"\n{release}",
            self.contract_pin, self.pin
        ))
    }
}

fn ok(result: Output) -> String {
    assert!(
        result.status.success(),
        "{}",
        String::from_utf8_lossy(&result.stderr)
    );
    String::from_utf8(result.stdout).unwrap()
}

fn rejected(result: Output, reason: &str) -> String {
    assert!(
        !result.status.success(),
        "{}",
        String::from_utf8_lossy(&result.stdout)
    );
    let stderr = String::from_utf8(result.stderr).unwrap();
    assert!(stderr.contains(reason), "{stderr}");
    stderr
}

fn overwrite(path: &Path, bytes: &[u8]) -> io::Result<()> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(path, fs::Permissions::from_mode(0o600))?;
    }
    fs::write(path, bytes)
}

#[test]
fn pipeline_checks_then_runs_installed_portable_steps_without_replay() -> io::Result<()> {
    use std::io::Write as _;
    const PROGRAM: &str = r##"
#![forbid(unsafe_code)]
use std::io::{self, Read, Write};
fn frame(out: &mut impl Write, bytes: &[u8]) -> io::Result<()> {
    out.write_all(&(bytes.len() as u32).to_le_bytes())?;
    out.write_all(bytes)?;
    out.flush()
}
fn main() -> io::Result<()> {
    let name = "__PIPELINE_NAME__";
    let trace = |event: &str| -> io::Result<()> {
        if let Some(path) = std::env::var_os("PIPELINE_TEST_LOG") {
            writeln!(std::fs::OpenOptions::new().create(true).append(true).open(path)?, "{event}:{name}")?;
        }
        Ok(())
    };
    trace("start")?;
    let mut out = io::stdout().lock();
    let mut input = io::stdin().lock();
    frame(&mut out, env!("MOCK_HELLO").as_bytes())?;
    loop {
        let mut header = [0; 4];
        match input.read_exact(&mut header) {
            Err(error) if error.kind() == io::ErrorKind::UnexpectedEof => return Ok(()),
            other => other?,
        }
        let len = u32::from_le_bytes(header) as usize;
        assert!(len <= 1024 * 1024);
        let mut body = vec![0; len];
        input.read_exact(&mut body)?;
        let request = std::str::from_utf8(&body).unwrap();
        assert!(request.contains(r#""method":"echo""#));
        let argument = request.split_once(r#""text":""#).unwrap().1.strip_suffix(r#""}}"#).unwrap();
        trace("call")?;
        if argument == "too_big" {
            frame(&mut out, format!(r#"{{"kind":"ok","value":"{}"}}"#, "x".repeat(256 * 1024 + 1)).as_bytes())?;
        } else if name == "second" && argument == "reject:first" {
            frame(&mut out, br#"{"kind":"error","message":"fixture rejected the call"}"#)?;
        } else {
            frame(&mut out, format!(r#"{{"kind":"ok","value":"{argument}:{name}"}}"#).as_bytes())?;
        }
    }
}
"##;
    let declaration = SOURCE.replace(
        "    fn echo",
        "    fn number(&mut self, value: u32) -> prebind::Result<u32>;\n    fn hidden(&mut self, text: String) -> prebind::Result<String>;\n    fn echo",
    );
    let fixture = |name: &str| {
        Fixture::with_program(
            &declaration.replace("name = \"echo\"", &format!("name = \"{name}\"")),
            "1.0.0",
            &PROGRAM.replace("__PIPELINE_NAME__", name),
        )
    };
    let first = fixture("first")?;
    let second = fixture("second")?;
    let project = first.project("pipeline")?;
    let virgin = first
        .cli(&project)
        .args(["pipeline", "generate", "first.echo"])
        .output()?;
    assert!(virgin.stdout.is_empty());
    rejected(virgin, "run cargo prebind install");
    assert!(!project.join(".prebind-project.lock").exists());
    for (name, f) in [("first", &first), ("second", &second)] {
        ok(first
            .cli(&project)
            .args(["add", name, "--contract"])
            .arg(&f.contract)
            .arg("--provider")
            .arg(&f.provider)
            .args(["--sha256", &f.pin, "--methods", "echo,number"])
            .output()?);
    }
    let manifest = project.join("Cargo.toml");
    let mut document = fs::read_to_string(&manifest)?
        .parse::<toml_edit::DocumentMut>()
        .unwrap();
    document["package"]["metadata"]["prebind"]["first"]["aliases"] =
        toml_edit::value(["first_alias"].into_iter().collect::<toml_edit::Array>());
    fs::write(manifest, document.to_string())?;
    let log = project.join("providers.log");
    let command = |action: &str, steps: &[&str]| {
        let mut command = first.cli(&project);
        command
            .args(["pipeline", action])
            .args(steps)
            .env("PIPELINE_TEST_LOG", &log);
        command
    };
    let steps = ["first.echo", "second.echo"];
    let verify = || command("check", &steps).output();
    rejected(verify()?, "no Prebind installation");
    assert!(!log.exists());
    ok(first.cli(&project).arg("install").output()?);
    let lock = Lock::read(&project, distribution::TARGET)?;
    let report = ok(verify()?);
    assert_eq!(ok(verify()?), report);
    let string = prebind::json!({"kind": "primitive", "shape": "string"});
    assert_eq!(
        prebind::serde_json::from_str::<prebind::Value>(&report)?,
        prebind::json!({
            "generation": lock.generation,
            "steps": [
                {"provider":"first","method":"echo","input":string,"output":string},
                {"provider":"second","method":"echo","input":string,"output":string}
            ]
        })
    );
    let canonical = ["first.echo", "second.echo", "first.echo"];
    let aliased = ["first_alias.echo", "second.echo", "first_alias.echo"];
    let generated = ok(command("generate", &aliased).output()?);
    assert_eq!(generated, ok(command("generate", &canonical).output()?));
    assert_eq!(generated, ok(command("generate", &aliased).output()?));
    assert!(generated.contains(&format!(
        "pub const GENERATION: &str = {:?};",
        lock.generation
    )));
    assert!(generated.contains("env!(\"PREBIND_BINDING_GENERATION\")"));
    assert_eq!(generated.matches("crate::first::with").count(), 1);
    assert_eq!(generated.matches("crate::second::with").count(), 1);
    assert!(!generated.contains("first_alias"));
    assert!(!generated.contains(&project.to_string_lossy().into_owned()));
    assert!(generated.contains(
        "crate::first::with(|__prebind_0| {\n        crate::second::with(|__prebind_1| {\n            let value = __prebind_0.echo(input)?;\n            let value = __prebind_1.echo(value)?;\n            __prebind_0.echo(value)"
    ));
    assert!(!log.exists());
    let run = |steps: &[&str], input: &[u8]| -> io::Result<Output> {
        let mut child = command("run", steps)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()?;
        let written = child.stdin.take().unwrap().write_all(input);
        let result = child.wait_with_output()?;
        if let Err(error) = written {
            assert_eq!(error.kind(), io::ErrorKind::BrokenPipe);
            assert!(!result.status.success());
        }
        Ok(result)
    };
    for (selectors, reason) in [
        (
            vec!["first.echo", "second.number"],
            "pipeline shape mismatch",
        ),
        (
            vec!["first.echo", "second.hidden"],
            "pipeline method is not installed",
        ),
        (vec!["third.echo"], "unknown pipeline provider"),
        (vec!["first.echo"; 17], "1 to 16 steps"),
    ] {
        let generate = command("generate", &selectors).output()?;
        assert!(generate.stdout.is_empty());
        rejected(generate, reason);
        let result = run(&selectors, br#""hello""#)?;
        assert!(result.stdout.is_empty());
        rejected(result, reason);
    }
    for (input, reason) in [
        (&b"42"[..], "pipeline input does not match"),
        (&b"\"hello\" false"[..], "trailing characters"),
        (
            &vec![b' '; 256 * 1024 + 1][..],
            "pipeline JSON exceeds 256 KiB",
        ),
    ] {
        let result = run(&steps, input)?;
        assert!(result.stdout.is_empty());
        rejected(result, reason);
    }
    assert!(!log.exists());
    assert_eq!(
        ok(run(
            &["first.echo", "second.echo", "first.echo"],
            br#""hello""#
        )?),
        "\"hello:first:second:first\"\n"
    );
    assert_eq!(
        fs::read_to_string(&log)?,
        "start:first\nstart:second\ncall:first\ncall:second\ncall:first\n"
    );
    fs::remove_file(&log)?;
    for (input, reason, trace) in [
        (
            br#""too_big""#.as_slice(),
            "pipeline JSON exceeds 256 KiB",
            "start:first\nstart:second\ncall:first\n",
        ),
        (
            br#""reject""#.as_slice(),
            "fixture rejected the call",
            "start:first\nstart:second\ncall:first\ncall:second\n",
        ),
    ] {
        let result = run(&steps, input)?;
        assert!(result.stdout.is_empty());
        rejected(result, reason);
        assert_eq!(fs::read_to_string(&log)?, trace);
        fs::remove_file(&log)?;
    }
    let artifact = distribution::asset(&project, Path::new(&lock.index.entries[1].path))?;
    overwrite(&artifact, b"wrong executable pin")?;
    let generate = command("generate", &steps).output()?;
    assert!(generate.stdout.is_empty());
    rejected(generate, "installed artifact digest mismatch");
    let result = run(&steps, br#""hello""#)?;
    assert!(result.stdout.is_empty());
    rejected(result, "installed artifact digest mismatch");
    assert!(!log.exists());
    Ok(())
}

#[test]
fn cached_add_install_doctor_and_cleanup_are_portable_across_projects() -> io::Result<()> {
    let f = Fixture::new()?;
    let project = f.project("first")?;
    let other = f.project("second")?;
    rejected(f.cli(&other).args(["add", "echo"]).output()?, "NotFound");
    assert!(!f.cache().exists());
    let a = f
        .put()
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()?;
    let b = f
        .put()
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()?;
    ok(a.wait_with_output()?);
    ok(b.wait_with_output()?);
    assert!(ok(f.clean(false).output()?).starts_with("would remove"));
    assert!(f.entry().is_dir());

    let double = f
        .add(&project)
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()?;
    let second = f
        .add(&project)
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()?;
    let first = double.wait_with_output()?;
    let second = second.wait_with_output()?;
    let (success, duplicate) = if first.status.success() {
        (first, second)
    } else {
        (second, first)
    };
    ok(success);
    rejected(duplicate, "already configured");
    f.catalog(&other, "invalid-target", "")?;
    rejected(
        f.cli(&other).args(["add", "echo"]).output()?,
        "no Prebind.toml target",
    );
    f.catalog(&other, distribution::TARGET, "")?;
    ok(f.cli(&other).args(["add", "echo"]).output()?);
    for project in [&project, &other] {
        let text = fs::read_to_string(project.join("Cargo.toml"))?;
        assert!(text.contains("version = \"0.1.0\" # preserve"));
        assert!(text.contains(&format!("contract_sha256 = \"{}\"", f.contract_pin)));
        assert!(text.contains(&format!("provider_sha256 = \"{}\"", f.pin)));
        assert!(!text.contains(&f.root.to_string_lossy().to_string()));
    }
    assert!(ok(f.cli(&project).args(["cache", "list"]).output()?).contains("echo v1"));
    fs::remove_file(&f.provider)?;
    fs::remove_file(&f.contract)?;
    let install = f
        .cli(&project)
        .arg("install")
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()?;
    rejected(f.clean(true).output()?, "referenced by a project");
    ok(install.wait_with_output()?);
    ok(f.cli(&other).arg("install").output()?);
    for project in [&project, &other] {
        assert!(ok(f.cli(project).arg("doctor").output()?).contains("installation=verified"));
        let lock = Lock::read(project, distribution::TARGET)?;
        let registry = prebind::Registry::installed(project)?;
        let mut runtime = registry.dynamic("echo", 1, std::time::Duration::from_secs(5))?;
        let [id] = runtime.bind(lock.verify(project, true)?.remove(0), ["echo"])?;
        assert_eq!(runtime.call_typed::<String>(id, ("cached",))?, "cached");
    }
    let source = fs::read_dir(f.entry())?
        .map(|entry| entry.unwrap().path())
        .find(|path| path.to_string_lossy().ends_with(".lite.rs"))
        .expect("AOT source");
    let original = fs::read(&source)?;
    overwrite(&source, b"tampered source")?;
    rejected(
        f.cli(&project).arg("doctor").output()?,
        "deterministic generation",
    );
    rejected(
        f.cli(&project).arg("install").output()?,
        "deterministic generation",
    );
    overwrite(&source, &original)?;
    let body = fs::read_to_string(project.join("Cargo.toml"))?;
    fs::write(
        project.join("Cargo.toml"),
        body.replace(distribution::TARGET, "foreign-target"),
    )?;
    rejected(f.cli(&project).arg("doctor").output()?, "no target");
    fs::write(project.join("Cargo.toml"), body)?;
    ok(f.cli(&project).args(["remove", "echo"]).output()?);
    rejected(f.clean(true).output()?, "referenced by a project");
    ok(f.cli(&other).args(["remove", "echo"]).output()?);
    ok(f.clean(true).output()?);
    assert!(!f.entry().exists());
    assert!(ok(f.cli(&project).arg("install").output()?).contains("installed=0"));
    Ok(())
}

#[test]
fn pinned_cache_rejects_forged_executables_and_tampered_contracts() -> io::Result<()> {
    let f = Fixture::new()?;
    let mut bytes = fs::read(&f.provider)?;
    let index = if cfg!(windows) {
        u32::from_le_bytes(bytes[60..64].try_into().unwrap()) as usize + 4
    } else {
        18
    };
    let wrong_host = f.root.join("foreign");
    bytes[index] ^= 0xff;
    fs::write(&wrong_host, &bytes)?;
    rejected(
        f.cli(&f.root)
            .args(["cache", "put"])
            .arg(&f.contract)
            .arg(&wrong_host)
            .arg(hash(&bytes))
            .output()?,
        "host architecture",
    );
    let project = f.project("tamper")?;
    ok(f.put().output()?);
    let contract = f.entry().join("contract.json");
    let original = fs::read(&contract)?;
    overwrite(&contract, b"{}")?;
    rejected(f.add(&project).output()?, "contract pin mismatch");
    overwrite(&contract, &original)?;
    let provider = f.entry().join(if cfg!(windows) {
        "provider.exe"
    } else {
        "provider"
    });
    let mut original = fs::read(&provider)?;
    original.push(0);
    overwrite(&provider, &original)?;
    rejected(f.add(&project).output()?, "provider pin mismatch");
    #[cfg(unix)]
    {
        let symlink = f.root.join("cache-symlink");
        std::os::unix::fs::symlink(f.cache(), &symlink)?;
        rejected(
            f.cli(&project)
                .args(["cache", "list"])
                .env("PREBIND_CACHE_DIR", symlink)
                .output()?,
            "symlink",
        );
    }
    Ok(())
}

#[test]
fn fetch_checks_exact_release_assets_pins_and_both_attestations_before_publish() -> io::Result<()> {
    let f = Fixture::new()?;
    let project = f.project("fetch")?;
    let gh = f.root.join(format!("gh{}", env::consts::EXE_SUFFIX));
    fs::copy(&f.provider, gh)?;
    let paths = env::join_paths(
        std::iter::once(f.root.clone()).chain(env::split_paths(&env::var_os("PATH").unwrap())),
    )
    .unwrap();
    let log = f.root.join("gh.log");
    let release = "repo = \"test/fixture\"\ntag = \"v1\"\ncontract_asset = \"contract.json\"\nprovider_asset = \"provider.bin\"\n";
    let fetch = || {
        let mut command = f.cli(&project);
        command
            .args(["fetch", "echo"])
            .env("PATH", &paths)
            .env("MOCK_LOG", &log)
            .env("MOCK_CONTRACT", &f.contract)
            .env("MOCK_PROVIDER", &f.provider);
        command
    };
    f.catalog(
        &project,
        distribution::TARGET,
        &release.replace("provider.bin", "provider.*"),
    )?;
    rejected(fetch().output()?, "exact");
    f.catalog(&project, distribution::TARGET, release)?;
    rejected(
        f.cli(&project)
            .args(["add", "echo"])
            .env("PATH", &paths)
            .output()?,
        "NotFound",
    );
    assert!(!log.exists());
    let wrong = f.root.join("wrong-contract.json");
    fs::write(&wrong, b"{}")?;
    rejected(
        fetch().env("MOCK_CONTRACT", &wrong).output()?,
        "contract pin mismatch",
    );
    assert!(!log.exists());
    assert!(!f.entry().exists());
    let oversized = f.root.join("oversized-contract.json");
    fs::File::create(&oversized)?.set_len(prebind_codegen::MAX_INPUT as u64 + 1)?;
    rejected(
        fetch().env("MOCK_CONTRACT", &oversized).output()?,
        "asset exceeds size limit",
    );
    assert!(!log.exists());
    assert!(!f.entry().exists());
    let error = rejected(
        fetch().env("MOCK_REJECT", "1").output()?,
        "attestation verification failed",
    );
    assert!(!error.contains("private gh stderr"));
    assert_eq!(fs::read_to_string(&log)?, "contract.json\nprovider\n");
    assert!(!f.entry().exists());
    fs::remove_file(&log)?;
    ok(fetch().output()?);
    assert_eq!(fs::read_to_string(&log)?, "contract.json\nprovider\n");
    ok(f.cli(&project).args(["add", "echo"]).output()?);
    ok(f.cli(&project).arg("install").output()?);
    Ok(())
}

#[test]
fn catalog_fetch_verifies_exact_assets_and_attestations_before_import() -> io::Result<()> {
    let f = Fixture::new()?;
    let project = f.project("catalog-fetch")?;
    let manifest = project.join("Cargo.toml");
    let index = f.root.join("catalog-index.json");
    let starts = f.root.join("starts");
    let log = f.root.join("catalog-gh.log");
    fs::copy(
        &f.provider,
        f.root.join(format!("gh{}", env::consts::EXE_SUFFIX)),
    )?;
    let paths = env::join_paths(
        std::iter::once(f.root.clone()).chain(env::split_paths(&env::var_os("PATH").unwrap())),
    )
    .unwrap();
    let host = distribution::TARGET;
    let index_asset = format!("catalog-{host}.json");
    let contract_asset = format!("echo-{host}.json");
    let provider_asset = format!("echo-{host}{}", env::consts::EXE_SUFFIX);
    let contract_file = format!("{}.json", f.contract_pin);
    let spec = prebind::json!({
        "format": 1, "target": host, "aliases": {},
        "providers": [{
            "name": "echo", "version": "1.0.0",
            "contract_sha256": f.contract_pin, "provider_sha256": f.pin,
        }],
    });
    let body = prebind::serde_json::to_vec(&spec)?;
    fs::write(&index, &body)?;
    let pin = hash(&body);
    let cli = || {
        let mut cli = f.cli(&f.root);
        cli.env("PATH", &paths)
            .env("MOCK_INDEX", &index)
            .env("MOCK_LOG", &log)
            .env("MOCK_INDEX_ASSET", &index_asset)
            .env("MOCK_CONTRACT_ASSET", &contract_asset)
            .env("MOCK_PROVIDER_ASSET", &provider_asset)
            .env("MOCK_CONTRACT", &f.contract)
            .env("MOCK_PROVIDER", &f.provider)
            .env("ECHO_STARTS", &starts);
        cli
    };
    let fetch = |repo: &str, tag: &str, pin: &str| {
        let mut cli = cli();
        cli.args(["catalog", "fetch", repo, tag, pin, "--manifest-path"])
            .arg(&manifest);
        cli
    };
    let untouched = || {
        assert!(!project.join("Prebind.toml").exists());
        assert!(!f.cache().exists());
        assert!(!starts.exists());
    };
    for (repo, tag, pin, diagnostic) in [
        ("test/fixture/extra", "v1", pin.as_str(), "exact"),
        ("test/fixture", "v*", pin.as_str(), "exact"),
        (
            "test/fixture",
            "v1",
            "bad",
            "expected a catalog index SHA-256",
        ),
    ] {
        rejected(fetch(repo, tag, pin).output()?, diagnostic);
        assert!(!log.exists());
        untouched();
    }
    rejected(
        cli()
            .args(["catalog", "fetch", "test/fixture", "v1", &pin])
            .output()?,
        "NotFound",
    );
    assert!(!log.exists());
    untouched();
    rejected(
        fetch("test/fixture", "v1", &"0".repeat(64)).output()?,
        "index SHA-256 mismatch",
    );
    assert_eq!(
        fs::read_to_string(&log)?,
        format!("download:{index_asset}\n")
    );
    untouched();
    for (field, value, diagnostic) in [
        (
            "target",
            prebind::json!("other-target"),
            "unsupported catalog format",
        ),
        (
            "providers",
            prebind::json!([spec["providers"][0], spec["providers"][0]]),
            "duplicate catalog provider",
        ),
    ] {
        let mut changed = spec.clone();
        changed[field] = value;
        let changed = prebind::serde_json::to_vec(&changed)?;
        fs::write(&index, &changed)?;
        fs::remove_file(&log)?;
        rejected(
            fetch("test/fixture", "v1", &hash(&changed)).output()?,
            diagnostic,
        );
        assert_eq!(
            fs::read_to_string(&log)?,
            format!("download:{index_asset}\nattest:catalog.json\n")
        );
        untouched();
    }
    fs::write(&index, &body)?;
    fs::remove_file(&log)?;
    let wrong_contract = f.root.join("wrong-contract.json");
    fs::write(&wrong_contract, b"{}")?;
    rejected(
        fetch("test/fixture", "v1", &pin)
            .env("MOCK_CONTRACT", &wrong_contract)
            .output()?,
        "contract pin mismatch",
    );
    assert_eq!(
        fs::read_to_string(&log)?,
        format!("download:{index_asset}\nattest:catalog.json\ndownload:{contract_asset}\n")
    );
    untouched();
    for (env, asset, diagnostic) in [
        (
            "MOCK_REJECT",
            provider_asset.as_str(),
            "attestation verification failed",
        ),
        ("MOCK_TAMPER", "catalog.json", "index SHA-256 mismatch"),
        (
            "MOCK_TAMPER",
            contract_file.as_str(),
            "contract pin mismatch",
        ),
        (
            "MOCK_TAMPER",
            provider_asset.as_str(),
            "provider pin mismatch",
        ),
    ] {
        rejected(
            fetch("test/fixture", "v1", &pin).env(env, asset).output()?,
            diagnostic,
        );
        untouched();
    }

    f.catalog(&project, host, "")?;
    let catalog = project.join("Prebind.toml");
    let conflict = fs::read_to_string(&catalog)?.replace(&f.pin, &"0".repeat(64));
    fs::write(&catalog, &conflict)?;
    rejected(fetch("test/fixture", "v1", &pin).output()?, "conflicts");
    assert_eq!(fs::read_to_string(&catalog)?, conflict);
    assert!(!f.cache().exists());
    fs::remove_file(&catalog)?;
    fs::remove_file(&log)?;
    assert!(ok(fetch("test/fixture", "v1", &pin).output()?).contains("imported=1"));
    assert_eq!(
        fs::read_to_string(&log)?,
        format!("download:{index_asset}\nattest:catalog.json\ndownload:{contract_asset}\nattest:{contract_file}\ndownload:{provider_asset}\nattest:{provider_asset}\n")
    );
    assert!(!starts.exists());
    assert!(f.entry().is_dir());
    assert!(fs::read_to_string(catalog)?.contains(&f.pin));
    ok(f.cli(&project).args(["add", "echo"]).output()?);
    ok(f.cli(&project).arg("install").output()?);
    assert!(ok(f.cli(&project).arg("check").output()?).contains("installation=verified"));
    Ok(())
}

#[test]
fn exported_and_installed_sdk_scaffold_without_checkout_paths() -> io::Result<()> {
    let f = Fixture::new()?;
    let sdk = f.root.join("sdk");
    let installed = f.root.join("sdk-1.0.0");
    rejected(
        f.cli(&f.root).args(["sdk", "export", ""]).output()?,
        "usage:",
    );
    let output = ok(f.cli(&f.root).args(["sdk", "export"]).arg(&sdk).output()?);
    let pin = output
        .lines()
        .find_map(|line| line.strip_prefix("index_sha256="))
        .unwrap();
    let verify = |pin: &str| {
        f.cli(&f.root)
            .args(["sdk", "verify"])
            .arg(&sdk)
            .arg(pin)
            .output()
    };
    let install = |pin: &str| {
        f.cli(&f.root)
            .args(["sdk", "install"])
            .arg(&sdk)
            .arg(pin)
            .arg(&installed)
            .output()
    };
    assert!(ok(verify(pin)?).contains("sdk=verified"));
    rejected(verify(&"0".repeat(64))?, "SDK index SHA-256 mismatch");
    for bad in ["not-a-pin", &"0".repeat(64)] {
        rejected(install(bad)?, "SDK index SHA-256 mismatch");
        assert!(!installed.exists());
    }
    let index = sdk.join("sdk.json");
    let inventory = fs::read(&index)?;
    fs::write(&index, b"not JSON")?;
    rejected(verify(pin)?, "SDK index SHA-256 mismatch");
    rejected(install(pin)?, "SDK index SHA-256 mismatch");
    assert!(!installed.exists());
    fs::write(&index, &inventory)?;
    assert!(sdk.join("crates/prebind/build.rs").is_file());
    rejected(
        f.cli(&f.root).args(["sdk", "export"]).arg(&sdk).output()?,
        "already exists",
    );
    let cli = sdk
        .join("bin")
        .join(format!("cargo-prebind{}", env::consts::EXE_SUFFIX));
    let backup = f.root.join("original-cli");
    fs::rename(&cli, &backup)?;
    fs::write(&cli, b"not the trusted CLI")?;
    rejected(verify(pin)?, "SDK files differ");
    rejected(install(pin)?, "SDK files differ");
    assert!(!installed.exists());
    fs::remove_file(&cli)?;
    fs::rename(&backup, &cli)?;
    let build_script = sdk.join("crates/prebind/build.rs");
    let original_script = fs::read(&build_script)?;
    fs::write(&build_script, b"fn main() {}")?;
    rejected(verify(pin)?, "SDK files differ");
    rejected(install(pin)?, "SDK files differ");
    assert!(!installed.exists());
    fs::write(&build_script, original_script)?;
    assert!(ok(verify(pin)?).contains("sdk=verified"));
    fs::write(sdk.join("unindexed.txt"), "do not install")?;
    assert!(ok(install(pin)?).contains(&format!("index_sha256={pin}")));
    assert_eq!(inventory, fs::read(installed.join("sdk.json"))?);
    assert!(!installed.join("unindexed.txt").exists());
    rejected(install(pin)?, "already exists");
    assert_eq!(inventory, fs::read(installed.join("sdk.json"))?);
    let command = |exe: &Path, path: &Path| {
        let mut command = Command::new(exe);
        command
            .current_dir(path)
            .env("CARGO_NET_OFFLINE", "true")
            .env("PREBIND_CACHE_DIR", f.cache());
        command
    };
    for (profile, source) in [("standard", &sdk), ("micro", &installed)] {
        let exe = source.join("bin").join(cli.file_name().unwrap());
        let path = f.root.join(profile);
        ok(command(&exe, &f.root)
            .args(["prebind", "new"])
            .arg(&path)
            .args(["--profile", profile])
            .output()?);
        let manifest = fs::read_to_string(path.join("Cargo.toml"))?;
        assert!(manifest.contains(&source.file_name().unwrap().to_string_lossy().to_string()));
        assert!(!manifest.contains(
            Path::new(env!("CARGO_MANIFEST_DIR"))
                .ancestors()
                .nth(2)
                .unwrap()
                .to_str()
                .unwrap()
        ));
        assert!(!path.join(".cargo/config.toml").exists());
        let inherited = env::var_os("PATH").unwrap_or_default();
        let dirs = env::split_paths(&inherited);
        let paths =
            env::join_paths(std::iter::once(exe.parent().unwrap().to_path_buf()).chain(dirs))
                .unwrap();
        assert!(ok(
            Command::new(env::var_os("CARGO").unwrap_or_else(|| "cargo".into()))
                .current_dir(&path)
                .env("PATH", paths)
                .env("PREBIND_CACHE_DIR", f.cache())
                .env("CARGO_NET_OFFLINE", "true")
                .args(["prebind", "run"])
                .output()?
        )
        .contains("Prebind project ready"));
        let config = path.join(".cargo/config.toml");
        fs::create_dir(path.join(".cargo"))?;
        fs::write(&config, "[alias]\nlocal = \"check\"\n")?;
        ok(command(&exe, &path).arg("init").output()?);
        assert_eq!(fs::read_to_string(&config)?, "[alias]\nlocal = \"check\"\n");
        fs::write(&config, "[alias]\nprebind = \"check\"\n")?;
        rejected(command(&exe, &path).arg("init").output()?, "conflicts");
    }
    fs::remove_file(build_script)?;
    rejected(
        command(&cli, &f.root)
            .args(["new", "broken-sdk"])
            .output()?,
        "build.rs",
    );
    assert!(!f.root.join("broken-sdk").exists());
    Ok(())
}

#[test]
fn catalog_transfer_verifies_pins_without_launching_provider() -> io::Result<()> {
    let f = Fixture::new()?;
    let toolbox = Fixture::with_contract(
        &SOURCE
            .replace(r#""echo""#, r#""toolbox""#)
            .replace("fn echo(", "fn hex_echo("),
        "1.0.0",
    )?;
    let project = f.project("catalog-source")?;
    let consumer = f.project("catalog-destination")?;
    let catalog = f.root.join("exported-catalog");
    let starts = f.root.join("launches");
    let manifest = consumer.join("Cargo.toml");
    let original_manifest = fs::read(&manifest)?;
    let project_lock = consumer.join(".prebind-project.lock");
    let catalog_path = consumer.join("Prebind.toml");
    let preview_cache = f.root.join("preview-cache");
    let import_cache = f.root.join("import-cache");
    ok(f.put().output()?);
    ok(toolbox.put().env("PREBIND_CACHE_DIR", f.cache()).output()?);
    rejected(
        f.cli(&project).args(["catalog", "export", ""]).output()?,
        "usage:",
    );
    f.catalog(&project, "other-target", "")?;
    rejected(
        f.cli(&project)
            .args(["catalog", "export"])
            .arg(&catalog)
            .output()?,
        "no authorized catalog providers",
    );
    assert!(!catalog.exists());
    f.catalog(&project, distribution::TARGET, "")?;
    let source_catalog = project.join("Prebind.toml");
    fs::write(&source_catalog, format!(
        "{}\n[providers.toolbox.targets.{}]\ncontract_sha256 = \"{}\"\nprovider_sha256 = \"{}\"\n[aliases]\nhex = \"toolbox\"\n",
        fs::read_to_string(&source_catalog)?, distribution::TARGET, toolbox.contract_pin, toolbox.pin,
    ))?;
    let output = ok(f
        .cli(&project)
        .args(["catalog", "export"])
        .arg(&catalog)
        .output()?);
    let pin = output
        .lines()
        .find_map(|line| line.strip_prefix("index_sha256="))
        .unwrap();
    let import_at = |at: &Path, index: &str| {
        let mut command = f.cli(at);
        command
            .env("PREBIND_CACHE_DIR", &import_cache)
            .env("ECHO_STARTS", &starts)
            .args(["catalog", "import"])
            .arg(&catalog)
            .arg(index);
        command
    };
    let import = |index: &str| import_at(&consumer, index);
    let preview = |at: &Path, index: &str| {
        let mut command = f.cli(at);
        command
            .env("PREBIND_CACHE_DIR", &preview_cache)
            .env("ECHO_STARTS", &starts)
            .args(["catalog", "preview"])
            .arg(&catalog)
            .arg(index);
        command
    };
    let preview_rejected = |output: Output, diagnostic: &str| {
        assert!(
            output.stdout.is_empty(),
            "preview returned a report on failure"
        );
        rejected(output, diagnostic);
    };
    let read_preview =
        |output| -> io::Result<Value> { Ok(prebind::serde_json::from_str(&ok(output))?) };
    let plan_pin = |report: &Value| {
        let pin = report["plan_sha256"]
            .as_str()
            .expect("catalog preview plan");
        assert!(distribution::valid_pin(pin));
        pin.to_owned()
    };
    let no_changes = |expected_catalog: Option<&[u8]>, locked: bool| -> io::Result<()> {
        assert_eq!(fs::read(&manifest)?, original_manifest);
        if let Some(expected) = expected_catalog {
            assert_eq!(fs::read(&catalog_path)?, expected);
        } else {
            assert!(!catalog_path.exists());
        }
        assert_eq!(project_lock.exists(), locked);
        assert!(!preview_cache.exists());
        assert!(!consumer.join(".prebind").exists());
        assert!(!starts.exists());
        Ok(())
    };
    let wrong_pin = format!(
        "{}{}",
        if pin.starts_with('0') { '1' } else { '0' },
        &pin[1..]
    );
    preview_rejected(
        preview(&consumer, &wrong_pin).output()?,
        "index SHA-256 mismatch",
    );
    for flags in [
        &["--replace"][..],
        &["--expect-plan", &wrong_pin],
        &["--manifest-path"],
        &[
            "--manifest-path",
            "Cargo.toml",
            "--manifest-path",
            "Cargo.toml",
        ],
    ] {
        preview_rejected(preview(&consumer, pin).args(flags).output()?, "usage:");
    }
    preview_rejected(
        preview(&consumer, pin)
            .args(["--manifest-path", "Cargo.lock"])
            .output()?,
        "expected an explicit Cargo.toml manifest",
    );
    let first = ok(preview(&consumer, pin).output()?);
    assert_eq!(
        first,
        ok(preview(&f.root, pin)
            .arg("--manifest-path")
            .arg(&manifest)
            .output()?)
    );
    let initial_report = prebind::serde_json::from_str::<Value>(&first)?;
    let add_plan = plan_pin(&initial_report);
    let echo_pins = prebind::json!({"contract_sha256": f.contract_pin, "provider_sha256": f.pin});
    let toolbox_pins =
        prebind::json!({"contract_sha256": toolbox.contract_pin, "provider_sha256": toolbox.pin});
    let add_report = prebind::json!({
        "format": 1, "target": distribution::TARGET, "index_sha256": pin, "plan_sha256": add_plan, "requires_replace": false,
        "providers": [
            {"name": "echo", "action": "add", "previous": null, "incoming": echo_pins},
            {"name": "toolbox", "action": "add", "previous": null, "incoming": toolbox_pins},
        ],
        "aliases": [{"name": "hex", "action": "add", "previous": null, "incoming": "toolbox"}],
    });
    assert_eq!(initial_report, add_report);
    no_changes(None, false)?;
    for (flags, diagnostic) in [
        (
            &["--expect-plan", "bad"][..],
            "expected a reviewed catalog plan SHA-256 digest",
        ),
        (&["--expect-plan"], "usage:"),
        (
            &["--expect-plan", &add_plan, "--expect-plan", &add_plan],
            "usage:",
        ),
        (&["--manifest-path"], "usage:"),
        (&["--manifest-path", "--replace"], "usage:"),
        (
            &[
                "--manifest-path",
                "Cargo.toml",
                "--manifest-path",
                "Cargo.toml",
            ],
            "usage:",
        ),
        (&["--replace", "--replace"], "usage:"),
        (&["--unknown"], "usage:"),
    ] {
        preview_rejected(import(pin).args(flags).output()?, diagnostic);
    }
    preview_rejected(
        f.cli(&consumer)
            .args([
                "catalog",
                "fetch",
                "test/fixture",
                "v1",
                pin,
                "--expect-plan",
                &add_plan,
            ])
            .output()?,
        "usage:",
    );
    no_changes(None, false)?;
    rejected(import(&wrong_pin).output()?, "index SHA-256 mismatch");
    let payload =
        catalog
            .join("providers")
            .join(format!("{}{}", toolbox.pin, env::consts::EXE_SUFFIX));
    let backup = f.root.join("provider-backup");
    fs::rename(&payload, &backup)?;
    let mut wrong = fs::read(&backup)?;
    wrong.push(0);
    fs::write(&payload, wrong)?;
    preview_rejected(preview(&consumer, pin).output()?, "pin mismatch");
    rejected(import(pin).output()?, "pin mismatch");
    fs::remove_file(&payload)?;
    fs::rename(&backup, &payload)?;
    no_changes(None, false)?;
    let stale = "reviewed catalog plan changed; preview again";
    let index = catalog.join("catalog.json");
    let index_bytes = fs::read(&index)?;
    let mut changed_index = index_bytes.clone();
    changed_index.push(b'\n');
    let changed_pin = hash(&changed_index);
    fs::write(&index, changed_index)?;
    preview_rejected(
        import(&changed_pin)
            .args(["--expect-plan", &add_plan])
            .output()?,
        stale,
    );
    fs::write(&index, index_bytes)?;
    no_changes(None, true)?;
    assert!(!import_cache.exists());
    fs::write(&catalog_path, b"")?;
    let empty_report = read_preview(preview(&consumer, pin).output()?)?;
    let empty_plan = plan_pin(&empty_report);
    assert_ne!(empty_plan, add_plan);
    let mut expected_empty = add_report.clone();
    expected_empty["plan_sha256"] = empty_plan.into();
    assert_eq!(empty_report, expected_empty);
    preview_rejected(
        import(pin).args(["--expect-plan", &add_plan]).output()?,
        stale,
    );
    no_changes(Some(b""), true)?;
    assert!(!import_cache.exists());

    let fresh = f.project("catalog-fresh")?;
    let fresh_manifest = fresh.join("Cargo.toml");
    let original_fresh = fs::read_to_string(&fresh_manifest)?;
    assert_eq!(read_preview(preview(&fresh, pin).output()?)?, add_report);
    let changed_fresh = format!("{original_fresh}\n# Cargo.toml is not part of the plan\n");
    fs::write(&fresh_manifest, &changed_fresh)?;
    let fresh_cache = f.root.join("fresh-import-cache");
    ok(import_at(&f.root, &pin.to_ascii_uppercase())
        .env("PREBIND_CACHE_DIR", &fresh_cache)
        .args([
            "--expect-plan",
            &add_plan.to_ascii_uppercase(),
            "--manifest-path",
        ])
        .arg(&fresh_manifest)
        .output()?);
    assert!(fresh_cache.is_dir());
    assert_eq!(fs::read_to_string(&fresh_manifest)?, changed_fresh);
    let fresh_catalog = fs::read(fresh.join("Prebind.toml"))?;
    let replay_cache = f.root.join("replay-cache");
    preview_rejected(
        import_at(&fresh, pin)
            .env("PREBIND_CACHE_DIR", &replay_cache)
            .args(["--expect-plan", &add_plan])
            .output()?,
        stale,
    );
    assert!(!replay_cache.exists());
    assert_eq!(fs::read(fresh.join("Prebind.toml"))?, fresh_catalog);
    assert!(!starts.exists());

    f.catalog(&consumer, distribution::TARGET, "")?;
    let wrong_provider = format!(
        "{}{}",
        if f.pin.starts_with('0') { '1' } else { '0' },
        &f.pin[1..]
    );
    let conflict = fs::read_to_string(&catalog_path)?.replace(&f.pin, &wrong_provider);
    fs::write(&catalog_path, &conflict)?;
    let mut expected_conflict = add_report.clone();
    let conflict_report = read_preview(preview(&consumer, pin).output()?)?;
    let conflict_plan = plan_pin(&conflict_report);
    expected_conflict["plan_sha256"] = conflict_plan.clone().into();
    expected_conflict["requires_replace"] = true.into();
    expected_conflict["providers"][0]["action"] = "replace".into();
    expected_conflict["providers"][0]["previous"] =
        prebind::json!({"contract_sha256": f.contract_pin, "provider_sha256": wrong_provider});
    assert_eq!(conflict_report, expected_conflict);
    no_changes(Some(conflict.as_bytes()), true)?;
    rejected(import(pin).output()?, "conflicts");
    preview_rejected(
        import(pin)
            .args(["--expect-plan", &conflict_plan])
            .output()?,
        "conflicts",
    );
    assert_eq!(fs::read_to_string(&catalog_path)?, conflict);
    let edited = format!("{conflict}\n# edited after review\n");
    fs::write(&catalog_path, &edited)?;
    preview_rejected(
        import(pin)
            .args(["--replace", "--expect-plan", &conflict_plan])
            .output()?,
        stale,
    );
    no_changes(Some(edited.as_bytes()), true)?;
    assert!(!import_cache.exists());
    fs::write(&catalog_path, &conflict)?;
    ok(import_at(&f.root, pin)
        .arg("--manifest-path")
        .arg(&manifest)
        .args(["--expect-plan", &conflict_plan, "--replace"])
        .output()?);
    let commented = fs::read_to_string(&catalog_path)?.replace(
        r#"hex = "toolbox""#,
        r#"hex = "toolbox" # keep alias comment"#,
    );
    assert!(commented.contains("# keep alias comment"));
    fs::write(&catalog_path, &commented)?;
    let mut expected_unchanged = add_report;
    let unchanged_report = read_preview(preview(&consumer, pin).output()?)?;
    let unchanged_plan = plan_pin(&unchanged_report);
    assert_ne!(unchanged_plan, conflict_plan);
    expected_unchanged["plan_sha256"] = unchanged_plan.clone().into();
    for table in ["providers", "aliases"] {
        for item in expected_unchanged[table].as_array_mut().unwrap() {
            item["action"] = "unchanged".into();
            item["previous"] = item["incoming"].clone();
        }
    }
    assert_eq!(unchanged_report, expected_unchanged);
    assert_eq!(
        read_preview(
            preview(&f.root, pin)
                .arg("--manifest-path")
                .arg(&manifest)
                .output()?
        )?,
        expected_unchanged
    );
    no_changes(Some(commented.as_bytes()), true)?;
    ok(import(pin)
        .args(["--expect-plan", &unchanged_plan])
        .output()?);
    ok(import(pin).output()?);
    assert_eq!(
        read_preview(preview(&consumer, pin).output()?)?,
        expected_unchanged
    );
    no_changes(Some(commented.as_bytes()), true)?;
    ok(f.cli(&consumer)
        .env("PREBIND_CACHE_DIR", f.root.join("import-cache"))
        .args(["add", "echo"])
        .output()?);
    ok(f.cli(&consumer)
        .env("PREBIND_CACHE_DIR", f.root.join("import-cache"))
        .env("ECHO_STARTS", &starts)
        .arg("install")
        .output()?);
    assert!(starts.is_file());
    Ok(())
}

#[cfg(target_os = "linux")]
mod watch_test {
    use super::*;
    use std::io::{BufRead, BufReader, Read, Write};
    use std::process::Child;
    use std::sync::mpsc;
    use std::time::{Duration, Instant};

    pub(super) struct Watch(
        Child,
        mpsc::Receiver<String>,
        std::cell::RefCell<Vec<String>>,
    );
    impl Watch {
        pub fn launch(command: &mut Command) -> io::Result<Self> {
            let mut child = command
                .stdin(Stdio::piped())
                .stdout(Stdio::piped())
                .stderr(Stdio::piped())
                .spawn()?;
            let (tx, rx) = mpsc::channel();
            output(child.stdout.take().unwrap(), tx.clone());
            output(child.stderr.take().unwrap(), tx);
            Ok(Self(child, rx, Default::default()))
        }

        pub fn until(&self, prefix: &str) -> String {
            let deadline = Instant::now() + Duration::from_secs(120);
            let mut seen = self.2.borrow_mut();
            if let Some(index) = seen.iter().position(|line| line.starts_with(prefix)) {
                return seen.remove(index)[prefix.len()..].into();
            }
            loop {
                let line = self
                    .1
                    .recv_timeout(deadline.saturating_duration_since(Instant::now()))
                    .unwrap_or_else(|error| {
                        panic!("waiting for {prefix}: {error}\n{}", seen.join("\n"))
                    });
                if let Some(value) = line.strip_prefix(prefix) {
                    return value.into();
                }
                seen.push(line);
            }
        }

        pub fn quit(&mut self) -> io::Result<()> {
            self.0
                .stdin
                .take()
                .expect("watcher stdin")
                .write_all(b"quit\n")?;
            assert!(self.0.wait()?.success());
            Ok(())
        }
    }
    impl Drop for Watch {
        fn drop(&mut self) {
            drop(self.0.stdin.take());
            let _ = self.0.wait();
        }
    }
    fn output(pipe: impl Read + Send + 'static, tx: mpsc::Sender<String>) {
        std::thread::spawn(move || {
            for line in BufReader::new(pipe).lines().map_while(Result::ok) {
                if tx.send(line).is_err() {
                    break;
                }
            }
        });
    }
    pub(super) fn pid(value: &str, count: u64) -> u32 {
        let (pid, state) = value.split_once(':').expect("pid:counter");
        assert_eq!(state.parse::<u64>().unwrap(), count);
        pid.parse().unwrap()
    }
}

#[cfg(target_os = "linux")]
#[test]
fn micro_watch_persists_one_authenticated_provider_until_lock_changes() -> io::Result<()> {
    use watch_test::{pid, Watch};
    let f = Fixture::new()?;
    let app = f.root.join("app");
    let probe = f.root.join("probe");
    let cargo_home = f.root.join("cargo-home");
    fs::create_dir(&cargo_home)?;
    let cached = env::var_os("CARGO_HOME")
        .map(PathBuf::from)
        .unwrap_or_else(|| env::home_dir().unwrap().join(".cargo"));
    std::os::unix::fs::symlink(
        cached.join("registry").canonicalize()?,
        cargo_home.join("registry"),
    )?;
    ok(f.cli(&f.root)
        .args(["new", "app", "--profile", "micro"])
        .output()?);
    ok(f.put().output()?);
    ok(f.add(&app).output()?);
    ok(f.cli(&app).arg("install").output()?);
    let source = app.join("src/main.rs");
    let write = |label: &str, extra: &str| {
        fs::write(
            &source,
            format!(
                r#"
include!("../.prebind/modules.rs");
fn tick() -> prebind::Result<String> {{ echo::with(|client| client.echo_ref("__dev_tick")) }}
fn main() -> prebind::Result<()> {{
    {extra}
    println!("{label}={{}}", tick()?);
    let probe = std::env::var_os("PREBIND_BROKER_TEST_PROBE").unwrap();
    loop {{
        if std::fs::remove_file(&probe).is_ok() {{
            println!("probe={{}}", tick()?);
        }}
        std::thread::sleep(std::time::Duration::from_millis(15));
    }}
}}
"#
            ),
        )
    };
    write(
        "first",
        r#"
        let mut direct = echo::connect()?;
        println!("direct={}", direct.echo_ref("__dev_tick")?);
        drop(direct);
    "#,
    )?;
    let mut watch = Watch::launch(
        f.cli(&app)
            .env("CARGO_HOME", &cargo_home)
            .env_remove("RUSTC")
            .env_remove("RUSTFLAGS")
            .env_remove("CARGO_ENCODED_RUSTFLAGS")
            .env_remove("RUSTC_WRAPPER")
            .env_remove("RUSTC_WORKSPACE_WRAPPER")
            .env_remove("CARGO_PROFILE_DEV_LTO")
            .env_remove("CARGO_PROFILE_TEST_LTO")
            .env_remove("CARGO_PROFILE_BENCH_LTO")
            .env("PREBIND_PACKAGED", "1")
            .env("PREBIND_BROKER_TEST_PROBE", &probe)
            .args([
                "dev",
                "--persist",
                "echo",
                "--turbo",
                "--backend",
                "rustc",
                "--timings",
            ]),
    )?;
    let first_timing: prebind::Value =
        prebind::serde_json::from_str(&watch.until("prebind-dev-timing="))?;
    assert_eq!(first_timing["backend"], "cargo");
    let direct = pid(&watch.until("direct="), 1);
    let broker = pid(&watch.until("first="), 1);
    assert_ne!(direct, broker);

    write(
        "edited",
        r#"
        println!("before_reset={}", tick()?);
        echo::reset()?;
    "#,
    )?;
    let edit_timing: prebind::Value =
        prebind::serde_json::from_str(&watch.until("prebind-dev-timing="))?;
    assert_eq!(edit_timing["backend"], "rustc");
    assert_eq!(pid(&watch.until("before_reset="), 2), broker);
    assert_eq!(pid(&watch.until("edited="), 3), broker);
    fs::write(&source, "fn main(")?;
    watch.until("PREBIND-E105: keeping the previous application:");
    fs::write(&probe, "")?;
    assert_eq!(pid(&watch.until("probe="), 4), broker);

    fs::write(
        &source,
        r#"
use std::io::{self, Read, Write};
use std::os::linux::net::SocketAddrExt;
use std::os::unix::net::{SocketAddr, UnixStream};
use std::process::{Command, Stdio};
use std::time::Duration;
fn main() -> io::Result<()> {
    let mut descriptor = String::new();
    io::stdin().read_to_string(&mut descriptor)?;
    if std::env::args().any(|argument| argument == "--foreign") {
        let mut stream = UnixStream::connect_addr(&SocketAddr::from_abstract_name(descriptor.as_bytes())?)?;
        stream.set_read_timeout(Some(Duration::from_secs(2)))?;
        assert_eq!(stream.read(&mut [0])?, 0);
        return Ok(());
    }
    let mut fields = descriptor.lines().skip(1);
    let name = fields.next().unwrap();
    let token = fields.next().unwrap();
    let connect = || -> io::Result<UnixStream> {
        let stream = UnixStream::connect_addr(&SocketAddr::from_abstract_name(name)?)?;
        stream.set_read_timeout(Some(Duration::from_secs(6)))?;
        Ok(stream)
    };
    let mut foreign = Command::new(std::env::current_exe()?).arg("--foreign").stdin(Stdio::piped()).spawn()?;
    foreign.stdin.take().unwrap().write_all(name.as_bytes())?;
    assert!(foreign.wait()?.success());
    let mut wrong = connect()?;
    wrong.write_all(&[b'!'; 64])?;
    assert_eq!(wrong.read(&mut [0])?, 0);
    for prefix in [5u32, (1 << 31) | 1048576] {
        let mut malformed = connect()?;
        malformed.write_all(token.as_bytes())?;
        let mut hello = [0; 4];
        malformed.read_exact(&mut hello)?;
        let len = u32::from_le_bytes(hello);
        assert!((1..=1048572).contains(&len));
        malformed.read_exact(&mut vec![0; len as usize])?;
        malformed.write_all(&prefix.to_le_bytes())?;
        assert_eq!(malformed.read(&mut [0])?, 0);
    }
    let mut partial = connect()?;
    partial.write_all(token.as_bytes())?;
    let mut hello = [0; 4];
    partial.read_exact(&mut hello)?;
    partial.read_exact(&mut vec![0; u32::from_le_bytes(hello) as usize])?;
    partial.write_all(&[5])?;
    println!("rejected=token,json,size; partial request left open");
    loop { std::thread::sleep(Duration::from_secs(1)); }
}
"#,
    )?;
    watch.until("rejected=token,json,size;");
    write("recovered", "")?;
    assert_eq!(pid(&watch.until("recovered="), 5), broker);

    let independent = Fixture::with_contract(&SOURCE.replace(r#""echo""#, r#""other""#), "1.0.0")?;
    ok(f.cli(&app)
        .args(["cache", "put"])
        .arg(&independent.contract)
        .arg(&independent.provider)
        .arg(&independent.pin)
        .output()?);
    ok(f.cli(&app)
        .args([
            "add",
            "other",
            "--cached",
            &independent.contract_pin,
            &independent.pin,
        ])
        .output()?);
    let replacement = pid(&watch.until("recovered="), 1);
    assert_ne!(replacement, broker);
    assert!(!Path::new(&format!("/proc/{broker}")).exists());
    watch.quit()?;
    assert!(!Path::new(&format!("/proc/{replacement}")).exists());
    Ok(())
}

#[cfg(target_os = "linux")]
#[test]
fn micro_watch_persists_multiple_providers_and_replaces_only_the_dead_one() -> io::Result<()> {
    use watch_test::{pid, Watch};

    let f = Fixture::new()?;
    let toolbox = Fixture::with_contract(
        &SOURCE
            .replace(r#""echo""#, r#""toolbox""#)
            .replace("fn echo(", "fn hex_echo("),
        "1.0.0",
    )?;
    let app = f.root.join("app");
    ok(f.cli(&f.root)
        .args(["new", "app", "--profile", "micro"])
        .output()?);
    ok(f.put().output()?);
    ok(f.add(&app).output()?);
    ok(f.cli(&app)
        .args(["cache", "put"])
        .arg(&toolbox.contract)
        .arg(&toolbox.provider)
        .arg(&toolbox.pin)
        .output()?);
    fs::write(app.join("Prebind.toml"), format!(
        "[providers.toolbox.targets.{}]\ncontract_sha256 = \"{}\"\nprovider_sha256 = \"{}\"\n[aliases]\nhex = \"toolbox\"\n",
        distribution::TARGET, toolbox.contract_pin, toolbox.pin,
    ))?;
    ok(f.cli(&app).args(["add", "hex"]).output()?);
    ok(f.cli(&app).arg("install").output()?);
    let starts = f.root.join("starts");
    let mut duplicate = Watch::launch(f.cli(&app).env("ECHO_STARTS", &starts).args([
        "dev",
        "--persist",
        "toolbox",
        "--persist",
        "hex",
    ]))?;
    let problem = duplicate.until("PREBIND-E105: keeping the previous application: ");
    assert!(
        problem.contains("same canonical provider twice: toolbox"),
        "{problem}"
    );
    duplicate.quit()?;
    assert!(!starts.exists());

    let source = app.join("src/main.rs");
    let write = |label: &str, extra: &str| {
        fs::write(
            &source,
            format!(
                r#"
include!("../.prebind/modules.rs");
fn first() -> prebind::Result<String> {{ echo::with(|c| c.echo_ref("__dev_tick")) }}
fn second() -> prebind::Result<String> {{ hex::with(|c| c.hex_echo_ref("__dev_tick")) }}
fn main() -> prebind::Result<()> {{
    println!("{label}_first={{}}", first()?);
    println!("{label}_second={{}}", second()?);
    {extra}
    loop {{ std::thread::sleep(std::time::Duration::from_millis(15)); }}
}}
"#
            ),
        )
    };
    write("start", "")?;
    let mut watch = Watch::launch(f.cli(&app).env("ECHO_STARTS", &starts).args([
        "dev",
        "--turbo",
        "--persist",
        "echo",
        "--persist",
        "hex",
    ]))?;
    let first = pid(&watch.until("start_first="), 1);
    let second = pid(&watch.until("start_second="), 1);
    assert_ne!(first, second);
    write(
        "edit",
        r#"
        echo::reset()?;
        println!("reset_first={}", first()?);
        println!("reset_second={}", second()?);
    "#,
    )?;
    assert_eq!(pid(&watch.until("edit_first="), 2), first);
    assert_eq!(pid(&watch.until("edit_second="), 2), second);
    assert_eq!(pid(&watch.until("reset_first="), 3), first);
    assert_eq!(pid(&watch.until("reset_second="), 3), second);
    assert_eq!(fs::read_to_string(&starts)?.lines().count(), 2);

    let outcome = Command::new("kill")
        .args(["-KILL", &second.to_string()])
        .status()?;
    assert!(outcome.success());
    write("replace", "")?;
    assert_eq!(pid(&watch.until("replace_first="), 4), first);
    let replacement = pid(&watch.until("replace_second="), 1);
    assert_ne!(replacement, second);
    assert_eq!(fs::read_to_string(&starts)?.lines().count(), 3);
    assert!(!Path::new(&format!("/proc/{second}")).exists());
    watch.quit()?;
    for pid in [first, replacement] {
        assert!(
            !Path::new(&format!("/proc/{pid}")).exists(),
            "provider {pid} survived quit"
        );
    }
    Ok(())
}

#[test]
fn rollback_refuses_to_remove_a_method_from_current_bindings() -> io::Result<()> {
    let current = SOURCE.replace(
        "\n}",
        "\n    fn added(&mut self) -> prebind::Result<()>;\n}",
    );
    let f = Fixture::with_contract(&current, "1.1.0")?;
    let project = f.project("rollback-methods")?;
    ok(f.put().output()?);
    ok(f.add(&project).output()?);
    ok(f.cli(&project).arg("install").output()?);
    let manifest = project.join("Cargo.toml");
    let lock = project.join(".prebind/prebind.lock");
    let configured = fs::read(&manifest)?;
    let installed = fs::read(&lock)?;
    let prior = prebind::serde_json::to_vec(&prebind_codegen::export(SOURCE, "Echo", "1.0.0")?)?;
    fs::write(&f.contract, &prior)?;
    ok(f.put().output()?);
    fs::write(
        project.join("Prebind.toml"),
        format!(
            "[providers.echo.targets.{}]\ncontract_sha256 = \"{}\"\nprovider_sha256 = \"{}\"\n",
            distribution::TARGET,
            hash(&prior),
            f.pin,
        ),
    )?;
    for args in [&["rollback", "echo"][..], &["rollback", "echo", "--apply"]] {
        let error = rejected(
            f.cli(&project).args(args).output()?,
            "breaking provider rollback",
        );
        assert!(error.contains("added"));
        assert_eq!(fs::read(&manifest)?, configured);
        assert_eq!(fs::read(&lock)?, installed);
    }
    Ok(())
}

#[test]
fn project_update_previews_applies_and_refuses_incompatible_pins() -> io::Result<()> {
    let f = Fixture::new()?;
    let project = f.project("updates")?;
    ok(f.put().output()?);
    ok(f.add(&project).output()?);
    let manifest = project.join("Cargo.toml");
    let mut metadata = fs::read_to_string(&manifest)?;
    metadata.push_str(&format!(
        "\n[package.metadata.prebind.echo.targets.other-target]\nprovider_sha256 = \"{}\"\n",
        f.pin
    ));
    fs::write(&manifest, metadata)?;
    ok(f.cli(&project).arg("install").output()?);
    let installed = project.join(".prebind/prebind.lock");
    let previous = fs::read(&manifest)?;
    let generation = fs::read(&installed)?;
    let next =
        |source, version| -> io::Result<String> {
            let bytes =
                prebind::serde_json::to_vec(&prebind_codegen::export(source, "Echo", version)?)?;
            fs::write(&f.contract, &bytes)?;
            ok(f.put().output()?);
            let pin = hash(&bytes);
            fs::write(
                project.join("Prebind.toml"),
                format!(
            "[providers.echo.targets.{}]\ncontract_sha256 = \"{}\"\nprovider_sha256 = \"{}\"\n",
            distribution::TARGET, pin, f.pin,
        ),
            )?;
            Ok(pin)
        };
    let upcoming = next(SOURCE, "1.1.0")?;
    assert_ne!(upcoming, f.contract_pin);
    assert!(ok(f.cli(&project).arg("outdated").output()?).contains("1.0.0 -> 1.1.0 compatible"));
    let starts = project.join("launches");
    let change = |at: &Path, action: &str| {
        let mut cli = f.cli(at);
        cli.args([action, "echo"]).env("ECHO_STARTS", &starts);
        cli
    };
    let plan_pin = |report: &str| {
        let pin = report
            .lines()
            .find_map(|line| line.strip_prefix("plan_sha256="))
            .expect("preview plan SHA-256");
        assert!(distribution::valid_pin(pin));
        pin.to_owned()
    };
    let preview = ok(change(&project, "update").output()?);
    let plan = plan_pin(&preview);
    assert!(preview.contains(&format!("current_contract_sha256={}", f.contract_pin)));
    assert!(preview.contains(&format!("current_provider_sha256={}", f.pin)));
    assert!(preview
        .lines()
        .any(|line| line == format!("contract_sha256={upcoming}")));
    assert!(preview
        .lines()
        .any(|line| line == format!("provider_sha256={}", f.pin)));
    assert!(preview.contains(&format!(
        "cargo prebind update echo --apply --expect-plan {plan}"
    )));
    let explicit = ok(change(&f.root, "update")
        .arg("--manifest-path")
        .arg(&manifest)
        .output()?);
    assert_eq!(plan_pin(&explicit), plan);
    assert!(explicit.contains("from the directory containing the reviewed Cargo.toml"));
    let catalog = project.join("Prebind.toml");
    fs::write(
        &catalog,
        format!(
            "{}\n# unrelated catalog edit\n",
            fs::read_to_string(&catalog)?
        ),
    )?;
    assert_eq!(ok(change(&project, "update").output()?), preview);

    let rejected_plan = |output: Output| {
        assert!(
            output.stdout.is_empty(),
            "rejected plan printed a success report"
        );
        rejected(output, "reviewed provider plan changed; preview again");
        assert!(!starts.exists(), "rejected plan launched the provider");
    };
    let apply = |pin: &str| {
        let mut cli = change(&f.root, "update");
        cli.args(["--expect-plan", pin, "--manifest-path"])
            .arg(&manifest)
            .arg("--apply");
        cli
    };
    next(SOURCE, "1.1.1")?;
    rejected_plan(apply(&plan).output()?);
    assert_eq!(fs::read(&manifest)?, previous);
    assert_eq!(fs::read(&installed)?, generation);
    next(SOURCE, "1.1.0")?;
    let mut edited_manifest = previous.clone();
    edited_manifest.extend_from_slice(b"\n# changed after review\n");
    fs::write(&manifest, &edited_manifest)?;
    rejected_plan(apply(&plan).output()?);
    assert_eq!(fs::read(&manifest)?, edited_manifest);
    assert_eq!(fs::read(&installed)?, generation);
    fs::write(&manifest, &previous)?;

    for (args, diagnostic) in [
        (
            &["--expect-plan", &plan][..],
            "--expect-plan requires --apply",
        ),
        (
            &["--apply", "--expect-plan", "bad"],
            "expected a reviewed plan SHA-256 digest",
        ),
        (&["--apply", "--expect-plan"], "usage:"),
        (&["--apply", "--apply"], "usage:"),
        (
            &["--apply", "--expect-plan", &plan, "--expect-plan", &plan],
            "usage:",
        ),
        (&["--apply", "--manifest-path"], "usage:"),
        (
            &[
                "--manifest-path",
                "Cargo.toml",
                "--apply",
                "--manifest-path",
                "Cargo.toml",
            ],
            "usage:",
        ),
    ] {
        let output = change(&project, "update").args(args).output()?;
        assert!(output.stdout.is_empty());
        rejected(output, diagnostic);
    }
    let wrong_pin = format!(
        "{}{}",
        if plan.starts_with('0') { '1' } else { '0' },
        &plan[1..]
    );
    rejected_plan(apply(&wrong_pin).output()?);
    next(SOURCE, "1.0.0")?;
    assert!(ok(change(&project, "update").output()?).contains("provider=echo update=none"));
    rejected_plan(apply(&plan).output()?);
    assert_eq!(fs::read(&manifest)?, previous);
    assert_eq!(fs::read(&installed)?, generation);
    next(SOURCE, "1.1.0")?;
    ok(apply(&plan.to_ascii_uppercase()).output()?);
    assert!(starts.exists());
    let check = || {
        let result = f
            .cli(&f.root)
            .args(["check", "--manifest-path"])
            .arg(&manifest)
            .output()?;
        assert!(ok(result).contains("installation=verified"));
        Ok::<_, io::Error>(())
    };
    check()?;
    let installed_new = fs::read(&installed)?;
    let configured_new = fs::read(&manifest)?;
    assert_ne!(installed_new, generation);
    assert_ne!(configured_new, previous);
    assert!(String::from_utf8_lossy(&configured_new).contains("targets.other-target"));
    next(SOURCE, "1.0.0")?;
    rejected(
        f.cli(&project)
            .args(["update", "echo", "--apply"])
            .output()?,
        "downgrade",
    );
    let incompatible = SOURCE.replace("text: String", "text: u64");
    next(&incompatible, "1.2.0")?;
    rejected(
        f.cli(&project)
            .args(["update", "echo", "--apply"])
            .output()?,
        "breaking",
    );
    let unsupported = SOURCE.replace(
        "\n}",
        "\n    fn added(&mut self) -> prebind::Result<()>;\n}",
    );
    next(&unsupported, "1.2.0")?;
    rejected(
        f.cli(&project)
            .args(["update", "echo", "--apply"])
            .output()?,
        "added",
    );
    assert_eq!(fs::read(&manifest)?, configured_new);
    assert_eq!(fs::read(&installed)?, installed_new);
    next(&incompatible, "1.0.0")?;
    rejected(
        f.cli(&project)
            .args(["rollback", "echo", "--apply"])
            .output()?,
        "breaking",
    );
    assert_eq!(fs::read(&manifest)?, configured_new);
    assert_eq!(fs::read(&installed)?, installed_new);
    next(SOURCE, "1.1.0")?;
    rejected(
        f.cli(&project).args(["rollback", "echo"]).output()?,
        "strictly lower",
    );
    next(SOURCE, "1.0.0")?;
    fs::remove_file(&starts)?;
    let rollback = ok(change(&f.root, "rollback")
        .arg("--manifest-path")
        .arg(&manifest)
        .output()?);
    let rollback_plan = plan_pin(&rollback);
    assert!(rollback.contains(&format!(
        "cargo prebind rollback echo --apply --expect-plan {rollback_plan}"
    )));
    assert_eq!(fs::read(&manifest)?, configured_new);
    assert_eq!(fs::read(&installed)?, installed_new);
    let rollback_apply = |pin: &str| {
        let mut cli = change(&f.root, "rollback");
        cli.arg("--apply")
            .arg("--manifest-path")
            .arg(&manifest)
            .args(["--expect-plan", pin]);
        cli
    };
    rejected_plan(rollback_apply(&plan).output()?);
    ok(rollback_apply(&rollback_plan).output()?);
    assert!(starts.exists());
    assert!(String::from_utf8_lossy(&fs::read(&manifest)?).contains("targets.other-target"));
    assert_eq!(fs::read(&installed)?, generation);
    check()?;
    next(SOURCE, "1.1.0")?;
    ok(f.cli(&project)
        .args(["update", "echo", "--apply"])
        .output()?);
    assert_eq!(fs::read(&installed)?, installed_new);
    check()?;
    Ok(())
}

#[test]
fn multi_add_does_not_publish_a_valid_prefix_of_a_failed_request() -> io::Result<()> {
    let f = Fixture::new()?;
    let project = f.project("batch")?;
    f.catalog(&project, distribution::TARGET, "")?;
    ok(f.put().output()?);
    let manifest = project.join("Cargo.toml");
    let original = fs::read(&manifest)?;
    let refs = f.entry().join("refs");
    for (args, reason) in [
        (&["add", "echo", "unknown"][..], "for unknown"),
        (&["add", "echo", "echo"], "duplicate provider name"),
        (
            &["add", "echo", "unknown", "--methods", "echo"],
            "only accept --manifest-path",
        ),
    ] {
        rejected(f.cli(&project).args(args).output()?, reason);
        assert_eq!(fs::read(&manifest)?, original);
        assert_eq!(fs::read_dir(&refs)?.count(), 0);
    }
    Ok(())
}

#[test]
fn interrupted_aot_publication_recovers_only_on_explicit_install() -> io::Result<()> {
    let f = Fixture::new()?;
    ok(f.put().output()?);
    let project = f.root.join("interrupted-aot");
    ok(f.cli(&f.root)
        .arg("new")
        .arg(&project)
        .args(["--profile", "micro"])
        .output()?);
    let cli = |command: &str| f.cli(&project).arg(command).output();
    ok(f.add(&project).output()?);
    ok(cli("install")?);
    let lock = project.join(".prebind/prebind.lock");
    let modules = project.join(".prebind/modules.rs");
    let old_lock = fs::read(&lock)?;
    let old_modules = fs::read(&modules)?;

    let manifest = project.join("Cargo.toml");
    let mut doc = fs::read_to_string(&manifest)?
        .parse::<toml_edit::DocumentMut>()
        .unwrap();
    let aliases = ["other"].into_iter().collect::<toml_edit::Array>();
    doc["package"]["metadata"]["prebind"]["echo"]["aliases"] = toml_edit::value(aliases);
    fs::write(manifest, doc.to_string())?;
    ok(cli("install")?);
    let new_lock = fs::read(&lock)?;
    let new_modules = fs::read(&modules)?;
    assert_ne!(old_lock, new_lock);
    assert_ne!(old_modules, new_modules);

    fs::write(&lock, &old_lock)?;
    rejected(cli("check")?, "stale installation for echo");
    assert_eq!(fs::read(&lock)?, old_lock);
    assert_eq!(fs::read(&modules)?, new_modules);
    ok(cli("install")?);
    assert!(ok(cli("check")?).contains("installation=verified"));
    assert_eq!(fs::read(&lock)?, new_lock);
    assert_eq!(fs::read(&modules)?, new_modules);

    fs::write(&modules, &old_modules)?;
    for command in ["check", "run"] {
        rejected(cli(command)?, "installed AOT modules differ");
        assert_eq!(fs::read(&lock)?, new_lock);
        assert_eq!(fs::read(&modules)?, old_modules);
    }
    ok(cli("install")?);
    assert!(ok(cli("check")?).contains("installation=verified"));
    assert_eq!(fs::read(&lock)?, new_lock);
    assert_eq!(fs::read(&modules)?, new_modules);
    Ok(())
}

#[test]
fn interrupted_cache_put_is_ignored_and_can_be_republished() -> io::Result<()> {
    let f = Fixture::new()?;
    ok(f.put().output()?);
    let entry = f.entry();
    let staged = entry.with_file_name(".put-interrupted");
    fs::rename(&entry, &staged)?;
    let staged_contract = staged.join("contract.json");
    let corrupt = b"corrupt staging data";
    overwrite(&staged_contract, corrupt)?;

    let project = f.project("interrupted-cache")?;
    assert!(!f.add(&project).output()?.status.success());
    assert!(!entry.exists());
    assert_eq!(fs::read(&staged_contract)?, corrupt);

    ok(f.put().output()?);
    assert_eq!(
        fs::read(entry.join("contract.json"))?,
        fs::read(&f.contract)?
    );
    ok(f.add(&project).output()?);
    ok(f.cli(&project).arg("install").output()?);
    assert!(ok(f.cli(&project).arg("check").output()?).contains("installation=verified"));
    assert_eq!(fs::read(&staged_contract)?, corrupt);
    assert_eq!(fs::read_dir(staged.join("refs"))?.count(), 0);
    Ok(())
}

#[test]
fn aot_profiles_scaffold_install_run_and_package() -> io::Result<()> {
    let f = Fixture::new()?;
    ok(f.put().output()?);
    for profile in ["micro", "lite"] {
        let project = f.root.join(format!("{profile}-app"));
        ok(f.cli(&f.root)
            .arg("new")
            .arg(&project)
            .args(["--profile", profile])
            .output()?);
        let manifest_path = project.join("Cargo.toml");
        let source = project.join("src/main.rs");
        let manifest = fs::read_to_string(&manifest_path)?;
        assert!(manifest.contains(&format!("profile = \"{profile}\"")));
        assert!(manifest.contains("package = \"prebind-lite\""));
        assert_eq!(
            manifest.contains("default-features = false"),
            profile == "micro"
        );
        assert_eq!(
            manifest.contains("features = [\"micro\"]"),
            profile == "micro"
        );
        assert!(!project.join("build.rs").exists());
        assert!(fs::read_to_string(&source)?.starts_with("include!(\"../.prebind/modules.rs\");"));
        let cli = |args: &[&str]| f.cli(&project).args(args).output();
        ok(cli(&["init"])?);
        rejected(
            cli(&["init", "--profile", "standard"])?,
            "existing Prebind SDK profile",
        );
        assert_eq!(fs::read_to_string(&manifest_path)?, manifest);
        let modules = project.join(".prebind/modules.rs");
        ok(cli(&["install"])?);
        assert_eq!(fs::read_to_string(&modules)?, "");
        assert!(ok(cli(&["run"])?).contains("Prebind project ready"));
        ok(f.add(&project).output()?);
        let mut doc = fs::read_to_string(&manifest_path)?
            .parse::<toml_edit::DocumentMut>()
            .unwrap();
        let aliases = ["other"].into_iter().collect::<toml_edit::Array>();
        doc["package"]["metadata"]["prebind"]["echo"]["aliases"] = toml_edit::value(aliases);
        fs::write(&manifest_path, doc.to_string())?;
        ok(cli(&["install"])?);
        assert!(ok(cli(&["check"])?).contains("installation=verified"));
        let generated = fs::read_to_string(&modules)?;
        assert!(generated.contains("pub use self::echo as other;"));
        assert!(generated.contains("include!(\"bindings/"));
        ok(cli(&["install"])?);
        assert_eq!(fs::read_to_string(&modules)?, generated);
        fs::write(
            &source,
            r#"include!("../.prebind/modules.rs");
fn main() -> prebind::Result<()> {
    echo::with(|first| {
        assert_eq!(first.echo("AOT".into())?, "AOT");
        assert_eq!(other::with(|_| Ok(())).unwrap_err().kind(), std::io::ErrorKind::WouldBlock);
        Ok(())
    })?;
    other::reset()?;
    assert_eq!(other::connect()?.echo("new".into())?, "new");
    println!("AOT application passed");
    Ok(())
}
"#,
        )?;
        assert!(ok(cli(&["run"])?).contains("AOT application passed"));
        fs::write(&modules, format!("{generated}\n"))?;
        rejected(cli(&["check"])?, "AOT modules differ");
        rejected(cli(&["run"])?, "AOT modules differ");
        fs::write(&modules, generated)?;

        let output = ok(cli(&["package"])?);
        let pin = output
            .lines()
            .find_map(|line| line.strip_prefix("index_sha256="))
            .unwrap();
        let dist = project.join("dist").join(format!("{profile}-app"));
        ok(f.cli(&project)
            .args(["package", "verify"])
            .arg(&dist)
            .arg(pin)
            .output()?);
        let relocated = f.root.join(format!("{profile}-relocated"));
        fs::rename(&dist, &relocated)?;
        let binary = relocated.join(format!("{profile}-app{}", env::consts::EXE_SUFFIX));
        let launch = || {
            Command::new(&binary)
                .current_dir(&f.root)
                .env_remove("PREBIND_CACHE_DIR")
                .output()
        };
        assert!(ok(launch()?).contains("AOT application passed"));
        let lock = relocated.join(".prebind/prebind.lock");
        #[cfg(unix)]
        {
            let locked = Lock::read(&relocated, distribution::TARGET)?;
            let provider = relocated
                .join(".prebind")
                .join(&locked.index.entries[0].path);
            let backup = provider.with_extension("local-backup");
            fs::rename(&provider, &backup)?;
            std::os::unix::fs::symlink(&backup, &provider)?;
            rejected(launch()?, "invalid installed Prebind asset");
            fs::remove_file(&provider)?;
            fs::rename(backup, provider)?;
        }
        let mut raw = fs::read(&lock)?;
        raw.push(b'\n');
        fs::write(&lock, raw)?;
        rejected(launch()?, "does not match compiled generation");
        fs::rename(relocated.join(".prebind"), relocated.join("hidden"))?;
        assert!(project.join(".prebind/prebind.lock").is_file());
        rejected(launch()?, "packaged Prebind app requires .prebind");
        ok(cli(&["remove", "echo"])?);
        ok(cli(&["install"])?);
        assert_eq!(fs::read_to_string(&modules)?, "");
        ok(cli(&["check"])?);
    }
    Ok(())
}

#[test]
fn aot_init_preserves_user_files() -> io::Result<()> {
    let f = Fixture::new()?;
    let project = f.project("existing-aot")?;
    fs::write(project.join("lib.rs"), "pub const VALUE: u32 = 5;\n")?;
    let build = project.join("build.rs");
    fs::write(
        &build,
        "fn main() { println!(\"cargo:rerun-if-changed=lib.rs\"); }\n",
    )?;
    let expected = fs::read(&build)?;
    ok(f.cli(&f.root)
        .args(["init", "--profile", "micro", "--manifest-path"])
        .arg(project.join("Cargo.toml"))
        .output()?);
    assert_eq!(fs::read(&build)?, expected);
    assert_eq!(
        fs::read_to_string(project.join("lib.rs"))?,
        "pub const VALUE: u32 = 5;\n"
    );
    assert!(!project.join("src/main.rs").exists());
    assert!(!fs::read_to_string(project.join("Cargo.toml"))?.contains("[build-dependencies]"));
    let manifest = project.join("Cargo.toml");
    let normal = fs::read_to_string(&manifest)?;
    let fast = normal.replace("[\"micro\"]", "[\"fast-pin\", \"micro\"]");
    assert_ne!(normal, fast);
    fs::write(&manifest, &fast)?;
    ok(f.cli(&project).arg("init").output()?);
    assert_eq!(fs::read_to_string(&manifest)?, fast);
    fs::write(&manifest, fast.replace("fast-pin", "standard-hello"))?;
    rejected(f.cli(&project).arg("init").output()?, "conflicts");
    Ok(())
}

#[test]
fn scaffold_runs_through_nested_cargo_alias_with_spaces_in_project_path() -> io::Result<()> {
    let checkout = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../..")
        .canonicalize()?;
    let target = checkout.join("target");
    fs::create_dir_all(&target)?;
    let temp = tempfile::Builder::new()
        .prefix("nested link app ")
        .tempdir_in(&target)?;
    let project = temp.path().join("desktop-app");
    let cargo = env::var_os("CARGO").unwrap_or_else(|| "cargo".into());
    let cli = |at: &Path, args: &[&str]| {
        Command::new(&cargo)
            .current_dir(at)
            .env("CARGO_NET_OFFLINE", "true")
            .env("PREBIND_CACHE_DIR", temp.path().join("provider-cache"))
            .args(["prebind"])
            .args(args)
            .output()
    };
    let relative = project.strip_prefix(&checkout).unwrap().to_str().unwrap();
    ok(cli(&checkout, &["new", relative])?);
    assert!(project.join("Cargo.lock").is_file());
    let config = project.join(".cargo/config.toml");
    let before = fs::read_to_string(&config)?;
    let alias = before.parse::<toml_edit::DocumentMut>().unwrap()["alias"]["prebind"]
        .as_str()
        .expect("prebind alias")
        .to_owned();
    assert!(alias.starts_with("run --offline --locked -j2 -p prebind-builder --manifest-path "));
    ok(cli(&project, &["init"])?);
    assert_eq!(fs::read_to_string(&config)?, before);
    rejected(cli(&project, &["check"])?, "no Prebind installation");
    assert!(ok(cli(&project, &["run"])?).contains("Prebind project ready"));
    assert!(ok(cli(&project, &["check"])?).contains("installation=verified"));
    fs::write(&config, "[alias]\nprebind = \"check\"\n")?;
    let command = Command::new(env!("CARGO_BIN_EXE_prebind-builder"))
        .current_dir(&project)
        .env("CARGO_NET_OFFLINE", "true")
        .arg("init")
        .output()?;
    rejected(command, "conflicts");
    assert_eq!(
        fs::read_to_string(config)?,
        "[alias]\nprebind = \"check\"\n"
    );
    Ok(())
}

#[test]
fn scaffold_runs_through_external_cargo_alias_and_preserves_existing_files() -> io::Result<()> {
    let f = Fixture::new()?;
    let initialized = f.root.join("initialized");
    fs::create_dir(&initialized)?;
    ok(f.cli(&initialized).arg("init").output()?);
    assert!(initialized.join("Cargo.lock").is_file());
    let project = f.root.join("standalone");
    ok(f.cli(&f.root).arg("new").arg(&project).output()?);
    assert!(project.join("Cargo.lock").is_file());
    let cargo = std::env::var_os("CARGO").unwrap_or_else(|| "cargo".into());
    let starts = f.root.join("echo-starts");
    let command = || {
        let mut cmd = Command::new(&cargo);
        cmd.current_dir(&project)
            .env("PREBIND_CACHE_DIR", f.cache())
            .env("CARGO_NET_OFFLINE", "true")
            .env("ECHO_STARTS", &starts);
        cmd
    };
    let cli = |args: &[&str]| command().args(["prebind"]).args(args).output();
    assert!(ok(cli(&["run"])?).contains("Prebind project ready"));
    ok(cli(&["check"])?);
    ok(f.put().output()?);
    ok(f.add(&project).output()?);
    rejected(cli(&["check"])?, "installed names differ");
    fs::write(
        project.join("src/main.rs"),
        r#"
use prebind::prelude::*;
prebind::import!();

fn main() -> Result<()> {
    echo::with(|first| {
        assert_eq!(first.echo("first".into())?, "first");
        assert_eq!(echo::with(|_| Ok(())).unwrap_err().kind(), std::io::ErrorKind::WouldBlock);
        Ok(())
    })?;
    assert_eq!(echo::with(|second| second.echo("second".into()))?, "second");
    echo::reset()?;
    assert_eq!(echo::connect()?.echo("fresh".into())?, "fresh");
    println!("installed project session passed");
    Ok(())
}
"#,
    )?;
    let main = fs::read(project.join("src/main.rs"))?;
    let build = fs::read(project.join("build.rs"))?;
    ok(cli(&["init"])?);
    assert_eq!(fs::read(project.join("src/main.rs"))?, main);
    assert_eq!(fs::read(project.join("build.rs"))?, build);
    ok(cli(&["install"])?);
    fs::remove_file(&starts)?;
    assert!(ok(cli(&["dev", "--once"])?).contains("installed project session passed"));
    assert_eq!(fs::read_to_string(&starts)?.lines().count(), 2);
    rejected(
        command()
            .env("PREBIND_PACKAGED", "1")
            .env("PREBIND_BINDING_DEV_ROOT", &project)
            .args(["prebind", "run"])
            .output()?,
        "packaged Prebind app requires .prebind",
    );
    assert_eq!(fs::read_to_string(&starts)?.lines().count(), 2);
    ok(cli(&["doctor"])?);
    assert!(ok(cli(&["info", "echo"])?).contains("method=echo"));
    assert!(ok(cli(&["tree"])?).contains("echo v1"));
    assert!(ok(cli(&["explain", "PREBIND-E102"])?).contains("stale"));
    let config = project.join(".cargo/config.toml");
    fs::write(&config, "[alias]\nprebind = \"check\"\n")?;
    let manifest = fs::read(project.join("Cargo.toml"))?;
    rejected(f.cli(&project).arg("init").output()?, "conflicts");
    assert_eq!(fs::read(project.join("Cargo.toml"))?, manifest);
    assert_eq!(
        fs::read_to_string(config)?,
        "[alias]\nprebind = \"check\"\n"
    );
    Ok(())
}
