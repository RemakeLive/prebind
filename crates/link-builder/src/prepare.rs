use std::io;
use std::path::Path;

use toml_edit::{DocumentMut, Item, Table};

use crate::{
    build,
    cache::{self, Cache},
    edit, fetch,
    install::{self, Named, Project},
    invalid, scaffold,
};

const WEBVIEW: &str = include_str!("../../link-webview/src/desktop.rs");
const STUDIO: &str = include_str!("../../../recipes/studio.toml");

pub(crate) fn alias_prefix(name: &str) -> Option<&'static str> {
    Some(match name {
        "sqlite" => "db_",
        "image" => "image_",
        "http" => "http_",
        "regex" => "regex_",
        "wav" => "audio_",
        _ => return None,
    })
}

pub(crate) fn aliased(root: &Path, name: &str) -> io::Result<Option<&'static str>> {
    let Some(prefix) = alias_prefix(name) else {
        return Ok(None);
    };
    let Some(bytes) = scaffold::optional(&root.join("Link.toml"))? else {
        return Ok(None);
    };
    let catalog = parse(&bytes)?;
    let alias = catalog
        .get("aliases")
        .and_then(Item::as_table_like)
        .and_then(|aliases| aliases.get(name));
    match alias {
        None => Ok(None),
        Some(alias) if alias.as_str() == Some("studio") => Ok(Some(prefix)),
        _ => Err(invalid("invalid prepared Studio alias in Link.toml")),
    }
}

fn parse(bytes: &[u8]) -> io::Result<DocumentMut> {
    std::str::from_utf8(bytes)
        .map_err(io::Error::other)?
        .parse()
        .map_err(io::Error::other)
}

pub(crate) fn run(name: &str, manifest: &Path) -> io::Result<()> {
    let (provider, source, bin) = match name {
        "webview" => (
            "webview",
            "examples/webview/provider/Cargo.toml",
            "webview-provider",
        ),
        name if name == "studio" || alias_prefix(name).is_some() => (
            "studio",
            "examples/recipes/provider/Cargo.toml",
            "link-studio-provider",
        ),
        _ => {
            return Err(invalid(
                "prepare supports webview, studio, sqlite, image, http, regex, or wav",
            ))
        }
    };
    let host = install::current_host()?;
    let project = Project::open(manifest)?;
    let path = project.root.join("Link.toml");
    let original = scaffold::optional(&path)?;
    let mut spec = original
        .as_deref()
        .map(parse)
        .transpose()?
        .unwrap_or_default();
    if spec
        .iter()
        .any(|(key, _)| !matches!(key, "providers" | "aliases"))
    {
        return Err(invalid("unexpected table in Link.toml"));
    }
    let artifact = if provider == "webview" {
        link_codegen::export(WEBVIEW, "Desktop", "1.0.0")?
    } else {
        link_codegen::recipe(STUDIO)?.artifact
    };
    let bytes = link::serde_json::to_vec_pretty(&artifact)?;
    let providers = edit::child(spec.as_table_mut(), "providers", true)?
        .as_table_like_mut()
        .expect("validated providers");
    let tables = edit::child(providers, provider, true)?
        .as_table_like_mut()
        .expect("validated provider");
    let targets = edit::child(tables, "targets", true)?
        .as_table_like_mut()
        .expect("validated targets");
    if targets.contains_key(&host) {
        let selection = fetch::selection(&project.root, provider, &host)?;
        let key = selection.key;
        let (current, _) = Cache::open(&host)?.read(&key)?;
        if current.bytes != bytes {
            return Err(invalid(
                "existing catalog mapping differs from the trusted recipe",
            ));
        }
    } else {
        let checkout = build::workspace()?;
        let source = build::regular_file(&checkout.join(source))?;
        let cargo =
            build::ensure_tree(&checkout, &["target", "providers", &bin.replace('-', "_")])?;
        let provider_exe =
            build::compile(&source, &cargo, &host, bin, build::Profile::OfflineRelease)?;
        let pin = link::digest(&provider_exe)?;
        let temp = tempfile::NamedTempFile::new()?;
        std::fs::write(temp.path(), bytes)?;
        let named = Named::read(temp.path(), None)?;
        let key = Cache::open(&host)?.put(&named, &provider_exe, &pin)?;
        let mut target = Table::new();
        target.insert("contract_sha256", toml_edit::value(&key.contract));
        target.insert("provider_sha256", toml_edit::value(&key.provider));
        targets.insert(&host, Item::Table(target));
        cache::print_key(&key, &host);
    }
    if name != provider {
        let aliases = edit::child(spec.as_table_mut(), "aliases", true)?
            .as_table_like_mut()
            .expect("checked aliases");
        if aliases
            .get(name)
            .is_some_and(|existing| existing.as_str() != Some(provider))
        {
            return Err(invalid("existing Link.toml alias conflicts"));
        }
        if spec
            .get("providers")
            .and_then(|providers| providers.get(name))
            .is_some()
        {
            return Err(invalid("a named provider already uses this alias"));
        }
        edit::child(spec.as_table_mut(), "aliases", true)?
            .as_table_like_mut()
            .expect("checked aliases")
            .insert(name, toml_edit::value(provider));
    }
    match original {
        Some(original) if original == spec.to_string().as_bytes() => {}
        Some(original) => edit::replace(&path, &original, spec.to_string().as_bytes())?,
        None => scaffold::create(&path, spec.to_string().as_bytes())?,
    }
    println!("prepared={name}\nprovider={provider}");
    Ok(())
}
