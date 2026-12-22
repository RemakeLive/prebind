use std::collections::{BTreeMap, BTreeSet};
use std::fmt;
use std::io;
use std::path::Path;

use prebind::serde::{de, Deserialize, Deserializer, Serialize};
use prebind::serde_json::{self, Value};

use crate::{cache, invalid};

const MAX_BYTES: usize = 16 * 1024 * 1024;
const MAX_ITEMS: usize = 65_536;
const MAX_DEPTH: usize = 32;

#[derive(Deserialize)]
#[serde(crate = "prebind::serde")]
struct Document {
    format_version: u64,
    root: u32,
    crate_version: Option<String>,
    #[serde(deserialize_with = "read_index")]
    index: Index,
}

#[derive(Serialize)]
#[serde(crate = "prebind::serde")]
pub(super) struct Analysis {
    format_version: u64,
    items: Vec<Item>,
    wrapped_functions: Vec<String>,
    not_in_rustdoc: Vec<String>,
    not_wrapped: Vec<String>,
}

#[derive(Serialize)]
#[serde(crate = "prebind::serde")]
struct Item {
    path: String,
    kind: &'static str,
}

pub(super) fn analyze(
    path: &Path,
    library: &str,
    version: &str,
    wrapped: &BTreeSet<String>,
) -> io::Result<Analysis> {
    let raw = cache::read_bounded(path, MAX_BYTES)?;
    let doc: Document = serde_json::from_slice(&raw)?;
    if doc.format_version == 0 {
        return Err(malformed());
    }
    let entry = get(&doc.index, doc.root)?;
    let module = inner(entry)?;
    if entry["name"].as_str() != Some(library)
        || entry["visibility"].as_str() != Some("public")
        || entry["crate_id"].as_u64() != Some(0)
        || module.0 != "module"
        || module.1["is_crate"].as_bool() != Some(true)
        || doc
            .crate_version
            .as_deref()
            .is_some_and(|actual| actual != version)
    {
        return Err(invalid(
            "Rustdoc JSON root does not match the selected library",
        ));
    }
    let mut tree = Tree {
        index: &doc.index,
        visited: BTreeSet::new(),
        items: BTreeSet::new(),
        functions: BTreeSet::new(),
    };
    tree.walk(doc.root, library, "", 0)?;
    let qualified = |name: &String| format!("{library}::{name}");
    Ok(Analysis {
        format_version: doc.format_version,
        items: tree
            .items
            .into_iter()
            .map(|(path, kind)| Item { path, kind })
            .collect(),
        wrapped_functions: wrapped
            .intersection(&tree.functions)
            .map(qualified)
            .collect(),
        not_in_rustdoc: wrapped.difference(&tree.functions).map(qualified).collect(),
        not_wrapped: tree.functions.difference(wrapped).map(qualified).collect(),
    })
}

type Index = BTreeMap<u32, Value>;

fn read_index<'de, D: Deserializer<'de>>(deserializer: D) -> Result<Index, D::Error> {
    struct Entries;
    impl<'de> de::Visitor<'de> for Entries {
        type Value = Index;

        fn expecting(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
            formatter.write_str("a bounded index of unique numeric Rustdoc IDs")
        }

        fn visit_map<A: de::MapAccess<'de>>(self, mut map: A) -> Result<Index, A::Error> {
            let mut entries = Index::new();
            while let Some(key) = map.next_key::<String>()? {
                let id = key
                    .parse::<u32>()
                    .ok()
                    .filter(|id| id.to_string() == key)
                    .ok_or_else(|| de::Error::custom("invalid Rustdoc index ID"))?;
                if entries.len() >= MAX_ITEMS || entries.contains_key(&id) {
                    return Err(de::Error::custom(
                        "duplicate Rustdoc index ID or item limit exceeded",
                    ));
                }
                entries.insert(id, map.next_value()?);
            }
            Ok(entries)
        }
    }
    deserializer.deserialize_map(Entries)
}

struct Tree<'a> {
    index: &'a Index,
    visited: BTreeSet<u32>,
    items: BTreeSet<(String, &'static str)>,
    functions: BTreeSet<String>,
}

impl Tree<'_> {
    fn walk(&mut self, node: u32, library: &str, parent: &str, depth: usize) -> io::Result<()> {
        if depth > MAX_DEPTH || !self.visited.insert(node) {
            return Err(invalid(
                "Rustdoc JSON has a cycle, repeated item or excessive module depth",
            ));
        }
        let entry = get(self.index, node)?;
        let (kind, payload) = inner(entry)?;
        let crate_id = id(&entry["crate_id"])?;
        let public = match &entry["visibility"] {
            Value::String(visibility) if visibility == "public" => true,
            Value::String(visibility) if matches!(visibility.as_str(), "default" | "crate") => {
                false
            }
            Value::Object(value)
                if value.len() == 1
                    && value.get("restricted").is_some_and(|restricted| {
                        id(&restricted["parent"]).is_ok() && restricted["path"].is_string()
                    }) =>
            {
                false
            }
            _ => return Err(malformed()),
        };
        if crate_id != 0 || !public {
            return Ok(());
        }
        let kind = match kind {
            "module" => "module",
            "function" => "function",
            "struct" => "struct",
            "enum" => "enum",
            "trait" => "trait",
            "use" | "extern_crate" | "union" | "type_alias" | "constant" | "static" | "macro"
            | "proc_macro" | "primitive" | "extern_type" | "trait_alias" => return Ok(()),
            _ => return Err(malformed()),
        };
        let well_formed = match kind {
            "function" => {
                payload["sig"].is_object()
                    && payload["generics"].is_object()
                    && payload["header"].is_object()
                    && payload["has_body"].is_boolean()
            }
            "struct" => {
                (payload["kind"].as_str() == Some("unit") || payload["kind"].is_object())
                    && payload["generics"].is_object()
                    && payload["impls"].is_array()
            }
            "enum" => {
                payload["generics"].is_object()
                    && payload["has_stripped_variants"].is_boolean()
                    && payload["variants"].is_array()
                    && payload["impls"].is_array()
            }
            "trait" => {
                payload["items"].is_array()
                    && payload["generics"].is_object()
                    && payload["bounds"].is_array()
                    && payload["implementations"].is_array()
            }
            _ => true,
        };
        if !well_formed {
            return Err(malformed());
        }
        let name = entry["name"]
            .as_str()
            .filter(|name| {
                !name.is_empty()
                    && name.len() <= 256
                    && name.chars().all(|c| c.is_alphanumeric() || c == '_')
            })
            .ok_or_else(malformed)?;
        let relative = match (depth, parent.is_empty()) {
            (0, _) => String::new(),
            (_, true) => name.to_owned(),
            _ => format!("{parent}::{name}"),
        };
        let qualified = if relative.is_empty() {
            library.to_owned()
        } else {
            format!("{library}::{relative}")
        };
        if qualified.len() > 1024 || !self.items.insert((qualified, kind)) {
            return Err(invalid(
                "Rustdoc JSON contains duplicate or oversized item paths",
            ));
        }
        if kind == "function" {
            self.functions.insert(relative.clone());
        }
        if kind == "module" {
            if payload["is_crate"].as_bool() != Some(depth == 0)
                || !payload["is_stripped"].is_boolean()
            {
                return Err(malformed());
            }
            let children = payload["items"]
                .as_array()
                .filter(|items| items.len() <= MAX_ITEMS)
                .ok_or_else(malformed)?;
            for child in children {
                self.walk(id(child)?, library, &relative, depth + 1)?;
            }
        }
        Ok(())
    }
}

fn id(value: &Value) -> io::Result<u32> {
    value
        .as_u64()
        .and_then(|id| u32::try_from(id).ok())
        .ok_or_else(malformed)
}

fn get(index: &Index, node: u32) -> io::Result<&Value> {
    let entry = index.get(&node).ok_or_else(malformed)?;
    if id(&entry["id"])? != node {
        return Err(malformed());
    }
    Ok(entry)
}

fn inner(entry: &Value) -> io::Result<(&str, &Value)> {
    let inner = entry["inner"]
        .as_object()
        .filter(|inner| inner.len() == 1)
        .ok_or_else(malformed)?;
    let (kind, payload) = inner.iter().next().ok_or_else(malformed)?;
    if !payload.is_object() && !matches!(kind.as_str(), "macro") {
        return Err(malformed());
    }
    Ok((kind, payload))
}

fn malformed() -> io::Error {
    invalid("invalid or unsupported Rustdoc JSON shape or item limit")
}
