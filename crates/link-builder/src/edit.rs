use std::collections::BTreeMap;
use std::ffi::{OsStr, OsString};
use std::fs::{self, File};
use std::io::{self, ErrorKind, Read, Write};
use std::path::{Path, PathBuf};

use link::distribution::MAX_INSTALLS;
use toml_edit::{value, DocumentMut, Item, Table, TableLike};

use crate::{build, install, invalid, usage};

const MAX_MANIFEST: usize = 1024 * 1024;

pub(crate) fn add(args: &[OsString]) -> io::Result<()> {
    let [name, options @ ..] = args else {
        return Err(usage());
    };
    let name = checked_name(name)?;
    let mut options_map = BTreeMap::new();
    for pair in options.chunks(2) {
        let [flag, arg] = pair else {
            return Err(usage());
        };
        let flag = flag.to_str().ok_or_else(usage)?;
        if !matches!(
            flag,
            "--manifest-path" | "--contract" | "--provider" | "--sha256"
        ) || arg.is_empty()
            || options_map.insert(flag, arg).is_some()
        {
            return Err(usage());
        }
    }
    let get = |flag| options_map.get(flag).copied().ok_or_else(usage);
    let host = install::current_host()?;
    let pwd = std::env::current_dir()?;
    let named = install::Named::read(&pwd.join(get("--contract")?), None)?;
    if named.artifact.name != name {
        return Err(invalid(
            "portable contract name does not match requested provider",
        ));
    }
    let (provider, pin) = install::verify_provider(
        &pwd.join(get("--provider")?),
        get("--sha256")?.to_str().ok_or_else(usage)?,
        name,
    )?;
    let mut manifest = Manifest::read(&pwd.join(get("--manifest-path")?))?;
    let root = manifest.path.parent().expect("absolute manifest path");
    let contract_path = manifest_path(root, &named.path)?;
    let provider_path = manifest_path(root, &provider)?;
    let version = i64::from(named.artifact.version);
    let api = named.artifact.api.as_str();
    let link = link_item(&mut manifest.document, true)?
        .as_table_like_mut()
        .expect("checked table");
    let mut target = Table::new();
    target.insert("path", value(provider_path));
    target.insert("sha256", value(pin));
    if let Some(entry) = link.get_mut(name) {
        let entry = entry
            .as_table_like_mut()
            .ok_or_else(|| invalid("existing provider entry is not a table"))?;
        let same_contract = entry
            .get("contract_sha256")
            .and_then(Item::as_str)
            .is_some_and(|pin| pin.eq_ignore_ascii_case(&named.sha256))
            && entry
                .get("contract")
                .and_then(Item::as_str)
                .is_some_and(|path| {
                    build::regular_file(&root.join(path)).is_ok_and(|actual| actual == named.path)
                });
        if entry.get("version").and_then(Item::as_integer) != Some(version)
            || entry.get("api").and_then(Item::as_str) != Some(api)
            || !same_contract
        {
            return Err(invalid(
                "existing provider metadata differs; remove it explicitly before replacing",
            ));
        }
        let targets = child(entry, "targets", false)?
            .as_table_like_mut()
            .expect("checked table");
        if targets.contains_key(&host) {
            return Err(io::Error::new(
                ErrorKind::AlreadyExists,
                format!("target {host} is already configured for {name}"),
            ));
        }
        targets.insert(&host, Item::Table(target));
    } else {
        if link.len() >= MAX_INSTALLS {
            return Err(invalid("expected at most 32 Link providers"));
        }
        let mut targets = Table::new();
        targets.set_implicit(true);
        targets.insert(&host, Item::Table(target));
        let mut entry = Table::new();
        entry.insert("version", value(version));
        entry.insert("api", value(api));
        entry.insert("contract", value(contract_path));
        entry.insert("contract_sha256", value(named.sha256));
        entry.insert("targets", Item::Table(targets));
        link.insert(name, Item::Table(entry));
    }
    manifest.save()?;
    println!("configured={name}\ntarget={host}");
    Ok(())
}

pub(crate) fn remove(name: &OsStr, path: &Path) -> io::Result<()> {
    let name = checked_name(name)?;
    let mut manifest = Manifest::read(&std::env::current_dir()?.join(path))?;
    let item = link_item(&mut manifest.document, false)?;
    let table = item.as_table_like_mut().expect("checked table");
    match table.get(name) {
        Some(entry) if entry.is_table_like() => {}
        Some(_) => return Err(invalid("configured provider is not a table")),
        None => {
            return Err(io::Error::new(
                ErrorKind::NotFound,
                format!("no configured provider named {name}"),
            ))
        }
    }
    table.remove(name);
    if table.is_empty() {
        if let Some(table) = item.as_table_mut() {
            table.set_implicit(false);
            table.set_dotted(false);
        }
    }
    manifest.save()?;
    println!("removed={name}");
    Ok(())
}

fn checked_name(value: &OsStr) -> io::Result<&str> {
    let name = value.to_str().ok_or_else(usage)?;
    install::module_name(name)?;
    Ok(name)
}

fn manifest_path<'a>(root: &Path, path: &'a Path) -> io::Result<&'a str> {
    path.strip_prefix(root)
        .unwrap_or(path)
        .to_str()
        .ok_or_else(|| invalid("asset path must be UTF-8"))
}

fn child<'a>(table: &'a mut dyn TableLike, name: &str, create: bool) -> io::Result<&'a mut Item> {
    if create && !table.contains_key(name) {
        let mut entry = Table::new();
        entry.set_implicit(true);
        table.insert(name, Item::Table(entry));
    }
    table
        .get_mut(name)
        .filter(|item| item.is_table_like())
        .ok_or_else(|| invalid(format!("expected a {name} table")))
}

fn link_item(document: &mut DocumentMut, create: bool) -> io::Result<&mut Item> {
    let package = child(document.as_table_mut(), "package", false)?
        .as_table_like_mut()
        .expect("checked table");
    let metadata = child(package, "metadata", create)?
        .as_table_like_mut()
        .expect("checked table");
    child(metadata, "link", create)
}

struct Manifest {
    path: PathBuf,
    original: Vec<u8>,
    document: DocumentMut,
}

impl Manifest {
    fn read(path: &Path) -> io::Result<Self> {
        if path.file_name() != Some(OsStr::new("Cargo.toml")) {
            return Err(invalid("expected an explicit Cargo.toml manifest"));
        }
        let path = build::regular_file(path)?;
        let original = read_manifest(&path)?;
        let text = std::str::from_utf8(&original).map_err(|error| invalid(error.to_string()))?;
        let document = text
            .parse::<DocumentMut>()
            .map_err(|error| invalid(error.to_string()))?;
        Ok(Self {
            path,
            original,
            document,
        })
    }

    fn save(self) -> io::Result<()> {
        let content = self.document.to_string();
        if content.len() > MAX_MANIFEST {
            return Err(invalid("manifest exceeds 1 MiB"));
        }
        let permissions = fs::metadata(&self.path)?.permissions();
        if permissions.readonly() {
            return Err(io::Error::new(
                ErrorKind::PermissionDenied,
                "manifest is read-only",
            ));
        }
        let mut file =
            tempfile::NamedTempFile::new_in(self.path.parent().expect("manifest parent"))?;
        file.write_all(content.as_bytes())?;
        file.as_file().set_permissions(permissions)?;
        file.as_file().sync_all()?;
        if build::regular_file(&self.path)? != self.path
            || read_manifest(&self.path)? != self.original
        {
            return Err(invalid("manifest changed during editing"));
        }
        file.persist(&self.path).map_err(|error| error.error)?;
        Ok(())
    }
}

fn read_manifest(path: &Path) -> io::Result<Vec<u8>> {
    let mut bytes = Vec::new();
    File::open(path)?
        .take(MAX_MANIFEST as u64 + 1)
        .read_to_end(&mut bytes)?;
    if bytes.len() > MAX_MANIFEST {
        return Err(invalid("manifest exceeds 1 MiB"));
    }
    Ok(bytes)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn removal_preserves_other_link_and_inline_metadata() -> io::Result<()> {
        let directory = tempfile::tempdir()?;
        let manifest = directory.path().join("Cargo.toml");
        fs::write(
            &manifest,
            "[package]\nname = \"consumer\"\nmetadata = { library = 7, link = { users = { version = 1 }, other = { version = 2 } } } # keep this\n",
        )?;
        remove(OsStr::new("users"), &manifest)?;
        let content = fs::read_to_string(&manifest)?;
        assert!(content.contains("library = 7"));
        assert!(content.contains("other = { version = 2 }"));
        assert!(content.contains("# keep this"));
        assert!(!content.contains("users ="));
        remove(OsStr::new("other"), &manifest)?;
        let content = fs::read_to_string(&manifest)?;
        let document = content.parse::<DocumentMut>().unwrap();
        assert!(document["package"]["metadata"]["link"]
            .as_table_like()
            .unwrap()
            .is_empty());
        assert!(content.contains("# keep this"));
        Ok(())
    }

    #[test]
    fn arbitrary_toml_files_are_not_edited() -> io::Result<()> {
        let directory = tempfile::tempdir()?;
        let manifest = directory.path().join("settings.toml");
        let original = "[package.metadata.link.users]\nversion = 1\n";
        fs::write(&manifest, original)?;
        assert!(remove(OsStr::new("users"), &manifest).is_err());
        assert_eq!(fs::read_to_string(manifest)?, original);
        Ok(())
    }
}
