use std::collections::{BTreeMap, BTreeSet};
use std::ffi::OsString;
use std::fs::{self, File};
use std::io::{self, Read};
use std::path::{Path, PathBuf};
use std::process::{Command, ExitStatus};

use link::serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use toml_edit::{DocumentMut, Item, TableLike};

use super::{hash_input, metadata_key, single_package, Backend, MAX_METADATA_INPUT};
use crate::{build, cache, install::Project, invalid};

pub(crate) const CAPTURE: &str = "LINK_DEV_CAPTURE";
const RECORD: &str = "capture.json";
const MAX_RECORD: usize = 128 * 1024;
const PACKAGE_ENV: &[&str] = &[
    "CARGO_BIN_NAME",
    "CARGO_CRATE_NAME",
    "CARGO_MANIFEST_DIR",
    "CARGO_MANIFEST_PATH",
    "CARGO_PKG_AUTHORS",
    "CARGO_PKG_DESCRIPTION",
    "CARGO_PKG_HOMEPAGE",
    "CARGO_PKG_LICENSE",
    "CARGO_PKG_LICENSE_FILE",
    "CARGO_PKG_NAME",
    "CARGO_PKG_README",
    "CARGO_PKG_REPOSITORY",
    "CARGO_PKG_RUST_VERSION",
    "CARGO_PKG_VERSION",
    "CARGO_PKG_VERSION_MAJOR",
    "CARGO_PKG_VERSION_MINOR",
    "CARGO_PKG_VERSION_PATCH",
    "CARGO_PKG_VERSION_PRE",
    "CARGO_PRIMARY_PACKAGE",
    "LINK_DEV_PERSIST",
];

#[derive(Deserialize, Serialize)]
#[serde(crate = "link::serde", deny_unknown_fields)]
struct Capture {
    args: Vec<String>,
    env: BTreeMap<String, String>,
}

pub(crate) fn wrapper(args: &[OsString]) -> Option<io::Result<ExitStatus>> {
    let path = PathBuf::from(std::env::var_os(CAPTURE)?);
    let [compiler, flags @ ..] = args else {
        return None;
    };
    if !Path::new(compiler)
        .file_stem()
        .is_some_and(|name| name == "rustc")
    {
        return None;
    }
    Some((|| {
        let status = Command::new(compiler)
            .args(flags)
            .env_remove(CAPTURE)
            .status()?;
        if status.success()
            && std::env::var_os("CARGO_PRIMARY_PACKAGE").is_some()
            && (flags
                .windows(2)
                .any(|pair| pair[0] == "--crate-type" && pair[1] == "bin")
                || flags.iter().any(|flag| flag == "--crate-type=bin"))
        {
            let args = flags
                .iter()
                .map(|arg| arg.to_str().map(str::to_owned))
                .collect::<Option<Vec<_>>>()
                .ok_or_else(|| invalid("non-UTF-8 compiler flags"))?;
            let env = PACKAGE_ENV
                .iter()
                .filter_map(|key| {
                    std::env::var(key)
                        .ok()
                        .map(|value| ((*key).to_owned(), value))
                })
                .collect();
            let bytes = link::serde_json::to_vec(&Capture { args, env })?;
            if bytes.len() > MAX_RECORD
                || !path.is_absolute()
                || path.file_name().is_none_or(|name| name != RECORD)
            {
                return Err(invalid("invalid private compiler capture"));
            }
            cache::check_private(path.parent().expect("absolute capture path"))?;
            use std::io::Write as _;
            let mut options = File::options();
            options.write(true).create_new(true);
            #[cfg(unix)]
            {
                use std::os::unix::fs::OpenOptionsExt;
                options.mode(0o600);
            }
            options.open(path)?.write_all(&bytes)?;
        }
        Ok(status)
    })())
}

fn unsupported(reason: &str) -> io::Error {
    invalid(format!("direct rustc does not support {reason}"))
}

#[derive(Eq, PartialEq)]
pub(super) struct Inputs([u8; 32]);

impl Inputs {
    pub(super) fn prepare(project: &Project, host: &str) -> io::Result<Self> {
        let metadata = project.dev_metadata();
        let bin_only = metadata["packages"][0]["targets"].as_array().is_some_and(
            |targets| matches!(targets.as_slice(), [bin] if bin["kind"] == link::json!(["bin"])),
        );
        if !single_package(metadata, project) || !bin_only {
            return Err(unsupported("projects without one conventional bin"));
        }
        Self::read(project, host)
    }

    fn read(project: &Project, host: &str) -> io::Result<Self> {
        let root = &project.root;
        let mut hash = Sha256::new();
        hash_input(&mut hash, Some(&metadata_key(project)?));
        configuration(root)?;
        let doc = document(&project.manifest)?;
        if !only(
            doc.as_table(),
            &["package", "workspace", "dependencies", "profile"],
        ) || doc
            .get("package")
            .and_then(Item::as_table_like)
            .is_none_or(|pkg| !only(pkg, &["name", "version", "edition", "metadata"]))
            || project.profile()? != crate::install::Profile::Micro
        {
            return Err(unsupported("non-scaffold Micro manifests"));
        }
        for path in [
            "build.rs",
            "src/lib.rs",
            "src/bin",
            "examples",
            "benches",
            "tests",
        ] {
            if cache::exists(&root.join(path))? {
                return Err(unsupported("build scripts, libraries, or extra targets"));
            }
        }
        build::regular_file(&root.join("src/main.rs"))?;
        tree(&root.join("src"), None, &mut 256, 0)?;
        if !allowed_profiles(&doc) {
            return Err(unsupported("custom Cargo profiles"));
        }
        let dep = doc
            .get("dependencies")
            .and_then(Item::as_table_like)
            .filter(|deps| deps.len() == 1)
            .and_then(|deps| deps.get("link"))
            .and_then(Item::as_table_like)
            .filter(|dep| {
                only(*dep, &["path", "package", "default-features", "features"])
                    && dep.get("package").and_then(Item::as_str) == Some("link-lite")
                    && dep.get("default-features").and_then(Item::as_bool) == Some(false)
                    && dep
                        .get("features")
                        .and_then(Item::as_array)
                        .is_some_and(|features| {
                            features.len() == 1
                                && features.get(0).and_then(toml_edit::Value::as_str)
                                    == Some("micro")
                        })
            })
            .and_then(|dep| dep.get("path"))
            .and_then(Item::as_str)
            .ok_or_else(|| unsupported("dependencies other than the Micro path SDK"))?;
        let sdk_manifest = build::regular_file(&root.join(dep).join("Cargo.toml"))?;
        let sdk = sdk_manifest.parent().expect("SDK manifest parent");
        let sdk_doc = document(&sdk_manifest)?;
        let deps = sdk_doc
            .get("dependencies")
            .and_then(Item::as_table_like)
            .ok_or_else(|| unsupported("nonstandard SDK dependencies"))?;
        let hmac = deps.get("hmac-sha256").and_then(Item::as_table_like);
        if !only(
            sdk_doc.as_table(),
            &["package", "features", "dependencies", "dev-dependencies"],
        ) || sdk_doc.get("package").is_none_or(|package| {
            package.get("name").and_then(Item::as_str) != Some("link-lite")
                || package.get("build").is_some()
        }) || cache::exists(&sdk.join("build.rs"))?
            || sdk_doc
                .get("features")
                .and_then(|features| features.get("micro"))
                .and_then(Item::as_array)
                .is_none_or(|micro| {
                    micro.len() != 1
                        || micro.get(0).and_then(toml_edit::Value::as_str)
                            != Some("dep:hmac-sha256")
                })
            || hmac.is_none_or(|dep| {
                !only(dep, &["version", "default-features", "optional"])
                    || dep.get("version").and_then(Item::as_str) != Some("=1.1.15")
                    || dep.get("default-features").and_then(Item::as_bool) != Some(false)
            })
            || deps.iter().any(|(name, item)| {
                name != "hmac-sha256" && item.get("optional").and_then(Item::as_bool) != Some(true)
            })
        {
            return Err(unsupported("nonstandard Micro SDK layouts"));
        }
        for crate_dir in [sdk.to_path_buf(), sdk.with_file_name("link")] {
            hash_input(
                &mut hash,
                Some(&cache::read_bounded(
                    &crate_dir.join("Cargo.toml"),
                    MAX_METADATA_INPUT,
                )?),
            );
            tree(&crate_dir.join("src"), Some(&mut hash), &mut 512, 0)?;
        }
        let version = Command::new("rustc")
            .current_dir(root)
            .arg("-vV")
            .output()?;
        if !version.status.success()
            || version.stdout.len() > 4096
            || build::host_from(std::str::from_utf8(&version.stdout).map_err(io::Error::other)?)?
                != host
        {
            return Err(unsupported("mismatched rustc toolchains"));
        }
        for bytes in [host.as_bytes(), &version.stdout] {
            hash_input(&mut hash, Some(bytes));
        }
        Ok(Self(hash.finalize().into()))
    }
}

fn only(table: &dyn TableLike, allowed: &[&str]) -> bool {
    table.iter().all(|(key, _)| allowed.contains(&key))
}

fn allowed_profiles(doc: &DocumentMut) -> bool {
    let Some(profile) = doc.get("profile") else {
        return true;
    };
    let Some(profile) = profile.as_table_like().filter(|table| table.len() == 1) else {
        return false;
    };
    let Some(dev) = profile.get("dev").and_then(Item::as_table_like) else {
        return false;
    };
    !dev.is_empty()
        && only(dev, &["debug", "package"])
        && dev
            .get("debug")
            .is_none_or(|debug| debug.as_integer() == Some(0))
        && dev.get("package").is_none_or(|package| {
            package
                .as_table_like()
                .filter(|table| table.len() == 1)
                .and_then(|table| table.get("hmac-sha256"))
                .and_then(Item::as_table_like)
                .is_some_and(|table| {
                    table.len() == 1 && table.get("opt-level").and_then(Item::as_integer) == Some(3)
                })
        })
}

#[cfg(test)]
mod profile_tests {
    use super::*;

    #[test]
    fn direct_replay_allows_only_vetted_dev_profile_settings() {
        for valid in [
            "",
            "[profile.dev]\ndebug = 0",
            "[profile.dev.package.hmac-sha256]\nopt-level = 3",
            "[profile.dev]\ndebug = 0\n[profile.dev.package.hmac-sha256]\nopt-level = 3",
        ] {
            assert!(allowed_profiles(&valid.parse().unwrap()), "{valid}");
        }
        for invalid in [
            "[profile.dev]",
            "[profile.dev]\ndebug = false",
            "[profile.dev]\ndebug = 1",
            "[profile.dev]\ndebug = \"none\"",
            "[profile.dev]\ndebug = 0\nopt-level = 3",
            "[profile.dev]\ndebug = 0\noverflow-checks = false",
            "[profile.dev]\ndebug = 0\n[profile.release]\ndebug = 0",
            "[profile.dev]\ndebug = 0\n[profile.dev.package]",
            "[profile.dev]\ndebug = 0\n[profile.dev.package.hmac-sha256]\nopt-level = 2",
            "[profile.dev]\ndebug = 0\n[profile.dev.package.hmac-sha256]\nopt-level = 3\ndebug = 0",
            "[profile.dev]\ndebug = 0\n[profile.dev.package.other]\nopt-level = 3",
        ] {
            assert!(!allowed_profiles(&invalid.parse().unwrap()), "{invalid}");
        }
    }
}

fn document(path: &Path) -> io::Result<DocumentMut> {
    std::str::from_utf8(&cache::read_bounded(path, MAX_METADATA_INPUT)?)
        .map_err(io::Error::other)?
        .parse()
        .map_err(io::Error::other)
}

fn configuration(root: &Path) -> io::Result<()> {
    for (key, value) in std::env::vars_os() {
        let Some(key) = key.to_str() else {
            continue;
        };
        let override_build = [
            "RUSTC",
            "RUSTC_WRAPPER",
            "RUSTC_WORKSPACE_WRAPPER",
            "RUSTFLAGS",
            "CARGO_ENCODED_RUSTFLAGS",
        ]
        .contains(&key)
            || key.starts_with("CARGO_BUILD_") && key != "CARGO_BUILD_JOBS"
            || key.starts_with("CARGO_PROFILE_")
            || key.starts_with("CARGO_TARGET_")
                && !key.ends_with("_RUNNER")
                && key != "CARGO_TARGET_DIR"
            || key.starts_with("CARGO_SOURCE_");
        if override_build && !value.is_empty() {
            return Err(unsupported(
                "custom compiler or Cargo environment overrides",
            ));
        }
    }
    let cargo_home = std::env::var_os("CARGO_HOME")
        .filter(|path| !path.is_empty())
        .map(|path| root.join(path))
        .or_else(|| std::env::home_dir().map(|home| home.join(".cargo")));
    for dir in root
        .ancestors()
        .map(|path| path.join(".cargo"))
        .chain(cargo_home)
    {
        for name in ["config", "config.toml"] {
            let path = dir.join(name);
            if cache::exists(&path)? {
                let doc = document(&path)?;
                if !only(doc.as_table(), &["alias", "net"]) {
                    return Err(unsupported(
                        "Cargo config outside alias and network settings",
                    ));
                }
            }
        }
    }
    Ok(())
}

fn tree(
    path: &Path,
    mut hash: Option<&mut Sha256>,
    left: &mut usize,
    depth: usize,
) -> io::Result<()> {
    if depth > 12 || *left == 0 {
        return Err(unsupported("large source trees"));
    }
    *left -= 1;
    let meta = fs::symlink_metadata(path)?;
    if build::symlink(&meta) {
        return Err(unsupported("symlinked sources"));
    }
    if let Some(hash) = hash.as_deref_mut() {
        let name = path
            .file_name()
            .and_then(|name| name.to_str())
            .ok_or_else(|| unsupported("non-UTF-8 SDK paths"))?;
        hash_input(hash, Some(name.as_bytes()));
        hash.update([u8::from(meta.is_file())]);
    }
    if meta.is_dir() {
        let children = fs::read_dir(path)?
            .take(*left + 1)
            .map(|entry| entry.map(|entry| entry.path()))
            .collect::<io::Result<_>>()?;
        let mut children: Vec<PathBuf> = children;
        if children.len() > *left {
            return Err(unsupported("large source trees"));
        }
        if let Some(hash) = hash.as_deref_mut() {
            hash.update((children.len() as u64).to_le_bytes());
        }
        children.sort_unstable();
        for child in children {
            tree(&child, hash.as_deref_mut(), left, depth + 1)?;
        }
    } else if !meta.is_file() {
        return Err(unsupported("nonregular sources"));
    } else if let Some(hash) = hash {
        hash_input(hash, Some(&cache::read_bounded(path, MAX_METADATA_INPUT)?));
    }
    Ok(())
}

pub(super) struct Build<'a> {
    pub manifest: &'a Path,
    pub target: &'a Path,
    pub storage: &'a Path,
    pub host: &'a str,
    pub bin: &'a str,
    pub persistent: bool,
}

impl Build<'_> {
    fn cargo(&self, target: &Path, profile: build::Profile<'_>) -> io::Result<PathBuf> {
        build::compile_dev(
            self.manifest,
            target,
            self.host,
            self.bin,
            profile,
            self.persistent,
        )
    }
}

#[derive(Default)]
pub(super) struct Session {
    plan: Option<Plan>,
    fallback: Option<tempfile::TempDir>,
}

struct Plan {
    inputs: Inputs,
    directory: tempfile::TempDir,
    search: BTreeSet<PathBuf>,
    dependencies: [u8; 32],
    capture: Capture,
}

impl Session {
    pub(super) fn compile(
        &mut self,
        paths: Build<'_>,
        inputs: io::Result<Inputs>,
        mode: Backend,
    ) -> io::Result<(PathBuf, Backend)> {
        self.fallback = None;
        let inputs = match inputs {
            Ok(inputs) => inputs,
            Err(error) => {
                self.plan = None;
                if mode == Backend::Auto {
                    return paths
                        .cargo(paths.target, build::Profile::OfflineDebug)
                        .map(|path| (path, Backend::Cargo));
                }
                return Err(invalid(format!(
                    "strict rustc rejected this project: {error}"
                )));
            }
        };
        if let Some(plan) = &self.plan {
            if plan.inputs == inputs
                && dependencies(&plan.search).is_ok_and(|digest| digest == plan.dependencies)
            {
                return plan.replay(&paths).map(|path| (path, Backend::Rustc));
            }
        }
        self.plan = None;
        let directory = cache::private_temp(paths.storage, "direct-")?;
        let target = build::ensure_tree(directory.path(), &["cargo"])?;
        let file = directory.path().join(RECORD);
        let source = paths.cargo(&target, build::Profile::Capture(&file))?;
        let post = Project::open(paths.manifest)?;
        if Inputs::read(&post, paths.host)? != inputs {
            return Err(invalid(
                "direct compiler inputs changed during Cargo capture",
            ));
        }
        drop(post);
        let plan = (|| {
            let capture = link::serde_json::from_slice(&cache::read_bounded(&file, MAX_RECORD)?)?;
            let (capture, search) = replay_flags(capture, &paths, &target)?;
            fs::remove_file(file)?;
            let dependencies = dependencies(&search)?;
            Ok::<_, io::Error>((capture, search, dependencies))
        })();
        match plan {
            Ok((capture, search, dependencies)) => {
                self.plan = Some(Plan {
                    inputs,
                    directory,
                    search,
                    capture,
                    dependencies,
                });
                Ok((source, Backend::Cargo))
            }
            Err(error) if mode == Backend::Rustc => Err(invalid(format!(
                "strict rustc rejected the Cargo compiler invocation: {error}"
            ))),
            Err(_) => {
                // The Cargo result is still valid; keep its private target until the caller stages it.
                self.fallback = Some(directory);
                Ok((source, Backend::Cargo))
            }
        }
    }
}

fn dependencies(search: &BTreeSet<PathBuf>) -> io::Result<[u8; 32]> {
    let mut files = Vec::new();
    let mut libraries = [false; 2];
    let mut hash = Sha256::new();
    for path in search {
        hash_input(&mut hash, Some(path.as_os_str().as_encoded_bytes()));
        if !cache::exists(path)? {
            hash.update([0]);
            continue;
        }
        hash.update([1]);
        let dir = cache::absolute_tree(path, false)?;
        for (i, entry) in fs::read_dir(dir)?.enumerate() {
            if i == 16 {
                return Err(unsupported("unexpected compiler artifacts"));
            }
            let entry = entry?;
            let filename = entry.file_name();
            let name = filename
                .to_str()
                .ok_or_else(|| unsupported("non-UTF-8 compiler artifacts"))?;
            let path = entry.path();
            let kind = match path.extension().and_then(|ext| ext.to_str()) {
                Some("rlib") => true,
                Some("rmeta") => false,
                Some("d" | "exe") | None => continue,
                _ => return Err(unsupported("unexpected compiler artifacts")),
            };
            let index = if name.starts_with("liblink_lite-") {
                0
            } else if name.starts_with("libhmac_sha256-") {
                1
            } else {
                return Err(unsupported("unexpected compiled dependencies"));
            };
            if kind && std::mem::replace(&mut libraries[index], true) {
                return Err(unsupported("duplicate compiled dependencies"));
            }
            files.push(build::regular_file(&path)?);
        }
    }
    if libraries != [true; 2] {
        return Err(unsupported("missing Micro dependency rlibs"));
    }
    files.sort_unstable();
    for path in files {
        const MAX_RLIB: u64 = 64 * 1024 * 1024;
        hash_input(&mut hash, Some(path.as_os_str().as_encoded_bytes()));
        let file = File::open(path)?;
        let mut digest = Sha256::new();
        if io::copy(&mut file.take(MAX_RLIB + 1), &mut digest)? > MAX_RLIB {
            return Err(unsupported("oversized dependency rlibs"));
        }
        hash.update(digest.finalize());
    }
    Ok(hash.finalize().into())
}

fn cargo_dir(path: &Path, debug: &Path, names: &[&str]) -> bool {
    if path == debug.join("deps") {
        return true;
    }
    let Ok(relative) = path.strip_prefix(debug.join("build")) else {
        return false;
    };
    let mut components = relative.components();
    matches!(
        (components.next(), components.next(), components.next(), components.next()),
        (Some(std::path::Component::Normal(name)),
         Some(std::path::Component::Normal(id)),
         Some(std::path::Component::Normal(out)), None)
            if name.to_str().is_some_and(|name| names.contains(&name))
               && id.to_str().is_some_and(|id| id.len() == 16 && id.bytes().all(|b| b.is_ascii_hexdigit()))
               && out == "out"
    )
}

fn replay_flags(
    mut capture: Capture,
    paths: &Build<'_>,
    target: &Path,
) -> io::Result<(Capture, BTreeSet<PathBuf>)> {
    let reject = || unsupported("unexpected Cargo compiler flags");
    let root = paths.manifest.parent().expect("manifest parent");
    if capture
        .env
        .keys()
        .any(|key| !PACKAGE_ENV.contains(&key.as_str()))
        || capture
            .env
            .get("CARGO_MANIFEST_DIR")
            .is_none_or(|dir| Path::new(dir) != root)
        || capture
            .env
            .get("CARGO_BIN_NAME")
            .is_none_or(|name| name != paths.bin)
        || capture.env.get("LINK_DEV_PERSIST").map(String::as_str)
            != paths.persistent.then_some("1")
    {
        return Err(reject());
    }
    let debug = target.join(paths.host).join("debug");
    let host_debug = target.join("debug");
    let mut search = BTreeSet::new();
    let mut flags = Vec::new();
    let mut input = false;
    let mut extern_link = false;
    let mut native_target = false;
    let mut bin_kind = false;
    let mut out_dir = false;
    let mut args = capture.args.into_iter();
    while let Some(arg) = args.next() {
        if arg == "src/main.rs" || Path::new(&arg) == root.join("src/main.rs") {
            if std::mem::replace(&mut input, true) {
                return Err(reject());
            }
            flags.push(arg);
            continue;
        }
        let (option, inline) = match arg.split_once('=') {
            Some((option, val)) => (option, Some(val.to_owned())),
            None => (arg.as_str(), None),
        };
        let value = inline.clone().or_else(|| args.next()).ok_or_else(reject)?;
        let keep = match option {
            "--json" | "--error-format" | "--emit" => false,
            "--out-dir"
                if cargo_dir(Path::new(&value), &debug, &[paths.bin])
                    && !std::mem::replace(&mut out_dir, true) =>
            {
                false
            }
            "--extern" if !extern_link => {
                let lib = value
                    .strip_prefix("link=")
                    .map(Path::new)
                    .ok_or_else(reject)?;
                if lib
                    .parent()
                    .is_none_or(|dir| !cargo_dir(dir, &debug, &["link-lite"]))
                    || lib.extension().is_none_or(|ext| ext != "rlib")
                    || !lib
                        .file_name()
                        .and_then(|name| name.to_str())
                        .is_some_and(|name| name.starts_with("liblink_lite-"))
                {
                    return Err(reject());
                }
                build::regular_file(lib)?;
                search.insert(lib.parent().expect("validated lib parent").to_owned());
                extern_link = true;
                true
            }
            "--target" if value == paths.host && !std::mem::replace(&mut native_target, true) => {
                true
            }
            "--crate-type" if value == "bin" && !std::mem::replace(&mut bin_kind, true) => true,
            "--crate-name" if value == paths.bin.replace('-', "_") => true,
            "--edition" | "--cfg" | "--check-cfg" | "--cap-lints" | "--allow" | "--warn"
            | "--deny" | "--forbid" | "--force-warn" => true,
            "-L" => {
                let dir = value
                    .strip_prefix("dependency=")
                    .map(Path::new)
                    .ok_or_else(reject)?;
                let names = ["hmac-sha256", "link-lite", paths.bin];
                if !cargo_dir(dir, &debug, &names) && !cargo_dir(dir, &host_debug, &names) {
                    return Err(reject());
                }
                search.insert(dir.to_owned());
                true
            }
            "-C" => match value.split_once('=').map(|(key, _)| key) {
                Some("extra-filename" | "incremental") => false,
                Some(
                    "embed-bitcode" | "debuginfo" | "metadata" | "opt-level" | "debug-assertions"
                    | "overflow-checks" | "strip" | "panic" | "codegen-units" | "split-debuginfo",
                ) => true,
                _ => return Err(reject()),
            },
            _ => return Err(reject()),
        };
        if keep {
            flags.push(arg);
            if inline.is_none() {
                flags.push(value);
            }
        }
    }
    if !(input && extern_link && native_target && bin_kind && out_dir) {
        return Err(reject());
    }
    capture.args = flags;
    Ok((capture, search))
}

impl Plan {
    fn replay(&self, paths: &Build<'_>) -> io::Result<PathBuf> {
        let output = build::ensure_tree(self.directory.path(), &["replay"])?;
        let incremental = build::ensure_tree(&output, &["incremental"])?;
        let executable = output.join(format!("{}{}", paths.bin, std::env::consts::EXE_SUFFIX));
        if cache::exists(&executable)? {
            build::regular_file(&executable)?;
            fs::remove_file(&executable)?;
        }
        let mut compiler = Command::new("rustc");
        for key in PACKAGE_ENV {
            compiler.env_remove(key);
        }
        if paths.persistent {
            compiler.env_remove("LINK_PACKAGED");
        }
        let status = compiler
            .current_dir(paths.manifest.parent().expect("manifest parent"))
            .env_remove(CAPTURE)
            .envs(&self.capture.env)
            .args(&self.capture.args)
            .args(["--emit=link", "-o"])
            .arg(&executable)
            .arg("-C")
            .arg(format!("incremental={}", incremental.display()))
            .status()?;
        if !status.success() {
            return Err(io::Error::other(format!(
                "direct rustc build failed: {status}"
            )));
        }
        build::regular_file(&executable)
    }
}
