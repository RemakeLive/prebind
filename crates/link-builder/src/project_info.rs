use std::ffi::OsStr;
use std::io;
use std::path::Path;

use link_codegen::Artifact;
use toml_edit::{value, Item};

use crate::{
    cache::{self, Cache, Key},
    edit::{self, Manifest},
    fetch,
    install::{self, Project},
    invalid,
};

pub(crate) fn check(path: &Path) -> io::Result<()> {
    let host = install::current_host()?;
    let project = Project::open(path)?;
    match install::check_open(&project, &host)? {
        Some(lock) => println!("installation=verified\ngeneration={}", lock.generation),
        None => println!("installation=not configured"),
    }
    Ok(())
}

pub(crate) fn list(mode: &str, path: &Path, name: Option<&OsStr>) -> io::Result<()> {
    let name = name.map(cache::word).transpose()?;
    let host = install::current_host()?;
    let project = Project::open(path)?;
    let mut cache = None;
    let entries = install::configuration(&project, &host, &mut cache)?.unwrap_or_default();
    if mode == "outdated" && !cache::exists(&project.root.join("Link.toml"))? {
        println!("catalog=not configured");
        return Ok(());
    }
    let mut found = false;
    for entry in entries {
        if name.is_some_and(|name| {
            name != entry.name && !entry.aliases.iter().any(|alias| alias == name)
        }) {
            continue;
        }
        found = true;
        match mode {
            "outdated" => {
                let Some(old) = entry.cached else {
                    continue;
                };
                let Some(selection) = fetch::candidate(&project.root, &entry.name, &host)? else {
                    continue;
                };
                if old != selection.key {
                    let cache = cache.as_ref().expect("cached provider");
                    let (a, _) = cache.read(&old)?;
                    let (b, _) = cache.read(&selection.key)?;
                    let verdict = match compatible(&a.artifact, &b.artifact) {
                        Ok(()) => "compatible",
                        Err(_) => "blocked",
                    };
                    println!(
                        "{} {} -> {} {verdict}",
                        entry.name, a.artifact.package_version, b.artifact.package_version
                    );
                }
            }
            _ => {
                println!(
                    "{} v{} api={} source={}",
                    entry.name,
                    entry.version,
                    entry.api,
                    if entry.cached.is_some() {
                        "cache"
                    } else {
                        "local"
                    }
                );
                if !entry.aliases.is_empty() {
                    println!("  aliases={}", entry.aliases.join(","));
                }
                if mode == "info" {
                    println!("  target={host}\n  provider_sha256={}", entry.pin);
                    if let Some(named) = entry.named {
                        let prefix = name
                            .and_then(crate::prepare::prepared)
                            .filter(|(canonical, prefix)| {
                                *canonical == entry.name && !prefix.is_empty()
                            })
                            .map(|(_, prefix)| prefix);
                        println!(
                            "  package_version={}\n  contract_sha256={}",
                            named.artifact.package_version, named.sha256
                        );
                        for method in &named.artifact.methods {
                            if prefix.is_none_or(|prefix| method.name.starts_with(prefix)) {
                                println!("  method={}", method.name);
                            }
                        }
                    }
                }
            }
        }
    }
    if name.is_some() && !found {
        return Err(invalid("no configured provider by that name"));
    }
    Ok(())
}

fn compatible(old: &Artifact, next: &Artifact) -> io::Result<()> {
    if old.name != next.name || old.version != next.version || old.api != next.api {
        return Err(invalid(
            "update cannot change the provider name, wire version, or generated API",
        ));
    }
    for change in link_codegen::diff(old, next)? {
        if change.breaking {
            return Err(invalid(format!(
                "breaking provider update: {}",
                change.description
            )));
        }
    }
    let a = semver::Version::parse(&old.package_version).map_err(io::Error::other)?;
    let b = semver::Version::parse(&next.package_version).map_err(io::Error::other)?;
    if b.cmp_precedence(&a).is_lt() {
        return Err(invalid("provider update would downgrade the package"));
    }
    link_codegen::compatibility::check(old, next)?;
    Ok(())
}

pub(crate) enum Direction {
    Update,
    Rollback,
}

pub(crate) fn update(
    name: &OsStr,
    path: &Path,
    apply: bool,
    direction: Direction,
) -> io::Result<()> {
    let command = match direction {
        Direction::Update => "update",
        Direction::Rollback => "rollback",
    };
    let name = cache::word(name)?;
    install::module_name(name)?;
    let host = install::current_host()?;
    let project = Project::open(path)?;
    let mut manifest = Manifest::read(&project.manifest)?;
    let entries = edit::link_item(&mut manifest.document, false)?
        .as_table_like_mut()
        .expect("validated Link providers");
    let canonical = entries
        .iter()
        .find(|(candidate, entry)| {
            *candidate == name
                || entry
                    .get("aliases")
                    .and_then(Item::as_array)
                    .is_some_and(|aliases| aliases.iter().any(|alias| alias.as_str() == Some(name)))
        })
        .map(|(canonical, _)| canonical.to_owned())
        .ok_or_else(|| invalid("no configured provider by that name"))?;
    let entry = entries
        .get_mut(&canonical)
        .and_then(Item::as_table_like_mut)
        .ok_or_else(|| invalid("configured provider entry is not a table"))?;
    let old_contract = entry
        .get("contract_sha256")
        .and_then(Item::as_str)
        .map(str::to_owned);
    if entry.get("contract").is_some() {
        return Err(invalid(format!(
            "{command} supports explicitly cached providers only"
        )));
    }
    let target = entry
        .get_mut("targets")
        .and_then(Item::as_table_like_mut)
        .and_then(|targets| targets.get_mut(&host))
        .and_then(Item::as_table_like_mut)
        .ok_or_else(|| invalid("provider has no current-host target"))?;
    let current = Key::new(
        target
            .get("contract_sha256")
            .and_then(Item::as_str)
            .or(old_contract.as_deref())
            .ok_or_else(|| invalid("missing contract pin"))?,
        target
            .get("provider_sha256")
            .and_then(Item::as_str)
            .ok_or_else(|| {
                invalid(format!(
                    "{command} supports explicitly cached providers only"
                ))
            })?,
    )?;
    let next = fetch::selection(&project.root, &canonical, &host)?.key;
    let cache = Cache::open(&host)?;
    let (old, _) = cache.read(&current)?;
    let (new, provider) = cache.read(&next)?;
    match direction {
        Direction::Update => compatible(&old.artifact, &new.artifact)?,
        Direction::Rollback => {
            let current =
                semver::Version::parse(&old.artifact.package_version).map_err(io::Error::other)?;
            let prior =
                semver::Version::parse(&new.artifact.package_version).map_err(io::Error::other)?;
            if !prior.cmp_precedence(&current).is_lt() {
                return Err(invalid(
                    "rollback requires a strictly lower authorized package version",
                ));
            }
            compatible(&new.artifact, &old.artifact)?;
            if let Some(change) = link_codegen::diff(&old.artifact, &new.artifact)?
                .into_iter()
                .find(|change| change.breaking)
            {
                return Err(invalid(format!(
                    "breaking provider rollback: {}",
                    change.description
                )));
            }
        }
    }
    if old.artifact.name != canonical {
        return Err(invalid(
            "configured provider identity does not match the cache",
        ));
    }
    if current == next {
        println!("provider={canonical} update=none");
        return Ok(());
    }
    println!(
        "provider={canonical} compatible={} -> {}",
        old.artifact.package_version, new.artifact.package_version
    );
    println!(
        "contract_sha256={}\nprovider_sha256={}",
        next.contract, next.provider
    );
    if !apply {
        println!("preview only; use cargo link {command} {name} --apply");
        return Ok(());
    }
    link::Runtime::spawn(&provider, &next.provider, std::time::Duration::from_secs(5))?
        .require(new.artifact.contract()?)?;
    target.insert("provider_sha256", value(&next.provider));
    target.insert("contract_sha256", value(&next.contract));
    let revised = manifest.document.to_string();
    let original = manifest.original.clone();
    let claimed = cache.claim(&next, &project.manifest)?;
    if let Err(error) = manifest.save() {
        if claimed {
            cache.release(&next, &project.manifest)?;
        }
        return Err(error);
    }
    drop(cache);
    if let Err(error) = install::install_open(&project, &host) {
        edit::replace(&project.manifest, revised.as_bytes(), &original)?;
        if claimed {
            Cache::open(&host)?.release(&next, &project.manifest)?;
        }
        return Err(error);
    }
    Cache::open(&host)?.release(&current, &project.manifest)?;
    Ok(())
}
