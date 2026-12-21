use std::collections::{BTreeMap, BTreeSet};
use std::fs::{self, File};
use std::io::{self, Read};
use std::path::{Component, Path, PathBuf};

use syn::{
    punctuated::Punctuated, Attribute, Item as Syntax, Lit, MacroDelimiter, Meta, Token, Visibility,
};

use crate::{invalid, MAX_INPUT};

use super::Compatibility;

const MAX_MODULES: usize = 64;
const MAX_ITEMS: usize = 1024;
const MAX_FEATURE_DEPTH: usize = 16;
const MAX_FEATURE_PREDICATES: usize = 128;

#[derive(Default)]
pub(super) struct Module {
    pub path: String,
    pub items: Vec<Item>,
    pub types: BTreeMap<String, Decl>,
    pub bindings: BTreeSet<String>,
    pub glob: bool,
}

impl Module {
    pub fn qualified(&self, name: &str) -> String {
        if self.path.is_empty() {
            name.to_owned()
        } else {
            format!("{}::{name}", self.path)
        }
    }
}

pub(super) enum Item {
    Function(syn::ItemFn),
    Impl(syn::ItemImpl),
}

#[derive(Clone)]
pub(super) enum Decl {
    Struct(syn::ItemStruct),
    Enum(syn::ItemEnum),
    Alias(syn::ItemType),
    Reexport(syn::Path, Vec<Attribute>),
}

impl Decl {
    pub fn docs(&self) -> Vec<String> {
        docs(match self {
            Self::Struct(decl) => &decl.attrs,
            Self::Enum(decl) => &decl.attrs,
            Self::Alias(decl) => &decl.attrs,
            Self::Reexport(_, attrs) => attrs,
        })
    }
}

pub(super) struct Scan<'a> {
    package: PathBuf,
    pub modules: BTreeMap<String, Module>,
    pub reports: Vec<Compatibility>,
    left: usize,
    items: usize,
    seen: BTreeSet<PathBuf>,
    features: Option<&'a [&'a str]>,
}

impl<'a> Scan<'a> {
    pub fn read(package: &Path, root: &Path, features: Option<&'a [&'a str]>) -> io::Result<Self> {
        canonical_package(package)?;
        let mut scan = Self {
            package: package.to_owned(),
            modules: BTreeMap::new(),
            reports: Vec::new(),
            left: MAX_INPUT,
            items: 0,
            seen: BTreeSet::new(),
            features,
        };
        scan.file(
            root,
            root.parent()
                .ok_or_else(|| invalid("expected a library root"))?,
            String::new(),
            0,
        )?;
        Ok(scan)
    }

    fn file(&mut self, path: &Path, search: &Path, name: String, depth: usize) -> io::Result<()> {
        if !self.seen.insert(path.to_owned()) || self.seen.len() > MAX_MODULES {
            return Err(invalid(
                "declared module file reused or file limit exceeded",
            ));
        }
        let text = read(&self.package, path, self.left)?;
        self.left -= text.len();
        let file = syntax(&text)?;
        attributes(&file.attrs)?;
        self.module(file.items, search, name, depth)
    }

    fn module(
        &mut self,
        items: Vec<Syntax>,
        search: &Path,
        name: String,
        depth: usize,
    ) -> io::Result<()> {
        self.items += items.len();
        if depth > 12 || self.modules.len() >= MAX_MODULES || self.items > MAX_ITEMS {
            return Err(invalid(
                "Rust wrapper source exceeds module, item or nesting limits",
            ));
        }
        let mut module = Module {
            path: name.clone(),
            ..Default::default()
        };
        let mut children = Vec::new();
        for item in items {
            let (label, visibility, attrs) = match &item {
                Syntax::Fn(item) => (item.sig.ident.to_string(), Some(&item.vis), &item.attrs),
                Syntax::Struct(item) => (item.ident.to_string(), Some(&item.vis), &item.attrs),
                Syntax::Enum(item) => (item.ident.to_string(), Some(&item.vis), &item.attrs),
                Syntax::Mod(item) => (item.ident.to_string(), Some(&item.vis), &item.attrs),
                Syntax::Type(item) => (item.ident.to_string(), Some(&item.vis), &item.attrs),
                Syntax::Trait(item) => (item.ident.to_string(), Some(&item.vis), &item.attrs),
                Syntax::Union(item) => (item.ident.to_string(), Some(&item.vis), &item.attrs),
                Syntax::ExternCrate(item) => (
                    item.rename
                        .as_ref()
                        .map_or(&item.ident, |(_, ident)| ident)
                        .to_string(),
                    Some(&item.vis),
                    &item.attrs,
                ),
                Syntax::Use(item) => {
                    imported(&item.tree, &mut module);
                    if public(&item.vis)
                        && item.leading_colon.is_none()
                        && attributes(&item.attrs).is_ok()
                    {
                        if let Some((alias, path)) = reexport(&item.tree)
                            .filter(|(alias, _)| crate::type_name(alias).is_ok())
                        {
                            if module
                                .types
                                .insert(alias, Decl::Reexport(path, item.attrs.clone()))
                                .is_some()
                            {
                                return Err(invalid("duplicate public type"));
                            }
                            continue;
                        }
                    }
                    self.note(
                        module.qualified("<use>"),
                        "skipped",
                        "only explicit public crate-local type renames are resolved",
                    );
                    continue;
                }
                Syntax::Impl(item) => ("<impl>".into(), None, &item.attrs),
                Syntax::Macro(_) => {
                    module.glob = true;
                    self.note(
                        module.qualified("<macro>"),
                        "skipped",
                        "macros are never expanded",
                    );
                    continue;
                }
                _ => {
                    self.note(
                        module.qualified("<item>"),
                        "skipped",
                        "not a supported public declaration",
                    );
                    continue;
                }
            };
            let path = module.qualified(&label);
            let track_binding = !matches!(item, Syntax::Impl(_) | Syntax::Fn(_));
            if visibility.is_some_and(|vis| !public(vis)) {
                if track_binding {
                    module.bindings.insert(label.clone());
                }
                self.note(path, "skipped", "not publicly reachable");
                continue;
            }
            let attributes = match &item {
                Syntax::Fn(_)
                | Syntax::Mod(_)
                | Syntax::Struct(_)
                | Syntax::Enum(_)
                | Syntax::Type(_)
                | Syntax::Impl(_) => item_enabled(attrs, self.features),
                _ => attributes(attrs).map(|()| true),
            };
            match attributes {
                Ok(true) => {
                    if track_binding {
                        module.bindings.insert(label.clone());
                    }
                }
                Ok(false) => {
                    self.note(path, "skipped", "required Cargo feature is disabled");
                    continue;
                }
                Err(error) => {
                    if track_binding {
                        module.bindings.insert(label.clone());
                    }
                    self.note(path, "unsupported", &error.to_string());
                    continue;
                }
            }
            if visibility.is_some() {
                crate::identifier(&label)?;
            }
            match item {
                Syntax::Fn(function) => module.items.push(Item::Function(function)),
                Syntax::Struct(item) if item.generics.params.is_empty() && item.generics.where_clause.is_none() => {
                    if module.types.insert(label, Decl::Struct(item)).is_some() {
                        return Err(invalid("duplicate public type"));
                    }
                }
                Syntax::Enum(item) if item.generics.params.is_empty() && item.generics.where_clause.is_none() => {
                    if module.types.insert(label, Decl::Enum(item)).is_some() {
                        return Err(invalid("duplicate public type"));
                    }
                }
                Syntax::Type(item) if item.generics.params.is_empty() && item.generics.where_clause.is_none() => {
                    if module.types.insert(label, Decl::Alias(item)).is_some() {
                        return Err(invalid("duplicate public type"));
                    }
                }
                Syntax::Mod(item) if item.unsafety.is_none() => {
                    children.push((path, label, item));
                }
                Syntax::Impl(item) if item.trait_.is_none() && item.unsafety.is_none()
                    && item.generics.params.is_empty() && item.generics.where_clause.is_none()
                    && item.defaultness.is_none() => {
                    module.items.push(Item::Impl(item));
                }
                _ => self.note(path, "unsupported", "traits, generic types, trait impls and extern declarations require manual adapters"),
            }
        }
        if self.modules.insert(name, module).is_some() {
            return Err(invalid("duplicate declared Rust module"));
        }
        for (path, label, item) in children {
            let dir = search.join(&label);
            if let Some((_, items)) = item.content {
                self.module(items, &dir, path, depth + 1)?;
            } else {
                let first = search.join(format!("{label}.rs"));
                let second = dir.join("mod.rs");
                let source = match (
                    exists(&self.package, &first)?,
                    exists(&self.package, &second)?,
                ) {
                    (true, false) => first,
                    (false, true) => second,
                    (true, true) => return Err(invalid("ambiguous declared module path")),
                    (false, false) => {
                        return Err(invalid(format!("missing declared module file: {path}")))
                    }
                };
                self.file(&source, &dir, path, depth + 1)?;
            }
        }
        Ok(())
    }

    fn note(&mut self, item: String, classification: &'static str, reason: &str) {
        self.reports.push(Compatibility {
            item,
            classification,
            reason: reason.into(),
        });
    }
}

fn reexport(tree: &syn::UseTree) -> Option<(String, syn::Path)> {
    use syn::UseTree;
    let UseTree::Path(root) = tree else {
        return None;
    };
    if root.ident != "crate" {
        return None;
    }
    let mut path = String::from("crate");
    let mut tree = root.tree.as_ref();
    while let UseTree::Path(part) = tree {
        path.push_str("::");
        path.push_str(&part.ident.to_string());
        tree = &part.tree;
    }
    let UseTree::Rename(rename) = tree else {
        return None;
    };
    if rename.ident == "self" || rename.rename == "_" {
        return None;
    }
    path.push_str("::");
    path.push_str(&rename.ident.to_string());
    Some((rename.rename.to_string(), syn::parse_str(&path).ok()?))
}

pub(super) fn docs(attrs: &[Attribute]) -> Vec<String> {
    attrs
        .iter()
        .filter_map(|attr| {
            let Meta::NameValue(value) = &attr.meta else {
                return None;
            };
            if !attr.path().is_ident("doc") {
                return None;
            }
            let syn::Expr::Lit(expr) = &value.value else {
                return None;
            };
            let Lit::Str(doc) = &expr.lit else {
                return None;
            };
            Some(doc.value())
        })
        .collect()
}

pub(super) fn canonical_package(package: &Path) -> io::Result<()> {
    if !package.is_absolute() || package.canonicalize()? != package || !package.is_dir() {
        return Err(invalid(
            "wrap package must be a canonical non-symlink directory",
        ));
    }
    Ok(())
}

fn imported(tree: &syn::UseTree, module: &mut Module) {
    match tree {
        syn::UseTree::Path(path) => {
            if matches!(&*path.tree, syn::UseTree::Name(name) if name.ident == "self") {
                module.bindings.insert(path.ident.to_string());
            } else {
                imported(&path.tree, module);
            }
        }
        syn::UseTree::Name(name) if name.ident == "self" => module.glob = true,
        syn::UseTree::Name(name) => {
            module.bindings.insert(name.ident.to_string());
        }
        syn::UseTree::Rename(name) => {
            module.bindings.insert(name.rename.to_string());
        }
        syn::UseTree::Group(group) => {
            for item in &group.items {
                imported(item, module);
            }
        }
        syn::UseTree::Glob(_) => module.glob = true,
    }
}

pub(super) fn public(visibility: &Visibility) -> bool {
    matches!(visibility, Visibility::Public(_))
}

pub(super) fn item_enabled(attrs: &[Attribute], features: Option<&[&str]>) -> io::Result<bool> {
    match features {
        Some(features) => feature_gates(attrs, features),
        None => attributes(attrs).map(|()| true),
    }
}

fn feature_gates(attrs: &[Attribute], features: &[&str]) -> io::Result<bool> {
    let mut enabled = true;
    let mut remaining = MAX_FEATURE_PREDICATES;
    for attr in attrs {
        if !attr.path().is_ident("cfg") {
            attributes(std::slice::from_ref(attr))?;
            continue;
        }
        let Meta::List(list) = &attr.meta else {
            return Err(unsupported_predicate());
        };
        let predicates = feature_children(list)?;
        if predicates.len() != 1 {
            return Err(unsupported_predicate());
        }
        enabled &= feature_predicate(&predicates[0], features, 0, &mut remaining)?;
    }
    Ok(enabled)
}

fn feature_predicate(
    meta: &Meta,
    features: &[&str],
    depth: usize,
    remaining: &mut usize,
) -> io::Result<bool> {
    if depth > MAX_FEATURE_DEPTH {
        return Err(invalid("Cargo feature predicate nesting limit exceeded"));
    }
    *remaining = remaining
        .checked_sub(1)
        .ok_or_else(|| invalid("Cargo feature predicate budget exceeded"))?;
    match meta {
        Meta::NameValue(value) if value.path.is_ident("feature") => {
            let syn::Expr::Lit(expr) = &value.value else {
                return Err(unsupported_predicate());
            };
            let Lit::Str(feature) = &expr.lit else {
                return Err(unsupported_predicate());
            };
            if !expr.attrs.is_empty() || !feature.suffix().is_empty() {
                return Err(unsupported_predicate());
            }
            Ok(features.contains(&feature.value().as_str()))
        }
        Meta::List(list) if list.path.is_ident("not") => {
            let children = feature_children(list)?;
            if children.len() != 1 {
                return Err(invalid("Cargo feature not(...) requires one predicate"));
            }
            Ok(!feature_predicate(
                &children[0],
                features,
                depth + 1,
                remaining,
            )?)
        }
        Meta::List(list) if list.path.is_ident("all") || list.path.is_ident("any") => {
            let all = list.path.is_ident("all");
            let mut enabled = all;
            for child in feature_children(list)? {
                let matched = feature_predicate(&child, features, depth + 1, remaining)?;
                if all {
                    enabled &= matched;
                } else {
                    enabled |= matched;
                }
            }
            Ok(enabled)
        }
        _ => Err(unsupported_predicate()),
    }
}

fn feature_children(list: &syn::MetaList) -> io::Result<Punctuated<Meta, Token![,]>> {
    if !matches!(list.delimiter, MacroDelimiter::Paren(_)) {
        return Err(unsupported_predicate());
    }
    list.parse_args_with(Punctuated::<Meta, Token![,]>::parse_terminated)
        .map_err(|_| unsupported_predicate())
}

fn unsupported_predicate() -> io::Error {
    invalid("conditional declarations only support Cargo feature predicates and all/any/not")
}

pub(super) fn attributes(attrs: &[Attribute]) -> io::Result<()> {
    for attribute in attrs {
        let path = attribute.path();
        let harmless = match &attribute.meta {
            Meta::NameValue(value) if path.is_ident("doc") => {
                matches!(&value.value, syn::Expr::Lit(value) if matches!(value.lit, Lit::Str(_)))
            }
            Meta::List(list) if path.is_ident("derive") => list
                .parse_args_with(
                    syn::punctuated::Punctuated::<syn::Path, syn::Token![,]>::parse_terminated,
                )
                .is_ok_and(|values| {
                    values.iter().all(|path| {
                        path.get_ident().is_some_and(|ident| {
                            matches!(
                                ident.to_string().as_str(),
                                "Clone"
                                    | "Copy"
                                    | "Debug"
                                    | "PartialEq"
                                    | "Eq"
                                    | "PartialOrd"
                                    | "Ord"
                                    | "Hash"
                                    | "Default"
                            )
                        })
                    })
                }),
            Meta::List(_) => ["allow", "warn", "deny", "forbid"]
                .iter()
                .any(|name| path.is_ident(name)),
            Meta::Path(_) => path.is_ident("inline") || path.is_ident("must_use"),
            _ => false,
        };
        if !harmless {
            if path.is_ident("cfg") || path.is_ident("cfg_attr") {
                return Err(invalid("conditional declarations are not resolved"));
            }
            return Err(invalid(
                "unsupported attribute (no macro expansion, path overrides or non-exhaustive DTOs)",
            ));
        }
    }
    Ok(())
}

fn exists(package: &Path, path: &Path) -> io::Result<bool> {
    let relative = path
        .strip_prefix(package)
        .map_err(|_| invalid("Rust source must be inside its package"))?;
    let mut previous = package.to_owned();
    for part in relative.components() {
        let Component::Normal(part) = part else {
            return Err(invalid("unsafe Rust source path"));
        };
        previous.push(part);
        match fs::symlink_metadata(&previous) {
            Ok(meta) if meta.file_type().is_symlink() => {
                return Err(invalid("symlink in declared Rust source path"))
            }
            Ok(_) => {}
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(false),
            Err(error) => return Err(error),
        }
    }
    Ok(true)
}

pub(super) fn read(package: &Path, path: &Path, limit: usize) -> io::Result<String> {
    if !exists(package, path)? || !fs::symlink_metadata(path)?.is_file() {
        return Err(invalid("expected a regular declared Rust source file"));
    }
    let mut bytes = Vec::new();
    File::open(path)?
        .take(limit as u64 + 1)
        .read_to_end(&mut bytes)?;
    if bytes.len() > limit {
        return Err(invalid("Rust source exceeds the 1 MiB wrap limit"));
    }
    String::from_utf8(bytes).map_err(io::Error::other)
}

pub(super) fn syntax(text: &str) -> io::Result<syn::File> {
    let tokens = text
        .parse::<proc_macro2::TokenStream>()
        .map_err(|error| invalid(error.to_string()))?;
    crate::source::check_nesting(tokens, 0)?;
    syn::parse_file(text).map_err(|error| invalid(error.to_string()))
}

#[cfg(test)]
mod tests {
    use syn::parse_quote;

    use super::*;

    #[test]
    fn feature_gates_evaluate_empty_nested_and_stacked_predicates() -> io::Result<()> {
        let features = &["extra", "with-mode"];
        assert!(feature_gates(&[parse_quote!(#[cfg(all())])], features)?);
        assert!(!feature_gates(&[parse_quote!(#[cfg(any())])], features)?);
        let nested: Attribute = parse_quote!(#[cfg(all(
            any(feature = "extra", feature = "other",),
            not(any(feature = "inactive"),),
            all(),
        ),)]);
        let required: Attribute = parse_quote!(#[cfg(feature = "with-mode")]);
        assert!(feature_gates(
            &[nested.clone(), required.clone()],
            features
        )?);
        assert!(!feature_gates(&[nested, required], &["extra"])?);
        Ok(())
    }

    #[test]
    fn feature_gates_reject_malformed_and_unhandled_predicates_in_all_branches() {
        for attr in [
            parse_quote!(#[cfg()]),
            parse_quote!(#[cfg(feature = "extra", feature = "inactive")]),
            parse_quote!(#[cfg[feature = "extra"]]),
            parse_quote!(#[cfg(all[feature = "extra"])]),
            parse_quote!(#[cfg(not())]),
            parse_quote!(#[cfg(not(feature = "extra", feature = "inactive"))]),
            parse_quote!(#[cfg(feature = true)]),
            parse_quote!(#[cfg(feature = "extra"suffix)]),
            parse_quote!(#[cfg(feature = NAME)]),
            parse_quote!(#[cfg(feature = concat!("extra"))]),
            parse_quote!(#[cfg(feature = #[test] "extra")]),
            parse_quote!(#[cfg(any(all(), target_os = "linux"))]),
            parse_quote!(#[cfg(all(any(), unix))]),
            parse_quote!(#[cfg(any(all(), cfg::all()))]),
            parse_quote!(#[cfg(::feature = "extra")]),
            parse_quote!(#[cfg_attr(feature = "extra", inline)]),
        ] {
            assert!(feature_gates(&[attr], &["extra"]).is_err());
        }
        let disabled = parse_quote!(#[cfg(feature = "inactive")]);
        let unknown = parse_quote!(#[cfg(not(unix))]);
        assert!(feature_gates(&[disabled, unknown], &["extra"]).is_err());
    }

    #[test]
    fn feature_gates_enforce_nesting_and_cumulative_predicate_limits() -> io::Result<()> {
        let mut meta: Meta = parse_quote!(feature = "extra");
        for _ in 0..MAX_FEATURE_DEPTH {
            meta = parse_quote!(all(#meta));
        }
        assert!(feature_gates(&[parse_quote!(#[cfg(#meta)])], &["extra"])?);
        let deep = parse_quote!(#[cfg(any(all(), all(#meta)))]);
        assert!(feature_gates(&[deep], &["extra"])
            .unwrap_err()
            .to_string()
            .contains("nesting limit"));

        let node: Meta = parse_quote!(all());
        let wide = vec![node; MAX_FEATURE_PREDICATES - 2];
        let many = parse_quote!(#[cfg(all(#(#wide),*))]);
        let mut attrs = vec![parse_quote!(#[cfg(any())]), many];
        assert!(!feature_gates(&attrs, &[])?);
        attrs.push(parse_quote!(#[cfg(all())]));
        assert!(feature_gates(&attrs, &[])
            .unwrap_err()
            .to_string()
            .contains("predicate budget"));
        Ok(())
    }
}
