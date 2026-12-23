use std::env;
use std::fs::{self, File, Metadata};
use std::io::{ErrorKind, Read};
use std::path::{Path, PathBuf};
use std::time::Duration;

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::contract::invalid;
use crate::{Contract, Result, MAX_FRAME, PROTOCOL_VERSION};

pub const TARGET: &str = env!("PREBIND_SDK_TARGET");
pub const LOCK_FORMAT: u32 = 1;
pub const MAX_INSTALLS: usize = 32;
pub const MAX_LOCK: usize = 128 * 1024;
pub const MAX_SOURCE: usize = 2 * MAX_FRAME;

#[doc(hidden)]
pub struct DevSession {
    remote: crate::process::Remote<()>,
    hello: Vec<u8>,
}

impl DevSession {
    pub fn spawn(path: &Path, pin: &str) -> Result<Self> {
        use crate::process::{Packet, Remote};
        let remote = Remote::spawn(path, pin, Duration::from_secs(5), None)?;
        let Packet::Json(hello) = remote.receive()? else {
            return Err(invalid("expected a protocol hello"));
        };
        let crate::transport::Reply::Hello {
            protocol: PROTOCOL_VERSION,
            mut contract,
        } = crate::serde_json::from_slice(&hello)?
        else {
            return Err(invalid("expected a supported protocol hello"));
        };
        contract.normalize()?;
        Ok(Self { remote, hello })
    }

    pub fn hello(&self) -> &[u8] {
        &self.hello
    }

    pub fn healthy(&mut self) -> bool {
        self.remote
            .child
            .as_mut()
            .is_some_and(|child| matches!(child.try_wait(), Ok(None)))
    }

    pub fn exchange(&mut self, request: Vec<u8>) -> Result<Vec<u8>> {
        use crate::process::Packet;
        match self
            .remote
            .exchange_reusing(Packet::Binary(request), Vec::new(), None)
        {
            Ok((Packet::Binary(reply), _)) => Ok(reply),
            result => {
                self.remote.stop(false);
                match result {
                    Err(error) => Err(error),
                    Ok(_) => Err(invalid("expected a typed reply")),
                }
            }
        }
    }
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Lock {
    pub generation: String,
    pub index: Index,
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Index {
    pub format: u32,
    pub protocol: u32,
    pub target: String,
    pub root_sha256: String,
    pub entries: Vec<Installed>,
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Installed {
    pub name: String,
    pub version: u32,
    pub api: String,
    pub path: String,
    pub sha256: String,
    pub schema_sha256: String,
    pub source_sha256: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub contract_sha256: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bundle_sha256: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub aliases: Vec<String>,
}

pub fn hash(bytes: &[u8]) -> String {
    format!("{:x}", Sha256::digest(bytes))
}

pub fn valid_pin(pin: &str) -> bool {
    pin.len() == 64 && pin.bytes().all(|byte| byte.is_ascii_hexdigit())
}

pub fn module_name(name: &str) -> bool {
    name.len() <= 64
        && name.starts_with(|c: char| c.is_ascii_lowercase())
        && name
            .bytes()
            .all(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit() || byte == b'_')
}

pub fn relative_artifact(target: &str, name: &str, pin: &str) -> String {
    let ext = if target.contains("-windows-") {
        ".exe"
    } else {
        ""
    };
    format!("artifacts/{target}/{pin}/{name}-provider{ext}")
}

impl Lock {
    pub fn new(index: Index) -> Result<Self> {
        let generation = hash(&crate::serde_json::to_vec(&index)?);
        Ok(Self { generation, index })
    }

    pub fn validate(&self, target: &str) -> Result<()> {
        let index = &self.index;
        if index.format != LOCK_FORMAT
            || index.protocol != PROTOCOL_VERSION
            || index.target != target
            || !target
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_'))
            || index.entries.len() > MAX_INSTALLS
            || !valid_pin(&index.root_sha256)
            || self.generation != hash(&crate::serde_json::to_vec(index)?)
        {
            return Err(invalid(
                "invalid or stale Prebind lock (format, protocol, target or generation)",
            ));
        }
        let mut previous = "";
        let mut names = std::collections::BTreeSet::new();
        let mut alias_count = 0;
        for entry in &index.entries {
            if !module_name(&entry.name)
                || entry.name.as_str() <= previous
                || entry.version == 0
                || !valid_pin(&entry.sha256)
                || !valid_pin(&entry.schema_sha256)
                || !valid_pin(&entry.source_sha256)
                || entry
                    .contract_sha256
                    .as_deref()
                    .is_some_and(|pin| !valid_pin(pin))
                || entry.bundle_sha256.as_deref().is_some_and(|pin| {
                    !valid_pin(pin) || pin.bytes().any(|byte| byte.is_ascii_uppercase())
                })
                || entry.path
                    != relative_artifact(
                        target,
                        &entry.name,
                        entry.bundle_sha256.as_deref().unwrap_or(&entry.sha256),
                    )
                || !names.insert(entry.name.as_str())
            {
                return Err(invalid("invalid or duplicate Prebind lock entry"));
            }
            alias_count += entry.aliases.len();
            if alias_count > MAX_INSTALLS
                || entry.aliases.windows(2).any(|pair| pair[0] >= pair[1])
                || entry
                    .aliases
                    .iter()
                    .any(|alias| !module_name(alias) || !names.insert(alias))
            {
                return Err(invalid("invalid or colliding Prebind provider alias"));
            }
            previous = &entry.name;
        }
        Ok(())
    }

    pub fn read(root: &Path, target: &str) -> Result<Self> {
        let lock: Self =
            crate::serde_json::from_slice(&read_asset(root, Path::new("prebind.lock"), MAX_LOCK)?)?;
        lock.validate(target)?;
        Ok(lock)
    }

    pub fn bindings(&self) -> PathBuf {
        Path::new("bindings").join(&self.generation)
    }

    pub fn verify(&self, root: &Path, check_artifacts: bool) -> Result<Vec<Contract>> {
        let dir = self.bindings();
        check_asset(
            root,
            &dir.join("mod.rs"),
            MAX_SOURCE,
            &self.index.root_sha256,
        )?;
        let mut contracts = Vec::new();
        for entry in &self.index.entries {
            let schema = check_asset(
                root,
                &dir.join(format!("{}.json", entry.name)),
                MAX_FRAME,
                &entry.schema_sha256,
            )?;
            check_asset(
                root,
                &dir.join(format!("{}.rs", entry.name)),
                MAX_SOURCE,
                &entry.source_sha256,
            )?;
            if let Some(pin) = &entry.contract_sha256 {
                check_asset(
                    root,
                    &dir.join(format!("{}.portable.json", entry.name)),
                    MAX_FRAME,
                    pin,
                )?;
            }
            let mut contract: Contract = crate::serde_json::from_slice(&schema)?;
            contract.normalize()?;
            if contract.name != entry.name || contract.version != entry.version {
                return Err(invalid("installed schema identity does not match lock"));
            }
            let path = asset(root, Path::new(&entry.path))?;
            if check_artifacts {
                if crate::digest(&path)? != entry.sha256 {
                    return Err(invalid(format!(
                        "installed artifact digest mismatch: {}",
                        entry.name
                    )));
                }
                if let Some(bundle_pin) = &entry.bundle_sha256 {
                    let manifest = Path::new(&entry.path)
                        .parent()
                        .ok_or_else(|| invalid("installed artifact path has no parent"))?
                        .join(crate::provider_bundle::FILE_NAME);
                    let manifest = asset(root, &manifest)?;
                    let bundle = crate::provider_bundle::Bundle::load(&manifest, bundle_pin)?;
                    if bundle.target() != self.index.target
                        || bundle.executable_sha256() != entry.sha256
                    {
                        return Err(invalid(format!(
                            "installed bundle identity mismatch: {}",
                            entry.name
                        )));
                    }
                    bundle.verify_directory(&path)?;
                }
            }
            contracts.push(contract);
        }
        Ok(contracts)
    }
}

fn symlink_or_reparse(info: &Metadata) -> bool {
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        if info.file_attributes() & 0x400 != 0 {
            return true;
        }
    }
    info.file_type().is_symlink()
}

fn private_dir(info: &Metadata) -> bool {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        if info.permissions().mode() & 0o077 != 0 {
            return false;
        }
    }
    info.is_dir() && !symlink_or_reparse(info)
}

// `root` is a trusted workspace path; check the managed tree itself component by component.
pub fn asset(root: &Path, relative: &Path) -> Result<PathBuf> {
    let mut path = root.join(".prebind");
    let info = fs::symlink_metadata(&path)?;
    if !private_dir(&info) {
        return Err(invalid(
            "expected a private, non-symlink .prebind directory",
        ));
    }
    let mut components = relative.components().peekable();
    if components.peek().is_none() {
        return Err(invalid("expected a relative Prebind asset path"));
    }
    while let Some(component) = components.next() {
        let std::path::Component::Normal(name) = component else {
            return Err(invalid("expected a relative Prebind asset path"));
        };
        path.push(name);
        let info = fs::symlink_metadata(&path)?;
        let valid = if components.peek().is_none() {
            info.is_file() && !symlink_or_reparse(&info)
        } else {
            private_dir(&info)
        };
        if !valid {
            return Err(invalid(format!(
                "invalid installed asset: {}",
                path.display()
            )));
        }
    }
    Ok(path)
}

pub fn read_asset(root: &Path, relative: &Path, cap: usize) -> Result<Vec<u8>> {
    let mut bytes = Vec::new();
    File::open(asset(root, relative)?)?
        .take(cap as u64 + 1)
        .read_to_end(&mut bytes)?;
    if bytes.len() > cap {
        return Err(invalid("installed file exceeds size limit"));
    }
    Ok(bytes)
}

fn check_asset(root: &Path, path: &Path, cap: usize, expected: &str) -> Result<Vec<u8>> {
    let body = read_asset(root, path, cap)?;
    if hash(&body) != expected {
        return Err(invalid(format!(
            "installed file digest mismatch: {}",
            path.display()
        )));
    }
    Ok(body)
}

/// Call from a consumer's `build.rs` with `CARGO_MANIFEST_DIR`.
/// Tracks immutable bindings selected by the atomic local lock without launching providers.
pub fn installed_bindings(root: &Path) -> Result<()> {
    let target = env::var("TARGET")
        .map_err(|_| invalid("installed_bindings requires a Cargo build script"))?;
    let root = root.canonicalize()?;
    let lock = Lock::read(&root, &target)?;
    lock.verify(&root, false)?;
    let out = env::var_os("OUT_DIR")
        .map(std::path::PathBuf::from)
        .ok_or_else(|| invalid("installed_bindings requires OUT_DIR"))?;
    println!("cargo:rerun-if-env-changed=PREBIND_PACKAGED");
    let packaged = env::var_os("PREBIND_PACKAGED").as_deref() == Some(std::ffi::OsStr::new("1"));
    println!(
        "cargo:rustc-env=PREBIND_BINDING_PACKAGED={}",
        u8::from(packaged)
    );
    if !packaged {
        println!(
            "cargo:rustc-env=PREBIND_BINDING_DEV_ROOT={}",
            directive_path(&root)?
        );
    }
    cargo_path("rerun-if-changed", &root.join(".prebind/prebind.lock"))?;
    let dir = root.join(".prebind").join(lock.bindings());
    cargo_path("rerun-if-changed", &dir.join("mod.rs"))?;
    println!(
        "cargo:rustc-env=PREBIND_BINDING_GENERATION={}",
        lock.generation
    );
    let mut modules = String::new();
    for entry in lock.index.entries {
        let path = dir.join(format!("{}.rs", entry.name));
        cargo_path("rerun-if-changed", &path)?;
        cargo_path(
            "rerun-if-changed",
            &dir.join(format!("{}.json", entry.name)),
        )?;
        if entry.contract_sha256.is_some() {
            cargo_path(
                "rerun-if-changed",
                &dir.join(format!("{}.portable.json", entry.name)),
            )?;
        }
        let validated_api = entry.api.as_str();
        if !validated_api.starts_with(|c: char| c.is_ascii_alphabetic() || c == '_')
            || !validated_api
                .bytes()
                .all(|c| c.is_ascii_alphanumeric() || c == b'_')
        {
            return Err(invalid("invalid Prebind binding API identifier"));
        }
        let wrapper = out.join(format!("prebind-{}.rs", entry.name));
        fs::write(
            &wrapper,
            format!(
                "include!({:?});\n::prebind::__installed_session!({validated_api}Client);\n",
                directive_path(&path)?,
            ),
        )?;
        let name = &entry.name;
        let wrapper = directive_path(&wrapper)?;
        println!("cargo:rustc-env=PREBIND_BINDING_{name}={wrapper}");
        modules.push_str(&format!("pub mod {name} {{ include!({wrapper:?}); }}\n"));
        for alias in entry.aliases {
            modules.push_str(&format!("pub use self::{name} as {alias};\n"));
        }
    }
    let root_module = out.join("prebind-modules.rs");
    fs::write(&root_module, modules)?;
    println!(
        "cargo:rustc-env=PREBIND_BINDING_MODULES={}",
        directive_path(&root_module)?
    );
    Ok(())
}

#[doc(hidden)]
pub fn application_registry(dev_root: Option<&str>, generation: &str) -> Result<crate::Registry> {
    let executable = env::current_exe()?;
    let parent = executable
        .parent()
        .ok_or_else(|| invalid("executable has no parent"))?;
    match fs::symlink_metadata(parent.join(".prebind")) {
        Ok(_) => crate::Registry::installed_for(parent, generation),
        Err(error) if error.kind() == ErrorKind::NotFound => {
            let root = dev_root.ok_or_else(|| {
                invalid("packaged Prebind app requires .prebind beside the executable")
            })?;
            crate::Registry::installed_for(Path::new(root), generation)
        }
        Err(error) => Err(error),
    }
}

fn cargo_path(key: &str, path: &Path) -> Result<()> {
    println!("cargo:{key}={}", directive_path(path)?);
    Ok(())
}

fn directive_path(path: &Path) -> Result<&str> {
    path.to_str()
        .filter(|s| !s.contains(['\n', '\r']))
        .ok_or_else(|| invalid("invalid Cargo directive path"))
}
