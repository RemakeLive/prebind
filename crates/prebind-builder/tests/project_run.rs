#![forbid(unsafe_code)]

mod common;

use common::consumer_target;
use std::fs;
use std::io::{self, BufRead, BufReader, Read, Write};
use std::path::Path;
use std::process::{Child, Command, Stdio};
use std::sync::mpsc::{self, Receiver, Sender};
use std::time::{Duration, Instant};

const LEAN_DEV: &str =
    "\n[profile.dev]\ndebug = 0\n\n[profile.dev.package.hmac-sha256]\nopt-level = 3\n";

struct Watch {
    child: Child,
    lines: Receiver<String>,
    seen: Vec<String>,
}

fn read_output(pipe: impl Read + Send + 'static, sender: Sender<String>) {
    std::thread::spawn(move || {
        for line in BufReader::new(pipe).lines().map_while(Result::ok) {
            if sender.send(line).is_err() {
                break;
            }
        }
    });
}

impl Watch {
    fn start(cli: &mut Command, backend: &str) -> io::Result<Self> {
        let mut child = cli
            .args(["dev", "--backend", backend, "--turbo", "--timings"])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()?;
        let (send, lines) = mpsc::channel();
        read_output(child.stdout.take().unwrap(), send.clone());
        read_output(child.stderr.take().unwrap(), send);
        Ok(Self {
            child,
            lines,
            seen: Vec::new(),
        })
    }

    fn until(&mut self, predicate: impl Fn(&str) -> bool) -> String {
        let deadline = Instant::now() + Duration::from_secs(120);
        loop {
            let line = self
                .lines
                .recv_timeout(deadline.saturating_duration_since(Instant::now()))
                .unwrap_or_else(|error| {
                    panic!(
                        "watcher stopped responding: {error}\n{}",
                        self.seen.join("\n")
                    )
                });
            self.seen.push(line.clone());
            if predicate(&line) {
                return line;
            }
        }
    }

    fn quit(&mut self) -> io::Result<()> {
        self.child
            .stdin
            .take()
            .expect("watcher stdin")
            .write_all(b"quit\n")?;
        let status = self.child.wait()?;
        assert!(status.success(), "watcher exited with {status}");
        self.seen.extend(self.lines.iter());
        Ok(())
    }
}

impl Drop for Watch {
    fn drop(&mut self) {
        drop(self.child.stdin.take());
        let _ = self.child.wait();
    }
}

fn rustup_tool(toolchain: &str, name: &str) -> io::Result<std::path::PathBuf> {
    let result = Command::new("rustup")
        .args(["which", "--toolchain", toolchain, name])
        .output()?;
    assert!(
        result.status.success(),
        "rustup could not locate {toolchain} {name}: {}",
        String::from_utf8_lossy(&result.stderr)
    );
    Ok(String::from_utf8(result.stdout).unwrap().trim().into())
}

fn write_app(path: &Path, version: &str) -> io::Result<()> {
    fs::write(
        path,
        format!(
            r#"fn main() {{
    println!("app={version}");
    let probe = std::env::var_os("PREBIND_DEV_TEST_PROBE").unwrap();
    for _ in 0..6000 {{
        if std::fs::remove_file(&probe).is_ok() {{
            println!("still-running={version}");
        }}
        std::thread::sleep(std::time::Duration::from_millis(20));
    }}
}}
"#
        ),
    )
}

#[test]
fn micro_lean_scaffold_changes_only_dev_settings_and_runs() -> io::Result<()> {
    let temp = tempfile::tempdir()?;
    let root = temp.path().canonicalize()?;
    let cli = |at: &Path, args: &[&str]| {
        Command::new(env!("CARGO_BIN_EXE_prebind-builder"))
            .current_dir(at)
            .env("CARGO_NET_OFFLINE", "true")
            .env("CARGO_TARGET_DIR", consumer_target())
            .env("PREBIND_CACHE_DIR", root.join("cache"))
            .args(args)
            .output()
    };
    let ok = |output: std::process::Output| {
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        String::from_utf8(output.stdout).unwrap()
    };
    for args in [
        &["new", "invalid", "--lean"][..],
        &["new", "invalid", "--lean", "--profile", "lite"],
        &["new", "invalid", "--profile", "standard", "--lean"],
        &["new", "invalid", "--lean", "--profile", "micro", "--lean"],
    ] {
        assert!(!cli(&root, args)?.status.success(), "{args:?}");
        assert!(!root.join("invalid").exists(), "{args:?}");
    }
    let init = root.join("init");
    fs::create_dir(&init)?;
    for args in [
        &["init", "--lean"][..],
        &["init", "--profile", "micro", "--lean"],
        &[
            "init",
            "--manifest-path",
            "Cargo.toml",
            "--lean",
            "--profile",
            "micro",
        ],
    ] {
        assert!(!cli(&init, args)?.status.success(), "{args:?}");
        assert_eq!(fs::read_dir(&init)?.count(), 0, "{args:?}");
    }
    ok(cli(&root, &["new", "plain", "--profile", "micro"])?);
    let plain = fs::read_to_string(root.join("plain/Cargo.toml"))?
        .parse::<toml_edit::DocumentMut>()
        .unwrap();
    assert!(plain.get("profile").is_none());
    let packages = |path: &Path, app: &str| -> io::Result<Vec<String>> {
        Ok(fs::read_to_string(path)?
            .lines()
            .filter_map(|line| line.strip_prefix("name = "))
            .map(|name| name.trim_matches('"'))
            .filter(|name| *name != app)
            .map(str::to_owned)
            .collect())
    };
    let plain_packages = packages(&root.join("plain/Cargo.lock"), "plain")?;
    for (name, args) in [
        (
            "lean-first",
            ["new", "lean-first", "--lean", "--profile", "micro"],
        ),
        (
            "lean-last",
            ["new", "lean-last", "--profile", "micro", "--lean"],
        ),
    ] {
        ok(cli(&root, &args)?);
        let project = root.join(name);
        let manifest = fs::read_to_string(project.join("Cargo.toml"))?;
        assert!(manifest.contains(LEAN_DEV));
        let manifest = manifest.parse::<toml_edit::DocumentMut>().unwrap();
        assert_eq!(manifest["profile"].as_table().unwrap().len(), 1);
        assert_eq!(
            manifest["dependencies"].to_string(),
            plain["dependencies"].to_string()
        );
        assert_eq!(packages(&project.join("Cargo.lock"), name)?, plain_packages);
        if name == "lean-last" {
            fs::write(
                project.join("src/main.rs"),
                r#"include!("../.prebind/modules.rs");
fn main() {
    std::panic::set_hook(Box::new(|_| {}));
    assert!(std::panic::catch_unwind(|| debug_assert!(false)).is_err());
    assert!(std::panic::catch_unwind(|| std::hint::black_box(u8::MAX) + 1).is_err());
    println!("lean dev checks passed");
}
"#,
            )?;
            assert!(ok(cli(&project, &["run"])?).contains("lean dev checks passed"));
        }
    }
    Ok(())
}

#[test]
#[ignore = "requires installed stable and nightly toolchains and nightly rustc-codegen-cranelift"]
fn cranelift_watch_rebuilds_without_falling_back() -> io::Result<()> {
    let temp = tempfile::tempdir()?;
    let root = temp.path().canonicalize()?;
    let project = root.join("app");
    let probe = root.join("probe");
    let cli = |at: &Path, toolchain: &str| -> io::Result<Command> {
        let mut cmd = Command::new(env!("CARGO_BIN_EXE_prebind-builder"));
        cmd.current_dir(at)
            .env("RUSTUP_TOOLCHAIN", toolchain)
            .env("CARGO", rustup_tool(toolchain, "cargo")?)
            .env("RUSTC", rustup_tool(toolchain, "rustc")?)
            .env_remove("RUSTC_BOOTSTRAP")
            .env_remove("RUSTFLAGS")
            .env_remove("CARGO_ENCODED_RUSTFLAGS")
            .env_remove("RUSTC_WRAPPER")
            .env_remove("RUSTC_WORKSPACE_WRAPPER")
            .env_remove("CARGO_PROFILE_DEV_LTO")
            .env_remove("CARGO_PROFILE_TEST_LTO")
            .env_remove("CARGO_PROFILE_BENCH_LTO")
            .env("PREBIND_CACHE_DIR", root.join("cache"))
            .env("CARGO_NET_OFFLINE", "true")
            .env("PREBIND_DEV_TEST_PROBE", &probe);
        Ok(cmd)
    };
    let scaffold = cli(&root, "nightly")?
        .args(["new", "app", "--profile", "micro"])
        .output()?;
    assert!(
        scaffold.status.success(),
        "{}",
        String::from_utf8_lossy(&scaffold.stderr)
    );
    let source = project.join("src/main.rs");
    write_app(&source, "first")?;
    let mut nightly = Watch::start(&mut cli(&project, "nightly")?, "cranelift")?;
    let launched = |watch: &mut Watch, application: &str| {
        let previous = watch.seen.len();
        let observed = watch
            .until(|line| line == application || line.contains("keeping the previous application"));
        assert_eq!(observed, application, "{}", watch.seen.join("\n"));
        let line = watch.seen[previous..]
            .iter()
            .find(|line| line.starts_with("prebind-dev-timing="))
            .cloned()
            .unwrap_or_else(|| watch.until(|line| line.starts_with("prebind-dev-timing=")));
        let data: prebind::Value =
            prebind::serde_json::from_str(line.strip_prefix("prebind-dev-timing=").unwrap())
                .unwrap();
        assert_eq!(data["backend"], "cranelift");
        assert_eq!(data["turbo"], true);
    };
    launched(&mut nightly, "app=first");
    write_app(&source, "edited")?;
    launched(&mut nightly, "app=edited");
    fs::write(&source, "fn main() {")?;
    nightly.until(|line| line.contains("keeping the previous application: Cranelift build failed"));
    fs::write(&probe, "")?;
    nightly.until(|line| line == "still-running=edited");
    write_app(&source, "fixed")?;
    launched(&mut nightly, "app=fixed");
    nightly.quit()?;
    assert_eq!(
        nightly
            .seen
            .iter()
            .filter(|line| line.starts_with("prebind-dev-timing="))
            .count(),
        3
    );

    let mut stable = Watch::start(&mut cli(&project, "stable")?, "cranelift")?;
    let failure = stable.until(|line| line.contains("keeping the previous application"));
    assert!(failure.contains("Cranelift build failed"), "{failure}");
    assert!(
        failure.contains("active nightly with rustc-codegen-cranelift installed (no fallback)"),
        "{failure}"
    );
    stable.quit()?;
    assert!(!stable
        .seen
        .iter()
        .any(|line| line.starts_with("app=") || line.starts_with("prebind-dev-timing=")));
    Ok(())
}

#[test]
fn turbo_watch_reuses_metadata_on_edit_and_keeps_app_on_invalid_manifest() -> io::Result<()> {
    let temp = tempfile::tempdir()?;
    let root = temp.path().canonicalize()?;
    let project = root.join("app");
    let probe = root.join("probe");
    let cli = |at: &Path| {
        let mut cmd = Command::new(env!("CARGO_BIN_EXE_prebind-builder"));
        cmd.current_dir(at)
            .env("PREBIND_CACHE_DIR", root.join("cache"))
            .env("CARGO_NET_OFFLINE", "true")
            .env("PREBIND_DEV_TEST_PROBE", &probe);
        cmd
    };
    let scaffold = cli(&root)
        .args(["new", "app", "--profile", "micro"])
        .output()?;
    assert!(
        scaffold.status.success(),
        "{}",
        String::from_utf8_lossy(&scaffold.stderr)
    );
    let source = project.join("src/main.rs");
    write_app(&source, "first")?;
    let mut watch = Watch::start(&mut cli(&project), "cargo")?;
    let read_timing = |watch: &mut Watch, application: &str| {
        let previous = watch.seen.len();
        watch.until(|line| line == application);
        let line = watch.seen[previous..]
            .iter()
            .find(|line| line.starts_with("prebind-dev-timing="))
            .cloned()
            .unwrap_or_else(|| watch.until(|line| line.starts_with("prebind-dev-timing=")));
        let data: prebind::Value =
            prebind::serde_json::from_str(line.strip_prefix("prebind-dev-timing=").unwrap())
                .unwrap();
        assert_eq!(data.as_object().unwrap().len(), 11);
        assert_eq!(data["backend"], "cargo");
        assert_eq!(data["turbo"], true);
        let phases = [
            "prepare_us",
            "verify_us",
            "select_us",
            "build_us",
            "stage_us",
            "restart_us",
        ];
        assert!(
            phases
                .iter()
                .map(|phase| data[*phase].as_u64().unwrap())
                .sum::<u64>()
                <= data["total_us"].as_u64().unwrap()
        );
        data
    };
    let initial = read_timing(&mut watch, "app=first");
    assert_eq!(initial["metadata_hit"], false);
    assert_eq!(initial["debounce_us"], 0);
    write_app(&source, "edited")?;
    let edited = read_timing(&mut watch, "app=edited");
    assert_eq!(edited["metadata_hit"], true);

    let manifest = project.join("Cargo.toml");
    let valid = fs::read_to_string(&manifest)?;
    fs::write(manifest, format!("{valid}\n[package]\n"))?;
    watch.until(|line| {
        line.contains("keeping the previous application: offline Cargo metadata failed")
    });
    fs::write(probe, "")?;
    watch.until(|line| line == "still-running=edited");
    watch.quit()?;
    assert_eq!(
        watch
            .seen
            .iter()
            .filter(|line| line.starts_with("prebind-dev-timing="))
            .count(),
        2
    );
    Ok(())
}

#[cfg(unix)]
#[test]
fn direct_watch_replays_source_edits_and_respects_its_guards() -> io::Result<()> {
    let temp = tempfile::tempdir()?;
    let root = temp.path().canonicalize()?;
    let home = root.join("cargo-home");
    fs::create_dir(&home)?;
    let cached = std::env::var_os("CARGO_HOME")
        .map(std::path::PathBuf::from)
        .unwrap_or_else(|| std::env::home_dir().unwrap().join(".cargo"));
    std::os::unix::fs::symlink(
        cached.join("registry").canonicalize()?,
        home.join("registry"),
    )?;
    let project = root.join("app");
    let probe = root.join("probe");
    let cli = |at: &Path| {
        let mut cmd = Command::new(env!("CARGO_BIN_EXE_prebind-builder"));
        cmd.current_dir(at)
            .env("CARGO_HOME", &home)
            .env_remove("RUSTC")
            .env_remove("RUSTFLAGS")
            .env_remove("CARGO_ENCODED_RUSTFLAGS")
            .env_remove("RUSTC_WRAPPER")
            .env_remove("RUSTC_WORKSPACE_WRAPPER")
            .env_remove("CARGO_PROFILE_DEV_LTO")
            .env_remove("CARGO_PROFILE_TEST_LTO")
            .env_remove("CARGO_PROFILE_BENCH_LTO")
            .env("PREBIND_CACHE_DIR", root.join("cache"))
            .env("CARGO_NET_OFFLINE", "true")
            .env("PREBIND_DEV_TEST_PROBE", &probe);
        cmd
    };
    let scaffold = cli(&root)
        .args(["new", "app", "--profile", "micro"])
        .output()?;
    assert!(
        scaffold.status.success(),
        "{}",
        String::from_utf8_lossy(&scaffold.stderr)
    );
    let source = project.join("src/main.rs");
    let app = |version: &str| -> io::Result<()> {
        write_app(&source, version)?;
        let code = fs::read_to_string(&source)?.replace(
            "let probe =",
            r#"assert!(prebind::MAX_FRAME > 0); assert_eq!(env!("CARGO_PKG_NAME"), "app"); let probe ="#,
        );
        fs::write(&source, code)
    };
    let launched = |watch: &mut Watch, application: &str, backend: &str| {
        let previous = watch.seen.len();
        let observed = watch
            .until(|line| line == application || line.contains("keeping the previous application"));
        assert_eq!(observed, application, "{}", watch.seen.join("\n"));
        let line = watch.seen[previous..]
            .iter()
            .find(|line| line.starts_with("prebind-dev-timing="))
            .cloned()
            .unwrap_or_else(|| watch.until(|line| line.starts_with("prebind-dev-timing=")));
        let data: prebind::Value =
            prebind::serde_json::from_str(line.strip_prefix("prebind-dev-timing=").unwrap())
                .unwrap();
        assert_eq!(data.as_object().unwrap().len(), 11);
        assert_eq!(data["backend"], backend, "{}", watch.seen.join("\n"));
    };
    app("first")?;
    let mut strict = Watch::start(&mut cli(&project), "rustc")?;
    launched(&mut strict, "app=first", "cargo");
    app("edited")?;
    launched(&mut strict, "app=edited", "rustc");
    let manifest = project.join("Cargo.toml");
    fs::write(
        &manifest,
        format!("{}{LEAN_DEV}", fs::read_to_string(&manifest)?),
    )?;
    launched(&mut strict, "app=edited", "cargo");
    app("after-refresh")?;
    launched(&mut strict, "app=after-refresh", "rustc");
    let build = project.join("build.rs");
    fs::write(&build, "fn main() {}")?;
    strict.until(|line| line.contains("strict rustc rejected this project"));
    fs::write(&probe, "")?;
    strict.until(|line| line == "still-running=after-refresh");
    strict.quit()?;
    fs::remove_file(&build)?;

    let mut automatic = Watch::start(&mut cli(&project), "auto")?;
    launched(&mut automatic, "app=after-refresh", "cargo");
    fs::write(&source, "fn main(!!")?;
    automatic.until(|line| line.contains("direct rustc build failed"));
    fs::write(&probe, "")?;
    automatic.until(|line| line == "still-running=after-refresh");
    app("fixed")?;
    launched(&mut automatic, "app=fixed", "rustc");
    fs::write(build, "fn main() {}")?;
    launched(&mut automatic, "app=fixed", "cargo");
    automatic.quit()?;
    Ok(())
}
