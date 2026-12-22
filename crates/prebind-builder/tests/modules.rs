#![forbid(unsafe_code)]

use std::env;
use std::fs;
use std::io::{self, BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, Command, Output, Stdio};
use std::sync::mpsc;
use std::thread;
use std::time::{Duration, Instant};

const PROVIDER: &str = include_str!("../../../examples/live/src/bin/live-v1.rs");
const WRAPPER: &str = r#"
use std::io::{self, Write};
use std::time::{Duration, Instant};
fn main() -> io::Result<()> {
    let root = std::path::PathBuf::from(std::env::var_os("WATCH_FIXTURE").unwrap());
    let args: Vec<_> = std::env::args_os().skip(1).collect();
    let mut log = std::fs::OpenOptions::new().append(true).create(true).open(root.join("invocations"))?;
    writeln!(log, "{}", args.first().unwrap().to_string_lossy())?;
    if args[0] == "build" && root.join("hold").exists() {
        std::fs::write(root.join("blocked"), b"waiting")?;
        let deadline = Instant::now() + Duration::from_secs(20);
        while root.join("hold").exists() {
            if Instant::now() >= deadline { return Err(io::Error::other("fixture hold timed out")); }
            std::thread::sleep(Duration::from_millis(15));
        }
    }
    let status = std::process::Command::new(std::env::var_os("WATCH_REAL_CARGO").unwrap())
        .args(&args).status()?;
    std::process::exit(status.code().unwrap_or(1));
}
"#;
const MICRO_HOST: &str = r#"
#![forbid(unsafe_code)]
use std::io::{self, BufRead, Read, Write};
use std::path::Path;
use std::time::{Duration, Instant};
use prebind_lite::dev::Modules;

fn main() -> io::Result<()> {
    let args = std::env::args_os().skip(1).collect::<Vec<_>>();
    if args.first().is_some_and(|word| word == "dev") {
        let mut stdin = io::stdin().lock();
        let mut size = [0; 4];
        stdin.read_exact(&mut size)?;
        stdin.read_exact(&mut vec![0; u32::from_le_bytes(size) as usize])?;
        io::stdout().write_all(&[9, 0])?;
        io::stdout().flush()?;
        stdin.read_to_end(&mut Vec::new())?;
        std::fs::write("timed-out-watcher-saw-eof", "")?;
        return Ok(());
    }
    let own = std::env::current_exe()?;
    let cli = Path::new(&args[0]);
    let pin = args[1].to_str().unwrap();
    let root = Path::new(&args[2]);
    let spec = Path::new("modules.toml");
    let timeout = Duration::from_secs(5);
    let wrong_pin = Modules::start(cli, &"0".repeat(64), root, spec, false, timeout);
    assert_eq!(wrong_pin.err().expect("wrong pin accepted").kind(), io::ErrorKind::PermissionDenied);

    let mut partial = Modules::start(&own, &prebind_lite::digest(&own)?, root, spec, false, Duration::from_millis(200))?;
    assert_eq!(partial.view("counter").unwrap_err().kind(), io::ErrorKind::TimedOut);
    assert_eq!(partial.view("counter").unwrap_err().kind(), io::ErrorKind::BrokenPipe);
    partial.shutdown()?;
    assert!(root.join("timed-out-watcher-saw-eof").exists());
    println!("wrong pin and partial frame rejected");

    let mut modules = Modules::start(cli, pin, root, spec, true, timeout)?;
    let too_long = "x".repeat(65);
    assert_eq!(modules.view(&too_long).unwrap_err().kind(), io::ErrorKind::InvalidInput);
    assert_eq!(modules.command(&too_long, 1, "increment").unwrap_err().kind(), io::ErrorKind::InvalidInput);
    assert_eq!(modules.view("unknown").unwrap_err().kind(), io::ErrorKind::NotFound);
    assert_eq!(modules.command("unknown", 1, "increment").unwrap_err().kind(), io::ErrorKind::NotFound);
    assert_eq!(modules.view("counter").unwrap_err().kind(), io::ErrorKind::WouldBlock);
    println!("inactive");
    let host = std::process::id();
    let mut local_state = String::from("host-owned");
    let mut first_generation = 0;
    let mut current_generation = 0;
    for input in io::stdin().lock().lines() {
        let input = input?;
        let view = match input.as_str() {
            "wait1" | "wait2" => {
                let target = if input == "wait1" { 1 } else { 2 };
                let deadline = Instant::now() + Duration::from_secs(90);
                let view = loop {
                    match modules.view("counter") {
                        Ok(view) if view.generation == target => break view,
                        Ok(_) => (),
                        Err(error) if error.kind() == io::ErrorKind::WouldBlock => (),
                        Err(error) => return Err(error),
                    }
                    assert!(Instant::now() < deadline, "module never activated");
                    std::thread::sleep(Duration::from_millis(30));
                };
                if target == 1 {
                    first_generation = view.generation;
                    local_state.push_str("-state");
                }
                current_generation = view.generation;
                view
            }
            "increment" => modules.command("counter", current_generation, "increment")?,
            "reject" => {
                for generation in [0, first_generation] {
                    assert_eq!(modules.command("counter", generation, "increment").unwrap_err().kind(), io::ErrorKind::InvalidInput);
                }
                assert_eq!(modules.command("counter", current_generation, "unknown").unwrap_err().kind(), io::ErrorKind::Other);
                modules.view("counter")?
            }
            "shutdown" => {
                modules.shutdown()?;
                println!("shutdown complete");
                return Ok(());
            }
            _ => return Err(io::Error::other("unexpected host fixture command")),
        };
        println!("host={host} state={local_state} generation={} view={}", view.generation, view.text);
    }
    Ok(())
}
"#;

struct Fixture {
    _temp: tempfile::TempDir,
    project: PathBuf,
    root: PathBuf,
    cargo: std::ffi::OsString,
    wrapper: PathBuf,
}

impl Fixture {
    fn new() -> io::Result<Self> {
        let temp = tempfile::tempdir()?;
        let root = temp.path().canonicalize()?;
        let project = root.join("project");
        let wrapper = root.join(format!("cargo-wrapper{}", env::consts::EXE_SUFFIX));
        let repo = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../..")
            .canonicalize()?;
        let wrapper_source = root.join("wrapper.rs");
        fs::write(&wrapper_source, WRAPPER)?;
        fs::create_dir(&project)?;
        ok(
            Command::new(env::var_os("RUSTC").unwrap_or_else(|| "rustc".into()))
                .arg(&wrapper_source)
                .arg("-o")
                .arg(&wrapper)
                .output()?,
        );
        fs::write(
            project.join("Cargo.toml"),
            format!(
            "[package]\nname = \"fixture\"\nversion = \"0.1.0\"\nedition = \"2021\"\n[workspace]\n\
            [[bin]]\nname = \"counter\"\npath = \"counter.rs\"\n\
            [dependencies]\nprebind = {{ path = '{}' }}\nprebind-live = {{ path = '{}' }}\n",
            repo.join("crates/prebind").display(), repo.join("crates/prebind-live").display(),
        ),
        )?;
        fs::write(
            project.join("modules.toml"),
            r#"
format = 1
manifest = "Cargo.toml"
[[module]]
name = "counter"
bin = "counter"
sources = ["counter.rs"]
"#,
        )?;
        let cargo = env::var_os("CARGO").unwrap_or_else(|| "cargo".into());
        let fixture = Self {
            _temp: temp,
            project,
            root,
            cargo,
            wrapper,
        };
        fixture.edit("v1")?;
        ok(Command::new(&fixture.cargo)
            .current_dir(&fixture.project)
            .args(["generate-lockfile", "--offline"])
            .output()?);
        Ok(fixture)
    }

    fn cli(&self) -> Command {
        let mut cmd = Command::new(env!("CARGO_BIN_EXE_prebind-builder"));
        self.configure(&mut cmd);
        cmd.current_dir(&self.project)
            .args(["dev", "modules", "modules.toml", "--persistent"]);
        cmd
    }

    fn configure(&self, cmd: &mut Command) {
        cmd.env("CARGO", &self.wrapper)
            .env("WATCH_REAL_CARGO", &self.cargo)
            .env("WATCH_FIXTURE", &self.root)
            .env("PREBIND_CACHE_DIR", self.root.join("cache"))
            .env("CARGO_NET_OFFLINE", "true");
    }

    fn micro_host(&self) -> io::Result<PathBuf> {
        let host = self.root.join("micro-host");
        fs::create_dir(&host)?;
        let lite = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../prebind-lite")
            .canonicalize()?;
        fs::write(host.join("Cargo.toml"), format!(
            "[package]\nname = 'micro-host'\nversion = '0.1.0'\nedition = '2021'\n[workspace]\n\
             [[bin]]\nname = 'micro-host'\npath = 'host.rs'\n\
             [dependencies]\nprebind-lite = {{ path = '{}', default-features = false, features = ['micro'] }}\n",
            lite.display()
        ))?;
        fs::write(host.join("host.rs"), MICRO_HOST)?;
        let mut cargo = Command::new(&self.cargo);
        cargo.current_dir(&host);
        ok(cargo.args(["generate-lockfile", "--offline"]).output()?);
        ok(Command::new(&self.cargo)
            .current_dir(&host)
            .args(["build", "--locked", "--offline", "--target-dir", "target"])
            .output()?);
        Ok(host
            .join("target/debug")
            .join(format!("micro-host{}", env::consts::EXE_SUFFIX)))
    }

    fn edit(&self, version: &str) -> io::Result<()> {
        let temp = self.project.join("editor-backup");
        fs::write(&temp, PROVIDER.replace("\"v1 ", &format!("\"{version} ")))?;
        fs::rename(temp, self.project.join("counter.rs"))
    }

    fn build_count(&self) -> io::Result<usize> {
        Ok(fs::read_to_string(self.root.join("invocations"))?
            .lines()
            .filter(|line| *line == "build")
            .count())
    }

    fn entries(&self) -> io::Result<Vec<PathBuf>> {
        let host = self
            .root
            .join("cache/modules-v1")
            .join(prebind::distribution::TARGET);
        let workspace = fs::read_dir(host)?.next().expect("workspace entry")?.path();
        fs::read_dir(workspace)?
            .filter_map(|entry| match entry {
                Ok(entry) if entry.file_name().len() == 64 => Some(Ok(entry.path())),
                Ok(_) => None,
                Err(err) => Some(Err(err)),
            })
            .collect()
    }
}

struct Running {
    child: Child,
    input: Option<ChildStdin>,
    lines: mpsc::Receiver<String>,
    workers: Vec<thread::JoinHandle<()>>,
    hold: PathBuf,
}

impl Running {
    fn start(fixture: &Fixture) -> io::Result<Self> {
        Self::launch(&mut fixture.cli(), fixture)
    }

    fn launch(command: &mut Command, fixture: &Fixture) -> io::Result<Self> {
        let mut child = command
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()?;
        let input = child.stdin.take();
        let (send, lines) = mpsc::channel();
        let workers = vec![
            pump(child.stdout.take().unwrap(), send.clone()),
            pump(child.stderr.take().unwrap(), send),
        ];
        Ok(Self {
            child,
            input,
            lines,
            workers,
            hold: fixture.root.join("hold"),
        })
    }

    fn write(&mut self, command: &str) -> io::Result<()> {
        writeln!(self.input.as_mut().expect("open console"), "{command}")
    }

    fn wait_for(&self, expected: &str, timeout: Duration) {
        let deadline = Instant::now() + timeout;
        let mut lines = Vec::new();
        while let Ok(line) = self
            .lines
            .recv_timeout(deadline.saturating_duration_since(Instant::now()))
        {
            if line.contains(expected) {
                return;
            }
            lines.push(line);
        }
        panic!("missing {expected:?}: {lines:?}");
    }

    fn stop(&mut self) -> io::Result<()> {
        drop(self.input.take());
        let deadline = Instant::now() + Duration::from_secs(30);
        while Instant::now() < deadline {
            if let Some(status) = self.child.try_wait()? {
                assert!(status.success(), "watcher: {status}");
                return Ok(());
            }
            thread::sleep(Duration::from_millis(15));
        }
        Err(io::Error::other("watcher failed to stop"))
    }
}

#[test]
fn micro_host_survives_reloads_and_rejects_stale_commands() -> io::Result<()> {
    let fixture = Fixture::new()?;
    let host = fixture.micro_host()?;
    let cli = env!("CARGO_BIN_EXE_prebind-builder");
    let mut command = Command::new(host);
    command
        .arg(cli)
        .arg(prebind::digest(Path::new(cli))?)
        .arg(&fixture.project);
    fixture.configure(&mut command);

    let hold = fixture.root.join("hold");
    fs::write(&hold, "")?;
    let mut host = Running::launch(&mut command, &fixture)?;
    let pid = host.child.id();
    let expect = |host: &Running, generation, text| {
        host.wait_for(
            &format!("host={pid} state=host-owned-state generation={generation} view={text}"),
            Duration::from_secs(90),
        );
    };
    host.wait_for(
        "wrong pin and partial frame rejected",
        Duration::from_secs(10),
    );
    host.wait_for("inactive", Duration::from_secs(10));
    wait_for_path(&fixture.root.join("blocked"));
    fs::remove_file(&hold)?;
    host.write("wait1")?;
    expect(&host, 1, "v1 counter: 0");
    host.write("increment")?;
    expect(&host, 1, "v1 counter: 1");
    fixture.edit("v2")?;
    host.write("wait2")?;
    expect(&host, 2, "v2 counter: 1");
    host.write("reject")?;
    expect(&host, 2, "v2 counter: 1");
    fs::write(fixture.project.join("counter.rs"), "fn main(")?;
    host.wait_for(
        "module=counter kept previous activation:",
        Duration::from_secs(30),
    );
    host.write("increment")?;
    expect(&host, 2, "v2 counter: 2");
    host.write("shutdown")?;
    host.wait_for("shutdown complete", Duration::from_secs(10));
    host.stop()?;
    assert_eq!(
        fs::read_dir(fixture.project.join("target/prebind-modules"))?.count(),
        0
    );
    Ok(())
}

#[test]
fn stdio_watcher_refuses_malformed_frames_and_conflicting_flags() -> io::Result<()> {
    let fixture = Fixture::new()?;
    let result = fixture.cli().args(["--once", "--stdio"]).output()?;
    assert!(!result.status.success());
    assert!(result.stdout.is_empty());
    assert!(String::from_utf8_lossy(&result.stderr).contains("cannot be combined with --once"));
    let oversized = (1024u32 * 1024 + 1).to_le_bytes();
    for bad in [
        oversized.as_slice(),
        b"\x05\0\0\0ab",
        b"\x0b\0\0\0\x01\0\0\0\0\0\0\0\0\x01x",
    ] {
        let mut child = fixture
            .cli()
            .arg("--stdio")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()?;
        child.stdin.take().unwrap().write_all(bad)?;
        let result = child.wait_with_output()?;
        assert!(!result.status.success());
        assert!(result.stdout.is_empty(), "{:?}", result.stdout);
        let stderr = String::from_utf8_lossy(&result.stderr);
        assert!(
            stderr.contains("invalid module dev frame")
                || stderr.contains("failed to fill whole buffer"),
            "{stderr}"
        );
    }
    assert_eq!(
        fs::read_dir(fixture.project.join("target/prebind-modules"))?.count(),
        0
    );
    Ok(())
}

impl Drop for Running {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.hold);
        drop(self.input.take());
        let deadline = Instant::now() + Duration::from_secs(5);
        while self.child.try_wait().ok().flatten().is_none() && Instant::now() < deadline {
            thread::sleep(Duration::from_millis(15));
        }
        let _ = self.child.kill();
        let _ = self.child.wait();
        for worker in self.workers.drain(..) {
            let _ = worker.join();
        }
    }
}

fn pump(
    reader: impl io::Read + Send + 'static,
    send: mpsc::Sender<String>,
) -> thread::JoinHandle<()> {
    thread::spawn(move || {
        for line in BufReader::new(reader).lines().map_while(Result::ok) {
            if send.send(line).is_err() {
                return;
            }
        }
    })
}

fn ok(output: Output) -> String {
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8(output.stdout).unwrap()
}

fn wait_for_path(path: &Path) {
    let deadline = Instant::now() + Duration::from_secs(10);
    while !path.exists() && Instant::now() < deadline {
        thread::sleep(Duration::from_millis(15));
    }
    assert!(path.exists(), "missing {}", path.display());
}

#[test]
fn edits_remain_interactive_and_reuse_verified_builds_across_sessions() -> io::Result<()> {
    let fixture = Fixture::new()?;
    let mut watcher = Running::start(&fixture)?;
    watcher.wait_for("state=started generation=1", Duration::from_secs(120));
    let idle = fs::read_to_string(fixture.root.join("invocations"))?;
    fs::write(fixture.project.join("ignored.txt"), "not a declared source")?;
    thread::sleep(Duration::from_millis(650));
    assert_eq!(fs::read_to_string(fixture.root.join("invocations"))?, idle);

    let hold = fixture.root.join("hold");
    let blocked = fixture.root.join("blocked");
    fs::write(&hold, "")?;
    fixture.edit("v2-stale")?;
    wait_for_path(&blocked);
    watcher.write("command counter increment")?;
    watcher.write("view counter")?;
    watcher.wait_for("view=v1 counter: 1", Duration::from_secs(3));
    for i in 0..6 {
        fixture.edit(&format!("temporary-{i}"))?;
        thread::sleep(Duration::from_millis(12));
    }
    fixture.edit("v3")?;
    fs::remove_file(&hold)?;
    watcher.wait_for("discarded candidate", Duration::from_secs(30));
    watcher.wait_for("state=reloaded generation=2", Duration::from_secs(30));
    watcher.write("view counter")?;
    watcher.wait_for("view=v3 counter: 1", Duration::from_secs(3));
    assert_eq!(fixture.build_count()?, 3);

    let source = fixture.project.join("counter.rs");
    let missing = fixture.project.join("missing-source");
    fs::rename(&source, &missing)?;
    watcher.wait_for("module scan skipped:", Duration::from_secs(5));
    watcher.write("view counter")?;
    watcher.wait_for("view=v3 counter: 1", Duration::from_secs(3));
    fs::rename(missing, source)?;

    fs::remove_file(&blocked)?;
    fs::write(&hold, "")?;
    fixture.edit("v4-quit")?;
    wait_for_path(&blocked);
    drop(watcher.input.take());
    fs::remove_file(&hold)?;
    watcher.stop()?;
    fixture.edit("v3")?;
    let before = fixture.build_count()?;
    let warm = fixture.cli().arg("--once").output()?;
    assert!(ok(warm).contains("cache=persistent"));
    assert_eq!(fixture.build_count()?, before);
    assert_eq!(
        fs::read_dir(fixture.project.join("target/prebind-modules"))?.count(),
        0
    );

    let in_tree = fixture.project.join("in-tree-cache");
    let refusal = fixture
        .cli()
        .env("PREBIND_CACHE_DIR", &in_tree)
        .arg("--once")
        .output()?;
    assert!(!refusal.status.success());
    assert!(String::from_utf8_lossy(&refusal.stderr).contains("outside the watched project"));
    assert!(!in_tree.exists());

    for entry in fixture.entries()? {
        let index = fs::read_to_string(entry.join("index"))?;
        let (_, pinned) = index.trim_end().split_once(' ').unwrap();
        let binary = entry
            .join(pinned)
            .join(format!("counter{}", env::consts::EXE_SUFFIX));
        let body = fs::read(&binary)?;
        fs::remove_file(&binary)?;
        let mut tampered = fs::File::create(&binary)?;
        tampered.write_all(&body)?;
        tampered.write_all(b"tampered")?;
    }
    let corrupt = fixture.cli().arg("--once").output()?;
    assert!(!corrupt.status.success());
    assert!(String::from_utf8_lossy(&corrupt.stderr).contains("pin mismatch"));
    assert_eq!(fixture.build_count()?, before);
    Ok(())
}
