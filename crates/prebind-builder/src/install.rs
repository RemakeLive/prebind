use std::collections::BTreeMap;
use std::ffi::OsString;
use std::fs;
use std::io::{self, ErrorKind, Read, Write};
use std::path::{Path, PathBuf};
use std::time::Duration;

use prebind::distribution::{
    self, hash, Index, Installed, Lock, LOCK_FORMAT, MAX_INSTALLS, MAX_LOCK, MAX_SOURCE,
};
use prebind::serde::Deserialize;
use prebind::{serde_json, Runtime, Value, MAX_FRAME, PROTOCOL_VERSION};
use prebind_codegen::Artifact;

use crate::{
    build,
    cache::{self, Cache, Key},
    import, invalid, usage,
};

#[derive(Deserialize)]
#[serde(crate = "prebind::serde", deny_unknown_fields)]
struct Provider {
    version: u32,
    api: String,
    contract: Option<PathBuf>,
    contract_sha256: Option<String>,
    methods: Option<Vec<String>>,
    #[serde(default)]
    aliases: Vec<String>,
    targets: BTreeMap<String, Target>,
}

#[derive(Deserialize)]
#[serde(crate = "prebind::serde", untagged, deny_unknown_fields)]
enum Target {
    Local {
        path: PathBuf,
        sha256: String,
        bundle_sha256: Option<String>,
    },
    Cached {
        provider_sha256: String,
        contract_sha256: Option<String>,
    },
}

pub(crate) struct Configured {
    pub name: String,
    pub version: u32,
    pub api: String,
    source: PathBuf,
    pub pin: String,
    pub bundle_sha256: Option<String>,
    pub named: Option<Named>,
    pub cached: Option<Key>,
    pub aliases: Vec<String>,
}

pub(crate) struct Named {
    pub artifact: Artifact,
    pub sha256: String,
    pub path: PathBuf,
    pub bytes: Vec<u8>,
}

impl Named {
    pub(crate) fn read(path: &Path, pin: Option<&str>) -> io::Result<Self> {
        let path = build::regular_file(path)?;
        let mut bytes = Vec::new();
        fs::File::open(&path)?
            .take((prebind_codegen::MAX_INPUT + 1) as u64)
            .read_to_end(&mut bytes)?;
        if bytes.len() > prebind_codegen::MAX_INPUT {
            return Err(invalid("portable contract exceeds 1 MiB"));
        }
        let sha256 = hash(&bytes);
        if pin.is_some_and(|pin| !sha256.eq_ignore_ascii_case(pin)) {
            return Err(io::Error::new(
                ErrorKind::PermissionDenied,
                "portable contract pin mismatch",
            ));
        }
        let artifact = Artifact::parse(&bytes)?;
        Ok(Self {
            artifact,
            sha256,
            path,
            bytes,
        })
    }
}

pub(crate) fn module_name(name: &str) -> io::Result<()> {
    if !distribution::module_name(name) {
        return Err(invalid(
            "provider name must be a lowercase Rust module identifier",
        ));
    }
    import::ident(name)?;
    Ok(())
}

pub(crate) fn verify_provider(path: &Path, pin: &str, name: &str) -> io::Result<(PathBuf, String)> {
    if path.as_os_str().is_empty() || !distribution::valid_pin(pin) {
        return Err(invalid(format!("invalid path or pin for {name}")));
    }
    let path = build::regular_file(path)?;
    let pin = pin.to_ascii_lowercase();
    if prebind::digest(&path)? != pin {
        return Err(io::Error::new(
            ErrorKind::PermissionDenied,
            format!("configured pin mismatch for {name}"),
        ));
    }
    Ok((path, pin))
}

pub fn manifest(args: &[OsString]) -> io::Result<&Path> {
    match args {
        [flag, path] if flag == "--manifest-path" && !path.is_empty() => Ok(Path::new(path)),
        [] => Ok(Path::new("Cargo.toml")),
        _ => Err(usage()),
    }
}

#[derive(Clone, Copy, Default, Eq, PartialEq)]
pub(crate) enum Profile {
    #[default]
    Standard,
    Lite,
    Micro,
}

impl Profile {
    pub(crate) fn parse(value: Option<&str>) -> io::Result<Self> {
        match value {
            Some("standard") => Ok(Self::Standard),
            Some("lite") => Ok(Self::Lite),
            Some("micro") => Ok(Self::Micro),
            _ => Err(invalid(
                "expected Prebind SDK profile micro, lite, or standard",
            )),
        }
    }

    pub(crate) fn configured(document: &toml_edit::DocumentMut) -> io::Result<Option<Self>> {
        document
            .get("package")
            .and_then(|package| package.get("metadata"))
            .and_then(|metadata| metadata.get("prebind-sdk"))
            .map(|sdk| Self::parse(sdk.get("profile").and_then(toml_edit::Item::as_str)))
            .transpose()
    }

    pub(crate) fn name(self) -> &'static str {
        match self {
            Self::Standard => "standard",
            Self::Lite => "lite",
            Self::Micro => "micro",
        }
    }

    pub(crate) fn aot(self) -> bool {
        self != Self::Standard
    }

    pub(crate) fn package(self) -> &'static str {
        if self.aot() {
            "prebind-lite"
        } else {
            "prebind"
        }
    }
}

pub(crate) struct Project {
    pub manifest: PathBuf,
    pub root: PathBuf,
    metadata: Option<std::sync::Arc<Value>>,
    read_only: bool,
    _lock: fs::File,
}

impl Project {
    pub fn open(manifest: &Path) -> io::Result<Self> {
        Self::open_with(manifest, false)
    }

    pub(crate) fn open_read_only(manifest: &Path) -> io::Result<Self> {
        Self::open_with(manifest, true)
    }

    fn open_with(manifest: &Path, read_only: bool) -> io::Result<Self> {
        if manifest.file_name() != Some(std::ffi::OsStr::new("Cargo.toml")) {
            return Err(invalid("expected an explicit Cargo.toml manifest"));
        }
        let manifest = build::regular_file(&std::env::current_dir()?.join(manifest))?;
        let root = manifest.parent().expect("absolute manifest").to_path_buf();
        let lock_path = root.join(".prebind-project.lock");
        let lock = if read_only {
            cache::read_lock(&lock_path).map_err(|error| {
                if error.kind() == ErrorKind::NotFound {
                    stale("missing Prebind project lock; run cargo prebind install")
                } else {
                    error
                }
            })?
        } else {
            cache::lock(&lock_path)?
        };
        Ok(Self {
            manifest,
            root,
            metadata: None,
            read_only,
            _lock: lock,
        })
    }

    pub(crate) fn set_dev_metadata(&mut self, metadata: std::sync::Arc<Value>) {
        self.metadata = Some(metadata);
    }

    pub(crate) fn dev_metadata(&self) -> &Value {
        self.metadata.as_deref().expect("set dev metadata")
    }

    pub(crate) fn profile(&self) -> io::Result<Profile> {
        let manifest = crate::edit::Manifest::read(&self.manifest)?;
        Ok(Profile::configured(&manifest.document)?.unwrap_or_default())
    }
}

pub(crate) fn cargo_metadata(project: &Project) -> io::Result<Value> {
    let manifest = &project.manifest;
    let root = &project.root;
    let metadata = build::tool("cargo", "CARGO")
        .current_dir(root)
        .args([
            "metadata",
            "--offline",
            "--locked",
            "--no-deps",
            "--format-version=1",
            "--manifest-path",
        ])
        .arg(manifest)
        .output()?;
    if !metadata.status.success() {
        return Err(invalid(format!(
            "offline Cargo metadata failed: {}",
            String::from_utf8_lossy(&metadata.stderr).trim()
        )));
    }
    Ok(serde_json::from_slice(&metadata.stdout)?)
}

pub(crate) fn configuration(
    project: &Project,
    host: &str,
    cache: &mut Option<Cache>,
) -> io::Result<Option<Vec<Configured>>> {
    let manifest = &project.manifest;
    let root = &project.root;
    let queried;
    let metadata = if let Some(metadata) = project.metadata.as_deref() {
        metadata
    } else {
        queried = cargo_metadata(project)?;
        &queried
    };
    let workspace = metadata["workspace_root"]
        .as_str()
        .ok_or_else(|| invalid("missing Cargo workspace root"))?;
    build::regular_file(&Path::new(workspace).join("Cargo.lock"))?;
    let package = metadata["packages"]
        .as_array()
        .and_then(|packages| {
            packages.iter().find(|package| {
                package["manifest_path"].as_str().is_some_and(|path| {
                    std::fs::canonicalize(path).is_ok_and(|actual| actual == *manifest)
                })
            })
        })
        .ok_or_else(|| invalid("expected a Cargo package manifest, not a virtual workspace"))?;
    let Some(value) = package["metadata"].get("prebind") else {
        return Ok(None);
    };
    let providers: BTreeMap<String, Provider> = serde_json::from_value(value.clone())?;
    if providers.len() > MAX_INSTALLS {
        return Err(invalid("expected at most 32 Prebind providers"));
    }
    let mut names: std::collections::BTreeSet<_> = providers.keys().cloned().collect();
    let mut configured = Vec::new();
    for (name, mut provider) in providers {
        module_name(&name)?;
        if provider.version == 0 {
            return Err(invalid("provider version must be positive"));
        }
        import::ident(&provider.api)?;
        provider.aliases.sort_unstable();
        for alias in &provider.aliases {
            module_name(alias)?;
            if !names.insert(alias.clone()) {
                return Err(invalid("duplicate provider name or alias"));
            }
        }
        if names.len() > 2 * MAX_INSTALLS {
            return Err(invalid("too many provider aliases"));
        }
        let target = provider
            .targets
            .get(host)
            .ok_or_else(|| invalid(format!("no target {host} for {name}")))?;
        let (source, pin, bundle_sha256, mut named, cached) = match target {
            Target::Local {
                path,
                sha256,
                bundle_sha256,
            } => {
                let named = match (&provider.contract, provider.contract_sha256.as_deref()) {
                    (None, None) => None,
                    (Some(path), Some(pin))
                        if !path.as_os_str().is_empty() && distribution::valid_pin(pin) =>
                    {
                        Some(Named::read(&root.join(path), Some(pin))?)
                    }
                    _ => {
                        return Err(invalid(
                            "expected both a portable contract path and its SHA-256 pin",
                        ))
                    }
                };
                let (source, pin) = verify_provider(&root.join(path), sha256, &name)?;
                let bundle_sha256 = match bundle_sha256 {
                    Some(bundle_pin) => {
                        let bundle_pin = bundle_pin.to_ascii_lowercase();
                        if !distribution::valid_pin(&bundle_pin) {
                            return Err(invalid(format!("invalid bundle pin for {name}")));
                        }
                        let directory = source
                            .parent()
                            .ok_or_else(|| invalid("provider source has no parent directory"))?;
                        let manifest = build::regular_file(
                            &directory.join(prebind::provider_bundle::FILE_NAME),
                        )?;
                        let bundle =
                            prebind::provider_bundle::Bundle::load(&manifest, &bundle_pin)?;
                        if bundle.target() != host || bundle.executable_sha256() != pin {
                            return Err(invalid(format!(
                                "provider bundle for {name} does not match the host target and executable pin"
                            )));
                        }
                        Some(bundle_pin)
                    }
                    None => None,
                };
                (source, pin, bundle_sha256, named, None)
            }
            Target::Cached {
                provider_sha256,
                contract_sha256,
            } => {
                if provider.contract.is_some() {
                    return Err(invalid(
                        "cached providers cannot also use local contract paths",
                    ));
                }
                let contract = contract_sha256
                    .as_deref()
                    .or(provider.contract_sha256.as_deref())
                    .ok_or_else(|| invalid("cached provider has no contract SHA-256"))?;
                let key = Key::new(contract, provider_sha256)?;
                if cache.is_none() {
                    *cache = Some(if project.read_only {
                        Cache::open_read_only(host)?
                    } else {
                        Cache::open(host)?
                    });
                }
                let (named, source) = cache.as_ref().expect("open cache").read(&key)?;
                (source, key.provider.clone(), None, Some(named), Some(key))
            }
        };
        if let Some(named) = &named {
            let artifact = &named.artifact;
            if artifact.name != name
                || artifact.version != provider.version
                || artifact.api != provider.api
            {
                return Err(invalid(format!(
                    "portable contract identity does not match metadata for {name}"
                )));
            }
        }
        if let Some(methods) = &provider.methods {
            let named = named
                .as_mut()
                .ok_or_else(|| invalid("method selection requires a named portable contract"))?;
            let methods: Vec<_> = methods.iter().map(String::as_str).collect();
            named.artifact = named.artifact.select_methods(&methods)?;
        }
        for alias in &provider.aliases {
            if let Some((canonical, prefix)) = crate::prepare::prepared(alias) {
                if prefix.is_empty()
                    || canonical != name
                    || named.as_ref().is_none_or(|named| {
                        !named
                            .artifact
                            .methods
                            .iter()
                            .any(|method| method.name.starts_with(prefix))
                    })
                {
                    return Err(invalid(format!(
                        "prepared alias {alias} has no selected operations in {name}"
                    )));
                }
            }
        }
        configured.push(Configured {
            name,
            version: provider.version,
            api: provider.api,
            source,
            pin,
            bundle_sha256,
            named,
            cached,
            aliases: provider.aliases,
        });
    }
    Ok(Some(configured))
}

pub fn install(manifest: &Path) -> io::Result<()> {
    let host = current_host()?;
    let project = Project::open(manifest)?;
    install_open(&project, &host)
}

pub(crate) fn install_open(project: &Project, host: &str) -> io::Result<()> {
    let mut cache = None;
    let configured = configuration(project, host, &mut cache)?
        .ok_or_else(|| invalid("no package.metadata.prebind table configured"))?;
    let profile = project.profile()?;
    require_portable(profile, &configured)?;
    let root = &project.root;
    let managed = private_tree(root, Path::new(".prebind"))?;
    let lock_path = managed.join("prebind.lock");
    let old = match fs::symlink_metadata(&lock_path) {
        Ok(_) => {
            // The prior lock is kept only for rollback byte comparison, so
            // structural validation is enough: no old artifact is authorized
            // or reused based on that lock — every artifact of the new staged
            // generation is independently verified during staging below.
            Lock::read(root, host)?;
            Some(distribution::read_asset(
                root,
                Path::new("prebind.lock"),
                MAX_LOCK,
            )?)
        }
        Err(error) if error.kind() == ErrorKind::NotFound => None,
        Err(error) => return Err(error),
    };

    let mut entries = Vec::new();
    let mut files = Vec::new();
    let mut modules = String::new();
    for provider in configured {
        if let Some(key) = &provider.cached {
            cache
                .as_ref()
                .expect("open cache")
                .claim(key, &project.manifest)?;
        }
        let key = provider.bundle_sha256.as_deref().unwrap_or(&provider.pin);
        let relative = distribution::relative_artifact(host, &provider.name, key);
        let path = managed.join(&relative);
        if let Some(bundle_pin) = &provider.bundle_sha256 {
            let artifact_dir = Path::new(&relative).parent().expect("artifact parent");
            private_tree(&managed, artifact_dir.parent().expect("target parent"))?;
            stage_bundle(&provider.source, &path, &provider.pin, bundle_pin, host)?;
        } else {
            private_tree(
                &managed,
                Path::new(&relative).parent().expect("artifact parent"),
            )?;
            build::copy_pinned(&provider.source, &path, &provider.pin)?;
        }
        let runtime = Runtime::spawn(&path, &provider.pin, Duration::from_secs(5))?;
        let contract = runtime.contract();
        if contract.name != provider.name || contract.version != provider.version {
            return Err(invalid(format!(
                "provider {} advertised {} v{}, expected {} v{}",
                path.display(),
                contract.name,
                contract.version,
                provider.name,
                provider.version
            )));
        }
        let (schema, source) = if let Some(named) = &provider.named {
            let expected = named.artifact.contract()?;
            runtime.require(expected.clone()).map_err(|error| {
                invalid(format!(
                    "provider={} target={host} expected_package={} expected_wire={} advertised_wire={} executable={}: {error}; verify the provider and contract pins, then run cargo prebind install",
                    provider.name, named.artifact.package_version, expected.version, contract.version, path.display(),
                ))
            })?;
            (
                serde_json::to_vec(&expected)?,
                generate_named(profile, named)?.into_bytes(),
            )
        } else {
            (
                serde_json::to_vec(contract)?,
                import::generate(contract.clone(), &provider.api)?.into_bytes(),
            )
        };
        if schema.len() > MAX_FRAME || source.len() > MAX_SOURCE {
            return Err(invalid("generated installation assets exceed size limit"));
        }
        let name = provider.name;
        modules.push_str(&format!("pub mod {name} {{ include!(\"{name}.rs\"); }}\n"));
        entries.push(Installed {
            version: provider.version,
            api: provider.api,
            path: relative,
            sha256: provider.pin,
            schema_sha256: hash(&schema),
            source_sha256: hash(&source),
            contract_sha256: provider.named.as_ref().map(|named| named.sha256.clone()),
            bundle_sha256: provider.bundle_sha256.clone(),
            name: name.clone(),
            aliases: provider.aliases,
        });
        files.push((format!("{name}.json"), schema));
        files.push((format!("{name}.rs"), source));
        if let Some(named) = provider.named {
            files.push((format!("{name}.portable.json"), named.bytes));
        }
    }
    let lock = Lock::new(Index {
        format: LOCK_FORMAT,
        protocol: PROTOCOL_VERSION,
        target: host.into(),
        root_sha256: hash(modules.as_bytes()),
        entries,
    })?;
    let dir = private_tree(&managed, &lock.bindings())?;
    write_immutable(&dir.join("mod.rs"), modules.as_bytes())?;
    for (name, body) in files {
        write_immutable(&dir.join(name), &body)?;
    }
    lock.validate(host)?;
    lock.verify(root, true)?;
    let mut body = serde_json::to_vec_pretty(&lock)?;
    body.push(b'\n');
    if body.len() > MAX_LOCK {
        return Err(invalid("Prebind lock exceeds size limit"));
    }
    let next_lock = (old.as_deref() != Some(body.as_slice()))
        .then(|| write_temp(&lock_path, &body, false))
        .transpose()?;
    let modules_path = managed.join("modules.rs");
    let mut previous_modules = None;
    if profile.aot() {
        let next = aot_modules(&lock, &body);
        let prior = match distribution::read_asset(root, Path::new("modules.rs"), MAX_SOURCE) {
            Ok(bytes) => Some(bytes),
            Err(err) if err.kind() == ErrorKind::NotFound => None,
            Err(err) => return Err(err),
        };
        if prior.as_deref() != Some(next.as_bytes()) {
            let temp = write_temp(&modules_path, next.as_bytes(), false)?;
            publish(temp, &modules_path, prior.is_some())?;
            previous_modules = Some(prior);
        }
    }
    if let Some(temp) = next_lock {
        if let Err(error) = publish(temp, &lock_path, old.is_some()) {
            match previous_modules {
                Some(Some(prior)) => publish(
                    write_temp(&modules_path, &prior, false)?,
                    &modules_path,
                    true,
                )?,
                Some(None) => fs::remove_file(&modules_path)?,
                None => {}
            }
            return Err(error);
        }
    }
    println!("installed={}", lock.index.entries.len());
    println!("generation={}", lock.generation);
    Ok(())
}

fn publish(temp: tempfile::NamedTempFile, path: &Path, replace: bool) -> io::Result<()> {
    if replace {
        temp.persist(path)
    } else {
        temp.persist_noclobber(path)
    }
    .map(|_| ())
    .map_err(|error| error.error)
}

fn require_portable(profile: Profile, configured: &[Configured]) -> io::Result<()> {
    if profile.aot() {
        if let Some(provider) = configured.iter().find(|entry| entry.named.is_none()) {
            return Err(invalid(format!(
                "provider {} requires a named portable contract for the {} SDK profile",
                provider.name,
                profile.name()
            )));
        }
    } else if let Some(provider) = configured
        .iter()
        .find(|entry| entry.bundle_sha256.is_some())
    {
        return Err(invalid(format!(
            "provider {} is bundled, which requires the lite or micro SDK profile; the standard registry cannot verify companions",
            provider.name
        )));
    }
    Ok(())
}

fn generate_named(profile: Profile, named: &Named) -> io::Result<String> {
    if profile.aot() {
        named.artifact.generate_lite()
    } else {
        named.artifact.generate()
    }
}

fn aot_modules(lock: &Lock, bytes: &[u8]) -> String {
    use std::fmt::Write as _;
    let mut modules = String::new();
    let digest = hash(bytes);
    for entry in &lock.index.entries {
        let name = &entry.name;
        let generation = &lock.generation;
        let client = format!("{}Client", entry.api);
        writeln!(modules, "pub mod {name} {{").expect("write to String");
        writeln!(
            modules,
            "    include!(\"bindings/{generation}/{name}.rs\");"
        )
        .expect("write to String");
        match &entry.bundle_sha256 {
            Some(bundle_pin) => writeln!(
                modules,
                "    ::prebind::__aot_session!({client}, {:?}, {:?}, {:?}, {:?}, {:?});",
                entry.path, entry.sha256, digest, bundle_pin, lock.index.target
            )
            .expect("write to String"),
            None => writeln!(
                modules,
                "    ::prebind::__aot_session!({client}, {:?}, {:?}, {:?});",
                entry.path, entry.sha256, digest
            )
            .expect("write to String"),
        }
        writeln!(modules, "}}").expect("write to String");
        for alias in &entry.aliases {
            writeln!(modules, "pub use self::{name} as {alias};").expect("write to String");
        }
    }
    modules
}

pub fn doctor(manifest: &Path) -> io::Result<()> {
    let host = current_host()?;
    let bun = build::tool("bun", "BUN").arg("--version").output();
    let bun = bun
        .ok()
        .filter(|output| output.status.success())
        .and_then(|output| String::from_utf8(output.stdout).ok())
        .map(|version| version.trim().to_owned())
        .unwrap_or_else(|| "unavailable".into());
    println!("host={host}\nprotocol={PROTOCOL_VERSION}\nbun={bun}");
    let project = Project::open(manifest)?;
    let lock = check_open(&project, &host)?;
    if let Some(lock) = lock {
        println!("installation=verified\ngeneration={}", lock.generation);
    } else {
        println!("installation=not configured");
    }
    Ok(())
}

#[derive(Debug)]
struct Stale(String);

impl std::fmt::Display for Stale {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for Stale {}

fn stale(message: impl Into<String>) -> io::Error {
    io::Error::new(ErrorKind::InvalidData, Stale(message.into()))
}

pub(crate) fn ensure(manifest: &Path) -> io::Result<()> {
    let host = current_host()?;
    let project = Project::open(manifest)?;
    ensure_open(&project, &host).map(|_| ())
}

pub(crate) fn ensure_open(project: &Project, host: &str) -> io::Result<Option<Lock>> {
    match check_open(project, host) {
        Ok(lock) => Ok(lock),
        Err(error) if error.get_ref().is_some_and(|detail| detail.is::<Stale>()) => {
            install_open(project, host)?;
            check_open(project, host)
        }
        Err(error) => Err(error),
    }
}

pub(crate) fn check_open(project: &Project, host: &str) -> io::Result<Option<Lock>> {
    let mut cache = None;
    let configured = configuration(project, host, &mut cache)?;
    let root = &project.root;
    let Some(configured) = configured else {
        match fs::symlink_metadata(root.join(".prebind/prebind.lock")) {
            Ok(_) => {
                return Err(invalid(
                    "installed lock exists but metadata has no Prebind providers",
                ))
            }
            Err(error) if error.kind() == ErrorKind::NotFound => {}
            Err(error) => return Err(error),
        }
        return Ok(None);
    };
    let profile = project.profile()?;
    require_portable(profile, &configured)?;
    if !cache::exists(&root.join(".prebind/prebind.lock"))? {
        return Err(stale(
            "NotFound: no Prebind installation; run cargo prebind install",
        ));
    }
    let lock = Lock::read(root, host)?;
    let contracts = lock.verify(root, true)?;
    if lock.index.entries.len() != configured.len() {
        return Err(stale("installed names differ from package metadata"));
    }
    for (entry, provider) in lock.index.entries.iter().zip(&configured) {
        if entry.name != provider.name
            || entry.version != provider.version
            || entry.api != provider.api
            || entry.sha256 != provider.pin
            || entry.bundle_sha256 != provider.bundle_sha256
            || entry.aliases != provider.aliases
            || entry.contract_sha256.as_deref()
                != provider.named.as_ref().map(|named| named.sha256.as_str())
        {
            return Err(stale(format!("stale installation for {}", provider.name)));
        }
    }
    for ((contract, entry), provider) in contracts
        .into_iter()
        .zip(&lock.index.entries)
        .zip(configured)
    {
        let source = if let Some(named) = &provider.named {
            if named.artifact.contract()? != contract {
                return Err(stale(format!(
                    "installed wire schema differs from portable contract for {}",
                    entry.name
                )));
            }
            generate_named(profile, named)?
        } else {
            import::generate(contract, &entry.api)?
        };
        if hash(source.as_bytes()) != entry.source_sha256 {
            return Err(stale(format!(
                "generated bindings are stale for {}",
                entry.name
            )));
        }
    }
    if profile.aot() {
        let raw = distribution::read_asset(root, Path::new("prebind.lock"), MAX_LOCK)?;
        let actual = distribution::read_asset(root, Path::new("modules.rs"), MAX_SOURCE)?;
        if actual != aot_modules(&lock, &raw).as_bytes() {
            return Err(invalid("installed AOT modules differ from locked bindings"));
        }
    }
    Ok(Some(lock))
}

pub(crate) fn current_host() -> io::Result<String> {
    let host = build::host()?;
    if host != distribution::TARGET {
        return Err(invalid("builder target differs from rustc host"));
    }
    Ok(host)
}

pub(crate) fn private_tree(root: &Path, relative: &Path) -> io::Result<PathBuf> {
    let mut path = root.to_path_buf();
    for component in relative.components() {
        let std::path::Component::Normal(name) = component else {
            return Err(invalid("invalid managed path"));
        };
        path.push(name);
        create_private_dir(&path)?;
        let info = fs::symlink_metadata(&path)?;
        if !info.is_dir() || build::symlink(&info) {
            return Err(invalid("managed directory must not be a symlink"));
        }
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            if info.permissions().mode() & 0o077 != 0 {
                return Err(invalid(
                    "managed directory must be accessible only to its owner",
                ));
            }
        }
    }
    Ok(path)
}

pub(crate) fn create_private_dir(path: &Path) -> io::Result<()> {
    let create = fs::DirBuilder::new();
    #[cfg(unix)]
    let create = {
        use std::os::unix::fs::DirBuilderExt;
        let mut create = create;
        create.mode(0o700);
        create
    };
    match create.create(path) {
        Ok(()) => Ok(()),
        Err(error) if error.kind() == ErrorKind::AlreadyExists => Ok(()),
        Err(error) => Err(error),
    }
}

fn write_temp(path: &Path, body: &[u8], immutable: bool) -> io::Result<tempfile::NamedTempFile> {
    let mut temp = tempfile::NamedTempFile::new_in(path.parent().expect("managed file parent"))?;
    temp.write_all(body)?;
    temp.flush()?;
    #[cfg(unix)]
    if immutable {
        use std::os::unix::fs::PermissionsExt;
        temp.as_file()
            .set_permissions(fs::Permissions::from_mode(0o400))?;
    }
    #[cfg(not(unix))]
    let _ = immutable;
    temp.as_file().sync_all()?;
    Ok(temp)
}

pub(crate) fn write_immutable(path: &Path, body: &[u8]) -> io::Result<()> {
    match write_temp(path, body, true)?.persist_noclobber(path) {
        Ok(_) => Ok(()),
        Err(e) if e.error.kind() == ErrorKind::AlreadyExists => {
            if cache::read_bounded(path, body.len())? == body {
                Ok(())
            } else {
                Err(invalid(
                    "immutable generation file does not match expected contents",
                ))
            }
        }
        Err(e) => Err(e.error),
    }
}

fn copy_companion(source: &Path, dest: &Path, pin: &str) -> io::Result<()> {
    let cap = prebind::provider_bundle::MAX_COMPANION_BYTES as u64;
    let mut temporary =
        tempfile::NamedTempFile::new_in(dest.parent().expect("destination parent"))?;
    let mut input = fs::File::open(source)?.take(cap + 1);
    let written = io::copy(&mut input, temporary.as_file_mut())?;
    if written > cap {
        return Err(invalid("bundle companion exceeds the 256 MiB size limit"));
    }
    temporary.flush()?;
    if prebind::digest(temporary.path())? != pin {
        return Err(invalid("bundle companion digest mismatch while staging"));
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        temporary
            .as_file()
            .set_permissions(fs::Permissions::from_mode(0o400))?;
    }
    temporary.as_file().sync_all()?;
    temporary
        .persist_noclobber(dest)
        .map(|_| ())
        .map_err(|error| error.error)
}

/// Stage a bundled provider into its content-keyed artifact directory as one
/// atomic publish: the tree is assembled in a private sibling temporary
/// directory, verified against the pinned manifest, and then renamed into
/// place. Existing directories are never repaired or deleted in place; a
/// directory that already exists must validate exactly against the pins.
fn stage_bundle(
    source: &Path,
    destination: &Path,
    pin: &str,
    bundle_pin: &str,
    host: &str,
) -> io::Result<()> {
    use prebind::provider_bundle::{Bundle, FILE_NAME, MAX_MANIFEST};
    let final_dir = destination.parent().expect("bundle artifact parent");
    let stage_parent = final_dir.parent().expect("bundle artifact grandparent");
    let exe_name = destination.file_name().expect("bundle artifact name");
    let source_dir = source
        .parent()
        .ok_or_else(|| invalid("provider source has no parent directory"))?;
    let manifest_source = build::regular_file(&source_dir.join(FILE_NAME))?;
    let bundle = Bundle::load(&manifest_source, bundle_pin)?;
    if bundle.target() != host || bundle.executable_sha256() != pin {
        return Err(invalid(
            "provider bundle does not match the host target and executable pin",
        ));
    }
    let validate_published = || -> io::Result<()> {
        cache::check_private(final_dir)?;
        let loaded = Bundle::load(&final_dir.join(FILE_NAME), bundle_pin)?;
        if loaded.target() != host || loaded.executable_sha256() != pin {
            return Err(invalid("published bundle identity mismatch"));
        }
        loaded.verify_directory(destination)
    };
    match fs::symlink_metadata(final_dir) {
        Ok(_) => {
            return validate_published().map_err(|error| {
                invalid(format!(
                    "existing bundled artifact directory is invalid: {error}"
                ))
            });
        }
        Err(error) if error.kind() == ErrorKind::NotFound => {}
        Err(error) => return Err(error),
    }
    let temp = cache::private_temp(stage_parent, ".bundle-")?;
    build::copy_pinned(source, &temp.path().join(exe_name), pin)?;
    let mut bytes = Vec::new();
    fs::File::open(&manifest_source)?
        .take((MAX_MANIFEST + 1) as u64)
        .read_to_end(&mut bytes)?;
    if bytes.len() > MAX_MANIFEST {
        return Err(invalid("bundle manifest exceeds the size limit"));
    }
    let staged_manifest = temp.path().join(FILE_NAME);
    write_immutable(&staged_manifest, &bytes)?;
    let bundle = Bundle::load(&staged_manifest, bundle_pin)?;
    for companion in bundle.companions() {
        let companion_source = build::regular_file(&source_dir.join(companion.name()))?;
        copy_companion(
            &companion_source,
            &temp.path().join(companion.name()),
            companion.sha256(),
        )?;
    }
    bundle.verify_directory(&temp.path().join(exe_name))?;
    match fs::rename(temp.path(), final_dir) {
        Ok(()) => Ok(()),
        // The rename fails when a concurrent install won the race (or the
        // directory otherwise appeared); accept it only if it is exactly the
        // pinned tree, and never repair or replace anything in place.
        Err(_) => validate_published().map_err(|error| {
            invalid(format!(
                "could not publish the bundled artifact directory and the existing one is invalid: {error}"
            ))
        }),
    }
    // The temporary directory either moved to its final name or is removed
    // here by the TempDir drop; a failed publish never leaves partial
    // content at the artifact path itself.
}
