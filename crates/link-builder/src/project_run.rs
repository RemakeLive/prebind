use std::ffi::OsString;
use std::io::{self, BufRead, Read};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::{
    atomic::{AtomicBool, Ordering},
    mpsc, Arc, Mutex,
};
use std::thread;
use std::time::{Duration, Instant};

use notify::{Event, RecursiveMode, Watcher};

use crate::{build, cache, install, invalid, usage};

struct Options<'a> {
    manifest: &'a Path,
    release: bool,
    forge: bool,
    once: bool,
    args: &'a [OsString],
}

fn options(mut input: &[OsString], dev: bool) -> io::Result<Options<'_>> {
    let mut opts = Options {
        manifest: Path::new("Cargo.toml"),
        release: false,
        forge: false,
        once: false,
        args: &[],
    };
    let mut explicit = false;
    while !input.is_empty() {
        input = match input {
            [flag, rest @ ..] if flag == "--release" && !opts.release => {
                opts.release = true;
                rest
            }
            [flag, rest @ ..] if flag == "--forge" && !opts.forge => {
                opts.forge = true;
                rest
            }
            [flag, rest @ ..] if flag == "--once" && dev && !opts.once => {
                opts.once = true;
                rest
            }
            [flag, path, rest @ ..]
                if flag == "--manifest-path" && !explicit && !path.is_empty() =>
            {
                opts.manifest = Path::new(path);
                explicit = true;
                rest
            }
            [flag, args @ ..] if flag == "--" => {
                opts.args = args;
                break;
            }
            _ => return Err(usage()),
        };
    }
    if opts.release && opts.forge {
        return Err(invalid("--forge does not support --release"));
    }
    Ok(opts)
}

pub(crate) fn run(args: &[OsString]) -> io::Result<()> {
    let opts = options(args, false)?;
    let manifest = build::regular_file(&std::env::current_dir()?.join(opts.manifest))?;
    install::ensure(&manifest)?;
    let mut command = if opts.forge {
        let mut forge = Command::new("forge");
        forge.args(["run", "--no-llvm-fallback"]);
        forge
    } else {
        let mut cargo = build::tool("cargo", "CARGO");
        cargo.arg("run");
        cargo
    };
    command
        .current_dir(manifest.parent().expect("manifest parent"))
        .args(["--offline", "--locked", "-j2", "--manifest-path"])
        .arg(manifest);
    if opts.release {
        command.arg("--release");
    }
    check(
        command.arg("--").args(opts.args).status()?,
        if opts.forge {
            "strict offline Forge run"
        } else {
            "offline cargo run"
        },
    )
}

fn check(status: std::process::ExitStatus, action: &str) -> io::Result<()> {
    if status.success() {
        Ok(())
    } else {
        Err(io::Error::other(format!("{action} failed: {status}")))
    }
}

pub(crate) fn dev(args: &[OsString]) -> io::Result<()> {
    let opts = options(args, true)?;
    let manifest = build::regular_file(&std::env::current_dir()?.join(opts.manifest))?;
    if opts.once {
        let mut run_args = vec![OsString::from("--manifest-path"), manifest.into_os_string()];
        if opts.release {
            run_args.push("--release".into());
        }
        if opts.forge {
            run_args.push("--forge".into());
        }
        run_args.push("--".into());
        run_args.extend_from_slice(opts.args);
        return run(&run_args);
    }
    let root = manifest.parent().expect("manifest parent");
    let target = cache::absolute_tree(&root.join("target/link-project-dev"), true)?;
    let storage = cache::private_temp(&target, "session-")?;
    let dirty: Arc<Mutex<Option<Instant>>> = Arc::default();
    let notice = dirty.clone();
    let watch_root = root.to_path_buf();
    let mut watcher = notify::recommended_watcher(move |event: notify::Result<Event>| {
        let relevant = event.as_ref().map_or(true, |event| {
            !event.kind.is_access()
                && (event.need_rescan()
                    || event.paths.iter().any(|path| tracked(&watch_root, path)))
        });
        if relevant {
            *notice.lock().expect("watcher notice lock") = Some(Instant::now());
        }
    })
    .map_err(io::Error::other)?;
    watcher
        .watch(root, RecursiveMode::NonRecursive)
        .map_err(io::Error::other)?;
    for dir in [root.join("src"), root.join(".cargo")] {
        if cache::exists(&dir)? {
            cache::absolute_tree(&dir, false)?;
            watcher
                .watch(&dir, RecursiveMode::Recursive)
                .map_err(io::Error::other)?;
        }
    }
    let (send, receive) = mpsc::sync_channel(1);
    let done = Arc::new(AtomicBool::new(false));
    let eof = done.clone();
    let input = thread::Builder::new()
        .name("link-dev-stdin".into())
        .spawn(move || {
            let mut stdin = io::stdin().lock();
            loop {
                let mut line = String::new();
                match (&mut stdin).take(4097).read_line(&mut line) {
                    Ok(1..=4096) if line.trim() != "quit" => {
                        if send.send(()).is_err() {
                            break;
                        }
                    }
                    _ => break,
                }
            }
            eof.store(true, Ordering::Release);
        })?;
    *dirty.lock().expect("watcher notice lock") = Some(Instant::now() - Duration::from_millis(80));
    let mut child = None;
    let mut staged = None;
    loop {
        match receive.recv_timeout(Duration::from_millis(25)) {
            Err(mpsc::RecvTimeoutError::Disconnected) => break,
            Ok(()) => *dirty.lock().expect("watcher notice lock") = Some(Instant::now()),
            _ => {}
        }
        let rebuild = {
            let mut dirty = dirty.lock().expect("watcher notice lock");
            if dirty.is_some_and(|when| when.elapsed() >= Duration::from_millis(80)) {
                dirty.take();
                true
            } else {
                false
            }
        };
        if rebuild {
            let profile = if opts.forge {
                build::Profile::ForgeDebug
            } else if opts.release {
                build::Profile::OfflineRelease
            } else {
                build::Profile::OfflineDebug
            };
            let result = candidate(&manifest, &target, storage.path(), profile);
            if done.load(Ordering::Acquire) {
                break;
            }
            match result {
                Ok((dir, executable)) if dirty.lock().expect("watcher notice lock").is_none() => {
                    stop(&mut child);
                    match Command::new(executable)
                        .current_dir(root)
                        .stdin(Stdio::null())
                        .args(opts.args)
                        .spawn()
                    {
                        Ok(app) => {
                            child = Some(app);
                            staged = Some(dir);
                            println!("dev=running");
                        }
                        Err(error) => {
                            eprintln!("LINK-E105: cannot start the rebuilt application: {error}")
                        }
                    }
                }
                Ok(_) => {}
                Err(error) => eprintln!("LINK-E105: keeping the previous application: {error}"),
            }
        }
        if child
            .as_mut()
            .is_some_and(|child| matches!(child.try_wait(), Ok(Some(_))))
        {
            child = None;
            staged = None;
        }
    }
    stop(&mut child);
    drop(staged);
    input
        .join()
        .map_err(|_| invalid("dev stdin reader panicked"))
}

fn tracked(root: &Path, path: &Path) -> bool {
    path.strip_prefix(root).ok().is_some_and(|relative| {
        relative.starts_with("src")
            || relative.starts_with(".cargo")
            || matches!(
                relative.to_str(),
                Some("Cargo.toml" | "Cargo.lock" | "Link.toml" | "build.rs")
            )
    })
}

fn candidate(
    manifest: &Path,
    target: &Path,
    storage: &Path,
    profile: build::Profile<'_>,
) -> io::Result<(tempfile::TempDir, PathBuf)> {
    install::ensure(manifest)?;
    let output = build::tool("cargo", "CARGO")
        .current_dir(manifest.parent().unwrap())
        .args([
            "metadata",
            "--no-deps",
            "--format-version=1",
            "--locked",
            "--offline",
            "--manifest-path",
        ])
        .arg(manifest)
        .output()?;
    check(output.status, "offline Cargo metadata")?;
    let metadata: link::Value = link::serde_json::from_slice(&output.stdout)?;
    let default = metadata["packages"]
        .as_array()
        .into_iter()
        .flatten()
        .find(|pkg| {
            pkg["manifest_path"].as_str().is_some_and(|path| {
                Path::new(path)
                    .canonicalize()
                    .is_ok_and(|path| path == manifest)
            })
        })
        .and_then(|pkg| pkg["default_run"].as_str());
    let bin = build::select_bin(&metadata, manifest, default)?;
    let host = install::current_host()?;
    let source = build::compile(manifest, target, &host, bin, profile)?;
    let dir = cache::private_temp(storage, "run-")?;
    let exe = dir
        .path()
        .join(source.file_name().expect("binary filename"));
    build::copy_pinned(&source, &exe, &link::digest(&source)?)?;
    Ok((dir, exe))
}

fn stop(child: &mut Option<Child>) {
    if let Some(mut child) = child.take() {
        let _ = child.kill();
        let _ = child.wait();
    }
}
