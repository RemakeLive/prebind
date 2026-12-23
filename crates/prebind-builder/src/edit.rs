use std::collections::{BTreeMap, BTreeSet};
use std::ffi::{OsStr, OsString};
use std::fs::{self, File};
use std::io::{self, ErrorKind, Read, Write};
use std::path::{Path, PathBuf};

use prebind::distribution::MAX_INSTALLS;
use toml_edit::{value, DocumentMut, Item, Table, TableLike};

use crate::{
    build,
    cache::{self, Cache, Key},
    fetch,
    install::{self, Project},
    invalid, usage,
};

const MAX_MANIFEST: usize = 1024 * 1024;

pub(crate) fn add(args: &[OsString]) -> io::Result<()> {
    let [name, options @ ..] = args else {
        return Err(usage());
    };
    let requested = checked_name(name)?;
    let count = args
        .iter()
        .take_while(|arg| !arg.to_string_lossy().starts_with('-'))
        .count();
    if count > 1 {
        return add_many(&args[..count], &args[count..]);
    }
    let mut options_map = BTreeMap::new();
    let mut cached = None;
    let mut options = options;
    while let [flag, rest @ ..] = options {
        if flag == "--cached" {
            let [contract, provider, remaining @ ..] = rest else {
                return Err(usage());
            };
            if cached.is_some() {
                return Err(usage());
            }
            cached = Some(Key::new(cache::word(contract)?, cache::word(provider)?)?);
            options = remaining;
            continue;
        }
        let [arg, remaining @ ..] = rest else {
            return Err(usage());
        };
        let flag = flag.to_str().ok_or_else(usage)?;
        if !matches!(
            flag,
            "--manifest-path"
                | "--contract"
                | "--provider"
                | "--sha256"
                | "--methods"
                | "--bundle-sha256"
        ) || arg.is_empty()
            || options_map.insert(flag, arg).is_some()
        {
            return Err(usage());
        }
        options = remaining;
    }
    let host = install::current_host()?;
    let methods = options_map
        .remove("--methods")
        .map(|value| crate::portable::method_names(value))
        .transpose()?;
    let manifest = options_map
        .remove("--manifest-path")
        .map_or(Path::new("Cargo.toml"), Path::new);
    let project = Project::open(manifest)?;
    let alias = if options_map.is_empty() && cached.is_none() {
        crate::prepare::aliased(&project.root, requested)?
    } else {
        None
    };
    let (name, prefix) = alias.map_or((requested, None), |(name, prefix)| (name, Some(prefix)));
    if prefix.is_some() && methods.is_some() {
        return Err(invalid(
            "prepared aliases select their own methods; use the canonical provider for --methods",
        ));
    }
    let mut manifest = Manifest::read(&project.manifest)?;
    let mut target = Table::new();
    let (named, contract_path, cache) = if options_map.is_empty() {
        let key = match cached {
            Some(key) => key,
            None => fetch::selection(&project.root, name, &host)?.key,
        };
        let cache = Cache::open(&host)?;
        let (named, _) = cache.read(&key)?;
        target.insert("provider_sha256", value(&key.provider));
        (named, None, Some((cache, key)))
    } else {
        let bundled = options_map.contains_key("--bundle-sha256");
        if cached.is_some() || options_map.len() != 3 + usize::from(bundled) {
            return Err(usage());
        }
        let get = |flag| options_map.get(flag).copied().ok_or_else(usage);
        let pwd = std::env::current_dir()?;
        let named = install::Named::read(&pwd.join(get("--contract")?), None)?;
        let (provider, pin) = install::verify_provider(
            &pwd.join(get("--provider")?),
            cache::word(get("--sha256")?)?,
            name,
        )?;
        if bundled {
            let bundle_pin = cache::word(get("--bundle-sha256")?)?.to_ascii_lowercase();
            if !prebind::distribution::valid_pin(&bundle_pin) {
                return Err(usage());
            }
            let directory = provider
                .parent()
                .ok_or_else(|| invalid("provider path has no parent directory"))?;
            let bundle = prebind::provider_bundle::Bundle::load(
                &directory.join(prebind::provider_bundle::FILE_NAME),
                &bundle_pin,
            )?;
            if bundle.target() != host || bundle.executable_sha256() != pin {
                return Err(invalid(
                    "provider bundle does not match the host target and executable pin",
                ));
            }
            target.insert("bundle_sha256", value(bundle_pin));
        }
        let path = manifest_path(&project.root, &named.path)?.to_owned();
        target.insert("path", value(manifest_path(&project.root, &provider)?));
        target.insert("sha256", value(pin));
        (named, Some(path), None)
    };
    stage_binding(
        &project,
        &mut manifest,
        &host,
        Binding {
            requested,
            name,
            prefix,
            methods,
            named: &named,
            contract_path,
            target,
            key: cache.as_ref().map(|(_, key)| key),
        },
    )?;
    match cache {
        Some((cache, key)) => publish_claims(&project, manifest, &cache, &[key])?,
        None => manifest.save()?,
    }
    println!("configured={requested}\ntarget={host}");
    Ok(())
}

fn add_many(names: &[OsString], options: &[OsString]) -> io::Result<()> {
    let path = match options {
        [] => Path::new("Cargo.toml"),
        [flag, path] if flag == "--manifest-path" && !path.is_empty() => Path::new(path),
        _ => return Err(invalid("multiple names only accept --manifest-path")),
    };
    if names.len() > MAX_INSTALLS {
        return Err(invalid("expected at most 32 distinct provider names"));
    }
    let mut unique = BTreeSet::new();
    for name in names {
        if !unique.insert(checked_name(name)?) {
            return Err(invalid("duplicate provider name in add"));
        }
    }
    let host = install::current_host()?;
    let project = Project::open(path)?;
    let mut manifest = Manifest::read(&project.manifest)?;
    let spec = fetch::read_catalog(&project.root)?;
    let mut selections = Vec::new();
    for requested in unique {
        let (name, prefix) = crate::prepare::catalog_alias(&spec, requested)?
            .map_or((requested, None), |(name, prefix)| (name, Some(prefix)));
        let key = fetch::selection_from(&spec, name, &host)?.key;
        selections.push((requested, name, prefix, key));
    }
    selections.sort_by_key(|(requested, _, prefix, _)| (prefix.is_some(), *requested));
    let cache = Cache::open(&host)?;
    let mut keys = Vec::new();
    for (requested, name, prefix, key) in &selections {
        let (named, _) = cache.read(key)?;
        let mut target = Table::new();
        target.insert("provider_sha256", value(&key.provider));
        stage_binding(
            &project,
            &mut manifest,
            &host,
            Binding {
                requested,
                name,
                prefix: *prefix,
                methods: None,
                named: &named,
                contract_path: None,
                target,
                key: Some(key),
            },
        )?;
        if !keys.contains(key) {
            keys.push(key.clone());
        }
    }
    let table = prebind_item(&mut manifest.document, false)?
        .as_table_like()
        .expect("checked table");
    if table.len()
        + table
            .iter()
            .filter_map(|(_, entry)| entry.get("aliases").and_then(Item::as_array))
            .map(toml_edit::Array::len)
            .sum::<usize>()
        > 2 * MAX_INSTALLS
    {
        return Err(invalid("too many provider aliases"));
    }
    publish_claims(&project, manifest, &cache, &keys)?;
    for (requested, ..) in selections {
        println!("configured={requested}");
    }
    println!("target={host}");
    Ok(())
}

struct Binding<'a> {
    requested: &'a str,
    name: &'a str,
    prefix: Option<&'a str>,
    methods: Option<Vec<&'a str>>,
    named: &'a install::Named,
    contract_path: Option<String>,
    target: Table,
    key: Option<&'a Key>,
}

fn stage_binding(
    project: &Project,
    manifest: &mut Manifest,
    host: &str,
    binding: Binding<'_>,
) -> io::Result<()> {
    let Binding {
        requested,
        name,
        prefix,
        mut methods,
        named,
        contract_path,
        target,
        key,
    } = binding;
    if named.artifact.name != name {
        return Err(invalid(
            "portable contract name does not match requested provider",
        ));
    }
    if let Some(prefix) = prefix {
        methods = Some(
            named
                .artifact
                .methods
                .iter()
                .filter(|method| method.name.starts_with(prefix))
                .map(|method| method.name.as_str())
                .collect(),
        );
    }
    if let Some(names) = &mut methods {
        named.artifact.select_methods(names)?;
        names.sort_unstable();
    }
    let version = i64::from(named.artifact.version);
    let api = named.artifact.api.as_str();
    let table = prebind_item(&mut manifest.document, true)?
        .as_table_like_mut()
        .expect("checked table");
    if table.contains_key(requested) && requested != name {
        return Err(invalid("prepared alias collides with an existing provider"));
    }
    for (other, entry) in table.iter() {
        if entry
            .get("aliases")
            .and_then(Item::as_array)
            .is_some_and(|aliases| {
                aliases.iter().any(|alias| {
                    alias.as_str() == Some(name)
                        || (other != name && alias.as_str() == Some(requested))
                })
            })
        {
            return Err(invalid("provider name collides with a configured alias"));
        }
    }
    if let Some(entry) = table.get_mut(name) {
        let entry = entry
            .as_table_like_mut()
            .ok_or_else(|| invalid("existing provider entry is not a table"))?;
        let override_contract = if prefix.is_some() {
            entry
                .get("targets")
                .and_then(|targets| targets.get(host))
                .and_then(|target| target.get("contract_sha256"))
        } else {
            None
        };
        let same_contract = override_contract
            .or_else(|| entry.get("contract_sha256"))
            .and_then(Item::as_str)
            .is_some_and(|pin| pin.eq_ignore_ascii_case(&named.sha256))
            && match (contract_path.as_ref(), entry.get("contract")) {
                (None, None) => true,
                (Some(_), Some(path)) => path.as_str().is_some_and(|path| {
                    build::regular_file(&project.root.join(path))
                        .is_ok_and(|actual| actual == named.path)
                }),
                _ => false,
            };
        let old_methods = entry.get("methods");
        let same_methods = match (&methods, old_methods) {
            (None, None) => true,
            (Some(methods), Some(old)) => old.as_array().is_some_and(|old| {
                let mut old = old
                    .iter()
                    .map(toml_edit::Value::as_str)
                    .collect::<Option<Vec<_>>>();
                old.as_mut().is_some_and(|old| {
                    old.sort_unstable();
                    old == methods
                })
            }),
            _ => false,
        };
        if entry.get("version").and_then(Item::as_integer) != Some(version)
            || entry.get("api").and_then(Item::as_str) != Some(api)
            || !same_contract
            || (prefix.is_none() && !same_methods)
        {
            return Err(invalid(
                "existing provider metadata differs; remove it explicitly before replacing",
            ));
        }
        let targets = entry
            .get("targets")
            .and_then(Item::as_table_like)
            .ok_or_else(|| invalid("expected a targets table"))?;
        if prefix.is_some() {
            let pin = key.expect("prepared cache entry").provider.as_str();
            if targets
                .get(host)
                .and_then(|target| target.get("provider_sha256"))
                .and_then(Item::as_str)
                != Some(pin)
            {
                return Err(invalid(
                    "prepared alias requires the same configured provider pin for this host",
                ));
            }
            let aliases = entry
                .get("aliases")
                .map(Item::as_array)
                .map(|array| array.ok_or_else(|| invalid("expected a provider aliases array")))
                .transpose()?;
            let mut aliases = aliases
                .into_iter()
                .flatten()
                .map(|alias| {
                    alias
                        .as_str()
                        .ok_or_else(|| invalid("expected a provider alias name"))
                })
                .collect::<io::Result<std::collections::BTreeSet<_>>>()?;
            if !aliases.insert(requested) {
                return Err(io::Error::new(
                    ErrorKind::AlreadyExists,
                    "provider alias is already configured",
                ));
            }
            let aliases = aliases.into_iter().collect::<toml_edit::Array>();
            if let Some(old) = old_methods {
                let old = old
                    .as_array()
                    .ok_or_else(|| invalid("expected a provider methods array"))?;
                let mut union = old
                    .iter()
                    .map(|name| {
                        name.as_str()
                            .ok_or_else(|| invalid("expected a method name"))
                    })
                    .collect::<io::Result<std::collections::BTreeSet<_>>>()?;
                union.extend(methods.as_ref().expect("alias method list").iter().copied());
                named
                    .artifact
                    .select_methods(&union.iter().copied().collect::<Vec<_>>())?;
                entry.insert(
                    "methods",
                    value(union.into_iter().collect::<toml_edit::Array>()),
                );
            }
            entry.insert("aliases", value(aliases));
        } else if targets.contains_key(host) {
            return Err(io::Error::new(
                ErrorKind::AlreadyExists,
                format!("target {host} is already configured for {name}"),
            ));
        } else {
            child(entry, "targets", false)?
                .as_table_like_mut()
                .expect("checked table")
                .insert(host, Item::Table(target));
        }
    } else {
        if table.len() >= MAX_INSTALLS {
            return Err(invalid("expected at most 32 Prebind providers"));
        }
        let mut targets = Table::new();
        targets.set_implicit(true);
        targets.insert(host, Item::Table(target));
        let mut entry = Table::new();
        entry.insert("version", value(version));
        entry.insert("api", value(api));
        if let Some(path) = contract_path {
            entry.insert("contract", value(path));
        }
        entry.insert("contract_sha256", value(&named.sha256));
        if let Some(methods) = methods {
            entry.insert(
                "methods",
                value(methods.into_iter().collect::<toml_edit::Array>()),
            );
        }
        if prefix.is_some() {
            entry.insert(
                "aliases",
                value([requested].into_iter().collect::<toml_edit::Array>()),
            );
        }
        entry.insert("targets", Item::Table(targets));
        table.insert(name, Item::Table(entry));
    }
    Ok(())
}

fn publish_claims(
    project: &Project,
    manifest: Manifest,
    cache: &Cache,
    keys: &[Key],
) -> io::Result<()> {
    let mut claimed = Vec::new();
    let result = (|| {
        for key in keys {
            if cache.claim(key, &project.manifest)? {
                claimed.push(key);
            }
        }
        manifest.save()
    })();
    if let Err(error) = result {
        let mut rollback = None;
        for key in claimed {
            if let Err(error) = cache.release(key, &project.manifest) {
                rollback.get_or_insert(error);
            }
        }
        return match rollback {
            Some(rollback) => Err(io::Error::new(
                error.kind(),
                format!("{error}; cache claim rollback failed: {rollback}"),
            )),
            None => Err(error),
        };
    }
    Ok(())
}

pub(crate) fn remove(name: &OsStr, path: &Path) -> io::Result<()> {
    let name = checked_name(name)?;
    let project = Project::open(path)?;
    let mut manifest = Manifest::read(&project.manifest)?;
    let item = prebind_item(&mut manifest.document, false)?;
    let table = item.as_table_like_mut().expect("checked table");
    let entry = match table.get(name) {
        Some(entry) if entry.is_table_like() => entry.as_table_like().expect("checked table"),
        Some(_) => return Err(invalid("configured provider is not a table")),
        None => {
            return Err(io::Error::new(
                ErrorKind::NotFound,
                format!("no configured provider named {name}"),
            ))
        }
    };
    let has_cached = entry
        .get("targets")
        .and_then(Item::as_table_like)
        .is_some_and(|targets| {
            targets
                .iter()
                .any(|(_, target)| target.get("provider_sha256").is_some())
        });
    let cache = if has_cached {
        let host = install::current_host()?;
        match entry
            .get("targets")
            .and_then(|targets| targets.get(&host))
            .and_then(|target| target.get("provider_sha256"))
            .and_then(Item::as_str)
        {
            Some(pin) => {
                let contract = entry
                    .get("targets")
                    .and_then(|targets| targets.get(&host))
                    .and_then(|target| target.get("contract_sha256"))
                    .or_else(|| entry.get("contract_sha256"))
                    .and_then(Item::as_str)
                    .ok_or_else(|| invalid("cached provider has no contract SHA-256"))?;
                Some((Cache::open(&host)?, Key::new(contract, pin)?))
            }
            None => None,
        }
    } else {
        None
    };
    table.remove(name);
    if table.is_empty() {
        if let Some(table) = item.as_table_mut() {
            table.set_implicit(false);
            table.set_dotted(false);
        }
    }
    manifest.save()?;
    if let Some((cache, key)) = cache {
        cache.release(&key, &project.manifest)?;
    }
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

pub(crate) fn child<'a>(
    table: &'a mut dyn TableLike,
    name: &str,
    create: bool,
) -> io::Result<&'a mut Item> {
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

pub(crate) fn prebind_item(document: &mut DocumentMut, create: bool) -> io::Result<&mut Item> {
    let package = child(document.as_table_mut(), "package", false)?
        .as_table_like_mut()
        .expect("checked table");
    let metadata = child(package, "metadata", create)?
        .as_table_like_mut()
        .expect("checked table");
    child(metadata, "prebind", create)
}

pub(crate) struct Manifest {
    pub path: PathBuf,
    pub original: Vec<u8>,
    pub document: DocumentMut,
}

impl Manifest {
    pub fn read(path: &Path) -> io::Result<Self> {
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

    pub fn save(self) -> io::Result<()> {
        replace(
            &self.path,
            &self.original,
            self.document.to_string().as_bytes(),
        )
    }
}

pub(crate) fn replace(path: &Path, original: &[u8], content: &[u8]) -> io::Result<()> {
    if content.len() > MAX_MANIFEST {
        return Err(invalid("manifest exceeds 1 MiB"));
    }
    let permissions = fs::metadata(path)?.permissions();
    if permissions.readonly() {
        return Err(io::Error::new(
            ErrorKind::PermissionDenied,
            "manifest is read-only",
        ));
    }
    let mut file = tempfile::NamedTempFile::new_in(path.parent().expect("manifest parent"))?;
    file.write_all(content)?;
    file.as_file().set_permissions(permissions)?;
    file.as_file().sync_all()?;
    if read_manifest(&build::regular_file(path)?)? != original {
        return Err(invalid("manifest changed during editing"));
    }
    file.persist(path).map_err(|error| error.error)?;
    Ok(())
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
            "[package]\nname = \"consumer\"\nmetadata = { library = 7, prebind = { users = { version = 1 }, other = { version = 2 } } } # keep this\n",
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
        assert!(document["package"]["metadata"]["prebind"]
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
        let original = "[package.metadata.prebind.users]\nversion = 1\n";
        fs::write(&manifest, original)?;
        assert!(remove(OsStr::new("users"), &manifest).is_err());
        assert_eq!(fs::read_to_string(manifest)?, original);
        Ok(())
    }
}
