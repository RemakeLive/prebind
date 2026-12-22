use std::collections::{BTreeMap, BTreeSet};
use std::ffi::OsString;
use std::fs;
use std::io::{self, Write as _};
use std::path::{Path, PathBuf};

use prebind::distribution::{hash, valid_pin, MAX_INSTALLS};
use prebind::serde::{Deserialize, Serialize};
use toml_edit::{value, DocumentMut, Item, Table};

use crate::{
    build,
    cache::{self, Cache, Key},
    edit, fetch,
    install::{self, Named, Project},
    invalid, package, prepare, scaffold, usage,
};

const INDEX: &str = "catalog.json";
const MAX_INDEX: usize = 128 * 1024;

#[derive(Deserialize, Serialize)]
#[serde(crate = "prebind::serde", deny_unknown_fields)]
struct Index {
    format: u32,
    target: String,
    providers: Vec<Entry>,
    aliases: BTreeMap<String, String>,
}

#[derive(Deserialize, Serialize)]
#[serde(crate = "prebind::serde", deny_unknown_fields)]
struct Entry {
    name: String,
    version: String,
    contract_sha256: String,
    provider_sha256: String,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum ImportMode {
    Preview,
    Merge,
    Replace,
}

#[derive(PartialEq, Eq, Serialize)]
#[serde(crate = "prebind::serde", rename_all = "snake_case")]
enum Action {
    Add,
    Unchanged,
    Replace,
}

fn action<T: PartialEq + ?Sized>(prior: Option<&T>, incoming: &T) -> Action {
    match prior {
        None => Action::Add,
        Some(prior) if prior == incoming => Action::Unchanged,
        Some(_) => Action::Replace,
    }
}

#[derive(Serialize)]
#[serde(crate = "prebind::serde")]
struct Change<T> {
    name: String,
    action: Action,
    previous: Option<T>,
    incoming: T,
}

#[derive(Serialize)]
#[serde(crate = "prebind::serde")]
struct Pins {
    contract_sha256: String,
    provider_sha256: String,
}

impl From<&Key> for Pins {
    fn from(key: &Key) -> Self {
        Self {
            contract_sha256: key.contract.clone(),
            provider_sha256: key.provider.clone(),
        }
    }
}

impl Entry {
    fn key(&self) -> io::Result<Key> {
        Key::new(&self.contract_sha256, &self.provider_sha256)
    }
}

pub(crate) fn run(args: &[OsString]) -> io::Result<()> {
    match args {
        [cmd, output, flags @ ..] if cmd == "export" && !output.is_empty() => {
            export(Path::new(output), install::manifest(flags)?)
        }
        [cmd, input, pin, flags @ ..] if cmd == "preview" && !input.is_empty() => import(
            Path::new(input),
            cache::word(pin)?,
            install::manifest(flags)?,
            ImportMode::Preview,
            None,
        ),
        [cmd, input, pin, flags @ ..] if cmd == "import" && !input.is_empty() => {
            let mut flags = flags;
            let mut manifest = None;
            let mut mode = ImportMode::Merge;
            let mut expected = None;
            while let [flag, rest @ ..] = flags {
                flags = match (flag.to_str(), rest) {
                    (Some("--replace"), _) if mode == ImportMode::Merge => {
                        mode = ImportMode::Replace;
                        rest
                    }
                    (Some("--manifest-path"), [path, tail @ ..])
                        if manifest.is_none()
                            && !path.is_empty()
                            && !path.to_string_lossy().starts_with("--") =>
                    {
                        manifest = Some(Path::new(path));
                        tail
                    }
                    (Some("--expect-plan"), [pin, tail @ ..]) if expected.is_none() => {
                        let pin = cache::word(pin)?;
                        if !valid_pin(pin) {
                            return Err(invalid("expected a reviewed catalog plan SHA-256 digest"));
                        }
                        expected = Some(pin);
                        tail
                    }
                    _ => return Err(usage()),
                };
            }
            import(
                Path::new(input),
                cache::word(pin)?,
                manifest.unwrap_or(Path::new("Cargo.toml")),
                mode,
                expected,
            )
        }
        [cmd, repo, tag, pin, flags @ ..] if cmd == "fetch" => fetch_release(
            fetch::Github::new(cache::word(repo)?, cache::word(tag)?)?,
            cache::word(pin)?,
            install::manifest(flags)?,
        ),
        _ => Err(usage()),
    }
}

fn read_spec(path: &Path) -> io::Result<(Option<Vec<u8>>, DocumentMut)> {
    let original = if cache::exists(path)? {
        Some(cache::read_bounded(path, prebind_codegen::MAX_INPUT)?)
    } else {
        None
    };
    let doc = match &original {
        Some(raw) => std::str::from_utf8(raw)
            .map_err(io::Error::other)?
            .parse::<DocumentMut>()
            .map_err(io::Error::other)?,
        None => DocumentMut::new(),
    };
    if doc
        .iter()
        .any(|(key, _)| !matches!(key, "providers" | "aliases"))
        || doc.get("providers").is_some_and(|item| {
            item.as_table_like()
                .is_none_or(|table| table.len() > MAX_INSTALLS)
        })
        || doc.get("aliases").is_some_and(|item| {
            item.as_table_like()
                .is_none_or(|table| table.len() > MAX_INSTALLS)
        })
    {
        return Err(invalid("invalid Prebind.toml provider catalog"));
    }
    if let Some(aliases) = doc.get("aliases").and_then(Item::as_table_like) {
        for (name, _) in aliases.iter() {
            let (provider, _) = prepare::catalog_alias(&doc, name)?
                .ok_or_else(|| invalid("invalid catalog alias"))?;
            if doc
                .get("providers")
                .and_then(|table| table.get(provider))
                .is_none()
            {
                return Err(invalid("catalog alias has no canonical provider"));
            }
        }
    }
    Ok((original, doc))
}

fn export(output: &Path, manifest: &Path) -> io::Result<()> {
    let host = install::current_host()?;
    let project = Project::open(manifest)?;
    let (_, spec) = read_spec(&project.root.join("Prebind.toml"))?;
    let providers = spec
        .get("providers")
        .and_then(Item::as_table_like)
        .ok_or_else(|| invalid("expected a providers table in Prebind.toml"))?;
    let destination = package::absolute_destination(&std::env::current_dir()?.join(output))?;
    if cache::exists(&destination)? {
        return Err(io::Error::new(
            io::ErrorKind::AlreadyExists,
            "catalog output already exists",
        ));
    }
    let stage = cache::private_temp(
        destination.parent().expect("absolute destination"),
        ".prebind-catalog-",
    )?;
    let root = stage.path();
    fs::create_dir(root.join("contracts"))?;
    fs::create_dir(root.join("providers"))?;
    let cache = Cache::open(&host)?;
    let mut index = Index {
        format: 1,
        target: host.clone(),
        providers: Vec::new(),
        aliases: BTreeMap::new(),
    };
    for (name, _) in providers.iter() {
        install::module_name(name)?;
        let Some(selection) = fetch::candidate_from(&spec, name, &host)? else {
            continue;
        };
        let key = selection.key;
        let (named, source) = cache.read(&key)?;
        if named.artifact.name != name {
            return Err(invalid(
                "catalog provider identity does not match the cache",
            ));
        }
        if let Some(aliases) = spec.get("aliases").and_then(Item::as_table_like) {
            for (alias, _) in aliases
                .iter()
                .filter(|(_, item)| item.as_str() == Some(name))
            {
                verify_alias(alias, name, &named)?;
                index.aliases.insert(alias.into(), name.into());
            }
        }
        install::write_immutable(&contract(root, &key), &named.bytes)?;
        build::copy_pinned(&source, &executable(root, &key), &key.provider)?;
        index.providers.push(Entry {
            name: name.into(),
            version: named.artifact.package_version,
            contract_sha256: key.contract,
            provider_sha256: key.provider,
        });
    }
    if index.providers.is_empty() {
        return Err(invalid(format!(
            "no authorized catalog providers for {host}"
        )));
    }
    index.providers.sort_by(|a, b| a.name.cmp(&b.name));
    let body = prebind::serde_json::to_vec_pretty(&index)?;
    if body.len() > MAX_INDEX {
        return Err(invalid("catalog index exceeds size limit"));
    }
    scaffold::create(&root.join(INDEX), &body)?;
    package::publish(root, &destination)?;
    println!(
        "catalog={}\nindex_sha256={}",
        destination.display(),
        hash(&body)
    );
    Ok(())
}

fn pinned_index(path: &Path, pin: &str) -> io::Result<Vec<u8>> {
    let raw = cache::read_bounded(path, MAX_INDEX)?;
    if !prebind::distribution::valid_pin(pin) || !hash(&raw).eq_ignore_ascii_case(pin) {
        return Err(invalid("catalog index SHA-256 mismatch"));
    }
    Ok(raw)
}

fn read_index(raw: &[u8], host: &str) -> io::Result<Index> {
    let index: Index = prebind::serde_json::from_slice(raw)?;
    if index.format != 1
        || index.target != host
        || index.providers.is_empty()
        || index.providers.len() > MAX_INSTALLS
        || index.aliases.len() > MAX_INSTALLS
    {
        return Err(invalid(
            "unsupported catalog format, target, or entry count",
        ));
    }
    let mut names = BTreeSet::new();
    for entry in &index.providers {
        install::module_name(&entry.name)?;
        entry.key()?;
        if !names.insert(entry.name.as_str()) {
            return Err(invalid("duplicate catalog provider"));
        }
    }
    Ok(index)
}

fn pinned_contract(path: &Path, entry: &Entry, key: &Key) -> io::Result<Named> {
    let named = Named::read(path, Some(&key.contract))?;
    if named.artifact.name != entry.name || named.artifact.package_version != entry.version {
        return Err(invalid(
            "catalog name or package version does not match the contract",
        ));
    }
    Ok(named)
}

fn fetch_release(github: fetch::Github, pin: &str, manifest: &Path) -> io::Result<()> {
    if !prebind::distribution::valid_pin(pin) {
        return Err(invalid("expected a catalog index SHA-256 digest"));
    }
    let host = install::current_host()?;
    let project = Project::open(manifest)?;
    let stage = cache::private_temp(&project.root, ".prebind-catalog-fetch-")?;
    let manifest = project.manifest.clone();
    drop(project);
    let root = stage.path();
    let index_path = root.join(INDEX);
    let index_asset = format!("catalog-{host}.json");
    github.download(&index_asset, &index_path, MAX_INDEX as u64)?;
    pinned_index(&index_path, pin)?;
    github.attest(&index_path)?;
    let index = read_index(&pinned_index(&index_path, pin)?, &host)?;
    if index.providers.iter().any(|entry| entry.name == "catalog") {
        return Err(invalid(
            "provider name conflicts with the catalog release asset",
        ));
    }
    fs::create_dir(root.join("contracts"))?;
    fs::create_dir(root.join("providers"))?;
    for entry in &index.providers {
        let key = entry.key()?;
        let contract_path = contract(root, &key);
        let basename = format!("{}-{host}", entry.name);
        github.download(
            &format!("{basename}.json"),
            &contract_path,
            prebind_codegen::MAX_INPUT as u64,
        )?;
        pinned_contract(&contract_path, entry, &key)?;
        github.attest(&contract_path)?;

        let executable_asset = format!("{basename}{}", std::env::consts::EXE_SUFFIX);
        let download = root.join(&executable_asset);
        github.download(&executable_asset, &download, cache::MAX_EXE)?;
        cache::verify_executable(&download, &key.provider)?;
        github.attest(&download)?;
        let destination = executable(root, &key);
        if cache::exists(&destination)? {
            cache::verify_executable(&download, &key.provider)?;
            fs::remove_file(download)?;
        } else {
            fs::rename(download, destination)?;
        }
    }
    import(root, pin, &manifest, ImportMode::Merge, None)
}

fn import(
    input: &Path,
    pin: &str,
    manifest: &Path,
    mode: ImportMode,
    expected: Option<&str>,
) -> io::Result<()> {
    let host = install::current_host()?;
    let cwd = std::env::current_dir()?;
    let root = cache::absolute_tree(&cwd.join(input), false)?;
    let index = read_index(&pinned_index(&root.join(INDEX), pin)?, &host)?;
    let mut entries = BTreeMap::new();
    let mut contracts = BTreeSet::new();
    let mut executables = BTreeSet::new();
    for entry in &index.providers {
        let key = entry.key()?;
        let named = pinned_contract(&contract(&root, &key), entry, &key)?;
        let exe = cache::verify_executable(&executable(&root, &key), &key.provider)?;
        contracts.insert(format!("{}.json", key.contract));
        executables.insert(executable_filename(&key));
        entries.insert(entry.name.as_str(), (key, named, exe));
    }
    for (alias, provider) in &index.aliases {
        if entries.contains_key(alias.as_str()) {
            return Err(invalid("catalog alias collides with a provider"));
        }
        let (_, named, _) = entries
            .get(provider.as_str())
            .ok_or_else(|| invalid("catalog alias has no canonical provider"))?;
        verify_alias(alias, provider, named)?;
    }
    exact(
        &root,
        &["catalog.json", "contracts", "providers"]
            .into_iter()
            .map(String::from)
            .collect(),
    )?;
    exact(&root.join("contracts"), &contracts)?;
    exact(&root.join("providers"), &executables)?;

    let project = (mode != ImportMode::Preview)
        .then(|| Project::open(manifest))
        .transpose()?;
    let path = if let Some(project) = &project {
        project.root.join("Prebind.toml")
    } else {
        if manifest.file_name() != Some(std::ffi::OsStr::new("Cargo.toml")) {
            return Err(invalid("expected an explicit Cargo.toml manifest"));
        }
        let manifest = build::regular_file(&cwd.join(manifest))?;
        manifest.with_file_name("Prebind.toml")
    };
    let (original, mut spec) = read_spec(&path)?;
    let mut provider_changes = Vec::new();
    let mut alias_changes = Vec::new();
    for (name, (key, _, _)) in &entries {
        if spec
            .get("aliases")
            .and_then(|aliases| aliases.get(name))
            .is_some()
        {
            return Err(invalid("catalog provider collides with an existing alias"));
        }
        let prior = if spec
            .get("providers")
            .and_then(|table| table.get(name))
            .is_some()
        {
            fetch::candidate_from(&spec, name, &host)?.map(|prior| prior.key)
        } else {
            None
        };
        let action = action(prior.as_ref(), key);
        if action == Action::Replace && mode == ImportMode::Merge {
            return Err(invalid(format!(
                "catalog target for {name} conflicts; review pins and use --replace"
            )));
        }
        let unchanged = action == Action::Unchanged;
        if mode == ImportMode::Preview {
            provider_changes.push(Change {
                name: (*name).into(),
                action,
                previous: prior.as_ref().map(Pins::from),
                incoming: Pins::from(key),
            });
        }
        if unchanged {
            continue;
        }
        let providers = edit::child(spec.as_table_mut(), "providers", true)?
            .as_table_like_mut()
            .expect("checked providers");
        let provider = edit::child(providers, name, true)?
            .as_table_like_mut()
            .expect("checked provider");
        let targets = edit::child(provider, "targets", true)?
            .as_table_like_mut()
            .expect("checked targets");
        let mut target = Table::new();
        target.insert("contract_sha256", value(&key.contract));
        target.insert("provider_sha256", value(&key.provider));
        targets.insert(&host, Item::Table(target));
        if providers.len() > MAX_INSTALLS {
            return Err(invalid("too many catalog providers"));
        }
    }
    for (alias, canonical) in &index.aliases {
        if spec
            .get("providers")
            .and_then(|providers| providers.get(alias))
            .is_some()
        {
            return Err(invalid("catalog alias collides with an existing provider"));
        }
        let aliases = edit::child(spec.as_table_mut(), "aliases", true)?
            .as_table_like_mut()
            .expect("checked aliases");
        let prior = aliases.get(alias).and_then(Item::as_str);
        let action = action(prior, canonical.as_str());
        if action == Action::Replace && mode == ImportMode::Merge {
            return Err(invalid(
                "catalog alias conflicts; review aliases and use --replace",
            ));
        }
        let unchanged = action == Action::Unchanged;
        if mode == ImportMode::Preview {
            alias_changes.push(Change {
                name: alias.clone(),
                action,
                previous: prior.map(str::to_owned),
                incoming: canonical.clone(),
            });
        }
        if unchanged {
            continue;
        }
        aliases.insert(alias, value(canonical));
        if aliases.len() > MAX_INSTALLS {
            return Err(invalid("too many catalog aliases"));
        }
    }
    let revised = spec.to_string();
    if revised.len() > prebind_codegen::MAX_INPUT {
        return Err(invalid("merged Prebind.toml exceeds size limit"));
    }
    let pin = pin.to_ascii_lowercase();
    let plan = hash(&prebind::serde_json::to_vec(&(
        "prebind-catalog-import-v1",
        &host,
        &pin,
        original.as_deref().map(hash),
        hash(revised.as_bytes()),
    ))?);
    if expected.is_some_and(|expected| !expected.eq_ignore_ascii_case(&plan)) {
        return Err(invalid("reviewed catalog plan changed; preview again"));
    }
    if mode == ImportMode::Preview {
        let requires_replace = provider_changes
            .iter()
            .map(|change| &change.action)
            .chain(alias_changes.iter().map(|change| &change.action))
            .any(|action| *action == Action::Replace);
        let report = prebind::json!({
            "format": 1,
            "target": host,
            "index_sha256": pin,
            "plan_sha256": plan,
            "requires_replace": requires_replace,
            "providers": provider_changes,
            "aliases": alias_changes,
        });
        let mut out = io::stdout().lock();
        prebind::serde_json::to_writer_pretty(&mut out, &report)?;
        return writeln!(out);
    }
    let cache = Cache::open(&host)?;
    for (key, named, exe) in entries.values() {
        cache.put(named, exe, &key.provider)?;
    }
    match original {
        Some(original) if original == revised.as_bytes() => {}
        Some(original) => edit::replace(&path, &original, revised.as_bytes())?,
        None if !revised.is_empty() => scaffold::create(&path, revised.as_bytes())?,
        None => {}
    }
    println!("imported={}\ntarget={host}", entries.len());
    Ok(())
}

fn verify_alias(alias: &str, provider: &str, named: &Named) -> io::Result<()> {
    let valid = prepare::prepared(alias).is_some_and(|(canonical, prefix)| {
        canonical == provider
            && !prefix.is_empty()
            && named
                .artifact
                .methods
                .iter()
                .any(|method| method.name.starts_with(prefix))
    });
    if !valid {
        return Err(invalid("invalid prepared alias in catalog"));
    }
    Ok(())
}

fn exact(root: &Path, expected: &BTreeSet<String>) -> io::Result<()> {
    let mut seen = BTreeSet::new();
    for entry in fs::read_dir(cache::absolute_tree(root, false)?)? {
        let entry = entry?;
        let name = entry
            .file_name()
            .into_string()
            .map_err(|_| invalid("catalog filename must be UTF-8"))?;
        if !expected.contains(&name) || build::symlink(&fs::symlink_metadata(entry.path())?) {
            return Err(invalid("unexpected or symlinked catalog payload"));
        }
        seen.insert(name);
    }
    if &seen != expected {
        return Err(invalid("missing catalog payload"));
    }
    Ok(())
}

fn contract(root: &Path, key: &Key) -> PathBuf {
    root.join("contracts")
        .join(format!("{}.json", key.contract))
}

fn executable_filename(key: &Key) -> String {
    format!("{}{}", key.provider, std::env::consts::EXE_SUFFIX)
}

fn executable(root: &Path, key: &Key) -> PathBuf {
    root.join("providers").join(executable_filename(key))
}
