use std::collections::BTreeMap;
use std::io;

use super::{Artifact, Case, DefinitionKind, Member, Payload};

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Change {
    pub breaking: bool,
    pub description: String,
}

/// Describe API and wire changes. A package version bump does not waive breaks.
pub fn diff(old: &Artifact, new: &Artifact) -> io::Result<Vec<Change>> {
    old.contract()?;
    new.contract()?;
    let mut changes = Vec::new();
    let mut push = |breaking, description| {
        changes.push(Change {
            breaking,
            description,
        })
    };
    if old.name != new.name {
        push(
            true,
            format!("library name changed: {} -> {}", old.name, new.name),
        );
    }
    if old.version != new.version {
        push(
            true,
            format!("library major changed: {} -> {}", old.version, new.version),
        );
    }
    if old.api != new.api {
        push(
            true,
            format!("trait name changed: {} -> {}", old.api, new.api),
        );
    }
    if old.package_version != new.package_version {
        push(
            false,
            format!(
                "package version changed: {} -> {}",
                old.package_version, new.package_version
            ),
        );
    }

    let old_types: BTreeMap<_, _> = old.types.iter().map(|def| (def.id.as_str(), def)).collect();
    let new_types: BTreeMap<_, _> = new.types.iter().map(|def| (def.id.as_str(), def)).collect();
    let mut docs_changed = old.docs != new.docs;
    for (id, def) in &old_types {
        if let Some(next) = new_types.get(id) {
            if !same_kind(&def.kind, &next.kind) {
                push(true, format!("type changed: {id}"));
            } else if *def != *next {
                docs_changed = true;
            }
        } else {
            push(true, format!("type removed: {id}"));
        }
    }
    for id in new_types.keys().filter(|id| !old_types.contains_key(*id)) {
        push(false, format!("type added: {id}"));
    }

    let old_methods: BTreeMap<_, _> = old
        .methods
        .iter()
        .map(|method| (method.name.as_str(), method))
        .collect();
    let new_methods: BTreeMap<_, _> = new
        .methods
        .iter()
        .map(|method| (method.name.as_str(), method))
        .collect();
    for (name, method) in &old_methods {
        if let Some(next) = new_methods.get(name) {
            if method.output != next.output || !same_members(&method.params, &next.params) {
                push(
                    true,
                    format!("method signature or argument order changed: {name}"),
                );
            }
            if method.parallel != next.parallel {
                push(
                    method.parallel,
                    format!("parallel scheduling policy changed: {name}"),
                );
            }
            if method.docs != next.docs
                || method
                    .params
                    .iter()
                    .zip(&next.params)
                    .any(|(a, b)| a.docs != b.docs)
            {
                docs_changed = true;
            }
        } else {
            push(true, format!("method removed: {name}"));
        }
    }
    for name in new_methods
        .keys()
        .filter(|name| !old_methods.contains_key(*name))
    {
        let shadows_batch = name
            .strip_suffix("_many")
            .is_some_and(|base| old_methods.contains_key(base));
        if shadows_batch {
            push(
                true,
                format!("method replaces generated batch helper: {name}"),
            );
        } else {
            push(false, format!("method added: {name}"));
        }
    }
    if docs_changed {
        push(false, "documentation changed".into());
    }
    for resource in &old.resources {
        match new
            .resources
            .iter()
            .find(|other| other.name == resource.name)
        {
            None => push(true, format!("resource removed: {}", resource.name)),
            Some(next) if next != resource => push(
                true,
                format!("resource lifecycle changed: {}", resource.name),
            ),
            _ => {}
        }
    }
    for resource in &new.resources {
        if !old
            .resources
            .iter()
            .any(|other| other.name == resource.name)
        {
            push(false, format!("resource added: {}", resource.name));
        }
    }
    if old.image_pipeline != new.image_pipeline {
        if new.image_pipeline {
            push(false, "image pipeline builder added".into());
        } else {
            push(true, "image pipeline builder removed".into());
        }
    }
    changes.sort_unstable_by(|a, b| a.description.cmp(&b.description));
    Ok(changes)
}

fn same_members(a: &[Member], b: &[Member]) -> bool {
    a.len() == b.len()
        && a.iter()
            .zip(b)
            .all(|(a, b)| a.name == b.name && a.shape == b.shape)
}

fn same_cases(a: &[Case], b: &[Case]) -> bool {
    a.len() == b.len()
        && a.iter().zip(b).all(|(a, b)| {
            a.name == b.name
                && match (&a.payload, &b.payload) {
                    (Payload::Named(a), Payload::Named(b)) => same_members(a, b),
                    (a, b) => a == b,
                }
        })
}

fn same_kind(a: &DefinitionKind, b: &DefinitionKind) -> bool {
    match (a, b) {
        (DefinitionKind::Struct(a), DefinitionKind::Struct(b)) => same_members(a, b),
        (DefinitionKind::Enum(a), DefinitionKind::Enum(b))
        | (DefinitionKind::Error(a), DefinitionKind::Error(b)) => same_cases(a, b),
        (DefinitionKind::Alias(a), DefinitionKind::Alias(b)) => a == b,
        _ => false,
    }
}
