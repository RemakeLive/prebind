use std::env;
use std::ffi::{OsStr, OsString};
use std::fs::{self, File, OpenOptions};
use std::io::{self, ErrorKind, Read, Seek, SeekFrom, Write};
use std::path::{Component, Path, PathBuf};

use prebind::distribution::{self, hash, MAX_SOURCE};
use sha2::{Digest, Sha256};

use crate::{
    build,
    install::{self, Named},
    invalid, usage,
};

pub(crate) const MAX_EXE: u64 = 128 * 1024 * 1024;
const MAX_ENTRIES: usize = 4096;
const CONTRACT: &str = "contract.json";
const PROVIDER: &str = if cfg!(windows) {
    "provider.exe"
} else {
    "provider"
};

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Key {
    pub contract: String,
    pub provider: String,
}

impl Key {
    pub(crate) fn new(contract: &str, provider: &str) -> io::Result<Self> {
        Ok(Self {
            contract: pin(contract)?,
            provider: pin(provider)?,
        })
    }
}

fn pin(value: &str) -> io::Result<String> {
    if !distribution::valid_pin(value) {
        return Err(invalid("expected a SHA-256 digest"));
    }
    Ok(value.to_ascii_lowercase())
}

pub(crate) struct Cache {
    host: PathBuf,
    _lock: File,
}

impl Cache {
    pub(crate) fn open(host: &str) -> io::Result<Self> {
        Self::open_with(host, false)
    }

    pub(crate) fn open_read_only(host: &str) -> io::Result<Self> {
        Self::open_with(host, true)
    }

    fn open_with(host: &str, read_only: bool) -> io::Result<Self> {
        if host != distribution::TARGET {
            return Err(invalid("cache target differs from the builder host"));
        }
        let root = cache_root()?;
        let root = absolute_tree(&root, !read_only)?;
        check_private(&root)?;
        let (lock, host) = if read_only {
            let lock = read_lock(&root.join(".lock"))?;
            let host = root.join(host);
            check_private(&host)?;
            (lock, host)
        } else {
            let lock = lock(&root.join(".lock"))?;
            let host = install::private_tree(&root, Path::new(host))?;
            (lock, host)
        };
        Ok(Self { host, _lock: lock })
    }

    fn path(&self, key: &Key) -> PathBuf {
        self.host.join(&key.contract).join(&key.provider)
    }

    pub(crate) fn read(&self, key: &Key) -> io::Result<(Named, PathBuf)> {
        let path = self.path(key);
        check_private(&self.host.join(&key.contract))?;
        check_private(&path)?;
        let named = Named::read(&path.join(CONTRACT), Some(&key.contract))?;
        let provider = verify_executable(&path.join(PROVIDER), &key.provider)?;
        let sources = sources(&named)?;
        for (filename, source) in &sources {
            let bytes = read_bounded(&path.join(filename), MAX_SOURCE)?;
            if &bytes != source {
                return Err(invalid(
                    "cached bindings differ from deterministic generation",
                ));
            }
        }
        check_private(&path.join("refs"))?;
        for (i, entry) in fs::read_dir(&path)?.enumerate() {
            let filename = entry?.file_name();
            if i >= 5
                || !(filename == CONTRACT
                    || filename == PROVIDER
                    || filename == "refs"
                    || sources.iter().any(|(name, _)| filename == name.as_str()))
            {
                return Err(invalid("unexpected file in immutable cache entry"));
            }
        }
        Ok((named, provider))
    }

    pub(crate) fn put(&self, named: &Named, provider: &Path, pin: &str) -> io::Result<Key> {
        let key = Key::new(&named.sha256, pin)?;
        let source = sources(named)?;
        let provider = verify_executable(provider, &key.provider)?;
        let path = self.path(&key);
        if exists(&path)? {
            self.read(&key)?;
            return Ok(key);
        }
        let parent = install::private_tree(&self.host, Path::new(&key.contract))?;
        let temp = private_temp(&parent, ".put-")?;
        check_private(temp.path())?;
        install::private_tree(temp.path(), Path::new("refs"))?;
        install::write_immutable(&temp.path().join(CONTRACT), &named.bytes)?;
        for (filename, source) in source {
            install::write_immutable(&temp.path().join(filename), &source)?;
        }
        let destination = temp.path().join(PROVIDER);
        let mut file = tempfile::NamedTempFile::new_in(temp.path())?;
        let count = io::copy(&mut File::open(provider)?.take(MAX_EXE + 1), &mut file)?;
        if count > MAX_EXE {
            return Err(invalid("provider exceeds 128 MiB"));
        }
        file.flush()?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            file.as_file()
                .set_permissions(fs::Permissions::from_mode(0o500))?;
        }
        #[cfg(windows)]
        {
            let mut permissions = file.as_file().metadata()?.permissions();
            permissions.set_readonly(true);
            file.as_file().set_permissions(permissions)?;
        }
        file.as_file().sync_all()?;
        verify_executable(file.path(), &key.provider)?;
        file.persist_noclobber(&destination)
            .map_err(|error| error.error)?;
        fs::rename(temp.path(), &path)?;
        Ok(key)
    }

    pub(crate) fn claim(&self, key: &Key, project: &Path) -> io::Result<bool> {
        let refs = self.path(key).join("refs");
        check_private(&refs)?;
        let reference = refs.join(project_id(project));
        let new = !exists(&reference)?;
        install::write_immutable(&reference, b"configured\n")?;
        Ok(new)
    }

    pub(crate) fn release(&self, key: &Key, project: &Path) -> io::Result<()> {
        let path = self.path(key);
        if !exists(&path)? {
            return Ok(());
        }
        let refs = path.join("refs");
        check_private(&refs)?;
        let reference = refs.join(project_id(project));
        if exists(&reference)? {
            build::regular_file(&reference)?;
            remove_file(&reference)?;
        }
        Ok(())
    }

    fn remove(&self, key: &Key, apply: bool) -> io::Result<()> {
        let path = self.path(key);
        self.read(key)?;
        if fs::read_dir(path.join("refs"))?
            .next()
            .transpose()?
            .is_some()
        {
            return Err(invalid("cached entry is referenced by a project"));
        }
        if apply {
            let trash = private_temp(path.parent().unwrap(), ".remove-")?;
            let isolated = trash.path().join("entry");
            fs::rename(&path, &isolated)?;
            #[cfg(windows)]
            for entry in fs::read_dir(&isolated)? {
                let entry = entry?;
                if entry.file_type()?.is_file() {
                    writable(&entry.path())?;
                }
            }
            trash.close()?;
        }
        println!(
            "{} {} {}",
            if apply { "removed" } else { "would remove" },
            key.contract,
            key.provider
        );
        Ok(())
    }

    fn list(&self) -> io::Result<()> {
        let mut keys = Vec::new();
        for contract in dirs(&self.host)? {
            for provider in dirs(&self.host.join(&contract))? {
                if keys.len() == MAX_ENTRIES {
                    return Err(invalid("too many cache entries to list"));
                }
                keys.push(Key::new(&contract, &provider)?);
            }
        }
        for key in keys {
            let (named, _) = self.read(&key)?;
            println!(
                "{} {} {} v{}",
                key.contract, key.provider, named.artifact.name, named.artifact.version
            );
        }
        Ok(())
    }
}

fn dirs(root: &Path) -> io::Result<Vec<String>> {
    check_private(root)?;
    let mut dirs = Vec::new();
    for (i, entry) in fs::read_dir(root)?.enumerate() {
        if i == MAX_ENTRIES {
            return Err(invalid("too many cache directory entries to list"));
        }
        let entry = entry?;
        if let Ok(name) = entry.file_name().into_string() {
            if distribution::valid_pin(&name) && name == name.to_ascii_lowercase() {
                check_private(&entry.path())?;
                dirs.push(name);
            }
        }
    }
    dirs.sort_unstable();
    Ok(dirs)
}

pub(crate) fn private_temp(parent: &Path, prefix: &str) -> io::Result<tempfile::TempDir> {
    let mut builder = tempfile::Builder::new();
    builder.prefix(prefix);
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        builder.permissions(fs::Permissions::from_mode(0o700));
    }
    builder.tempdir_in(parent)
}

pub(crate) fn cache_root() -> io::Result<PathBuf> {
    if let Some(root) = env::var_os("PREBIND_CACHE_DIR") {
        return Ok(root.into());
    }
    #[cfg(windows)]
    let base = env::var_os("LOCALAPPDATA").map(PathBuf::from);
    #[cfg(not(windows))]
    let base = env::var_os("XDG_CACHE_HOME")
        .filter(|path| !path.is_empty())
        .map(PathBuf::from)
        .or_else(|| env::var_os("HOME").map(|home| PathBuf::from(home).join(".cache")));
    base.map(|base| base.join("prebind"))
        .ok_or_else(|| invalid("no per-user cache directory configured"))
}

pub(crate) fn absolute_tree(path: &Path, create: bool) -> io::Result<PathBuf> {
    if !path.is_absolute() || path.parent().is_none() {
        return Err(invalid("cache directory must be an absolute non-root path"));
    }
    let mut current = PathBuf::new();
    for component in path.components() {
        match component {
            Component::Prefix(_) | Component::RootDir => current.push(component),
            Component::Normal(name) => {
                if create {
                    let next = current.join(name);
                    if !exists(&next)? {
                        install::create_private_dir(&next)?;
                    }
                }
                current.push(name);
                let info = fs::symlink_metadata(&current)?;
                if !info.is_dir() || build::symlink(&info) {
                    return Err(invalid("cache path must not contain symlink directories"));
                }
            }
            _ => return Err(invalid("invalid cache directory path")),
        }
    }
    current.canonicalize()
}

pub(crate) fn check_private(path: &Path) -> io::Result<()> {
    absolute_tree(path, false)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        if fs::symlink_metadata(path)?.permissions().mode() & 0o077 != 0 {
            return Err(invalid(
                "cache directory must be accessible only to its owner",
            ));
        }
    }
    Ok(())
}

pub(crate) fn lock(path: &Path) -> io::Result<File> {
    if exists(path)? {
        build::regular_file(path)?;
    }
    let mut options = OpenOptions::new();
    options.read(true).write(true).create(true).truncate(false);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    let file = options.open(path)?;
    build::regular_file(path)?;
    file.lock()?;
    Ok(file)
}

pub(crate) fn read_lock(path: &Path) -> io::Result<File> {
    let file = File::open(build::regular_file(path)?)?;
    file.lock_shared()?;
    Ok(file)
}

fn project_id(manifest: &Path) -> String {
    hash(manifest.as_os_str().as_encoded_bytes())
}

#[cfg(windows)]
#[allow(clippy::permissions_set_readonly_false)]
fn writable(path: &Path) -> io::Result<()> {
    let mut permissions = fs::metadata(path)?.permissions();
    permissions.set_readonly(false);
    fs::set_permissions(path, permissions)
}

fn remove_file(path: &Path) -> io::Result<()> {
    #[cfg(windows)]
    writable(path)?;
    fs::remove_file(path)
}

pub(crate) fn exists(path: &Path) -> io::Result<bool> {
    match fs::symlink_metadata(path) {
        Ok(_) => Ok(true),
        Err(error) if error.kind() == ErrorKind::NotFound => Ok(false),
        Err(error) => Err(error),
    }
}

pub(crate) fn read_bounded(path: &Path, limit: usize) -> io::Result<Vec<u8>> {
    let mut data = Vec::new();
    File::open(build::regular_file(path)?)?
        .take(limit as u64 + 1)
        .read_to_end(&mut data)?;
    if data.len() > limit {
        return Err(invalid("file exceeds size limit"));
    }
    Ok(data)
}

fn sources(named: &Named) -> io::Result<[(String, Vec<u8>); 2]> {
    let standard = named.artifact.generate()?.into_bytes();
    let lite = named.artifact.generate_lite()?.into_bytes();
    if standard.len() > MAX_SOURCE || lite.len() > MAX_SOURCE {
        return Err(invalid("cached binding source exceeds size limit"));
    }
    Ok([
        (format!("{}.rs", hash(&standard)), standard),
        (format!("{}.lite.rs", hash(&lite)), lite),
    ])
}

pub(crate) fn verify_executable(path: &Path, pin: &str) -> io::Result<PathBuf> {
    let path = build::regular_file(path)?;
    let mut file = File::open(&path)?;
    if file.metadata()?.len() > MAX_EXE {
        return Err(invalid("provider exceeds 128 MiB"));
    }
    executable_header(&mut file)?;
    file.rewind()?;
    let mut digest = Sha256::new();
    let bytes = io::copy(&mut file.take(MAX_EXE + 1), &mut digest)?;
    if bytes > MAX_EXE {
        return Err(invalid("provider exceeds 128 MiB"));
    }
    if format!("{:x}", digest.finalize()) != pin {
        return Err(io::Error::new(
            ErrorKind::PermissionDenied,
            "cached provider pin mismatch",
        ));
    }
    Ok(path)
}

fn executable_header(file: &mut File) -> io::Result<()> {
    let machine = match env::consts::ARCH {
        "x86_64" => (62, 0x8664_u16),
        "aarch64" => (183, 0xaa64_u16),
        _ => {
            return Err(invalid(
                "cache executable checks support x86-64 and AArch64 only",
            ))
        }
    };
    let mut header = [0; 64];
    file.read_exact(&mut header)?;
    let invalid_host = match env::consts::OS {
        "linux" => {
            &header[..4] != b"\x7fELF"
                || header[4..7] != [2, 1, 1]
                || !matches!(u16::from_le_bytes([header[16], header[17]]), 2 | 3)
                || u16::from_le_bytes([header[18], header[19]]) != machine.0
        }
        "windows" => {
            if &header[..2] != b"MZ" {
                return Err(invalid("expected a Windows provider executable"));
            }
            let offset = u32::from_le_bytes(header[60..64].try_into().expect("PE offset"));
            if !(64..1024 * 1024).contains(&offset) {
                return Err(invalid("invalid PE header offset"));
            }
            file.seek(SeekFrom::Start(u64::from(offset)))?;
            let mut pe = [0; 24];
            file.read_exact(&mut pe)?;
            let flags = u16::from_le_bytes([pe[22], pe[23]]);
            &pe[..4] != b"PE\0\0"
                || u16::from_le_bytes([pe[4], pe[5]]) != machine.1
                || flags & 0x0002 == 0
                || flags & 0x2000 != 0
        }
        _ => {
            return Err(invalid(
                "cache executable checks support Linux and Windows only",
            ))
        }
    };
    if invalid_host {
        return Err(invalid(
            "provider executable does not match the host architecture and format",
        ));
    }
    Ok(())
}

pub(crate) fn word(value: &OsStr) -> io::Result<&str> {
    value.to_str().ok_or_else(usage)
}

pub(crate) fn run(args: &[OsString]) -> io::Result<()> {
    let host = install::current_host()?;
    let pwd = env::current_dir()?;
    match args {
        [cmd, contract, exe, pin] if cmd == "put" => {
            let named = Named::read(&pwd.join(contract), None)?;
            let key = Cache::open(&host)?.put(&named, &pwd.join(exe), word(pin)?)?;
            print_key(&key, &host);
            Ok(())
        }
        [cmd] if cmd == "list" => Cache::open(&host)?.list(),
        [cmd, contract, provider, args @ ..] if cmd == "remove" => {
            let apply = match args {
                [] => false,
                [flag] if flag == "--apply" => true,
                _ => return Err(usage()),
            };
            let key = Key::new(word(contract)?, word(provider)?)?;
            Cache::open(&host)?.remove(&key, apply)
        }
        _ => Err(usage()),
    }
}

pub(crate) fn print_key(key: &Key, host: &str) {
    println!(
        "target={host}\ncontract_sha256={}\nprovider_sha256={}",
        key.contract, key.provider
    );
}
