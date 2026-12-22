use std::collections::BTreeMap;
use std::io;

use super::{Artifact, Case, DefinitionKind, Member, Payload};

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Change {
    pub breaking: bool,
    pub description: String,
}

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) enum Impact {
    Metadata,
    Additive,
    Breaking,
}

/// Describe API and wire changes. A package version bump does not waive breaks.
pub fn diff(old: &Artifact, new: &Artifact) -> io::Result<Vec<Change>> {
    Ok(changes(old, new)?
        .into_iter()
        .map(|(_, change)| change)
        .collect())
}

pub(crate) fn changes(old: &Artifact, new: &Artifact) -> io::Result<Vec<(Impact, Change)>> {
    old.contract()?;
    new.contract()?;
    let mut changes = Vec::new();
    let mut push = |impact, description| {
        changes.push((
            impact,
            Change {
                breaking: impact == Impact::Breaking,
                description,
            },
        ))
    };
    if old.name != new.name {
        push(
            Impact::Breaking,
            format!("library name changed: {} -> {}", old.name, new.name),
        );
    }
    if old.version != new.version {
        push(
            Impact::Breaking,
            format!("library major changed: {} -> {}", old.version, new.version),
        );
    }
    if old.api != new.api {
        push(
            Impact::Breaking,
            format!("trait name changed: {} -> {}", old.api, new.api),
        );
    }
    if old.package_version != new.package_version {
        push(
            Impact::Metadata,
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
                push(Impact::Breaking, format!("type changed: {id}"));
            } else if *def != *next {
                docs_changed = true;
            }
        } else {
            push(Impact::Breaking, format!("type removed: {id}"));
        }
    }
    for id in new_types.keys().filter(|id| !old_types.contains_key(*id)) {
        push(Impact::Additive, format!("type added: {id}"));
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
                    Impact::Breaking,
                    format!("method signature or argument order changed: {name}"),
                );
            }
            if method.parallel != next.parallel {
                push(
                    if method.parallel {
                        Impact::Breaking
                    } else {
                        Impact::Additive
                    },
                    format!("parallel scheduling policy changed: {name}"),
                );
            }
            if method.deprecated != next.deprecated {
                let (impact, description) = match (&method.deprecated, &next.deprecated) {
                    (None, Some(note)) => (
                        Impact::Additive,
                        format!("method deprecated: {name}: {note}"),
                    ),
                    (Some(_), None) => (Impact::Additive, format!("method undeprecated: {name}")),
                    (Some(_), Some(note)) => (
                        Impact::Metadata,
                        format!("deprecation note changed: {name}: {note}"),
                    ),
                    (None, None) => unreachable!(),
                };
                push(impact, description);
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
            push(Impact::Breaking, format!("method removed: {name}"));
        }
    }
    for name in new_methods
        .keys()
        .filter(|name| !old_methods.contains_key(*name))
    {
        if old_helper(old, name) {
            let helper = if name.ends_with("_many") {
                "batch helper"
            } else {
                "borrowed helper"
            };
            push(
                Impact::Breaking,
                format!("method replaces generated {helper}: {name}"),
            );
        } else {
            push(Impact::Additive, format!("method added: {name}"));
        }
    }
    if docs_changed {
        push(Impact::Metadata, "documentation changed".into());
    }
    for resource in &old.resources {
        match new
            .resources
            .iter()
            .find(|other| other.name == resource.name)
        {
            None => push(
                Impact::Breaking,
                format!("resource removed: {}", resource.name),
            ),
            Some(next)
                if next.id != resource.id
                    || next.constructor != resource.constructor
                    || next.close != resource.close
                    || !resource
                        .methods
                        .iter()
                        .all(|method| next.methods.contains(method)) =>
            {
                push(
                    Impact::Breaking,
                    format!("resource lifecycle changed: {}", resource.name),
                )
            }
            Some(next) if next.methods.len() > resource.methods.len() => push(
                Impact::Additive,
                format!("resource operations added: {}", resource.name),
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
            push(
                Impact::Additive,
                format!("resource added: {}", resource.name),
            );
        }
    }
    if old.image_pipeline != new.image_pipeline {
        if new.image_pipeline {
            push(Impact::Additive, "image pipeline builder added".into());
        } else {
            push(Impact::Breaking, "image pipeline builder removed".into());
        }
    }
    changes.sort_unstable_by(|a, b| a.1.description.cmp(&b.1.description));
    Ok(changes)
}

fn old_helper(old: &Artifact, name: &str) -> bool {
    use super::{Primitive, Shape};

    fn buffer(artifact: &Artifact, shape: &Shape) -> bool {
        match shape {
            Shape::Primitive(Primitive::Bytes | Primitive::String) => true,
            Shape::Ref(id) => artifact.types.iter().find(|def| &def.id == id).is_some_and(
                |def| matches!(&def.kind, DefinitionKind::Alias(shape) if buffer(artifact, shape)),
            ),
            _ => false,
        }
    }
    let Some((base, suffix)) = name.rsplit_once('_') else {
        return false;
    };
    old.methods
        .iter()
        .find(|method| method.name == base)
        .is_some_and(|method| match suffix {
            "many" => true,
            "ref" => method.params.iter().any(|p| buffer(old, &p.shape)),
            "into" => buffer(old, &method.output),
            _ => false,
        })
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
