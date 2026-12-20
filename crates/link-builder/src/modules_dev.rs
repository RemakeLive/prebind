use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::ffi::OsString;
use std::fs::{self, File};
use std::io::{self, BufRead, Read};
use std::path::{Component, Path, PathBuf};
use std::sync::{mpsc, Arc};
use std::thread;
use std::time::{Duration, Instant};

use link::distribution::{hash, TARGET};
use link_live::modules::{Modules, MAX_MODULES};
use tempfile::TempDir;
use toml_edit::{DocumentMut, Item, Table};

use crate::{build, invalid, usage};

const MAX_SPEC: usize = 64 * 1024;
const MAX_FILE: usize = 4 * 1024 * 1024;
const MAX_FILES: usize = 256;
const MAX_EXE: u64 = 128 * 1024 * 1024;
const CACHE_SIZE: usize = 3;
const EVERY: Duration = Duration::from_millis(500);
const WAIT: Duration = Duration::from_secs(5);

pub(crate) fn run(args: &[OsString]) -> io::Result<()> {
    let (path, once) = match args {
        [path] => (path, false),
        [path, once] if once == "--once" => (path, true),
        _ => return Err(usage()),
    };
    let root = std::env::current_dir()?.canonicalize()?;
    let spec = Spec::read(&root, Path::new(path))?;
    let storage = tempfile::Builder::new()
        .prefix("session-")
        .tempdir_in(build::ensure_tree(&root, &["target", "link-modules"])?)?;
    let cargo_dir = build::ensure_tree(storage.path(), &["cargo"])?;
    let mut watch = Watch {
        spec,
        cargo_dir,
        modules: Modules::new(()),
        active: BTreeMap::new(),
        failed: BTreeMap::new(),
        cache: Cache::default(),
        storage,
    };
    let ready = watch.scan()?;
    if once {
        return if ready {
            Ok(())
        } else {
            Err(invalid("one or more modules did not activate"))
        };
    }
    interactive(&mut watch)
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

    fn fingerprints(&self) -> io::Result<BTreeMap<String, String>> {
        let manifest_dir = self.manifest.parent().expect("manifest directory");
        let rustc = tool_version("rustc", "RUSTC", "-vV", manifest_dir)?;
        let cargo = tool_version("cargo", "CARGO", "-V", manifest_dir)?;
        if build::host_from(&rustc)? != TARGET {
            return Err(invalid(
                "module watcher requires the builder's native host target",
            ));
        }
        let files = self
            .files
            .iter()
            .map(|path| Ok((path, hash(&read(path, MAX_FILE)?))))
            .collect::<io::Result<BTreeMap<_, _>>>()?;
        if files[&self.path] != self.spec_pin {
            return Err(invalid(
                "module spec changed; restart the watcher to use it",
            ));
        }
        let common = hash(&link::serde_json::to_vec(&(
            TARGET,
            rustc,
            cargo,
            &self.spec_pin,
            &files[&self.manifest],
            &files[&self.workspace],
            &files[&self.workspace.with_file_name("Cargo.lock")],
        ))?);
        fingerprints(&self.order, &self.modules, &common, &files)
    }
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
) -> io::Result<BTreeMap<String, String>> {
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
        let body = link::serde_json::to_vec(&(common, name, &module.bin, sources, deps))?;
        result.insert(name.clone(), hash(&body));
    }
    Ok(result)
}

#[derive(Clone)]
struct Candidate {
    path: PathBuf,
    pin: String,
    _storage: Arc<TempDir>,
}

impl Candidate {
    fn stage(root: &Path, source: &Path) -> io::Result<Self> {
        if fs::metadata(source)?.len() > MAX_EXE {
            return Err(invalid("module executable exceeds 128 MiB"));
        }
        let pin = link::digest(source)?;
        let storage = tempfile::tempdir_in(root)?;
        let path = build::ensure_tree(storage.path(), &[&pin])?
            .join(source.file_name().expect("executable filename"));
        build::copy_pinned(source, &path, &pin)?;
        Ok(Self {
            path,
            pin,
            _storage: Arc::new(storage),
        })
    }

    fn verify(&self) -> io::Result<()> {
        let path = build::regular_file(&self.path)?;
        if fs::metadata(&path)?.len() > MAX_EXE || link::digest(&path)? != self.pin {
            return Err(invalid("staged module pin mismatch"));
        }
        Ok(())
    }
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
        entries.push_front((fingerprint.into(), candidate));
        entries.truncate(CACHE_SIZE);
    }
}

struct Watch {
    spec: Spec,
    cargo_dir: PathBuf,
    modules: Modules<()>,
    active: BTreeMap<String, (String, Candidate)>,
    failed: BTreeMap<String, String>,
    cache: Cache,
    storage: TempDir,
}

impl Watch {
    fn scan(&mut self) -> io::Result<bool> {
        let desired = self.spec.fingerprints()?;
        for name in self.spec.order.clone() {
            let wanted = &desired[&name];
            if self
                .failed
                .get(&name)
                .is_some_and(|failed| failed != wanted)
            {
                self.failed.remove(&name);
            }
            if self.current(&name, wanted) || self.failed.get(&name) == Some(wanted) {
                continue;
            }
            if !self.spec.modules[&name]
                .depends
                .iter()
                .all(|dep| self.current(dep, &desired[dep]))
            {
                continue;
            }
            if let Err(err) = self.activate(&name, &desired) {
                eprintln!("module={name} kept previous activation: {err}");
                self.failed.insert(name, wanted.clone());
            }
        }
        Ok(desired.iter().all(|(name, key)| self.current(name, key)))
    }

    fn current(&self, name: &str, fingerprint: &str) -> bool {
        self.active
            .get(name)
            .is_some_and(|(key, _)| key == fingerprint)
    }

    fn activate(&mut self, name: &str, desired: &BTreeMap<String, String>) -> io::Result<()> {
        let wanted = &desired[name];
        let cached = self.cache.get(name, wanted)?;
        let hit = cached.is_some();
        let candidate = match cached {
            Some(candidate) => candidate,
            None => {
                if workspace_manifest(&self.spec.root, &self.spec.manifest)? != self.spec.workspace
                {
                    return Err(invalid("Cargo workspace changed; restart the watcher"));
                }
                let module = &self.spec.modules[name];
                let source = build::compile(
                    &self.spec.manifest,
                    &self.cargo_dir,
                    TARGET,
                    &module.bin,
                    build::Profile::Watch(&module.sources),
                )?;
                Candidate::stage(self.storage.path(), &source)?
            }
        };
        unchanged(&self.spec.fingerprints()?, desired)?;
        if !hit {
            self.cache.insert(name, wanted, candidate.clone());
        }
        let state = if self.active.contains_key(name) {
            self.modules.reload(name, &candidate.path, &candidate.pin)?;
            "reloaded"
        } else {
            self.modules
                .start(name, &candidate.path, &candidate.pin, WAIT)?;
            "started"
        };
        self.active.insert(name.into(), (wanted.clone(), candidate));
        self.failed.remove(name);
        let cache = if hit { "hit" } else { "build" };
        let session = self.modules.session(name)?;
        println!(
            "module={name} state={state} generation={} session={:016x}:{} cache={cache}",
            session.generation, session.instance, session.generation
        );
        Ok(())
    }
}

fn unchanged(
    actual: &BTreeMap<String, String>,
    expected: &BTreeMap<String, String>,
) -> io::Result<()> {
    if actual != expected {
        return Err(invalid(
            "declared sources or toolchain changed during build; candidate rejected",
        ));
    }
    Ok(())
}

fn interactive(watch: &mut Watch) -> io::Result<()> {
    let (sender, commands) = mpsc::sync_channel(16);
    let input = thread::Builder::new()
        .name("link-modules-stdin".into())
        .spawn(move || {
            let mut stdin = io::stdin().lock();
            loop {
                let mut line = String::new();
                match (&mut stdin).take(4097).read_line(&mut line) {
                    Ok(0) => break,
                    Ok(count) if count <= 4096 => {
                        let quit = line.trim() == "quit";
                        if sender.send(Ok(line)).is_err() || quit {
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
    let mut next = Instant::now() + EVERY;
    let mut last_error = None;
    let result = loop {
        if Instant::now() >= next {
            let error = watch.scan().err().map(|err| err.to_string());
            if let Some(error) = error.as_ref().filter(|_| error != last_error) {
                eprintln!("module scan skipped: {error}");
            }
            last_error = error;
            next = Instant::now() + EVERY;
        }
        match commands.recv_timeout(next.saturating_duration_since(Instant::now())) {
            Ok(Ok(line)) if line.trim() == "quit" => break Ok(()),
            Ok(Ok(line)) => {
                if let Err(err) = command(watch, line.trim()) {
                    eprintln!("module command failed: {err}");
                }
            }
            Ok(Err(err)) => break Err(err),
            Err(mpsc::RecvTimeoutError::Disconnected) => break Ok(()),
            Err(mpsc::RecvTimeoutError::Timeout) => {}
        }
    };
    input
        .join()
        .map_err(|_| invalid("module stdin reader panicked"))?;
    result
}

fn command(watch: &mut Watch, line: &str) -> io::Result<()> {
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
            watch.scan()?;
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
}
