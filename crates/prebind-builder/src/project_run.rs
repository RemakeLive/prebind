mod broker;
pub(crate) mod direct;

use std::ffi::OsString;
use std::fs;
use std::io::{self, BufRead, Read};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::{
    atomic::{AtomicBool, Ordering},
    mpsc, Arc, Mutex,
};
use std::thread;
use std::time::{Duration, Instant, SystemTime};

use notify::{Event, RecursiveMode, Watcher};
use sha2::{Digest, Sha256};

use crate::{build, cache, install, invalid, usage};

struct Options<'a> {
    manifest: &'a Path,
    release: bool,
    backend: Backend,
    once: bool,
    turbo: bool,
    timings: bool,
    persist: Vec<&'a str>,
    args: &'a [OsString],
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum Backend {
    Cargo,
    Forge,
    Cranelift,
    Rustc,
    Auto,
}

impl Backend {
    fn name(self) -> &'static str {
        match self {
            Self::Cargo => "cargo",
            Self::Forge => "forge",
            Self::Cranelift => "cranelift",
            Self::Rustc => "rustc",
            Self::Auto => "auto",
        }
    }

    fn direct(self) -> bool {
        matches!(self, Self::Rustc | Self::Auto)
    }
}

fn options(mut input: &[OsString], dev: bool) -> io::Result<Options<'_>> {
    let mut opts = Options {
        manifest: Path::new("Cargo.toml"),
        release: false,
        backend: Backend::Cargo,
        once: false,
        turbo: false,
        timings: false,
        persist: Vec::new(),
        args: &[],
    };
    let mut explicit = false;
    let mut explicit_backend = false;
    while !input.is_empty() {
        input = match input {
            [flag, rest @ ..] if flag == "--release" && !opts.release => {
                opts.release = true;
                rest
            }
            [flag, rest @ ..] if flag == "--forge" && !explicit_backend => {
                opts.backend = Backend::Forge;
                explicit_backend = true;
                rest
            }
            [flag, backend, rest @ ..] if flag == "--backend" && !explicit_backend => {
                opts.backend = match backend.to_str() {
                    Some("cargo") => Backend::Cargo,
                    Some("forge") => Backend::Forge,
                    Some("cranelift") => Backend::Cranelift,
                    Some("rustc") => Backend::Rustc,
                    Some("auto") => Backend::Auto,
                    _ => {
                        return Err(invalid(
                            "expected --backend cargo, forge, cranelift, rustc, or auto",
                        ))
                    }
                };
                explicit_backend = true;
                rest
            }
            [flag, rest @ ..] if flag == "--once" && dev && !opts.once => {
                opts.once = true;
                rest
            }
            [flag, rest @ ..] if flag == "--turbo" && !opts.turbo => {
                opts.turbo = true;
                rest
            }
            [flag, rest @ ..] if flag == "--timings" && !opts.timings => {
                opts.timings = true;
                rest
            }
            [flag, name, rest @ ..] if flag == "--persist" => {
                let name = cache::word(name)?;
                install::module_name(name)?;
                if opts.persist.len() == broker::MAX_PROVIDERS || opts.persist.contains(&name) {
                    return Err(invalid(
                        "--persist accepts at most 8 distinct provider names",
                    ));
                }
                opts.persist.push(name);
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
    if (opts.turbo || opts.timings) && (!dev || opts.once) {
        return Err(invalid("--turbo and --timings require interactive dev"));
    }
    if opts.release && opts.turbo {
        return Err(invalid("--turbo does not support --release"));
    }
    if opts.release && opts.backend == Backend::Forge {
        return Err(invalid("--forge does not support --release"));
    }
    if (opts.backend.direct() || opts.backend == Backend::Cranelift)
        && (!dev || opts.once || opts.release)
    {
        return Err(invalid(format!(
            "--backend {} requires interactive debug dev",
            opts.backend.name()
        )));
    }
    if !opts.persist.is_empty() {
        if !dev || opts.once || opts.release {
            return Err(invalid("--persist requires interactive debug dev"));
        }
        if !cfg!(any(target_os = "linux", windows)) {
            return Err(invalid("--persist requires Linux or Windows"));
        }
    }
    Ok(opts)
}

pub(crate) fn run(args: &[OsString]) -> io::Result<()> {
    let opts = options(args, false)?;
    let manifest = build::regular_file(&std::env::current_dir()?.join(opts.manifest))?;
    install::ensure(&manifest)?;
    let mut command = if opts.backend == Backend::Forge {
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
        .env_remove("PREBIND_DEV_PERSIST")
        .args(["--offline", "--locked", "-j2", "--manifest-path"])
        .arg(manifest);
    if opts.release {
        command.arg("--release");
    }
    check(
        command.arg("--").args(opts.args).status()?,
        if opts.backend == Backend::Forge {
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
        if opts.backend == Backend::Forge {
            run_args.push("--forge".into());
        }
        run_args.push("--".into());
        run_args.extend_from_slice(opts.args);
        return run(&run_args);
    }
    let root = manifest.parent().expect("manifest parent");
    let target = cache::absolute_tree(&root.join("target/prebind-project-dev"), true)?;
    let storage = cache::private_temp(&target, "session-")?;
    let (debounce, tick) = if opts.turbo { (15, 5) } else { (80, 25) };
    let debounce = Duration::from_millis(debounce);
    let tick = Duration::from_millis(tick);
    let dirty: Arc<Mutex<Option<Change>>> = Arc::default();
    let notice = dirty.clone();
    let watch_root = root.to_path_buf();
    let mut subdirectories = vec![
        (root.join("src"), RecursiveMode::Recursive),
        (root.join(".cargo"), RecursiveMode::Recursive),
    ];
    if !opts.persist.is_empty() {
        subdirectories.push((root.join(".prebind"), RecursiveMode::NonRecursive));
    }
    let watch_paths = subdirectories.clone();
    let watch_lock = !opts.persist.is_empty();
    let refresh = Arc::new(AtomicBool::new(false));
    let notice_refresh = refresh.clone();
    let mut watcher = notify::recommended_watcher(move |event: notify::Result<Event>| {
        let relevant = event.as_ref().map_or(true, |event| {
            !event.kind.is_access()
                && (event.need_rescan()
                    || event.paths.iter().any(|path| {
                        tracked(&watch_root, path)
                            || watch_lock
                                && path.strip_prefix(&watch_root).is_ok_and(|relative| {
                                    relative == Path::new(".prebind")
                                        || relative == Path::new(".prebind/prebind.lock")
                                })
                    }))
        });
        if relevant {
            if event.as_ref().map_or(true, |event| {
                event.need_rescan()
                    || event
                        .paths
                        .iter()
                        .any(|path| watch_paths.iter().any(|(watched, _)| path == watched))
            }) {
                notice_refresh.store(true, Ordering::Release);
            }
            *notice.lock().expect("watcher notice lock") = Some(Change::now());
        }
    })
    .map_err(io::Error::other)?;
    watcher
        .watch(root, RecursiveMode::NonRecursive)
        .map_err(io::Error::other)?;
    watch_subdirectories(&mut watcher, &subdirectories, false)?;
    let (send, receive) = mpsc::sync_channel(1);
    let done = Arc::new(AtomicBool::new(false));
    let eof = done.clone();
    let input = thread::Builder::new()
        .name("prebind-dev-stdin".into())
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
    *dirty.lock().expect("watcher notice lock") = Some(Change {
        when: Instant::now() - debounce,
        initial: true,
    });
    let mut child = None;
    let mut staged = None;
    let mut state = SessionState {
        metadata_cache: opts.turbo.then(MetadataCache::default),
        toolchain: Toolchain::default(),
        direct: direct::Session::default(),
    };
    let mut broker = broker::Broker::default();
    loop {
        match receive.recv_timeout(tick) {
            Err(mpsc::RecvTimeoutError::Disconnected) => break,
            Ok(()) => *dirty.lock().expect("watcher notice lock") = Some(Change::now()),
            _ => {}
        }
        if refresh.swap(false, Ordering::Acquire) {
            if let Err(error) = watch_subdirectories(&mut watcher, &subdirectories, true) {
                eprintln!("PREBIND-E105: cannot watch project subdirectories: {error}");
            }
        }
        let rebuild = {
            let mut dirty = dirty.lock().expect("watcher notice lock");
            if dirty.is_some_and(|change| change.when.elapsed() >= debounce) {
                dirty.take()
            } else {
                None
            }
        };
        if let Some(change) = rebuild {
            let started = Instant::now();
            let result = candidate(
                &opts,
                &manifest,
                &target,
                storage.path(),
                &mut state,
                started,
            );
            if done.load(Ordering::Acquire) {
                break;
            }
            match result {
                Ok(candidate) if dirty.lock().expect("watcher notice lock").is_none() => {
                    let mut command = Command::new(candidate.executable);
                    command
                        .current_dir(root)
                        .args(opts.args)
                        .env_remove("PREBIND_DEV_PERSIST");
                    let app = if candidate.persistence.is_empty() {
                        stop(&mut child);
                        command.stdin(Stdio::null()).spawn()
                    } else {
                        broker.launch(root, candidate.persistence, &mut command, &mut child)
                    };
                    match app {
                        Ok(app) => {
                            let launched = Instant::now();
                            child = Some(app);
                            staged = Some(candidate.dir);
                            println!("dev=running");
                            if opts.timings {
                                candidate.timing.report(&opts, change, launched);
                            }
                        }
                        Err(error) => {
                            eprintln!("PREBIND-E105: cannot start the rebuilt application: {error}")
                        }
                    }
                }
                Ok(_) => {}
                Err(error) => eprintln!("PREBIND-E105: keeping the previous application: {error}"),
            }
        }
        if child
            .as_mut()
            .is_some_and(|child| matches!(child.try_wait(), Ok(Some(_))))
        {
            child = None;
            staged = None;
            broker.revoke();
        }
    }
    stop(&mut child);
    drop(broker);
    drop(staged);
    input
        .join()
        .map_err(|_| invalid("dev stdin reader panicked"))
}

fn watch_subdirectories(
    watcher: &mut impl Watcher,
    directories: &[(PathBuf, RecursiveMode)],
    refresh: bool,
) -> io::Result<()> {
    for (dir, mode) in directories {
        if refresh {
            let _ = watcher.unwatch(dir);
        }
        if cache::exists(dir)? {
            cache::absolute_tree(dir, false)?;
            watcher.watch(dir, *mode).map_err(io::Error::other)?;
        }
    }
    Ok(())
}

fn tracked(root: &Path, path: &Path) -> bool {
    path.strip_prefix(root).ok().is_some_and(|relative| {
        relative.starts_with("src")
            || relative.starts_with(".cargo")
            || matches!(
                relative.to_str(),
                Some(
                    "Cargo.toml"
                        | "Cargo.lock"
                        | "Prebind.toml"
                        | "build.rs"
                        | "rust-toolchain"
                        | "rust-toolchain.toml"
                )
            )
    })
}

const MAX_METADATA_INPUT: usize = 1024 * 1024;

#[derive(Default)]
struct MetadataCache(Option<([u8; 32], Arc<prebind::Value>)>);

impl MetadataCache {
    fn load(&mut self, project: &install::Project) -> io::Result<(Arc<prebind::Value>, bool)> {
        let key = metadata_key(project).ok();
        if let (Some(key), Some((saved, metadata))) = (key, &self.0) {
            if key == *saved {
                return Ok((metadata.clone(), true));
            }
        }
        self.0 = None;
        let metadata = Arc::new(install::cargo_metadata(project)?);
        if let Some(key) = key {
            if single_package(&metadata, project) && metadata_key(project).ok() == Some(key) {
                self.0 = Some((key, metadata.clone()));
            }
        }
        Ok((metadata, false))
    }
}

struct SessionState {
    metadata_cache: Option<MetadataCache>,
    toolchain: Toolchain,
    direct: direct::Session,
}

#[derive(Default)]
struct Toolchain {
    probe: Option<Probe>,
}

struct Probe {
    key: ToolKey,
    host: String,
    version: Vec<u8>,
}

#[derive(PartialEq, Eq)]
struct ToolKey {
    path: PathBuf,
    len: u64,
    modified: Option<SystemTime>,
}

impl Toolchain {
    /// Reuse one `rustc -vV` probe while the resolved default compiler is unchanged.
    ///
    /// An explicit `RUSTC` override still runs the host and input probes on every
    /// rebuild so both keep their previous sources.
    fn probe(&mut self, root: &Path) -> io::Result<(String, Vec<u8>)> {
        let default = std::env::var_os("RUSTC").is_none_or(|value| value.is_empty());
        if default {
            if let Some(probe) = &self.probe {
                if tool_key().is_some_and(|key| probe.key == key) {
                    return Ok((probe.host.clone(), probe.version.clone()));
                }
            }
        }
        let output = if default {
            build::tool("rustc", "RUSTC").arg("-vV").output()?
        } else {
            let host = build::host()?;
            if host != prebind::distribution::TARGET {
                return Err(invalid("builder target differs from rustc host"));
            }
            let output = Command::new("rustc")
                .current_dir(root)
                .arg("-vV")
                .output()?;
            if !output.status.success() {
                return Err(io::Error::other(format!(
                    "rustc -vV failed: {}",
                    String::from_utf8_lossy(&output.stderr)
                )));
            }
            return Ok((host, output.stdout));
        };
        if !output.status.success() {
            return Err(io::Error::other(format!(
                "rustc -vV failed: {}",
                String::from_utf8_lossy(&output.stderr)
            )));
        }
        let host =
            build::host_from(std::str::from_utf8(&output.stdout).map_err(io::Error::other)?)?;
        if host != prebind::distribution::TARGET {
            return Err(invalid("builder target differs from rustc host"));
        }
        if let Some(key) = tool_key() {
            self.probe = Some(Probe {
                key,
                host: host.clone(),
                version: output.stdout.clone(),
            });
        }
        Ok((host, output.stdout))
    }
}

fn tool_key() -> Option<ToolKey> {
    let path = resolve_tool(Path::new("rustc"))?;
    let metadata = fs::metadata(&path).ok()?;
    Some(ToolKey {
        path,
        len: metadata.len(),
        modified: metadata.modified().ok(),
    })
}

fn resolve_tool(name: &Path) -> Option<PathBuf> {
    let candidate = if name.components().count() > 1 || name.is_absolute() {
        name.to_path_buf()
    } else {
        let path = std::env::var_os("PATH")?;
        std::env::split_paths(&path).find_map(|directory| {
            if directory.as_os_str().is_empty() {
                return None;
            }
            let candidate = directory.join(name);
            if candidate.is_file() {
                return Some(candidate);
            }
            #[cfg(windows)]
            {
                let with_extension = candidate.with_extension("exe");
                if with_extension.is_file() {
                    return Some(with_extension);
                }
            }
            None
        })?
    };
    candidate.canonicalize().ok()
}

fn single_package(metadata: &prebind::Value, project: &install::Project) -> bool {
    let matches = |value: &prebind::Value, path: &Path| {
        value.as_str().is_some_and(|actual| {
            Path::new(actual)
                .canonicalize()
                .is_ok_and(|actual| actual == path)
        })
    };
    matches!((metadata["packages"].as_array().map(Vec::as_slice), metadata["workspace_members"].as_array().map(Vec::as_slice)),
        (Some([package]), Some([member])) if member.is_string()
            && member == &package["id"]
            && matches(&package["manifest_path"], &project.manifest)
            && matches(&metadata["workspace_root"], &project.root))
}

fn metadata_key(project: &install::Project) -> io::Result<[u8; 32]> {
    let manifest = cache::read_bounded(&project.manifest, MAX_METADATA_INPUT)?;
    let doc = std::str::from_utf8(&manifest)
        .map_err(io::Error::other)?
        .parse::<toml_edit::DocumentMut>()
        .map_err(io::Error::other)?;
    let root = &project.root;
    if !doc
        .get("workspace")
        .and_then(toml_edit::Item::as_table_like)
        .is_some_and(|ws| ws.is_empty())
        || !doc
            .get("package")
            .and_then(toml_edit::Item::as_table_like)
            .is_some_and(|package| {
                !package.contains_key("workspace")
                    && matches!(
                        package.get("edition").and_then(toml_edit::Item::as_str),
                        Some("2018" | "2021" | "2024")
                    )
                    && package.get("build").is_none_or(|build| {
                        build.as_bool() == Some(false) || build.as_str() == Some("build.rs")
                    })
            })
        || doc.contains_key("bin")
        || cache::exists(&root.join("src/bin"))?
    {
        return Err(invalid("not a scaffold-like workspace"));
    }
    let mut key = Sha256::new();
    hash_input(&mut key, Some(&manifest));
    hash_input(
        &mut key,
        Some(&cache::read_bounded(
            &root.join("Cargo.lock"),
            MAX_METADATA_INPUT,
        )?),
    );
    hash_optional(&mut key, &root.join("build.rs"))?;
    optional_directory(&root.join("src"))?;
    for source in ["src/main.rs", "src/lib.rs"] {
        let present = match fs::symlink_metadata(root.join(source)) {
            Ok(info) if info.is_file() && !build::symlink(&info) => true,
            Err(err) if err.kind() == io::ErrorKind::NotFound => false,
            _ => return Err(invalid("unsupported Cargo target path")),
        };
        key.update([u8::from(present)]);
    }
    for directory in root.ancestors() {
        hash_config(&mut key, &directory.join(".cargo"))?;
        for toolchain in ["rust-toolchain", "rust-toolchain.toml"] {
            hash_optional(&mut key, &directory.join(toolchain))?;
        }
    }
    if let Some(home) = std::env::var_os("CARGO_HOME")
        .filter(|path| !path.is_empty())
        .map(|path| root.join(path))
        .or_else(|| std::env::home_dir().map(|home| home.join(".cargo")))
    {
        hash_config(&mut key, &home)?;
    }
    Ok(key.finalize().into())
}

fn optional_directory(path: &Path) -> io::Result<()> {
    match fs::symlink_metadata(path) {
        Ok(info) if info.is_dir() && !build::symlink(&info) => Ok(()),
        Ok(_) => Err(invalid(
            "unsupported Cargo configuration or source directory",
        )),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
        Err(error) => Err(error),
    }
}

fn hash_config(key: &mut Sha256, directory: &Path) -> io::Result<()> {
    optional_directory(directory)?;
    for config in ["config", "config.toml"] {
        hash_optional(key, &directory.join(config))?;
    }
    Ok(())
}

fn hash_optional(key: &mut Sha256, path: &Path) -> io::Result<()> {
    let bytes = if cache::exists(path)? {
        Some(cache::read_bounded(path, MAX_METADATA_INPUT)?)
    } else {
        None
    };
    hash_input(key, bytes.as_deref());
    Ok(())
}

fn hash_input(key: &mut Sha256, bytes: Option<&[u8]>) {
    key.update([u8::from(bytes.is_some())]);
    if let Some(bytes) = bytes {
        key.update((bytes.len() as u64).to_le_bytes());
        key.update(bytes);
    }
}

fn candidate(
    opts: &Options<'_>,
    manifest: &Path,
    target: &Path,
    storage: &Path,
    state: &mut SessionState,
    started: Instant,
) -> io::Result<Candidate> {
    let mut project = install::Project::open(manifest)?;
    let (metadata, metadata_hit) = match state.metadata_cache.as_mut() {
        Some(cache) => cache.load(&project)?,
        None => (Arc::new(install::cargo_metadata(&project)?), false),
    };
    project.set_dev_metadata(metadata);
    let (host, version) = state
        .toolchain
        .probe(manifest.parent().expect("manifest parent"))?;
    let prepared = Instant::now();
    let lock = install::ensure_open(&project, &host)?;
    let verified = Instant::now();
    let persistence = broker::Selection::resolve(&project, lock, &opts.persist, &host)?;
    let metadata = project.dev_metadata();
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
    let bin = build::select_bin(metadata, manifest, default)?.to_owned();
    let inputs = opts
        .backend
        .direct()
        .then(|| direct::Inputs::prepare(&project, &host, &version));
    drop(project);
    let selected = Instant::now();
    let (source, backend) = if let Some(inputs) = inputs {
        state.direct.compile(
            direct::Build {
                manifest,
                target,
                storage,
                host: &host,
                version: &version,
                bin: &bin,
                persistent: !persistence.is_empty(),
            },
            inputs,
            opts.backend,
        )?
    } else {
        let profile = match opts.backend {
            Backend::Forge => build::Profile::ForgeDebug,
            Backend::Cranelift => build::Profile::CraneliftDebug,
            _ if opts.release => build::Profile::OfflineRelease,
            _ => build::Profile::OfflineDebug,
        };
        let source = build::compile_dev(
            manifest,
            target,
            &host,
            &bin,
            profile,
            !persistence.is_empty(),
        )
        .map_err(|error| {
            if opts.backend == Backend::Cranelift {
                io::Error::new(
                    error.kind(),
                    format!("Cranelift build failed: {error}; use an active nightly with rustc-codegen-cranelift installed (no fallback)"),
                )
            } else {
                error
            }
        })?;
        (source, opts.backend)
    };
    let built = Instant::now();
    let dir = cache::private_temp(storage, "run-")?;
    let exe = dir
        .path()
        .join(source.file_name().expect("binary filename"));
    build::stage_dev_executable(&source, &exe)?;
    let staged_at = Instant::now();
    Ok(Candidate {
        dir,
        executable: exe,
        persistence,
        timing: Timing {
            started,
            prepared,
            verified,
            selected,
            built,
            staged_at,
            metadata_hit,
            backend,
        },
    })
}

#[derive(Clone, Copy)]
struct Change {
    when: Instant,
    initial: bool,
}

impl Change {
    fn now() -> Self {
        Self {
            when: Instant::now(),
            initial: false,
        }
    }
}

struct Candidate {
    dir: tempfile::TempDir,
    executable: PathBuf,
    timing: Timing,
    persistence: Vec<broker::Selection>,
}

struct Timing {
    started: Instant,
    prepared: Instant,
    verified: Instant,
    selected: Instant,
    built: Instant,
    staged_at: Instant,
    metadata_hit: bool,
    backend: Backend,
}

impl Timing {
    fn report(&self, opts: &Options<'_>, change: Change, launched: Instant) {
        let debounce = if change.initial {
            0
        } else {
            self.started
                .saturating_duration_since(change.when)
                .as_micros()
        };
        eprintln!(
            "prebind-dev-timing={}",
            prebind::json!({
                "backend": self.backend.name(),
                "turbo": opts.turbo,
                "metadata_hit": self.metadata_hit,
                "debounce_us": debounce,
                "prepare_us": (self.prepared - self.started).as_micros(),
                "verify_us": (self.verified - self.prepared).as_micros(),
                "select_us": (self.selected - self.verified).as_micros(),
                "build_us": (self.built - self.selected).as_micros(),
                "stage_us": (self.staged_at - self.built).as_micros(),
                "restart_us": (launched - self.staged_at).as_micros(),
                "total_us": (launched - self.started).as_micros(),
            })
        );
    }
}

fn stop(child: &mut Option<Child>) {
    if let Some(mut child) = child.take() {
        let _ = child.kill();
        let _ = child.wait();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn backend_options_and_watch_only_flags_are_explicit() {
        let parse = |args: &[&str], dev| {
            let words: Vec<OsString> = args.iter().map(OsString::from).collect();
            options(&words, dev).map(|opts| {
                (
                    opts.backend,
                    opts.release,
                    opts.turbo,
                    opts.timings,
                    opts.args.to_vec(),
                )
            })
        };
        assert_eq!(
            parse(&[], false).unwrap(),
            (Backend::Cargo, false, false, false, vec![])
        );
        assert_eq!(
            parse(&["--backend", "cargo", "--release"], false)
                .unwrap()
                .0,
            Backend::Cargo
        );
        assert_eq!(
            parse(
                &[
                    "--backend",
                    "forge",
                    "--turbo",
                    "--timings",
                    "--",
                    "--release"
                ],
                true
            )
            .unwrap(),
            (Backend::Forge, false, true, true, vec!["--release".into()])
        );
        assert_eq!(
            parse(&["--forge", "--once"], true).unwrap().0,
            Backend::Forge
        );
        assert_eq!(
            parse(&["--backend", "cranelift", "--turbo", "--timings"], true).unwrap(),
            (Backend::Cranelift, false, true, true, vec![])
        );
        #[cfg(any(target_os = "linux", windows))]
        {
            let names = ["a", "b", "c", "d", "e", "f", "g", "h", "i"];
            let mut args = ["--backend", "cranelift", "--turbo", "--timings"]
                .map(OsString::from)
                .to_vec();
            for name in &names[..8] {
                args.extend([OsString::from("--persist"), OsString::from(name)]);
            }
            assert_eq!(options(&args, true).unwrap().persist, &names[..8]);
            args.extend([OsString::from("--persist"), OsString::from(names[8])]);
            assert!(options(&args, true).is_err());
        }
        for (args, dev) in [
            (&["--turbo"][..], false),
            (&["--timings"], false),
            (&["--once", "--turbo"], true),
            (&["--timings", "--once"], true),
            (&["--turbo", "--release"], true),
            (&["--backend", "forge", "--release"], true),
            (&["--backend", "cargo", "--forge"], true),
            (&["--forge", "--backend", "forge"], false),
            (&["--backend", "cargo", "--backend", "cargo"], true),
            (&["--backend", "other"], true),
            (&["--backend"], true),
            (&["--forge", "--forge"], true),
            (&["--turbo", "--turbo"], true),
            (&["--timings", "--timings"], true),
            (&["--backend", "rustc"], false),
            (&["--backend", "auto"], false),
            (&["--backend", "cranelift"], false),
            (&["--backend", "cranelift", "--once"], true),
            (&["--backend", "cranelift", "--release"], true),
            (&["--backend", "cranelift", "--forge"], true),
            (&["--backend", "rustc", "--once"], true),
            (&["--backend", "auto", "--release"], true),
            (&["--backend", "rustc", "--backend", "auto"], true),
            (&["--persist", "sample"], false),
            (&["--persist", "sample", "--once"], true),
            (&["--persist", "sample", "--release"], true),
            (&["--persist", "sample", "--persist", "sample"], true),
        ] {
            assert!(parse(args, dev).is_err(), "{args:?}");
        }
    }

    #[test]
    fn metadata_cache_only_reuses_supported_unchanged_layouts() -> io::Result<()> {
        let temp = tempfile::tempdir()?;
        let root = temp.path().canonicalize()?;
        let manifest = root.join("Cargo.toml");
        let contents =
            "[package]\nname = \"demo\"\nversion = \"0.1.0\"\nedition = \"2021\"\n[workspace]\n";
        fs::write(&manifest, contents)?;
        fs::write(
            root.join("Cargo.lock"),
            "version = 4\n[[package]]\nname = \"demo\"\nversion = \"0.1.0\"\n",
        )?;
        fs::create_dir(root.join("src"))?;
        fs::write(root.join("src/main.rs"), "fn main() {}")?;
        let mut cache = MetadataCache::default();
        let mut hit = || -> io::Result<bool> {
            let project = install::Project::open(&manifest)?;
            cache.load(&project).map(|(_, hit)| hit)
        };
        assert!(!hit()?);
        fs::write(
            root.join("src/main.rs"),
            "fn main() { println!(\"edit\"); }",
        )?;
        assert!(hit()?);
        fs::write(&manifest, format!("{contents}\n# Changed manifest\n"))?;
        assert!(!hit()?);
        assert!(hit()?);
        let lock = root.join("Cargo.lock");
        fs::write(
            &lock,
            format!("# Changed lock\n{}", fs::read_to_string(&lock)?),
        )?;
        assert!(!hit()?);
        assert!(hit()?);
        fs::create_dir(root.join(".cargo"))?;
        let config = root.join(".cargo/config.toml");
        fs::write(&config, "[build]\njobs = 2")?;
        assert!(!hit()?);
        assert!(hit()?);
        fs::write(&config, "[build]\njobs = 3")?;
        assert!(!hit()?);
        assert!(hit()?);
        fs::write(root.join("build.rs"), "fn main() {}")?;
        assert!(!hit()?);
        assert!(hit()?);
        fs::write(root.join("src/lib.rs"), "")?;
        assert!(!hit()?);
        assert!(hit()?);
        fs::create_dir(root.join("src/bin"))?;
        fs::write(root.join("src/bin/second.rs"), "fn main() {}")?;
        assert!(!hit()?);
        assert!(!hit()?);
        fs::remove_dir_all(root.join("src/bin"))?;
        fs::create_dir_all(root.join("child/src"))?;
        fs::write(
            root.join("child/Cargo.toml"),
            "[package]\nname = \"child\"\nversion = \"0.1.0\"\nedition = \"2021\"\n",
        )?;
        fs::write(root.join("child/src/lib.rs"), "")?;
        fs::write(
            &lock,
            format!(
                "{}\n[[package]]\nname = \"child\"\nversion = \"0.1.0\"\n",
                fs::read_to_string(&lock)?
            ),
        )?;
        fs::write(&manifest, format!("{contents}members = [\"child\"]\n"))?;
        assert!(!hit()?);
        assert!(!hit()?);
        assert!(tracked(&root, &root.join("rust-toolchain")));
        assert!(tracked(&root, &root.join("rust-toolchain.toml")));
        Ok(())
    }

    #[test]
    fn toolchain_probe_reuses_the_default_compiler_probe() -> io::Result<()> {
        let temp = tempfile::tempdir()?;
        let root = temp.path().canonicalize()?;
        let mut toolchain = Toolchain::default();
        let (host, version) = toolchain.probe(&root)?;
        assert_eq!(host, prebind::distribution::TARGET);
        assert!(!version.is_empty());
        let default = std::env::var_os("RUSTC").is_none_or(|value| value.is_empty());
        assert_eq!(toolchain.probe.is_some(), default);
        let (again_host, again_version) = toolchain.probe(&root)?;
        assert_eq!(again_host, host);
        assert_eq!(again_version, version);
        assert!(resolve_tool(Path::new("rustc")).is_some());
        Ok(())
    }
}
