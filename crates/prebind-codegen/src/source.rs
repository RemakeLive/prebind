use std::io;

use proc_macro2::{TokenStream, TokenTree};
use syn::punctuated::Punctuated;
use syn::{
    Attribute, Expr, Fields, FnArg, GenericArgument, Item, Lit, Meta, Pat, Path, PathArguments,
    ReturnType, Token, TraitItem, Type, UseTree, Visibility,
};

use super::*;

#[allow(dead_code)]
#[path = "../../prebind-macros/src/exports.rs"]
mod exports;

/// Parse a self-contained declaration file without executing Rust or expanding macros.
pub fn export(source: &str, api: &str, package_version: &str) -> io::Result<Artifact> {
    bounded(source.len())?;
    let tokens = source
        .parse::<TokenStream>()
        .map_err(|error| invalid(error.to_string()))?;
    check_nesting(tokens, 0)?;
    let file = syn::parse_file(source).map_err(syntax)?;
    let mut docs = documentation(&file.attrs, &["forbid"])?;
    for attr in &file.attrs {
        if attr.path().is_ident("forbid")
            && !attr
                .parse_args::<syn::Ident>()
                .map_err(syntax)?
                .eq("unsafe_code")
        {
            return Err(invalid("only #![forbid(unsafe_code)] is supported"));
        }
    }
    let mut parallel = BTreeSet::new();
    let items = if let [Item::Mod(module)] = file.items.as_slice() {
        let mut module = module.clone();
        let exported = module
            .attrs
            .iter()
            .position(|attr| exports::marker(attr.path(), "exports"))
            .ok_or_else(|| invalid("expected #[prebind::exports] on the inline module"))?;
        let Meta::List(options) = module.attrs.remove(exported).meta else {
            return Err(invalid("expected prebind::exports(name, version, api)"));
        };
        let exports = exports::lower(&options, module).map_err(syntax)?;
        parallel.extend(
            exports
                .methods
                .iter()
                .filter(|method| method.parallel)
                .map(|method| method.signature.ident.to_string()),
        );
        let (_, mut items) = exports.module.content.expect("validated inline module");
        items.retain(|item| !matches!(item, Item::Fn(_)));
        items.push(Item::Trait(exports.interface));
        items
    } else {
        file.items
    };
    let mut traits = items.iter().filter_map(|item| match item {
        Item::Trait(decl) => Some(decl),
        _ => None,
    });
    let decl = traits
        .next()
        .filter(|decl| decl.ident == api)
        .ok_or_else(|| invalid("expected the selected library trait"))?;
    if traits.next().is_some()
        || !decl.supertraits.is_empty()
        || decl.auto_token.is_some()
        || decl.unsafety.is_some()
    {
        return Err(invalid(
            "expected exactly one safe trait without supertraits",
        ));
    }
    declaration(&decl.vis, &decl.generics)?;
    docs.extend(documentation(&decl.attrs, &["library"])?);
    let (name, version) = library(&decl.attrs)?;
    let mut semantic_imports = BTreeMap::new();
    for item in &items {
        if let Item::Use(import) = item {
            documentation(&import.attrs, &[])?;
            if !matches!(&import.vis, Visibility::Inherited) {
                return Err(invalid("re-exports are unsupported"));
            }
            use_tree(&import.tree, "", &mut semantic_imports)?;
        }
    }
    let compiler = Source {
        library: &name,
        semantic_imports,
    };
    let mut types = Vec::new();
    for item in &items {
        let (type_name, docs, kind) = match item {
            Item::Trait(_) | Item::Use(_) => continue,
            Item::Struct(record) => {
                declaration(&record.vis, &record.generics)?;
                marker(&record.attrs, "data")?;
                let Fields::Named(fields) = &record.fields else {
                    return Err(invalid("DTO structs must have named fields"));
                };
                (
                    record.ident.to_string(),
                    dto_docs(&record.attrs, "data")?,
                    DefinitionKind::Struct(compiler.fields(fields, true)?),
                )
            }
            Item::Enum(enumeration) => {
                declaration(&enumeration.vis, &enumeration.generics)?;
                let error = enumeration
                    .attrs
                    .iter()
                    .any(|attr| attribute(attr.path(), "error"));
                let marker_name = if error { "error" } else { "data" };
                marker(&enumeration.attrs, marker_name)?;
                let cases = enumeration.variants.iter().map(|variant| {
                    if variant.discriminant.is_some() {
                        return Err(invalid("explicit discriminants are unsupported"));
                    }
                    let payload = match &variant.fields {
                        Fields::Unit => Payload::Unit,
                        Fields::Named(fields) => Payload::Named(compiler.fields(fields, false)?),
                        Fields::Unnamed(fields) => {
                            let items = fields.unnamed.iter().map(|field| {
                                if !field.attrs.is_empty() || !matches!(field.vis, Visibility::Inherited) {
                                    return Err(invalid("tuple variant fields cannot have attributes or visibility"));
                                }
                                compiler.shape(&field.ty, 0)
                            }).collect::<io::Result<Vec<_>>>()?;
                            if let [item] = items.as_slice() { Payload::Single(item.clone()) } else { Payload::Tuple(items) }
                        }
                    };
                    Ok(Case { name: variant.ident.to_string(), docs: documentation(&variant.attrs, &[])?, payload })
                }).collect::<io::Result<_>>()?;
                let kind = if error {
                    DefinitionKind::Error(cases)
                } else {
                    DefinitionKind::Enum(cases)
                };
                (
                    enumeration.ident.to_string(),
                    dto_docs(&enumeration.attrs, marker_name)?,
                    kind,
                )
            }
            Item::Type(alias) => {
                declaration(&alias.vis, &alias.generics)?;
                (
                    alias.ident.to_string(),
                    documentation(&alias.attrs, &[])?,
                    DefinitionKind::Alias(compiler.shape(&alias.ty, 0)?),
                )
            }
            _ => {
                return Err(invalid(
                    "expected only interface declarations and allowlisted imports",
                ))
            }
        };
        if compiler.semantic_imports.contains_key(&type_name) {
            return Err(invalid(format!(
                "type conflicts with a Prebind import: {type_name}"
            )));
        }
        types.push(Definition {
            id: type_id(&name, &type_name),
            name: type_name,
            docs,
            kind,
        });
    }
    let methods = decl
        .items
        .iter()
        .map(|item| {
            let mut method = compiler.method(item)?;
            method.parallel = parallel.contains(&method.name);
            Ok(method)
        })
        .collect::<io::Result<_>>()?;
    let artifact = Artifact {
        format: FORMAT,
        protocol: prebind::PROTOCOL_VERSION,
        package_version: package_version.into(),
        name,
        version,
        api: api.into(),
        docs,
        types,
        methods,
        resources: Vec::new(),
        image_pipeline: false,
    };
    artifact.contract()?;
    Ok(artifact)
}

pub(super) fn check_nesting(tokens: TokenStream, depth: usize) -> io::Result<()> {
    let mut angles = 0usize;
    let mut prefixes = 0usize;
    for token in tokens {
        if depth + angles + prefixes > MAX_DEPTH {
            return Err(invalid("source syntax nesting limit exceeded"));
        }
        match token {
            TokenTree::Group(group) => {
                check_nesting(group.stream(), depth + angles + prefixes + 1)?
            }
            TokenTree::Punct(punct) => match punct.as_char() {
                '<' => angles += 1,
                '>' => angles = angles.saturating_sub(1),
                '&' | '*' | '!' | '-' => prefixes += 1,
                _ => prefixes = 0,
            },
            _ => prefixes = 0,
        }
    }
    Ok(())
}

fn syntax(error: syn::Error) -> io::Error {
    invalid(error.to_string())
}

fn declaration(vis: &Visibility, generics: &syn::Generics) -> io::Result<()> {
    if !matches!(vis, Visibility::Public(_))
        || !generics.params.is_empty()
        || generics.where_clause.is_some()
    {
        return Err(invalid("expected a public non-generic declaration"));
    }
    Ok(())
}

fn attribute(path: &Path, name: &str) -> bool {
    path.is_ident(name)
        || (!matches!(name, "doc" | "derive" | "forbid")
            && path.segments.len() == 2
            && path.segments[0].ident == "prebind"
            && path.segments[1].ident == name)
}

fn documentation(attrs: &[Attribute], allowed: &[&str]) -> io::Result<Vec<String>> {
    let mut docs = Vec::new();
    for attr in attrs {
        if attr.path().is_ident("doc") {
            let Meta::NameValue(value) = &attr.meta else {
                return Err(invalid("expected literal documentation"));
            };
            let Expr::Lit(expr) = &value.value else {
                return Err(invalid("expected literal documentation"));
            };
            let Lit::Str(doc) = &expr.lit else {
                return Err(invalid("expected literal documentation"));
            };
            docs.push(doc.value());
        } else if !allowed.iter().any(|name| attribute(attr.path(), name)) {
            return Err(invalid(format!(
                "unsupported attribute: {:?}",
                attr.path().get_ident().map(ToString::to_string)
            )));
        }
    }
    Ok(docs)
}

fn dto_docs(attrs: &[Attribute], marker: &str) -> io::Result<Vec<String>> {
    for attr in attrs.iter().filter(|attr| attr.path().is_ident("derive")) {
        let paths = attr
            .parse_args_with(Punctuated::<Path, Token![,]>::parse_terminated)
            .map_err(syntax)?;
        for path in paths {
            if ![
                "Clone",
                "Copy",
                "Debug",
                "Default",
                "Eq",
                "PartialEq",
                "Hash",
                "Ord",
                "PartialOrd",
            ]
            .iter()
            .any(|name| path.is_ident(name))
            {
                return Err(invalid("source derives must be standard Rust derives"));
            }
        }
    }
    documentation(attrs, &[marker, "derive"])
}

fn marker(attrs: &[Attribute], name: &str) -> io::Result<()> {
    let mut found = attrs.iter().filter(|attr| attribute(attr.path(), name));
    if !found
        .next()
        .is_some_and(|attr| matches!(attr.meta, Meta::Path(_)))
        || found.next().is_some()
    {
        return Err(invalid(format!(
            "expected one #[prebind::{name}] attribute"
        )));
    }
    Ok(())
}

fn library(attrs: &[Attribute]) -> io::Result<(String, u32)> {
    let mut found = attrs
        .iter()
        .filter(|attr| attribute(attr.path(), "library"));
    let attr = found
        .next()
        .ok_or_else(|| invalid("expected #[prebind::library]"))?;
    if found.next().is_some() {
        return Err(invalid("duplicate library attribute"));
    }
    let (mut name, mut version) = (None, None);
    attr.parse_nested_meta(|meta| {
        if meta.path.is_ident("name") && name.is_none() {
            name = Some(meta.value()?.parse::<syn::LitStr>()?.value());
        } else if meta.path.is_ident("version") && version.is_none() {
            version = Some(meta.value()?.parse::<syn::LitInt>()?.base10_parse()?);
        } else {
            return Err(meta.error("expected a library name and major version"));
        }
        Ok(())
    })
    .map_err(syntax)?;
    name.zip(version)
        .ok_or_else(|| invalid("expected a library name and major version"))
}

fn use_tree(
    tree: &UseTree,
    prefix: &str,
    semantics: &mut BTreeMap<String, Primitive>,
) -> io::Result<()> {
    match tree {
        UseTree::Path(path) => {
            use_tree(&path.tree, &format!("{prefix}{}::", path.ident), semantics)
        }
        UseTree::Group(group) => group
            .items
            .iter()
            .try_for_each(|tree| use_tree(tree, prefix, semantics)),
        UseTree::Name(name)
            if prefix == "prebind::" && Primitive::semantic(&name.ident.to_string()).is_some() =>
        {
            let name = name.ident.to_string();
            let scalar = Primitive::semantic(&name).expect("recognized semantic primitive");
            if semantics.insert(name, scalar).is_some() {
                return Err(invalid("duplicate Prebind scalar import"));
            }
            Ok(())
        }
        UseTree::Name(name)
            if matches!(
                (prefix, name.ident.to_string().as_str()),
                (
                    "prebind::",
                    "data" | "library" | "error" | "Bytes" | "Result" | "Outcome"
                ) | ("std::collections::", "BTreeMap")
            ) =>
        {
            Ok(())
        }
        _ => Err(invalid(
            "only unaliased Prebind imports and std::collections::BTreeMap are supported",
        )),
    }
}

struct Source<'a> {
    library: &'a str,
    semantic_imports: BTreeMap<String, Primitive>,
}

impl Source<'_> {
    fn fields(&self, fields: &syn::FieldsNamed, public: bool) -> io::Result<Vec<Member>> {
        fields.named.iter().map(|field| {
            if !matches!((&field.vis, public), (Visibility::Public(_), true) | (Visibility::Inherited, false)) {
                return Err(invalid("DTO fields must be public; enum payload fields must not specify visibility"));
            }
            Ok(Member {
                name: field.ident.as_ref().expect("named field").to_string(),
                docs: documentation(&field.attrs, &[])?,
                shape: self.shape(&field.ty, 0)?,
            })
        }).collect()
    }

    fn method(&self, item: &TraitItem) -> io::Result<Function> {
        let TraitItem::Fn(method) = item else {
            return Err(invalid("only trait methods are supported"));
        };
        let sig = &method.sig;
        if sig.asyncness.is_some()
            || sig.constness.is_some()
            || sig.unsafety.is_some()
            || sig.abi.is_some()
            || sig.variadic.is_some()
            || !sig.generics.params.is_empty()
            || sig.generics.where_clause.is_some()
            || !matches!(sig.receiver(), Some(receiver) if matches!(&receiver.reference, Some((_, None)))
                && receiver.mutability.is_some() && receiver.colon_token.is_none() && receiver.attrs.is_empty())
        {
            return Err(invalid(
                "expected a synchronous non-generic &mut self method",
            ));
        }
        let params = sig
            .inputs
            .iter()
            .skip(1)
            .map(|arg| {
                let FnArg::Typed(arg) = arg else {
                    return Err(invalid("expected a named owned argument"));
                };
                let Pat::Ident(pat) = arg.pat.as_ref() else {
                    return Err(invalid("expected an identifier argument"));
                };
                if pat.by_ref.is_some()
                    || pat.mutability.is_some()
                    || pat.subpat.is_some()
                    || !pat.attrs.is_empty()
                {
                    return Err(invalid("expected a plain identifier argument"));
                }
                Ok(Member {
                    name: pat.ident.to_string(),
                    docs: documentation(&arg.attrs, &[])?,
                    shape: self.shape(&arg.ty, 0)?,
                })
            })
            .collect::<io::Result<_>>()?;
        let ReturnType::Type(_, ty) = &sig.output else {
            return Err(invalid("expected prebind::Result<T>"));
        };
        let (path, args) = path_parts(ty)?;
        let [value] = args.as_slice() else {
            return Err(invalid("expected prebind::Result<T>"));
        };
        if !matches!(path.as_str(), "Result" | "prebind::Result") {
            return Err(invalid("expected prebind::Result<T>"));
        }
        Ok(Function {
            name: sig.ident.to_string(),
            docs: documentation(&method.attrs, &["deprecated"])?,
            params,
            output: self.shape(value, 0)?,
            parallel: false,
            deprecated: deprecation::note(&method.attrs)
                .map_err(syntax)?
                .map(|note| note.value()),
        })
    }

    fn shape(&self, ty: &Type, depth: usize) -> io::Result<Shape> {
        if depth > MAX_DEPTH {
            return Err(invalid("source type nesting limit exceeded"));
        }
        let nested = |ty| self.shape(ty, depth + 1).map(Box::new);
        match ty {
            Type::Tuple(tuple) if tuple.elems.is_empty() => Ok(Shape::Primitive(Primitive::Unit)),
            Type::Tuple(tuple) => Ok(Shape::Tuple(
                tuple
                    .elems
                    .iter()
                    .map(|item| self.shape(item, depth + 1))
                    .collect::<io::Result<_>>()?,
            )),
            Type::Paren(group) => self.shape(&group.elem, depth + 1),
            Type::Array(array) => {
                let Expr::Lit(expr) = &array.len else {
                    return Err(invalid("array lengths must be literal integers"));
                };
                let Lit::Int(len) = &expr.lit else {
                    return Err(invalid("array lengths must be literal integers"));
                };
                if !len.suffix().is_empty() {
                    return Err(invalid("array length must be unsuffixed"));
                }
                Ok(Shape::Array {
                    element: nested(&array.elem)?,
                    len: len.base10_parse().map_err(syntax)?,
                })
            }
            Type::Path(_) => {
                let (path, args) = path_parts(ty)?;
                Ok(match (path.as_str(), args.as_slice()) {
                    ("Vec" | "std::vec::Vec", [element]) => Shape::List(nested(element)?),
                    ("Option" | "std::option::Option" | "core::option::Option", [element]) => {
                        Shape::Optional(nested(element)?)
                    }
                    ("BTreeMap" | "std::collections::BTreeMap", [key, value])
                        if matches!(
                            self.shape(key, depth + 1)?,
                            Shape::Primitive(Primitive::String)
                        ) =>
                    {
                        Shape::Map(nested(value)?)
                    }
                    (
                        "Outcome"
                        | "prebind::Outcome"
                        | "Result"
                        | "std::result::Result"
                        | "core::result::Result",
                        [ok, err],
                    ) => Shape::Outcome {
                        ok: nested(ok)?,
                        err: nested(err)?,
                    },
                    ("Bytes" | "prebind::Bytes", []) => Shape::Primitive(Primitive::Bytes),
                    ("String" | "std::string::String", []) => Shape::Primitive(Primitive::String),
                    (path, []) if path.starts_with("prebind::") => Shape::Primitive(
                        path.strip_prefix("prebind::")
                            .and_then(Primitive::semantic)
                            .ok_or_else(|| invalid(format!("unsupported Prebind type: {path}")))?,
                    ),
                    (path, [])
                        if path.starts_with("core::primitive::")
                            || path.starts_with("std::primitive::") =>
                    {
                        let (_, name) = path.rsplit_once("::").expect("primitive path");
                        if !matches!(path, p if p == format!("core::primitive::{name}") || p == format!("std::primitive::{name}"))
                        {
                            return Err(invalid("unsupported primitive path"));
                        }
                        Shape::Primitive(
                            Primitive::parse(name)
                                .filter(|primitive| {
                                    !matches!(primitive, Primitive::String | Primitive::Bytes)
                                })
                                .ok_or_else(|| invalid("unsupported primitive"))?,
                        )
                    }
                    (path, []) if !path.contains("::") => {
                        if let Some(primitive) = Primitive::parse(path)
                            .or_else(|| self.semantic_imports.get(path).copied())
                        {
                            Shape::Primitive(primitive)
                        } else {
                            identifier(path)?;
                            Shape::Ref(type_id(self.library, path))
                        }
                    }
                    _ => {
                        return Err(invalid(format!(
                            "unsupported wire type path or arguments: {path}"
                        )))
                    }
                })
            }
            _ => Err(invalid("expected an owned wire type")),
        }
    }
}

fn path_parts(ty: &Type) -> io::Result<(String, Vec<&Type>)> {
    let Type::Path(path) = ty else {
        return Err(invalid("expected a type path"));
    };
    if path.qself.is_some() {
        return Err(invalid("associated type paths are unsupported"));
    }
    let mut names = Vec::new();
    let mut args = Vec::new();
    for (i, segment) in path.path.segments.iter().enumerate() {
        names.push(segment.ident.to_string());
        match &segment.arguments {
            PathArguments::None => {}
            PathArguments::AngleBracketed(arguments) if i + 1 == path.path.segments.len() => {
                for arg in &arguments.args {
                    let GenericArgument::Type(arg) = arg else {
                        return Err(invalid("only owned type arguments are supported"));
                    };
                    args.push(arg);
                }
            }
            _ => return Err(invalid("unsupported type path")),
        }
    }
    if path.path.leading_colon.is_some() && names.len() == 1 {
        return Err(invalid("unqualified type cannot have a leading ::"));
    }
    Ok((names.join("::"), args))
}
