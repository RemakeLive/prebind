use std::collections::{BTreeMap, BTreeSet};
use std::fs::{self, File};
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};

use prebind::distribution::{self, Lock};
use prebind::serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::{build, cache, install, invalid};

const FORMAT: u32 = 1;
const INDEX: &str = "bundle.json";
const MAX_INDEX: usize = 512 * 1024;
const MAX_FILES: usize = 256;
const MAX_TOTAL: u64 = 1024 * 1024 * 1024;
pub(super) const MAX_EXE: usize = 128 * 1024 * 1024;

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(crate = "prebind::serde", rename_all = "snake_case")]
pub(super) enum Role {
    Application,
    Provider,
    ProviderManifest,
    ProviderCompanion,
    PrebindLock,
    Binding,
    Schema,
    PortableContract,
    Resource,
    Inventory,
    Sbom,
}

impl Role {
    fn cap(self) -> usize {
        match self {
            Self::Application | Self::Provider => MAX_EXE,
            Self::ProviderManifest => prebind::provider_bundle::MAX_MANIFEST,
            Self::ProviderCompanion => prebind::provider_bundle::MAX_COMPANION_BYTES,
            Self::PrebindLock => distribution::MAX_LOCK,
            Self::Binding => distribution::MAX_SOURCE,
            Self::Schema | Self::PortableContract => prebind::MAX_FRAME,
            Self::Inventory | Self::Sbom => 4 * 1024 * 1024,
            Self::Resource => 16 * 1024 * 1024,
        }
    }

    pub(super) fn executable(self) -> bool {
        matches!(self, Self::Application | Self::Provider)
    }
}

#[derive(Debug, Deserialize, Serialize)]
#[serde(crate = "prebind::serde", deny_unknown_fields)]
pub(super) struct Entry {
    pub path: String,
    pub sha256: String,
    pub bytes: u64,
    pub role: Role,
    pub mode: Option<u32>,
}

#[derive(Debug, Deserialize, Serialize)]
#[serde(crate = "prebind::serde", deny_unknown_fields)]
pub(super) struct Index {
    format: u32,
    pub target: String,
    pub generation: Option<String>,
    pub files: Vec<Entry>,
}

pub(super) struct Stage<'a> {
    pub root: &'a Path,
    pub index: Index,
    total: u64,
}

impl<'a> Stage<'a> {
    pub fn new(root: &'a Path, target: &str, generation: Option<&str>) -> Self {
        Self {
            root,
            index: Index {
                format: FORMAT,
                target: target.into(),
                generation: generation.map(str::to_owned),
                files: Vec::new(),
            },
            total: 0,
        }
    }

    pub fn copy(&mut self, source: &Path, relative: &str, role: Role) -> io::Result<()> {
        let source = build::regular_file(source)?;
        let source = File::open(source)?;
        let metadata = source.metadata()?;
        if metadata.len() > role.cap() as u64 {
            return Err(invalid(format!(
                "package source exceeds size limit: {relative}"
            )));
        }
        let mode = staging_mode(&metadata, role)?;
        self.write(source, relative, role, mode)
    }

    pub fn document(
        &mut self,
        relative: &str,
        role: Role,
        data: &impl Serialize,
    ) -> io::Result<()> {
        let mut body = LimitedJson(Vec::new(), role.cap());
        prebind::serde_json::to_writer_pretty(&mut body, data)?;
        body.write_all(b"\n")?;
        self.write(body.0.as_slice(), relative, role, document_mode())
    }

    fn write(
        &mut self,
        source: impl Read,
        relative: &str,
        role: Role,
        mode: Option<u32>,
    ) -> io::Result<()> {
        let clean = path(relative)?;
        validate_role(relative, role)?;
        if self.index.files.len() >= MAX_FILES {
            return Err(invalid("too many package files"));
        }
        let parent = install::private_tree(self.root, clean.parent().expect("nonempty path"))?;
        let destination = parent.join(clean.file_name().expect("file name"));
        let mut out = File::create_new(destination)?;
        let cap = (role.cap() as u64).min(MAX_TOTAL - self.total);
        let (bytes, digest) = digest(source, cap, &mut out)?;
        out.flush()?;
        set_mode(&out, mode)?;
        self.total += bytes;
        self.index.files.push(Entry {
            path: relative.into(),
            sha256: digest,
            bytes,
            role,
            mode,
        });
        Ok(())
    }

    pub fn finish(mut self) -> io::Result<String> {
        self.index.files.sort_by(|a, b| a.path.cmp(&b.path));
        let mut body = LimitedJson(Vec::new(), MAX_INDEX);
        prebind::serde_json::to_writer_pretty(&mut body, &self.index)?;
        body.write_all(b"\n")?;
        File::create_new(self.root.join(INDEX))?.write_all(&body.0)?;
        Ok(distribution::hash(&body.0))
    }
}

struct LimitedJson(Vec<u8>, usize);

impl Write for LimitedJson {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        if bytes.len() > self.1 - self.0.len() {
            return Err(invalid("generated package metadata exceeds size limit"));
        }
        self.0.extend_from_slice(bytes);
        Ok(bytes.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

pub(super) fn path(value: &str) -> io::Result<PathBuf> {
    if value.len() > 768 || value.split('/').count() > 16 {
        return Err(invalid("package path exceeds size or depth limit"));
    }
    let mut result = PathBuf::new();
    for part in value.split('/') {
        let stem = part
            .split('.')
            .next()
            .unwrap_or_default()
            .to_ascii_lowercase();
        let device = ["aux", "con", "nul", "prn", "com0", "lpt0"].contains(&stem.as_str())
            || (stem.len() == 4
                && (stem.starts_with("com") || stem.starts_with("lpt"))
                && stem.as_bytes()[3].is_ascii_digit());
        if part.is_empty()
            || part.len() > 128
            || part.ends_with('.')
            || !part
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.'))
            || device
        {
            return Err(invalid(
                "package paths require portable ASCII names without traversal",
            ));
        }
        result.push(part);
    }
    Ok(result)
}

pub(super) fn portable(path: &Path) -> io::Result<String> {
    let parts = path
        .iter()
        .map(|part| {
            part.to_str()
                .ok_or_else(|| invalid("package path is not UTF-8"))
        })
        .collect::<io::Result<Vec<_>>>()?;
    let value = parts.join("/");
    self::path(&value)?;
    Ok(value)
}

pub(super) fn managed(root: &Path, lock: &Lock) -> io::Result<BTreeMap<String, Role>> {
    let prefix = format!(".prebind/{}", portable(&lock.bindings())?);
    let mut assets = BTreeMap::from([
        (".prebind/prebind.lock".into(), Role::PrebindLock),
        (format!("{prefix}/mod.rs"), Role::Binding),
    ]);
    for entry in &lock.index.entries {
        assets.insert(format!("{prefix}/{}.rs", entry.name), Role::Binding);
        assets.insert(format!("{prefix}/{}.json", entry.name), Role::Schema);
        if entry.contract_sha256.is_some() {
            assets.insert(
                format!("{prefix}/{}.portable.json", entry.name),
                Role::PortableContract,
            );
        }
        assets.insert(format!(".prebind/{}", entry.path), Role::Provider);
        if let Some(bundle_pin) = &entry.bundle_sha256 {
            let directory = Path::new(&entry.path)
                .parent()
                .ok_or_else(|| invalid("locked artifact path has no parent"))?;
            let manifest = directory.join(prebind::provider_bundle::FILE_NAME);
            let staged = distribution::asset(root, &manifest)?;
            let bundle = prebind::provider_bundle::Bundle::load(&staged, bundle_pin)?;
            if bundle.target() != lock.index.target || bundle.executable_sha256() != entry.sha256 {
                return Err(invalid(format!(
                    "locked bundle identity mismatch for {}",
                    entry.name
                )));
            }
            let mut insert = |path: PathBuf, role: Role| -> io::Result<()> {
                let key = format!(".prebind/{}", portable(&path)?);
                if assets.insert(key.clone(), role).is_some() {
                    return Err(invalid(format!("colliding bundled package asset: {key}")));
                }
                Ok(())
            };
            insert(manifest.clone(), Role::ProviderManifest)?;
            for companion in bundle.companions() {
                insert(directory.join(companion.name()), Role::ProviderCompanion)?;
            }
        }
    }
    Ok(assets)
}

pub(super) fn validate_role(path: &str, role: Role) -> io::Result<()> {
    let top = path.split('/').next().expect("relative path");
    let valid = match role {
        Role::Application => {
            !path.contains('/')
                && !matches!(path, INDEX | "inventory.json" | "sbom.cdx.json")
                && !path.starts_with('.')
        }
        Role::Provider => path.starts_with(".prebind/artifacts/"),
        Role::ProviderManifest => {
            path.starts_with(".prebind/artifacts/")
                && path.rsplit('/').next() == Some(prebind::provider_bundle::FILE_NAME)
        }
        Role::ProviderCompanion => path.starts_with(".prebind/artifacts/"),
        Role::PrebindLock => path == ".prebind/prebind.lock",
        Role::Binding | Role::PortableContract | Role::Schema => {
            path.starts_with(".prebind/bindings/")
        }
        Role::Resource => {
            !top.starts_with('.')
                && !matches!(
                    top,
                    "target" | "dist" | INDEX | "inventory.json" | "sbom.cdx.json"
                )
        }
        Role::Inventory => path == "inventory.json",
        Role::Sbom => path == "sbom.cdx.json",
    };
    if !valid {
        return Err(invalid(format!("invalid package role at {path}")));
    }
    Ok(())
}

pub(super) fn verify(root: &Path, pin: &str, host: &str) -> io::Result<Index> {
    if !distribution::valid_pin(pin) {
        return Err(invalid(
            "expected an independently trusted bundle index SHA-256",
        ));
    }
    let body = cache::read_bounded(&root.join(INDEX), MAX_INDEX)?;
    if !distribution::hash(&body).eq_ignore_ascii_case(pin) {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            "package index SHA-256 mismatch",
        ));
    }
    let index: Index = prebind::serde_json::from_slice(&body)?;
    if index.format != FORMAT
        || index.target != host
        || index.files.len() > MAX_FILES
        || index
            .generation
            .as_ref()
            .is_some_and(|generation| !distribution::valid_pin(generation))
    {
        return Err(invalid(
            "unsupported package format, target, generation or file count",
        ));
    }
    let tree = tree(&index)?;
    walk(root, Path::new(""), &tree)?;
    let mut locked_assets = BTreeMap::new();
    for entry in &index.files {
        let file = File::open(build::regular_file(&root.join(path(&entry.path)?))?)?;
        let metadata = file.metadata()?;
        if metadata.len() != entry.bytes {
            return Err(invalid(format!(
                "package file size mismatch: {}",
                entry.path
            )));
        }
        verify_mode(&metadata, entry)?;
        let (bytes, actual) = digest(file, entry.bytes, &mut io::sink())?;
        if bytes != entry.bytes || actual != entry.sha256 {
            return Err(invalid(format!(
                "package file digest mismatch: {}",
                entry.path
            )));
        }
        if entry.role.executable() {
            super::native::imports(&root.join(path(&entry.path)?), host)?;
        }
        if entry.path.starts_with(".prebind/") {
            locked_assets.insert(entry.path.clone(), entry.role);
        }
    }
    if let Some(generation) = &index.generation {
        let lock = Lock::read(root, host)?;
        if &lock.generation != generation || managed(root, &lock)? != locked_assets {
            return Err(invalid(
                "package .prebind files do not match the locked generation",
            ));
        }
        lock.verify(root, true)?;
    } else if !locked_assets.is_empty() {
        return Err(invalid(
            "unexpected Prebind installation in a blank package",
        ));
    }
    Ok(index)
}

fn tree(index: &Index) -> io::Result<BTreeMap<String, bool>> {
    let mut tree = BTreeMap::from([(INDEX.into(), false)]);
    let mut folded = BTreeMap::from([(INDEX.to_owned(), INDEX.to_owned())]);
    let mut previous = "";
    let mut total = 0u64;
    let mut required = BTreeSet::new();
    for entry in &index.files {
        if entry.path.as_str() <= previous
            || entry.bytes > entry.role.cap() as u64
            || !distribution::valid_pin(&entry.sha256)
            || entry.sha256.bytes().any(|byte| byte.is_ascii_uppercase())
        {
            return Err(invalid("invalid, unsorted or duplicate bundle entry"));
        }
        previous = &entry.path;
        total = total
            .checked_add(entry.bytes)
            .filter(|total| *total <= MAX_TOTAL)
            .ok_or_else(|| invalid("package aggregate size limit exceeded"))?;
        let relative = path(&entry.path)?;
        validate_role(&entry.path, entry.role)?;
        let label = match entry.role {
            Role::Application => Some("application"),
            Role::PrebindLock => Some("lock"),
            Role::Inventory => Some("inventory"),
            Role::Sbom => Some("sbom"),
            _ => None,
        };
        if label.is_some_and(|label| !required.insert(label)) {
            return Err(invalid("duplicate required package role"));
        }
        for (depth, path) in relative
            .ancestors()
            .take_while(|path| !path.as_os_str().is_empty())
            .enumerate()
        {
            let name = portable(path)?;
            let directory = depth != 0;
            if tree
                .insert(name.clone(), directory)
                .is_some_and(|old| old != directory || !directory)
                || folded
                    .insert(name.to_ascii_lowercase(), name.clone())
                    .is_some_and(|old| old != name)
            {
                return Err(invalid(
                    "colliding file, directory or case-folded package path",
                ));
            }
        }
    }
    if !["application", "inventory", "sbom"]
        .into_iter()
        .all(|label| required.contains(label))
        || index.generation.is_some() != required.contains("lock")
    {
        return Err(invalid(
            "package is missing a required application or metadata file",
        ));
    }
    Ok(tree)
}

fn walk(root: &Path, relative: &Path, expected: &BTreeMap<String, bool>) -> io::Result<()> {
    for entry in fs::read_dir(root.join(relative))? {
        let entry = entry?;
        let child = relative.join(entry.file_name());
        let key = portable(&child)?;
        let info = fs::symlink_metadata(entry.path())?;
        if build::symlink(&info)
            || expected.get(&key).is_none_or(|&directory| {
                if directory {
                    !info.is_dir()
                } else {
                    !info.is_file()
                }
            })
        {
            return Err(invalid(format!(
                "unexpected package file or directory: {key}"
            )));
        }
        if info.is_dir() {
            walk(root, &child, expected)?;
        }
    }
    Ok(())
}

fn digest(source: impl Read, maximum: u64, out: &mut impl Write) -> io::Result<(u64, String)> {
    let mut digest = Sha256::new();
    let mut reader = source.take(maximum + 1);
    let mut buffer = [0; 32 * 1024];
    let mut total = 0;
    loop {
        let count = reader.read(&mut buffer)?;
        if count == 0 {
            break;
        }
        total += count as u64;
        if total > maximum {
            return Err(invalid("package file exceeds byte or aggregate budget"));
        }
        digest.update(&buffer[..count]);
        out.write_all(&buffer[..count])?;
    }
    Ok((total, format!("{:x}", digest.finalize())))
}

fn staging_mode(metadata: &fs::Metadata, role: Role) -> io::Result<Option<u32>> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        if role.executable()
            || matches!(
                role,
                Role::PrebindLock | Role::Binding | Role::Schema | Role::PortableContract
            )
        {
            let mode = metadata.permissions().mode() & 0o7777;
            if mode & 0o7000 != 0
                || role.executable() != (mode & 0o100 != 0)
                || (!role.executable() && mode & 0o111 != 0)
            {
                return Err(invalid("unsafe package source permissions"));
            }
            return Ok(Some(mode));
        }
    }
    let _ = (metadata, role);
    Ok(document_mode())
}

fn document_mode() -> Option<u32> {
    cfg!(unix).then_some(0o600)
}

fn set_mode(file: &File, mode: Option<u32>) -> io::Result<()> {
    #[cfg(unix)]
    if let Some(mode) = mode {
        use std::os::unix::fs::PermissionsExt;
        return file.set_permissions(fs::Permissions::from_mode(mode));
    }
    let _ = (file, mode);
    Ok(())
}

fn verify_mode(metadata: &fs::Metadata, entry: &Entry) -> io::Result<()> {
    let actual = {
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            Some(metadata.permissions().mode() & 0o7777)
        }
        #[cfg(not(unix))]
        {
            let _ = metadata;
            None
        }
    };
    if actual != entry.mode
        || actual.is_some_and(|mode| {
            mode & 0o7000 != 0
                || if entry.role.executable() {
                    mode & 0o100 == 0
                } else {
                    mode & 0o111 != 0
                }
        })
    {
        return Err(invalid(format!(
            "unexpected package file permissions: {}",
            entry.path
        )));
    }
    Ok(())
}
