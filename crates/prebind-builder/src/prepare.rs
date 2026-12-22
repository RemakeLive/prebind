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

const WEBVIEW: &str = include_str!("../../prebind-webview/src/desktop.rs");
const WEBVIEW_V1: &str = include_str!("prepare_webview_v1.rs");
const STUDIO: &str = include_str!("../../../recipes/studio.toml");
const TOOLBOX: &str = include_str!("../../../examples/toolbox/provider/src/contract.rs");
const SERVICES: &str = include_str!("../../../examples/services/provider/src/contract.rs");
const GATEWAY: &str = include_str!("../../../examples/gateway/provider/src/contract.rs");
const COMPUTE: &str = include_str!("../../../examples/compute/provider/src/contract.rs");
const MEDIA: &str = include_str!("../../../examples/media/provider/src/contract.rs");
const INFERENCE: &str = include_str!("../../../examples/inference/provider/src/contract.rs");

pub(crate) fn prepared(name: &str) -> Option<(&'static str, &'static str)> {
    Some(match name {
        "webview" => ("webview", ""),
        "studio" => ("studio", ""),
        "toolbox" => ("toolbox", ""),
        "services" => ("services", ""),
        "gateway" => ("gateway", ""),
        "compute" => ("compute", ""),
        "media" => ("media", ""),
        "inference" => ("inference", ""),
        "localnet" => ("services", "http_"),
        "sqlx" => ("services", "sqlx_"),
        "photo" => ("services", "photo_"),
        "zipfile" => ("services", "zip_"),
        "audio" => ("services", "audio_"),
        "notify" => ("services", "notify_"),
        "sqlite" => ("studio", "db_"),
        "image" => ("studio", "image_"),
        "http" => ("studio", "http_"),
        "regex" => ("studio", "regex_"),
        "wav" => ("studio", "audio_"),
        "csv" => ("toolbox", "csv_"),
        "markdown" => ("toolbox", "markdown_"),
        "xml" => ("toolbox", "xml_"),
        "html" => ("toolbox", "html_"),
        "toml" => ("toolbox", "toml_"),
        "url" => ("toolbox", "url_"),
        "mime" => ("toolbox", "mime_"),
        "date" => ("toolbox", "date_"),
        "uuid" => ("toolbox", "uuid_"),
        "zstd" => ("toolbox", "zstd_"),
        "brotli" => ("toolbox", "brotli_"),
        "zip" => ("toolbox", "zip_"),
        "tar" => ("toolbox", "tar_"),
        "hex" => ("toolbox", "hex_"),
        "blake3" => ("toolbox", "blake3_"),
        "websocket" => ("toolbox", "websocket_"),
        "gzip" => ("toolbox", "gzip_"),
        "base64" => ("toolbox", "base64_"),
        "sha256" => ("toolbox", "sha256_"),
        "json" => ("toolbox", "json_"),
        "pipeline" => ("toolbox", "pipeline_"),
        _ => return None,
    })
}

pub(crate) fn aliased(root: &Path, name: &str) -> io::Result<Option<(&'static str, &'static str)>> {
    let Some(bytes) = scaffold::optional(&root.join("Prebind.toml"))? else {
        return Ok(None);
    };
    let catalog = parse(&bytes)?;
    catalog_alias(&catalog, name)
}

pub(crate) fn catalog_alias(
    catalog: &DocumentMut,
    name: &str,
) -> io::Result<Option<(&'static str, &'static str)>> {
    let Some(aliases) = catalog.get("aliases") else {
        return Ok(None);
    };
    let aliases = aliases
        .as_table_like()
        .ok_or_else(|| invalid("expected a Prebind.toml aliases table"))?;
    let Some(alias) = aliases.get(name) else {
        return Ok(None);
    };
    let selected = prepared(name)
        .filter(|(provider, prefix)| !prefix.is_empty() && alias.as_str() == Some(provider));
    if selected.is_none()
        || catalog
            .get("providers")
            .and_then(|table| table.get(name))
            .is_some()
    {
        return Err(invalid(
            "invalid or colliding prepared alias in Prebind.toml",
        ));
    }
    Ok(selected)
}

fn parse(bytes: &[u8]) -> io::Result<DocumentMut> {
    std::str::from_utf8(bytes)
        .map_err(io::Error::other)?
        .parse()
        .map_err(io::Error::other)
}

fn gateway() -> io::Result<prebind_codegen::Artifact> {
    use prebind_codegen::{Resource, ResourceMethod};

    let mut artifact = prebind_codegen::export(GATEWAY, "Gateway", "1.2.0")?;
    artifact.resources.push(Resource {
        name: "WebSocket".into(),
        id: "gateway::SocketId".into(),
        constructor: ResourceMethod {
            name: "open".into(),
            method: "ws_open".into(),
        },
        methods: vec![
            ResourceMethod {
                name: "send".into(),
                method: "ws_send".into(),
            },
            ResourceMethod {
                name: "receive".into(),
                method: "ws_receive".into(),
            },
        ],
        close: "ws_close".into(),
    });
    artifact.resources.push(Resource {
        name: "RedisSubscription".into(),
        id: "gateway::SubscriptionId".into(),
        constructor: ResourceMethod {
            name: "open".into(),
            method: "redis_subscribe".into(),
        },
        methods: vec![ResourceMethod {
            name: "receive".into(),
            method: "redis_receive".into(),
        }],
        close: "redis_unsubscribe".into(),
    });
    artifact.contract()?;
    Ok(artifact)
}

fn services() -> io::Result<prebind_codegen::Artifact> {
    use prebind_codegen::{Resource, ResourceMethod};

    let mut artifact = prebind_codegen::export(SERVICES, "Services", "1.3.0")?;
    artifact.resources.push(Resource {
        name: "DirectoryWatch".into(),
        id: "services::WatchId".into(),
        constructor: ResourceMethod {
            name: "open".into(),
            method: "notify_open".into(),
        },
        methods: vec![ResourceMethod {
            name: "poll".into(),
            method: "notify_poll".into(),
        }],
        close: "notify_close".into(),
    });
    artifact.contract()?;
    Ok(artifact)
}

pub(crate) fn run(name: &str, manifest: &Path, refresh: bool) -> io::Result<()> {
    let (provider, prefix) = prepared(name).ok_or_else(|| {
        invalid("unknown prepared provider or alias; see docs/guides/catalog.md for the allowlist")
    })?;
    let (source, bin) = match provider {
        "webview" => ("examples/webview/provider/Cargo.toml", "webview-provider"),
        "studio" => (
            "examples/recipes/provider/Cargo.toml",
            "prebind-studio-provider",
        ),
        "toolbox" => (
            "examples/toolbox/provider/Cargo.toml",
            "prebind-toolbox-provider",
        ),
        "services" => (
            "examples/services/provider/Cargo.toml",
            "prebind-services-provider",
        ),
        "gateway" => (
            "examples/gateway/provider/Cargo.toml",
            "prebind-gateway-provider",
        ),
        "compute" => (
            "examples/compute/provider/Cargo.toml",
            "prebind-compute-provider",
        ),
        "media" => (
            "examples/media/provider/Cargo.toml",
            "prebind-media-provider",
        ),
        "inference" => (
            "examples/inference/provider/Cargo.toml",
            "prebind-inference-provider",
        ),
        _ => unreachable!("fixed preparation entries"),
    };
    let host = install::current_host()?;
    let project = Project::open(manifest)?;
    let path = project.root.join("Prebind.toml");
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
        return Err(invalid("unexpected table in Prebind.toml"));
    }
    let artifact = match provider {
        "webview" => prebind_codegen::export(WEBVIEW, "Desktop", "1.1.0")?,
        "studio" => prebind_codegen::recipe(STUDIO)?.artifact,
        "toolbox" => prebind_codegen::export(TOOLBOX, "Toolbox", "1.1.0")?,
        "services" => services()?,
        "gateway" => gateway()?,
        "compute" => prebind_codegen::export(COMPUTE, "Compute", "1.0.0")?,
        "media" => prebind_codegen::export(MEDIA, "Media", "1.3.0")?,
        "inference" => prebind_codegen::export(INFERENCE, "Inference", "1.2.0")?,
        _ => unreachable!("fixed preparation entries"),
    };
    if !prefix.is_empty()
        && !artifact
            .methods
            .iter()
            .any(|method| method.name.starts_with(prefix))
    {
        return Err(invalid("prepared alias has no matching operations"));
    }
    catalog_alias(&spec, name)?;
    if name != provider
        && spec
            .get("providers")
            .and_then(|table| table.get(name))
            .is_some()
    {
        return Err(invalid("a named provider already uses this alias"));
    }
    let bytes = prebind::serde_json::to_vec_pretty(&artifact)?;
    let providers = edit::child(spec.as_table_mut(), "providers", true)?
        .as_table_like_mut()
        .expect("validated providers");
    let tables = edit::child(providers, provider, true)?
        .as_table_like_mut()
        .expect("validated provider");
    let targets = edit::child(tables, "targets", true)?
        .as_table_like_mut()
        .expect("validated targets");
    let rebuild = if targets.contains_key(&host) {
        let selection = fetch::selection(&project.root, provider, &host)?;
        if selection.is_release() {
            return Err(invalid(
                "refusing to replace an external release mapping in Prebind.toml",
            ));
        }
        let (current, _) = Cache::open(&host)?.read(&selection.key)?;
        if refresh {
            check_refresh(provider, selection.prepared, &current.artifact, &artifact)?;
            true
        } else if current.bytes == bytes {
            false
        } else {
            return Err(invalid(format!(
                "existing {provider} catalog mapping differs from the trusted recipe; review the change and run cargo prebind prepare {name} --refresh"
            )));
        }
    } else {
        if refresh {
            return Err(invalid(format!(
                "no existing {provider} mapping for {host}; start with cargo prebind prepare {name}"
            )));
        }
        true
    };
    if rebuild {
        let checkout = build::workspace()?;
        let source = build::regular_file(&checkout.join(source))?;
        let cargo =
            build::ensure_tree(&checkout, &["target", "providers", &bin.replace('-', "_")])?;
        let provider_exe =
            build::compile(&source, &cargo, &host, bin, build::Profile::OfflineRelease)?;
        let pin = prebind::digest(&provider_exe)?;
        prebind::Runtime::spawn(&provider_exe, &pin, std::time::Duration::from_secs(5))?
            .require(artifact.contract()?)?;
        let temp = tempfile::NamedTempFile::new()?;
        std::fs::write(temp.path(), bytes)?;
        let named = Named::read(temp.path(), None)?;
        let key = Cache::open(&host)?.put(&named, &provider_exe, &pin)?;
        let mut target = Table::new();
        target.insert("contract_sha256", toml_edit::value(&key.contract));
        target.insert("provider_sha256", toml_edit::value(&key.provider));
        target.insert("prepared", toml_edit::value(provider));
        targets.insert(&host, Item::Table(target));
        cache::print_key(&key, &host);
    }
    if name != provider {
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
    if refresh {
        println!("manifest unchanged; use cargo prebind update {name} to preview the new pins");
    }
    Ok(())
}

fn check_refresh(
    provider: &str,
    marked: bool,
    current: &prebind_codegen::Artifact,
    next: &prebind_codegen::Artifact,
) -> io::Result<()> {
    let legacy_webview = provider == "webview"
        && (current == &prebind_codegen::export(WEBVIEW, "Desktop", "1.0.0")?
            || current == &prebind_codegen::export(WEBVIEW_V1, "Desktop", "1.0.0")?);
    if !marked && !legacy_webview {
        return Err(invalid(
            "existing pin is not a recognized checkout-prepared mapping; refusing to replace it",
        ));
    }
    prebind_codegen::compatibility::check(current, next)?;
    Ok(())
}
