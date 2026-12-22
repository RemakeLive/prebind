use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::ffi::OsString;
use std::fs::{self, File};
use std::io::{self, BufRead, Read};
use std::path::{Component, Path, PathBuf};
use std::sync::{mpsc, Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant, SystemTime};

use notify::{Event, RecursiveMode, Watcher};
use prebind::distribution::{hash, TARGET};
use prebind_live::modules::{Modules, MAX_MODULES};
use sha2::{Digest, Sha256};
use tempfile::TempDir;
use toml_edit::{DocumentMut, Item, Table};

use crate::{build, cache, invalid, usage};

#[allow(
    dead_code,
    reason = "shared with Prebind Lite, which uses the opposite codec direction"
)]
#[path = "../../prebind/src/dev_frame.rs"]
mod frame;
#[path = "modules_cache.rs"]
mod persistent;
use persistent::Persistent;

const MAX_SPEC: usize = 64 * 1024;
const MAX_FILE: usize = 4 * 1024 * 1024;
const MAX_FILES: usize = 256;
const CACHE_SIZE: usize = 3;
const POLL: Duration = Duration::from_millis(500);
const RECONCILE: Duration = Duration::from_secs(30);
const DEBOUNCE: Duration = Duration::from_millis(80);
const TICK: Duration = Duration::from_millis(20);
const WAIT: Duration = Duration::from_secs(5);

pub(crate) fn run(args: &[OsString]) -> io::Result<()> {
    let [path, flags @ ..] = args else {
        return Err(usage());
    };
    let mut once = false;
    let mut persistent = false;
    let mut stdio = false;
    for flag in flags {
        match flag.to_str() {
            Some("--once") if !once => once = true,
            Some("--persistent") if !persistent => persistent = true,
            Some("--stdio") if !stdio => stdio = true,
            _ => return Err(usage()),
        }
    }
    let path = Path::new(path);
    if stdio
        && (once
            || path.as_os_str().is_empty()
            || !path
                .components()
                .all(|part| matches!(part, Component::Normal(_))))
    {
        return Err(invalid(
            "--stdio requires a relative spec and cannot be combined with --once",
        ));
    }
    let root = std::env::current_dir()?.canonicalize()?;
    let spec = Arc::new(Spec::read(&root, path)?);
    let persistent = persistent.then(|| Persistent::open(&spec)).transpose()?;
    let storage = Arc::new(cache::private_temp(
        &build::ensure_tree(&root, &["target", "prebind-modules"])?,
        "session-",
    )?);
    let cargo_dir = build::ensure_tree(storage.path(), &["cargo"])?;
    let events = Events::new(&spec.files);
    let worker = Worker::start(spec.clone(), cargo_dir, storage, persistent)?;
    let watch = Watch {
        spec,
        modules: Modules::new(()),
        active: BTreeMap::new(),
        failed: BTreeMap::new(),
        stdio,
    };
    drive(watch, events, worker, once)
}

struct Spec {
    root: PathBuf,
    path: PathBuf,
    spec_pin: String,
    manifest: PathBuf,
    workspace: PathBuf,
    files: BTreeSet<PathBuf>,
    modules: BTreeMap<String, Module>,
    order: Vec<String>,
}

struct Module {
    bin: String,
    sources: Vec<PathBuf>,
    depends: Vec<String>,
}

impl Spec {
    fn read(root: &Path, path: &Path) -> io::Result<Self> {
        let path = build::regular_file(&root.join(path))?;
        if !path.starts_with(root) {
            return Err(invalid("spec must be inside the current directory"));
        }
        let bytes = read(&path, MAX_SPEC)?;
        let text = std::str::from_utf8(&bytes).map_err(|err| invalid(err.to_string()))?;
        let document = text
            .parse::<DocumentMut>()
            .map_err(|err| invalid(err.to_string()))?;
        if document.len() != 3 || document.get("format").and_then(Item::as_integer) != Some(1) {
            return Err(invalid(
                "expected format = 1, manifest, and [[module]] tables",
            ));
        }
        let manifest = document
            .get("manifest")
            .and_then(Item::as_str)
            .ok_or_else(|| invalid("expected explicit local Cargo.toml manifest"))?;
        let manifest = local(root, manifest)?;
        if manifest.file_name().is_none_or(|name| name != "Cargo.toml") {
            return Err(invalid("expected explicit local Cargo.toml manifest"));
        }
        let workspace = workspace_manifest(root, &manifest)?;
        let lock = build::regular_file(&workspace.with_file_name("Cargo.lock"))?;
        let mut files = BTreeSet::from([path.clone(), manifest.clone(), workspace.clone(), lock]);
        let entries = document
            .get("module")
            .and_then(Item::as_array_of_tables)
            .filter(|entries| (1..=MAX_MODULES).contains(&entries.len()))
            .ok_or_else(|| invalid("expected 1–32 explicit module tables"))?;
        let mut modules = BTreeMap::new();
        let mut bins = BTreeSet::new();
        for table in entries {
            if table
                .iter()
                .any(|(name, _)| !["name", "bin", "sources", "depends"].contains(&name))
            {
                return Err(invalid("unknown module field"));
            }
            let name = field(table, "name")?;
            let bin = field(table, "bin")?;
            if !name
                .bytes()
                .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-' || b == b'_')
                || name.starts_with(|c: char| c.is_ascii_digit() || c == '-')
                || !bins.insert(bin.to_owned())
                || modules.contains_key(name)
            {
                return Err(invalid("invalid or repeated module name or binary"));
            }
            let sources = list(table, "sources")?
                .into_iter()
                .map(|path| local(root, path))
                .collect::<io::Result<BTreeSet<_>>>()?
                .into_iter()
                .collect::<Vec<_>>();
            if sources.is_empty() {
                return Err(invalid("each module requires explicit source files"));
            }
            files.extend(sources.iter().cloned());
            if files.len() > MAX_FILES {
                return Err(invalid("module spec exceeds 256 watched files"));
            }
            let mut depends = list(table, "depends")?
                .into_iter()
                .map(str::to_owned)
                .collect::<Vec<_>>();
            depends.sort_unstable();
            if depends.windows(2).any(|pair| pair[0] == pair[1]) {
                return Err(invalid("duplicate module dependency"));
            }
            modules.insert(
                name.into(),
                Module {
                    bin: bin.into(),
                    sources,
                    depends,
                },
            );
        }
        let order = order(&modules)?;
        Ok(Self {
            root: root.into(),
            path,
            spec_pin: hash(&bytes),
            manifest,
            workspace,
            files,
            modules,
            order,
        })
    }

    fn tool_fingerprint(&self) -> io::Result<String> {
        if workspace_manifest(&self.root, &self.manifest)? != self.workspace {
            return Err(invalid("Cargo workspace changed; restart the watcher"));
        }
        let manifest_dir = self.manifest.parent().expect("manifest directory");
        let rustc = tool_version("rustc", "RUSTC", "-vV", manifest_dir)?;
        let cargo = tool_version("cargo", "CARGO", "-V", manifest_dir)?;
        if build::host_from(&rustc)? != TARGET {
            return Err(invalid(
                "module watcher requires the builder's native host target",
            ));
        }
        Ok(hash(&prebind::serde_json::to_vec(&(
            "prebind-modules-watch-v1",
            TARGET,
            &self.workspace,
            &self.manifest,
            &self.root,
            build_environment()?,
            rustc,
            cargo,
        ))?))
    }

    fn fingerprints(&self, tools: &str, files: &BTreeMap<&PathBuf, String>) -> io::Result<Keys> {
        if files[&self.path] != self.spec_pin {
            return Err(invalid(
                "module spec changed; restart the watcher to use it",
            ));
        }
        let common = hash(&prebind::serde_json::to_vec(&(
            tools,
            &self.spec_pin,
            &files[&self.manifest],
            &files[&self.workspace],
            &files[&self.workspace.with_file_name("Cargo.lock")],
        ))?);
        fingerprints(&self.order, &self.modules, &common, files)
    }
}

fn build_environment() -> io::Result<String> {
    let vars: BTreeMap<_, _> = std::env::vars_os()
        .filter(|(key, _)| {
            let key = key.to_string_lossy();
            matches!(
                key.as_ref(),
                "PATH"
                    | "CARGO"
                    | "RUSTC"
                    | "RUSTFLAGS"
                    | "CARGO_ENCODED_RUSTFLAGS"
                    | "CARGO_HOME"
                    | "CARGO_INCREMENTAL"
                    | "RUSTUP_TOOLCHAIN"
                    | "RUSTUP_HOME"
            ) || key.starts_with("RUSTC_")
                || key.starts_with("CARGO_BUILD_")
                || key.starts_with("CARGO_PROFILE_")
                || (key.starts_with("CARGO_TARGET_") && key != "CARGO_TARGET_DIR")
        })
        .collect();
    let mut bytes = Vec::new();
    for (key, value) in vars {
        for part in [key, value] {
            let raw = part.as_encoded_bytes();
            if bytes.len().saturating_add(raw.len() + 8) > MAX_SPEC {
                return Err(invalid("module build environment exceeds limit"));
            }
            bytes.extend_from_slice(&(raw.len() as u64).to_le_bytes());
            bytes.extend_from_slice(raw);
        }
    }
    Ok(hash(&bytes))
}

fn workspace_manifest(root: &Path, manifest: &Path) -> io::Result<PathBuf> {
    let output = build::tool("cargo", "CARGO")
        .current_dir(manifest.parent().expect("manifest directory"))
        .args([
            "locate-project",
            "--workspace",
            "--message-format",
            "plain",
            "--manifest-path",
        ])
        .arg(manifest)
        .output()?;
    let path = checked_tool_output(&output)?;
    let workspace = build::regular_file(Path::new(path.trim()))?;
    if !workspace.starts_with(root) {
        return Err(invalid(
            "Cargo workspace must be inside the current directory",
        ));
    }
    Ok(workspace)
}

fn tool_version(tool: &str, env: &str, flag: &str, directory: &Path) -> io::Result<String> {
    let output = build::tool(tool, env)
        .current_dir(directory)
        .arg(flag)
        .output()?;
    checked_tool_output(&output).map(str::to_owned)
}

fn checked_tool_output(output: &std::process::Output) -> io::Result<&str> {
    if !output.status.success() || output.stdout.len() > MAX_SPEC {
        return Err(invalid(format!(
            "Cargo/toolchain query failed: {}",
            output.status
        )));
    }
    std::str::from_utf8(&output.stdout).map_err(|err| invalid(err.to_string()))
}

fn local(root: &Path, path: &str) -> io::Result<PathBuf> {
    let path = Path::new(path);
    if path.as_os_str().is_empty()
        || !path
            .components()
            .all(|part| matches!(part, Component::Normal(_)))
    {
        return Err(invalid(
            "file entries must be relative paths inside the current directory",
        ));
    }
    build::regular_file(&root.join(path))
}

fn read(path: &Path, limit: usize) -> io::Result<Vec<u8>> {
    let mut bytes = Vec::new();
    File::open(build::regular_file(path)?)?
        .take(limit as u64 + 1)
        .read_to_end(&mut bytes)?;
    if bytes.len() > limit {
        return Err(invalid(format!(
            "watched file exceeds size limit: {}",
            path.display()
        )));
    }
    Ok(bytes)
}

fn field<'a>(table: &'a Table, key: &str) -> io::Result<&'a str> {
    table
        .get(key)
        .and_then(Item::as_str)
        .filter(|value| value.len() <= 64 && build::label(value))
        .ok_or_else(|| invalid(format!("invalid module {key}")))
}

fn list<'a>(table: &'a Table, key: &str) -> io::Result<Vec<&'a str>> {
    if key == "depends" && table.get(key).is_none() {
        return Ok(Vec::new());
    }
    table
        .get(key)
        .and_then(Item::as_array)
        .filter(|items| items.len() <= 64)
        .ok_or_else(|| invalid(format!("invalid module {key} array")))?
        .iter()
        .map(|item| {
            item.as_str()
                .filter(|value| (1..=4096).contains(&value.len()))
                .ok_or_else(|| invalid(format!("invalid module {key} entry")))
        })
        .collect()
}

fn order(modules: &BTreeMap<String, Module>) -> io::Result<Vec<String>> {
    let mut pending = modules.keys().collect::<BTreeSet<_>>();
    if modules
        .values()
        .flat_map(|module| &module.depends)
        .any(|name| !modules.contains_key(name))
    {
        return Err(invalid("unknown module dependency"));
    }
    let mut ordered = Vec::new();
    while !pending.is_empty() {
        let name = pending
            .iter()
            .copied()
            .find(|name| {
                modules[*name]
                    .depends
                    .iter()
                    .all(|dep| !pending.contains(dep))
            })
            .ok_or_else(|| invalid("cyclic module dependencies"))?;
        pending.remove(name);
        ordered.push(name.clone());
    }
    Ok(ordered)
}

fn fingerprints(
    order: &[String],
    modules: &BTreeMap<String, Module>,
    common: &str,
    files: &BTreeMap<&PathBuf, String>,
) -> io::Result<Keys> {
    let mut result = BTreeMap::new();
    for name in order {
        let module = &modules[name];
        let sources = module
            .sources
            .iter()
            .map(|source| (source, &files[source]))
            .collect::<Vec<_>>();
        let deps = module
            .depends
            .iter()
            .map(|dep| (dep, &result[dep]))
            .collect::<Vec<_>>();
        let body = prebind::serde_json::to_vec(&(common, name, &module.bin, sources, deps))?;
        result.insert(name.clone(), hash(&body));
    }
    Ok(result)
}

type Keys = BTreeMap<String, String>;

#[derive(Clone, Debug, PartialEq, Eq)]
struct Stamp {
    size: u64,
    modified: Option<SystemTime>,
    #[cfg(unix)]
    identity: (u64, u64, i64, i64),
}

impl Stamp {
    fn read(path: &Path) -> io::Result<Self> {
        let metadata = fs::symlink_metadata(path)?;
        if !metadata.is_file() || build::symlink(&metadata) || metadata.len() > MAX_FILE as u64 {
            return Err(invalid(format!("invalid watched file: {}", path.display())));
        }
        #[cfg(unix)]
        use std::os::unix::fs::MetadataExt;
        Ok(Self {
            size: metadata.len(),
            modified: metadata.modified().ok(),
            #[cfg(unix)]
            identity: (
                metadata.dev(),
                metadata.ino(),
                metadata.ctime(),
                metadata.ctime_nsec(),
            ),
        })
    }
}

#[derive(Default)]
struct Dirty {
    paths: BTreeSet<PathBuf>,
    all: bool,
    last: Option<Instant>,
}

impl Dirty {
    fn changed(&mut self, path: &Path, now: Instant) {
        self.paths.insert(path.to_path_buf());
        self.last = Some(now);
    }

    fn rescan(&mut self, now: Instant) {
        self.all = true;
        self.last = Some(now);
    }

    fn merge(&mut self, other: Self) {
        self.paths.extend(other.paths);
        self.all |= other.all;
        self.last = self.last.max(other.last);
    }

    fn ready(&self, now: Instant) -> bool {
        self.last
            .is_some_and(|last| now.saturating_duration_since(last) >= DEBOUNCE)
    }
}

#[derive(Default)]
struct Notices {
    dirty: Dirty,
    fallback: bool,
}

impl Notices {
    fn event(&mut self, event: notify::Result<Event>, files: &BTreeSet<PathBuf>, now: Instant) {
        let Ok(event) = event else {
            self.fallback = true;
            self.dirty.rescan(now);
            return;
        };
        if event.kind.is_access() {
            return;
        }
        if event.need_rescan() || event.paths.is_empty() {
            self.dirty.rescan(now);
            return;
        }
        for path in &event.paths {
            if files.contains(path) {
                self.dirty.changed(path, now);
            } else if (event.kind.is_remove()
                || matches!(
                    event.kind,
                    notify::EventKind::Modify(notify::event::ModifyKind::Name(_))
                ))
                && files.iter().any(|file| file.starts_with(path))
            {
                self.fallback = true;
                self.dirty.rescan(now);
            }
        }
    }
}

struct Events {
    notices: Arc<Mutex<Notices>>,
    watcher: Option<notify::RecommendedWatcher>,
    stamps: BTreeMap<PathBuf, Option<Stamp>>,
    next_poll: Instant,
}

impl Events {
    fn new(files: &BTreeSet<PathBuf>) -> Self {
        let notices = Arc::new(Mutex::new(Notices::default()));
        let writer = notices.clone();
        let paths = files.clone();
        let parents: BTreeSet<_> = files.iter().filter_map(|file| file.parent()).collect();
        let watcher = (|| {
            let mut watcher = notify::recommended_watcher(move |event| {
                writer.lock().expect("module notification lock").event(
                    event,
                    &paths,
                    Instant::now(),
                );
            })?;
            for parent in parents {
                watcher.watch(parent, RecursiveMode::NonRecursive)?;
            }
            Ok::<_, notify::Error>(watcher)
        })();
        let watcher = match watcher {
            Ok(watcher) => Some(watcher),
            Err(error) => {
                eprintln!("module notifications unavailable; using metadata polling: {error}");
                None
            }
        };
        let stamps = files
            .iter()
            .map(|path| (path.clone(), Stamp::read(path).ok()))
            .collect();
        Self {
            notices,
            watcher,
            stamps,
            next_poll: Instant::now() + POLL,
        }
    }

    fn drain(&mut self, now: Instant) -> Dirty {
        let notices = std::mem::take(&mut *self.notices.lock().expect("module notification lock"));
        if notices.fallback && self.watcher.take().is_some() {
            eprintln!("module notifications interrupted; using metadata polling");
        }
        let mut dirty = notices.dirty;
        if self.watcher.is_none() && now >= self.next_poll {
            for (path, previous) in &mut self.stamps {
                let current = Stamp::read(path).ok();
                if *previous != current {
                    *previous = current;
                    dirty.changed(path, now);
                }
            }
            self.next_poll = now + POLL;
        }
        dirty
    }
}

#[derive(Default)]
struct Tracker {
    tools: Option<String>,
    files: BTreeMap<PathBuf, (Stamp, String)>,
}

impl Tracker {
    fn scan(&mut self, spec: &Spec, dirty: &Dirty, reconcile: bool) -> io::Result<Keys> {
        if self.tools.is_none() || reconcile {
            self.tools = Some(spec.tool_fingerprint()?);
        }
        let mut files = BTreeMap::new();
        for path in &spec.files {
            let stamp = Stamp::read(path)?;
            let saved = self.files.get(path);
            let pin = if let Some((old, pin)) =
                saved.filter(|_| !dirty.all && !dirty.paths.contains(path))
            {
                if *old == stamp {
                    Some(pin.clone())
                } else {
                    None
                }
            } else {
                None
            };
            let pin = match pin {
                Some(pin) => pin,
                None => {
                    let limit = if *path == spec.path {
                        MAX_SPEC
                    } else {
                        MAX_FILE
                    };
                    let data = read(path, limit)?;
                    if Stamp::read(path)? != stamp {
                        return Err(invalid("declared file changed while reading"));
                    }
                    let pin = hash(&data);
                    self.files.insert(path.clone(), (stamp, pin.clone()));
                    pin
                }
            };
            files.insert(path, pin);
        }
        spec.fingerprints(self.tools.as_deref().expect("queried toolchain"), &files)
    }
}

#[derive(Clone)]
struct Candidate {
    path: PathBuf,
    pin: String,
    _storage: Arc<TempDir>,
}

impl Candidate {
    fn stage(root: &Path, source: &Path) -> io::Result<Self> {
        let pin = candidate_pin(source)?;
        Self::copy(root, source, pin)
    }

    fn copy(root: &Path, source: &Path, pin: String) -> io::Result<Self> {
        let storage = cache::private_temp(root, "stage-")?;
        let path = crate::install::private_tree(storage.path(), Path::new(&pin))?
            .join(source.file_name().expect("executable filename"));
        build::copy_pinned(source, &path, &pin)?;
        Ok(Self {
            path,
            pin,
            _storage: Arc::new(storage),
        })
    }

    fn verify(&self) -> io::Result<()> {
        if candidate_pin(&self.path)? != self.pin {
            return Err(invalid("staged module pin mismatch"));
        }
        Ok(())
    }
}

fn candidate_pin(path: &Path) -> io::Result<String> {
    let file = File::open(build::regular_file(path)?)?;
    if file.metadata()?.len() > cache::MAX_EXE {
        return Err(invalid("module executable exceeds 128 MiB"));
    }
    let mut digest = Sha256::new();
    if io::copy(&mut file.take(cache::MAX_EXE + 1), &mut digest)? > cache::MAX_EXE {
        return Err(invalid("module executable exceeds 128 MiB"));
    }
    Ok(format!("{:x}", digest.finalize()))
}

#[derive(Default)]
struct Cache(BTreeMap<String, VecDeque<(String, Candidate)>>);

impl Cache {
    fn get(&mut self, name: &str, fingerprint: &str) -> io::Result<Option<Candidate>> {
        let Some(entries) = self.0.get_mut(name) else {
            return Ok(None);
        };
        let Some(index) = entries.iter().position(|(key, _)| key == fingerprint) else {
            return Ok(None);
        };
        let entry = entries.remove(index).expect("known cache index");
        entry.1.verify()?;
        let candidate = entry.1.clone();
        entries.push_front(entry);
        Ok(Some(candidate))
    }

    fn insert(&mut self, name: &str, fingerprint: &str, candidate: Candidate) {
        let entries = self.0.entry(name.into()).or_default();
        entries.retain(|(key, _)| key != fingerprint);
        entries.push_front((fingerprint.into(), candidate));
        entries.truncate(CACHE_SIZE);
    }
}

struct Watch {
    spec: Arc<Spec>,
    modules: Modules<()>,
    active: BTreeMap<String, (String, Candidate)>,
    failed: BTreeMap<String, String>,
    stdio: bool,
}

impl Watch {
    fn next(&self, desired: &Keys) -> Option<String> {
        self.spec
            .order
            .iter()
            .find(|name| {
                let wanted = &desired[*name];
                !self.current(name, wanted)
                    && self.failed.get(*name) != Some(wanted)
                    && self.spec.modules[*name]
                        .depends
                        .iter()
                        .all(|dep| self.current(dep, &desired[dep]))
            })
            .cloned()
    }

    fn current(&self, name: &str, fingerprint: &str) -> bool {
        self.active
            .get(name)
            .is_some_and(|(key, _)| key == fingerprint)
    }

    fn activate(&mut self, name: &str, wanted: &str, prepared: &Prepared) -> io::Result<()> {
        let candidate = &prepared.candidate;
        let state = if self.active.contains_key(name) {
            self.modules.reload(name, &candidate.path, &candidate.pin)?;
            "reloaded"
        } else {
            self.modules
                .start(name, &candidate.path, &candidate.pin, WAIT)?;
            "started"
        };
        self.active
            .insert(name.into(), (wanted.into(), candidate.clone()));
        self.failed.remove(name);
        let cache = prepared.origin.label();
        let session = self.modules.session(name)?;
        let message = format!(
            "module={name} state={state} generation={} session={:016x}:{} cache={cache}",
            session.generation, session.instance, session.generation
        );
        if self.stdio {
            eprintln!("{message}");
        } else {
            println!("{message}");
        }
        Ok(())
    }

    fn request(&mut self, request: frame::Request) -> frame::Reply {
        use frame::{Reply, Request, Status};
        let (name, command) = match request {
            Request::View(name) => (name, None),
            Request::Command(name, generation, text) => (name, Some((generation, text))),
        };
        if !self.spec.modules.contains_key(&name) {
            return Reply {
                status: Status::Unknown,
                generation: 0,
                text: String::new(),
            };
        }
        let Ok(generation) = self.modules.generation(&name) else {
            return Reply {
                status: Status::Inactive,
                generation: 0,
                text: String::new(),
            };
        };
        let error = |status| Reply {
            status,
            generation,
            text: String::new(),
        };
        if let Some((expected, text)) = command {
            if expected != generation {
                return error(Status::Stale);
            }
            if self.modules.command(&name, text).is_err() {
                return error(Status::Error);
            }
        }
        match self.modules.view(&name) {
            Ok(text) => Reply {
                status: Status::Ok,
                generation,
                text,
            },
            Err(_) => error(Status::Error),
        }
    }
}

fn unchanged(actual: &Keys, expected: &Keys) -> io::Result<()> {
    if actual != expected {
        return Err(invalid(
            "declared sources or toolchain changed during build; candidate rejected",
        ));
    }
    Ok(())
}

#[derive(Clone, Copy)]
enum Origin {
    Build,
    Session,
    Persistent,
}

impl Origin {
    fn label(self) -> &'static str {
        match self {
            Self::Build => "build",
            Self::Session => "hit",
            Self::Persistent => "persistent",
        }
    }
}

struct Prepared {
    candidate: Candidate,
    origin: Origin,
}

enum Job {
    Scan(Dirty, bool),
    Prepare(String, Keys),
    Remember(String, String, Prepared),
}

enum Completed {
    Scan(io::Result<Keys>),
    Ready {
        name: String,
        expected: Keys,
        actual: io::Result<Keys>,
        prepared: io::Result<Prepared>,
    },
    Saved(io::Result<()>),
}

struct Worker {
    send: mpsc::SyncSender<Job>,
    replies: mpsc::Receiver<Completed>,
    thread: thread::JoinHandle<()>,
}

impl Worker {
    fn start(
        spec: Arc<Spec>,
        cargo_dir: PathBuf,
        storage: Arc<TempDir>,
        persistent: Option<Persistent>,
    ) -> io::Result<Self> {
        let (send, jobs) = mpsc::sync_channel(1);
        let (results, replies) = mpsc::channel();
        let thread = thread::Builder::new()
            .name("prebind-modules-build".into())
            .spawn(move || {
                let mut tracker = Tracker::default();
                let mut cache = Cache::default();
                for job in jobs {
                    let result = match job {
                        Job::Scan(dirty, reconcile) => {
                            Completed::Scan(tracker.scan(&spec, &dirty, reconcile))
                        }
                        Job::Prepare(name, expected) => {
                            let module = &spec.modules[&name];
                            let key = &expected[&name];
                            let prepared = (|| {
                                if let Some(candidate) = cache.get(&name, key)? {
                                    return Ok(Prepared {
                                        candidate,
                                        origin: Origin::Session,
                                    });
                                }
                                if let Some(persistent) = &persistent {
                                    if let Some(candidate) =
                                        persistent.get(storage.path(), key, &module.bin)?
                                    {
                                        return Ok(Prepared {
                                            candidate,
                                            origin: Origin::Persistent,
                                        });
                                    }
                                }
                                if workspace_manifest(&spec.root, &spec.manifest)? != spec.workspace
                                {
                                    return Err(invalid(
                                        "Cargo workspace changed; restart the watcher",
                                    ));
                                }
                                let source = build::compile(
                                    &spec.manifest,
                                    &cargo_dir,
                                    TARGET,
                                    &module.bin,
                                    build::Profile::Watch(&module.sources),
                                )?;
                                let candidate = Candidate::stage(storage.path(), &source)?;
                                Ok(Prepared {
                                    candidate,
                                    origin: Origin::Build,
                                })
                            })();
                            let full = Dirty {
                                all: true,
                                ..Dirty::default()
                            };
                            let actual = tracker.scan(&spec, &full, true);
                            Completed::Ready {
                                name,
                                expected,
                                actual,
                                prepared,
                            }
                        }
                        Job::Remember(name, key, prepared) => {
                            let result = match (&persistent, prepared.origin) {
                                (Some(persistent), Origin::Build) => persistent.put(
                                    &key,
                                    &spec.modules[&name].bin,
                                    &prepared.candidate,
                                ),
                                _ => Ok(()),
                            };
                            cache.insert(&name, &key, prepared.candidate);
                            Completed::Saved(result)
                        }
                    };
                    if results.send(result).is_err() {
                        break;
                    }
                }
            })?;
        Ok(Self {
            send,
            replies,
            thread,
        })
    }

    fn stop(self) -> io::Result<()> {
        drop(self.send);
        drop(self.replies);
        self.thread
            .join()
            .map_err(|_| invalid("module build worker panicked"))
    }
}

enum Input {
    Console(String),
    Protocol(frame::Request),
}

type Commands = mpsc::Receiver<io::Result<Input>>;

struct Terminal {
    input: thread::JoinHandle<()>,
    commands: Commands,
    replies: Option<mpsc::SyncSender<Vec<u8>>>,
}

fn console() -> io::Result<Terminal> {
    let (sender, commands) = mpsc::sync_channel(16);
    let input = thread::Builder::new()
        .name("prebind-modules-stdin".into())
        .spawn(move || {
            let mut stdin = io::stdin().lock();
            loop {
                let mut line = String::new();
                match (&mut stdin).take(4097).read_line(&mut line) {
                    Ok(0) => break,
                    Ok(count) if count <= 4096 => {
                        let quit = line.trim() == "quit";
                        if sender.send(Ok(Input::Console(line))).is_err() || quit {
                            break;
                        }
                    }
                    result => {
                        let _ = sender.send(Err(result
                            .err()
                            .unwrap_or_else(|| invalid("module command exceeds 4 KiB"))));
                        break;
                    }
                }
            }
        })?;
    Ok(Terminal {
        input,
        commands,
        replies: None,
    })
}

fn stdio() -> io::Result<Terminal> {
    let (sender, commands) = mpsc::sync_channel(1);
    let (reply, responses) = mpsc::sync_channel::<Vec<u8>>(1);
    let input = thread::Builder::new()
        .name("prebind-modules-stdio".into())
        .spawn(move || {
            let mut stdin = io::stdin().lock();
            let mut stdout = io::stdout().lock();
            let result = (|| {
                while let Some(body) = frame::read(&mut stdin)? {
                    let request = frame::Request::decode(&body)?;
                    if sender.send(Ok(Input::Protocol(request))).is_err() {
                        break;
                    }
                    let Ok(response) = responses.recv() else {
                        break;
                    };
                    frame::write(&mut stdout, &response)?;
                }
                Ok(())
            })();
            if let Err(error) = result {
                let _ = sender.send(Err(error));
            }
        })?;
    Ok(Terminal {
        input,
        commands,
        replies: Some(reply),
    })
}

fn drive(mut watch: Watch, mut events: Events, worker: Worker, once: bool) -> io::Result<()> {
    let terminal = match (!once)
        .then(if watch.stdio { stdio } else { console })
        .transpose()
    {
        Ok(terminal) => terminal,
        Err(error) => {
            worker.stop()?;
            return Err(error);
        }
    };
    let mut scheduler = Scheduler::default();
    let result = loop {
        scheduler.dirty.merge(events.drain(Instant::now()));
        match worker.replies.try_recv() {
            Ok(result) => {
                scheduler.dirty.merge(events.drain(Instant::now()));
                scheduler.complete(&mut watch, result);
            }
            Err(mpsc::TryRecvError::Empty) => {}
            Err(mpsc::TryRecvError::Disconnected) if once => {
                break Err(invalid("module build worker stopped"))
            }
            Err(mpsc::TryRecvError::Disconnected) => scheduler.disconnected = true,
        }
        let now = Instant::now();
        if let Some(job) = scheduler.job(&watch, now) {
            if worker.send.send(job).is_err() {
                scheduler.disconnected = true;
                if once {
                    break Err(invalid("module build worker stopped"));
                }
            }
        } else if once && scheduler.idle() {
            break if scheduler
                .desired
                .as_ref()
                .is_some_and(|keys| keys.iter().all(|(name, key)| watch.current(name, key)))
            {
                Ok(())
            } else {
                Err(invalid("one or more modules did not activate"))
            };
        }
        let Some(terminal) = &terminal else {
            thread::sleep(TICK);
            continue;
        };
        match terminal.commands.recv_timeout(TICK) {
            Ok(Ok(Input::Console(line))) if line.trim() == "quit" => break Ok(()),
            Ok(Ok(Input::Console(line))) => {
                if let Err(err) = command(&mut watch, &mut scheduler, line.trim()) {
                    eprintln!("module command failed: {err}");
                }
            }
            Ok(Ok(Input::Protocol(request))) => {
                let response = watch.request(request).encode();
                if terminal
                    .replies
                    .as_ref()
                    .expect("stdio replies")
                    .try_send(response)
                    .is_err()
                {
                    break Err(invalid("module stdio reply channel closed"));
                }
            }
            Ok(Err(err)) => break Err(err),
            Err(mpsc::RecvTimeoutError::Disconnected) => break Ok(()),
            Err(mpsc::RecvTimeoutError::Timeout) => {}
        }
    };
    let console = terminal.and_then(
        |Terminal {
             input,
             commands,
             replies,
         }| {
            drop(commands);
            let console = replies.is_none();
            drop(replies);
            console.then_some(input)
        },
    );
    drop(watch);
    drop(events);
    let stopped = worker.stop();
    if let Some(input) = console {
        input
            .join()
            .map_err(|_| invalid("module stdin reader panicked"))?;
    }
    stopped?;
    result
}

struct Scheduler {
    desired: Option<Keys>,
    dirty: Dirty,
    next_reconcile: Instant,
    busy: bool,
    disconnected: bool,
    save: Option<Job>,
    last_error: Option<String>,
}

impl Default for Scheduler {
    fn default() -> Self {
        Self {
            desired: None,
            dirty: Dirty::default(),
            next_reconcile: Instant::now(),
            busy: false,
            disconnected: false,
            save: None,
            last_error: None,
        }
    }
}

impl Scheduler {
    fn idle(&self) -> bool {
        !self.busy && self.dirty.last.is_none() && self.save.is_none()
    }

    fn job(&mut self, watch: &Watch, now: Instant) -> Option<Job> {
        if self.busy || self.disconnected {
            return None;
        }
        let job = if let Some(save) = self.save.take() {
            save
        } else if self.dirty.last.is_some() && !self.dirty.ready(now) {
            return None;
        } else if now >= self.next_reconcile || self.dirty.ready(now) {
            let dirty = std::mem::take(&mut self.dirty);
            let reconcile = now >= self.next_reconcile || dirty.all;
            if reconcile {
                self.next_reconcile = now + RECONCILE;
            }
            Job::Scan(dirty, reconcile)
        } else if let Some(desired) = &self.desired {
            Job::Prepare(watch.next(desired)?, desired.clone())
        } else {
            return None;
        };
        self.busy = true;
        Some(job)
    }

    fn record(&mut self, watch: &mut Watch, actual: io::Result<Keys>) {
        match actual {
            Ok(keys) => {
                watch.failed.retain(|name, failed| keys[name] == *failed);
                self.desired = Some(keys);
                self.last_error = None;
            }
            Err(error) => {
                let error = error.to_string();
                if self.last_error.as_ref() != Some(&error) {
                    eprintln!("module scan skipped: {error}");
                }
                self.last_error = Some(error);
                self.desired = None;
            }
        }
    }

    fn complete(&mut self, watch: &mut Watch, result: Completed) {
        self.busy = false;
        match result {
            Completed::Scan(actual) => self.record(watch, actual),
            Completed::Saved(result) => {
                if let Err(error) = result {
                    eprintln!("module cache publication failed: {error}");
                }
            }
            Completed::Ready {
                name,
                expected,
                actual,
                prepared,
            } => {
                self.next_reconcile = Instant::now() + RECONCILE;
                self.record(watch, actual);
                if self.dirty.last.is_some()
                    || !self
                        .desired
                        .as_ref()
                        .is_some_and(|actual| unchanged(actual, &expected).is_ok())
                {
                    eprintln!(
                        "module={name} discarded candidate: declared sources or toolchain changed"
                    );
                    return;
                }
                let wanted = &expected[&name];
                match prepared.and_then(|prepared| {
                    watch.activate(&name, wanted, &prepared)?;
                    Ok(prepared)
                }) {
                    Ok(prepared) => self.save = Some(Job::Remember(name, wanted.clone(), prepared)),
                    Err(error) => {
                        eprintln!("module={name} kept previous activation: {error}");
                        watch.failed.insert(name, wanted.clone());
                    }
                }
            }
        }
    }
}

fn command(watch: &mut Watch, scheduler: &mut Scheduler, line: &str) -> io::Result<()> {
    let words = line.splitn(3, ' ').collect::<Vec<_>>();
    match words.as_slice() {
        [""] => {}
        ["status"] => {
            for name in &watch.spec.order {
                if let Ok(session) = watch.modules.session(name) {
                    println!(
                        "module={name} generation={} session={:016x}:{}",
                        session.generation, session.instance, session.generation
                    );
                } else {
                    println!("module={name} state=inactive");
                }
            }
        }
        ["retry"] => {
            watch.failed.clear();
            scheduler.dirty.rescan(Instant::now());
        }
        ["view", name] => println!("module={name} view={}", watch.modules.view(name)?),
        ["command", name, command] => watch.modules.command(name, (*command).into())?,
        ["recover", name] => {
            watch.modules.recover(name)?;
            let session = watch.modules.session(name)?;
            println!(
                "module={name} state=recovered generation={} session={:016x}:{}",
                session.generation, session.instance, session.generation
            );
        }
        _ => {
            return Err(invalid(
                "expected status, retry, view NAME, command NAME TEXT, recover NAME, or quit",
            ))
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn module(bin: &str, source: &str, deps: &[&str]) -> Module {
        Module {
            bin: bin.into(),
            sources: vec![source.into()],
            depends: deps.iter().map(|value| (*value).into()).collect(),
        }
    }

    #[test]
    fn order_and_content_invalidation_are_transitive_and_deterministic() -> io::Result<()> {
        let mut modules = BTreeMap::from([
            ("base".into(), module("a", "a.rs", &[])),
            ("dependent".into(), module("b", "b.rs", &["base"])),
            ("leaf".into(), module("c", "c.rs", &["dependent"])),
            ("independent".into(), module("d", "d.rs", &[])),
        ]);
        let sorted = order(&modules)?;
        assert_eq!(sorted, ["base", "dependent", "independent", "leaf"]);
        let a = PathBuf::from("a.rs");
        let b = PathBuf::from("b.rs");
        let c = PathBuf::from("c.rs");
        let d = PathBuf::from("d.rs");
        let mut files = BTreeMap::from([
            (&a, "A".into()),
            (&b, "B".into()),
            (&c, "C".into()),
            (&d, "D".into()),
        ]);
        let old = fingerprints(&sorted, &modules, "toolchain1", &files)?;
        files.insert(&a, "edited".into());
        let new = fingerprints(&sorted, &modules, "toolchain1", &files)?;
        for module in ["base", "dependent", "leaf"] {
            assert_ne!(old[module], new[module]);
        }
        assert_eq!(old["independent"], new["independent"]);
        assert!(unchanged(&new, &old).is_err());
        files.insert(&a, "A".into());
        assert_eq!(fingerprints(&sorted, &modules, "toolchain1", &files)?, old);
        assert_ne!(
            fingerprints(&sorted, &modules, "toolchain2", &files)?["independent"],
            old["independent"]
        );
        modules.get_mut("base").unwrap().depends.push("leaf".into());
        assert!(order(&modules).unwrap_err().to_string().contains("cyclic"));
        modules.get_mut("base").unwrap().depends = vec!["missing".into()];
        assert!(order(&modules).unwrap_err().to_string().contains("unknown"));
        Ok(())
    }

    #[test]
    fn session_cache_reuses_verified_a_after_b_and_rejects_tampering() -> io::Result<()> {
        let dir = tempfile::tempdir()?;
        let source = dir.path().join("fixture");
        fs::write(&source, b"A")?;
        let first = Candidate::stage(dir.path(), &source)?;
        let mut cache = Cache::default();
        cache.insert("counter", "fingerprint-A", first.clone());
        fs::write(&source, b"B")?;
        let next = Candidate::stage(dir.path(), &source)?;
        cache.insert("counter", "fingerprint-B", next.clone());
        let reused = cache.get("counter", "fingerprint-A")?.unwrap();
        assert_eq!(reused.path, first.path);
        assert_eq!(reused.pin, first.pin);
        assert_ne!(reused.pin, next.pin);
        assert!(Cache::default().get("counter", "fingerprint-A")?.is_none());
        fs::remove_file(&reused.path)?;
        fs::write(&reused.path, b"tampered")?;
        assert!(cache.get("counter", "fingerprint-A").is_err());
        assert_eq!(
            cache.get("counter", "fingerprint-B")?.unwrap().path,
            next.path
        );
        assert!(cache.get("counter", "fingerprint-A")?.is_none());
        Ok(())
    }

    #[test]
    fn rejects_traversal_symlinks_and_oversized_source_reads() -> io::Result<()> {
        let dir = tempfile::tempdir()?;
        for path in ["", "../anything", "./anything", "foo/../anything"] {
            assert!(local(dir.path(), path).is_err());
        }
        let file = dir.path().join("source.rs");
        fs::write(&file, b"1234")?;
        assert!(read(&file, 3).is_err());
        #[cfg(unix)]
        {
            std::os::unix::fs::symlink(&file, dir.path().join("alias.rs"))?;
            assert!(local(dir.path(), "alias.rs").is_err());
        }
        Ok(())
    }

    #[test]
    fn notifications_filter_outputs_and_debounce_renames() {
        use notify::event::{AccessKind, ModifyKind, RenameMode};
        use notify::EventKind;
        let source = PathBuf::from("/project/src/code.rs");
        let output = PathBuf::from("/project/target/binary");
        let files = BTreeSet::from([source.clone()]);
        let now = Instant::now();
        let mut changes = Notices::default();
        changes.event(
            Ok(Event::new(EventKind::Access(AccessKind::Read)).add_path(source.clone())),
            &files,
            now,
        );
        changes.event(
            Ok(Event::new(EventKind::Modify(ModifyKind::Any)).add_path(output)),
            &files,
            now,
        );
        assert!(changes.dirty.last.is_none());
        for i in 0..10 {
            changes.event(
                Ok(
                    Event::new(EventKind::Modify(ModifyKind::Name(RenameMode::Both)))
                        .add_path(PathBuf::from("/project/src/temporary"))
                        .add_path(source.clone()),
                ),
                &files,
                now + Duration::from_millis(i),
            );
        }
        assert_eq!(changes.dirty.paths, files);
        assert!(!changes.dirty.ready(now + DEBOUNCE));
        assert!(changes
            .dirty
            .ready(now + DEBOUNCE + Duration::from_millis(9)));
        changes.event(
            Ok(
                Event::new(EventKind::Modify(ModifyKind::Name(RenameMode::From)))
                    .add_path(source.parent().unwrap().into()),
            ),
            &files,
            now,
        );
        assert!(changes.fallback && changes.dirty.all);
    }

    #[test]
    fn fallback_poll_observes_deletion_and_recreation() -> io::Result<()> {
        let temp = tempfile::tempdir()?;
        let path = temp.path().join("input.rs");
        fs::write(&path, b"a")?;
        let now = Instant::now();
        let mut events = Events {
            notices: Arc::default(),
            watcher: None,
            stamps: BTreeMap::from([(path.clone(), Some(Stamp::read(&path)?))]),
            next_poll: now,
        };
        assert!(events.drain(now).paths.is_empty());
        fs::remove_file(&path)?;
        assert_eq!(
            events.drain(now + POLL).paths,
            BTreeSet::from([path.clone()])
        );
        fs::write(&path, b"b")?;
        assert_eq!(events.drain(now + POLL * 2).paths, BTreeSet::from([path]));
        Ok(())
    }
}
