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
            [dependencies]\nlink = {{ path = '{}' }}\nlink-live = {{ path = '{}' }}\n",
            repo.join("crates/link").display(), repo.join("crates/link-live").display(),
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
        let mut cmd = Command::new(env!("CARGO_BIN_EXE_link-builder"));
        cmd.current_dir(&self.project)
            .env("CARGO", &self.wrapper)
            .env("WATCH_REAL_CARGO", &self.cargo)
            .env("WATCH_FIXTURE", &self.root)
            .env("LINK_CACHE_DIR", self.root.join("cache"))
            .env("CARGO_NET_OFFLINE", "true")
            .args(["dev", "modules", "modules.toml", "--persistent"]);
        cmd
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
            .join(link::distribution::TARGET);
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
        let mut child = fixture
            .cli()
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
        fs::read_dir(fixture.project.join("target/link-modules"))?.count(),
        0
    );

    let in_tree = fixture.project.join("in-tree-cache");
    let refusal = fixture
        .cli()
        .env("LINK_CACHE_DIR", &in_tree)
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
