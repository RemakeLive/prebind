use std::collections::BTreeSet;

use syn::{
    parse_quote, Attribute, Error, Expr, Fields, FnArg, GenericArgument, GenericParam, Generics,
    Ident, Item, ItemFn, ItemMod, ItemTrait, Lit, LitInt, LitStr, Meta, Pat, Path, PathArguments,
    ReturnType, Signature, TraitItem, Type, UseTree, Visibility,
};

const MAX_DEPTH: usize = 48;
const MAX_METHODS: usize = 256;

pub(crate) struct Exports {
    pub(crate) module: ItemMod,
    pub(crate) interface: ItemTrait,
    pub(crate) methods: Vec<Method>,
}

pub(crate) struct Method {
    pub(crate) deprecated: bool,
    pub(crate) signature: Signature,
    pub(crate) function: Ident,
    pub(crate) arguments: Vec<Ident>,
    pub(crate) specialization: Option<Type>,
    pub(crate) transport: bool,
    pub(crate) parallel: bool,
}

pub(crate) fn marker(path: &Path, name: &str) -> bool {
    path.segments.len() == 2
        && path.segments[0].ident == "prebind"
        && path.segments[1].ident == name
}

pub(crate) fn lower(options: &syn::MetaList, mut module: ItemMod) -> syn::Result<Exports> {
    public(&module.vis)?;
    if module.unsafety.is_some() {
        return Err(Error::new_spanned(
            &module.ident,
            "expected a safe inline module",
        ));
    }
    docs(&module.attrs)?;
    let options = configuration(options)?;
    let Some((_, items)) = &mut module.content else {
        return Err(Error::new_spanned(
            &module.ident,
            "prebind::exports requires an inline module",
        ));
    };
    let api = options.api;
    let name = options.name;
    let version = options.version;
    let mut environment = Environment::default();
    let mut occupied = BTreeSet::from([api.to_string()]);
    occupied.insert("PREBIND_PARALLEL_METHODS".into());
    occupied
        .extend(["Provider", "Client", "Service", "Direct"].map(|suffix| format!("{api}{suffix}")));
    for item in items.iter() {
        let ident = match item {
            Item::Use(import) => {
                docs(&import.attrs)?;
                if !matches!(&import.vis, Visibility::Inherited) {
                    return Err(Error::new_spanned(
                        import,
                        "export modules only accept private allowlisted imports",
                    ));
                }
                imports(&import.tree, "", &mut environment.imports)?;
                continue;
            }
            Item::Fn(item) => &item.sig.ident,
            Item::Struct(item) => {
                checked_type_name(&item.ident)?;
                environment.definitions.insert(item.ident.to_string());
                &item.ident
            }
            Item::Enum(item) => {
                checked_type_name(&item.ident)?;
                environment.definitions.insert(item.ident.to_string());
                &item.ident
            }
            Item::Type(item) => {
                checked_type_name(&item.ident)?;
                environment.definitions.insert(item.ident.to_string());
                &item.ident
            }
            _ => {
                return Err(Error::new_spanned(
                    item,
                    "expected a function, DTO, alias or allowlisted import",
                ))
            }
        };
        checked_ident(ident)?;
        if ["Ok", "Err", "Some", "None"].contains(&ident.to_string().as_str()) {
            return Err(Error::new_spanned(
                ident,
                "item name collides with a prelude variant",
            ));
        }
        if !occupied.insert(ident.to_string()) {
            return Err(Error::new_spanned(
                ident,
                "item name collides with a generated or declared item",
            ));
        }
    }
    for imported in &environment.imports {
        if occupied.contains(imported) {
            return Err(Error::new_spanned(
                &module.ident,
                "an import collides with a declared or generated name",
            ));
        }
    }
    let mut method_names = BTreeSet::new();
    let mut methods = Vec::new();
    let mut interface: ItemTrait = parse_quote! {
        #[::prebind::library(name = #name, version = #version)]
        pub trait #api {}
    };
    interface.attrs.extend(module.attrs.iter().cloned());
    for item in items {
        match item {
            Item::Fn(function) => {
                let mut exports = Vec::new();
                for attr in &function.attrs {
                    if marker(attr.path(), "export") {
                        exports.push(specialization(attr)?);
                    }
                }
                if exports.is_empty() && matches!(&function.vis, Visibility::Inherited) {
                    continue;
                }
                public(&function.vis)?;
                if exports.is_empty() {
                    return Err(Error::new_spanned(
                        &function.sig,
                        "public functions require #[prebind::export]",
                    ));
                }
                function.attrs.retain(|attr| !marker(attr.path(), "export"));
                let deprecated = super::deprecation::note(&function.attrs)?.is_some();
                for attr in &function.attrs {
                    if !attr.path().is_ident("deprecated") {
                        docs(std::slice::from_ref(attr))?;
                    }
                }
                let parameter = generic(function)?;
                for Export {
                    name: method_name,
                    ty,
                    parallel,
                } in exports
                {
                    let (name, mut ty) = match (parameter, method_name, ty) {
                        (None, None, None) => (function.sig.ident.clone(), None),
                        (Some(_), Some(name), Some(ty)) => (name, Some(ty)),
                        _ => return Err(Error::new_spanned(&function.sig, "use #[prebind::export] for plain functions and #[prebind::export(name = method, ty = OwnedType)] for one type parameter")),
                    };
                    checked_ident(&name)?;
                    let wire_name = name.to_string();
                    if ["contract", "resolve", "runtime_mut"].contains(&wire_name.as_str())
                        || !method_names.insert(wire_name)
                    {
                        return Err(Error::new_spanned(
                            name,
                            "duplicate or reserved export name",
                        ));
                    }
                    if let Some(ty) = &mut ty {
                        environment.lower_type(ty, None, 0)?;
                    }
                    let method = environment.method(function, name, parameter.zip(ty.as_ref()))?;
                    let attrs = &function.attrs;
                    let signature = &method.signature;
                    interface
                        .items
                        .push(TraitItem::Fn(parse_quote!(#(#attrs)* #signature;)));
                    methods.push(Method {
                        specialization: ty,
                        parallel,
                        deprecated,
                        ..method
                    });
                    if methods.len() > MAX_METHODS {
                        return Err(Error::new_spanned(
                            &function.sig,
                            "export module exceeds 256 methods",
                        ));
                    }
                }
            }
            Item::Struct(item) => {
                declaration(&item.vis, &item.generics)?;
                dto_attrs(&item.attrs, &["data"])?;
                let Fields::Named(fields) = &item.fields else {
                    return Err(Error::new_spanned(
                        &item.ident,
                        "wire structs require named fields",
                    ));
                };
                for field in &fields.named {
                    public(&field.vis)?;
                    docs(&field.attrs)?;
                    environment.lower_type(&mut field.ty.clone(), None, 0)?;
                }
            }
            Item::Enum(item) => {
                declaration(&item.vis, &item.generics)?;
                dto_attrs(&item.attrs, &["data", "error"])?;
                for variant in &item.variants {
                    docs(&variant.attrs)?;
                    if variant.discriminant.is_some() {
                        return Err(Error::new_spanned(
                            variant,
                            "wire enums do not support discriminants",
                        ));
                    }
                    for field in &variant.fields {
                        if field.ident.is_none() && !field.attrs.is_empty() {
                            return Err(Error::new_spanned(
                                field,
                                "tuple fields cannot have attributes",
                            ));
                        }
                        docs(&field.attrs)?;
                        environment.lower_type(&mut field.ty.clone(), None, 0)?;
                    }
                }
            }
            Item::Type(item) => {
                declaration(&item.vis, &item.generics)?;
                docs(&item.attrs)?;
                environment.lower_type(&mut item.ty.as_ref().clone(), None, 0)?;
            }
            _ => {}
        }
    }
    if methods.is_empty() {
        return Err(Error::new_spanned(&module.ident, "no exported functions"));
    }
    Ok(Exports {
        module,
        interface,
        methods,
    })
}

#[derive(Default)]
struct Environment {
    definitions: BTreeSet<String>,
    imports: BTreeSet<String>,
}

impl Environment {
    fn method(
        &self,
        function: &ItemFn,
        name: Ident,
        specialize: Option<(&Ident, &Type)>,
    ) -> syn::Result<Method> {
        let mut signature = function.sig.clone();
        signature.ident = name;
        signature.generics = Generics::default();
        let mut arguments = Vec::new();
        let mut names = BTreeSet::new();
        for arg in &mut signature.inputs {
            let FnArg::Typed(arg) = arg else {
                return Err(Error::new_spanned(
                    arg,
                    "export functions cannot have a receiver",
                ));
            };
            let Pat::Ident(pattern) = arg.pat.as_ref() else {
                return Err(Error::new_spanned(
                    &arg.pat,
                    "expected a plain argument name",
                ));
            };
            if !arg.attrs.is_empty()
                || pattern.by_ref.is_some()
                || pattern.subpat.is_some()
                || pattern.mutability.is_some()
            {
                return Err(Error::new_spanned(
                    arg,
                    "expected a plain argument name without attributes",
                ));
            }
            checked_ident(&pattern.ident)?;
            let name = pattern.ident.to_string();
            if ["Ok", "Err", "Some", "None"].contains(&name.as_str()) || !names.insert(name) {
                return Err(Error::new_spanned(
                    pattern,
                    "duplicate or reserved argument name",
                ));
            }
            arguments.push(pattern.ident.clone());
            self.lower_type(&mut arg.ty, specialize, 0)?;
        }
        signature.inputs.insert(0, parse_quote!(&mut self));
        let (transport, mut ty) = reply(&signature.output)?;
        self.lower_type(&mut ty, specialize, 0)?;
        signature.output = parse_quote!(-> ::prebind::Result<#ty>);
        Ok(Method {
            deprecated: false,
            signature,
            arguments,
            function: function.sig.ident.clone(),
            specialization: None,
            transport,
            parallel: false,
        })
    }

    fn lower_type(
        &self,
        ty: &mut Type,
        specialize: Option<(&Ident, &Type)>,
        depth: usize,
    ) -> syn::Result<()> {
        if depth > MAX_DEPTH {
            return Err(Error::new_spanned(ty, "source type nesting limit exceeded"));
        }
        let nested = |ty: &mut Type| self.lower_type(ty, specialize, depth + 1);
        match ty {
            Type::Paren(paren) => {
                *ty = *paren.elem.clone();
                nested(ty)
            }
            Type::Tuple(tuple) if tuple.elems.len() <= 12 => {
                tuple.elems.iter_mut().try_for_each(nested)
            }
            Type::Array(array) if matches!(&array.len, Expr::Lit(expr) if matches!(&expr.lit, Lit::Int(len) if len.suffix().is_empty() && len.base10_parse::<u32>().is_ok_and(|n| n <= 32))) => {
                nested(&mut array.elem)
            }
            Type::Path(path) if path.qself.is_none() => {
                if let Some((parameter, concrete)) = specialize {
                    if path.path.is_ident(parameter) {
                        *ty = concrete.clone();
                        return self.lower_type(ty, None, depth + 1);
                    }
                    if path
                        .path
                        .segments
                        .iter()
                        .any(|segment| segment.ident == *parameter)
                    {
                        return Err(Error::new_spanned(
                            path,
                            "generic parameters must be unqualified owned types",
                        ));
                    }
                }
                let ident = path_name(&path.path);
                let len = path.path.segments.len();
                let mut segments = path.path.segments.iter_mut();
                let last = segments.next_back().expect("type path");
                if segments.any(|segment| !matches!(segment.arguments, PathArguments::None))
                    || (len == 1 && path.path.leading_colon.is_some())
                {
                    return Err(Error::new_spanned(path, "invalid owned wire type path"));
                }
                let imported = self.imports.contains(&ident);
                let arity =
                    match ident.as_str() {
                        "Vec"
                        | "std::vec::Vec"
                        | "Option"
                        | "std::option::Option"
                        | "core::option::Option" => 1,
                        "Result"
                        | "std::result::Result"
                        | "core::result::Result"
                        | "prebind::Outcome"
                        | "std::collections::BTreeMap" => 2,
                        "Outcome" | "BTreeMap" if imported => 2,
                        "String"
                        | "std::string::String"
                        | "prebind::Bytes"
                        | "prebind::Uuid"
                        | "prebind::Date"
                        | "prebind::Timestamp"
                        | "prebind::Duration" => 0,
                        _ if (imported
                            && matches!(
                                ident.as_str(),
                                "Bytes" | "Uuid" | "Date" | "Timestamp" | "Duration"
                            ))
                            || self.definitions.contains(&ident)
                            || integer_or_float(&ident) =>
                        {
                            0
                        }
                        _ => return Err(Error::new_spanned(
                            path,
                            "expected a supported owned wire type or locally declared DTO/alias",
                        )),
                    };
                match &mut last.arguments {
                    PathArguments::None if arity == 0 => Ok(()),
                    PathArguments::AngleBracketed(args)
                        if arity > 0 && args.args.len() == arity =>
                    {
                        for arg in &mut args.args {
                            let GenericArgument::Type(ty) = arg else {
                                return Err(Error::new_spanned(
                                    arg,
                                    "only owned type arguments are supported",
                                ));
                            };
                            nested(ty)?;
                        }
                        if matches!(ident.as_str(), "BTreeMap" | "std::collections::BTreeMap")
                            && !matches!(args.args.first(), Some(GenericArgument::Type(Type::Path(key))) if matches!(path_name(&key.path).as_str(), "String" | "std::string::String"))
                        {
                            return Err(Error::new_spanned(args, "wire maps require String keys"));
                        }
                        Ok(())
                    }
                    _ => Err(Error::new_spanned(
                        path,
                        "invalid number or kind of wire type arguments",
                    )),
                }
            }
            _ => Err(Error::new_spanned(ty, "expected an owned wire type")),
        }
    }
}

fn path_name(path: &Path) -> String {
    path.segments
        .iter()
        .map(|segment| segment.ident.to_string())
        .collect::<Vec<_>>()
        .join("::")
}

fn integer_or_float(path: &str) -> bool {
    matches!(
        path.strip_prefix("core::primitive::")
            .or_else(|| path.strip_prefix("std::primitive::"))
            .unwrap_or(path),
        "bool" | "i8" | "i16" | "i32" | "i64" | "u8" | "u16" | "u32" | "u64" | "f32" | "f64"
    )
}

fn generic(function: &ItemFn) -> syn::Result<Option<&Ident>> {
    let sig = &function.sig;
    if sig.unsafety.is_some()
        || sig.asyncness.is_some()
        || sig.constness.is_some()
        || sig.abi.is_some()
        || sig.variadic.is_some()
        || sig.generics.where_clause.is_some()
    {
        return Err(Error::new_spanned(
            sig,
            "expected a synchronous safe Rust export without a where-clause",
        ));
    }
    match (sig.generics.params.len(), sig.generics.params.first()) {
        (0, _) => Ok(None),
        (1, Some(GenericParam::Type(parameter)))
            if parameter.attrs.is_empty()
                && parameter.bounds.is_empty()
                && parameter.default.is_none() =>
        {
            checked_ident(&parameter.ident)?;
            Ok(Some(&parameter.ident))
        }
        _ => Err(Error::new_spanned(
            &sig.generics,
            "exports support only one unconstrained type parameter",
        )),
    }
}

fn reply(output: &ReturnType) -> syn::Result<(bool, Type)> {
    let ReturnType::Type(_, ty) = output else {
        return Ok((false, parse_quote!(())));
    };
    let mut ty = ty.as_ref();
    while let Type::Paren(paren) = ty {
        ty = &paren.elem;
    }
    if let Type::Path(path) = ty {
        if path.qself.is_none()
            && marker(&path.path, "Result")
            && matches!(path.path.segments[0].arguments, PathArguments::None)
        {
            let last = &path.path.segments[1];
            if let PathArguments::AngleBracketed(args) = &last.arguments {
                if let (1, Some(GenericArgument::Type(value))) =
                    (args.args.len(), args.args.first())
                {
                    return Ok((true, value.clone()));
                }
            }
            return Err(Error::new_spanned(
                output,
                "expected ::prebind::Result<OwnedType>",
            ));
        }
    }
    Ok((false, ty.clone()))
}

struct Configuration {
    api: Ident,
    name: LitStr,
    version: LitInt,
}

fn configuration(options: &syn::MetaList) -> syn::Result<Configuration> {
    let (mut api, mut name, mut version) = (None, None, None);
    options.parse_nested_meta(|meta| {
        if meta.path.is_ident("api") && api.is_none() {
            let value: Ident = meta.value()?.parse()?;
            checked_type_name(&value)?;
            api = Some(value);
        } else if meta.path.is_ident("name") && name.is_none() {
            let value: LitStr = meta.value()?.parse()?;
            let label = value.value();
            if label.is_empty()
                || label.len() > 96
                || !label
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
            {
                return Err(meta.error("invalid library name"));
            }
            name = Some(value);
        } else if meta.path.is_ident("version") && version.is_none() {
            let value: LitInt = meta.value()?.parse()?;
            if value.base10_parse::<u32>()? == 0 || !value.suffix().is_empty() {
                return Err(meta.error("expected a positive unsuffixed major version"));
            }
            version = Some(value);
        } else {
            return Err(meta.error("expected one name, version, and api"));
        }
        Ok(())
    })?;
    match (api, name, version) {
        (Some(api), Some(name), Some(version)) => Ok(Configuration { api, name, version }),
        _ => Err(Error::new_spanned(
            options,
            "expected name, version, and api",
        )),
    }
}

#[derive(Default)]
struct Export {
    name: Option<Ident>,
    ty: Option<Type>,
    parallel: bool,
}

fn specialization(attr: &Attribute) -> syn::Result<Export> {
    if matches!(attr.meta, Meta::Path(_)) {
        return Ok(Export::default());
    }
    let mut spec = Export::default();
    let mut concurrency = None;
    attr.parse_nested_meta(|meta| {
        if meta.path.is_ident("name") && spec.name.is_none() {
            spec.name = Some(meta.value()?.parse()?);
        } else if meta.path.is_ident("ty") && spec.ty.is_none() {
            spec.ty = Some(meta.value()?.parse()?);
        } else if meta.path.is_ident("concurrency") && concurrency.is_none() {
            let value: LitStr = meta.value()?.parse()?;
            concurrency = Some(match value.value().as_str() {
                "parallel" => true,
                "exclusive" => false,
                _ => {
                    return Err(Error::new_spanned(
                        value,
                        "expected parallel or exclusive concurrency",
                    ))
                }
            });
        } else {
            return Err(meta.error("expected unique name, ty or concurrency options"));
        }
        Ok(())
    })?;
    if spec.name.is_some() != spec.ty.is_some() {
        return Err(Error::new_spanned(
            attr,
            "specializations require name and ty",
        ));
    }
    spec.parallel = concurrency.unwrap_or(false);
    Ok(spec)
}

fn imports(tree: &UseTree, prefix: &str, names: &mut BTreeSet<String>) -> syn::Result<()> {
    match tree {
        UseTree::Path(path) => imports(&path.tree, &format!("{prefix}{}::", path.ident), names),
        UseTree::Group(group) => group
            .items
            .iter()
            .try_for_each(|tree| imports(tree, prefix, names)),
        UseTree::Name(name)
            if matches!(
                (prefix, name.ident.to_string().as_str()),
                (
                    "prebind::",
                    "data"
                        | "error"
                        | "Bytes"
                        | "Outcome"
                        | "Uuid"
                        | "Date"
                        | "Timestamp"
                        | "Duration"
                ) | ("std::collections::", "BTreeMap")
            ) =>
        {
            if names.insert(name.ident.to_string()) {
                Ok(())
            } else {
                Err(Error::new_spanned(tree, "duplicate import"))
            }
        }
        _ => Err(Error::new_spanned(
            tree,
            "unsupported export module import; spell prebind::Result explicitly",
        )),
    }
}

fn docs(attrs: &[Attribute]) -> syn::Result<()> {
    attrs.iter().try_for_each(|attr| {
        if attr.path().is_ident("doc") && matches!(&attr.meta, Meta::NameValue(value) if matches!(&value.value, Expr::Lit(expr) if matches!(expr.lit, Lit::Str(_)))) {
            Ok(())
        } else {
            Err(Error::new_spanned(attr, "expected literal documentation, not a conditional or custom attribute"))
        }
    })
}

fn dto_attrs(attrs: &[Attribute], markers: &[&str]) -> syn::Result<()> {
    let mut marker_seen = false;
    for attr in attrs {
        if markers
            .iter()
            .any(|name| marker(attr.path(), name) || attr.path().is_ident(name))
            && matches!(attr.meta, Meta::Path(_))
            && !marker_seen
        {
            marker_seen = true;
        } else if attr.path().is_ident("derive") {
            let derives = attr.parse_args_with(
                syn::punctuated::Punctuated::<Path, syn::Token![,]>::parse_terminated,
            )?;
            if derives.iter().any(|path| {
                ![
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
            }) {
                return Err(Error::new_spanned(
                    attr,
                    "only standard Rust derives are supported",
                ));
            }
        } else {
            docs(std::slice::from_ref(attr))?;
        }
    }
    if !marker_seen {
        return Err(Error::new(
            proc_macro2::Span::call_site(),
            "export DTO requires #[prebind::data] or #[prebind::error]",
        ));
    }
    Ok(())
}

fn declaration(vis: &Visibility, generics: &Generics) -> syn::Result<()> {
    public(vis)?;
    if generics.params.is_empty() && generics.where_clause.is_none() {
        Ok(())
    } else {
        Err(Error::new_spanned(
            generics,
            "generic DTOs and aliases are unsupported",
        ))
    }
}

fn public(vis: &Visibility) -> syn::Result<()> {
    if matches!(vis, Visibility::Public(_)) {
        Ok(())
    } else {
        Err(Error::new_spanned(vis, "expected public visibility"))
    }
}

fn checked_ident(ident: &Ident) -> syn::Result<()> {
    let name = ident.to_string();
    if name.len() <= 96
        && !matches!(name.as_str(), "gen" | "_")
        && name
            .bytes()
            .enumerate()
            .all(|(i, b)| b == b'_' || b.is_ascii_alphabetic() || (i > 0 && b.is_ascii_digit()))
    {
        Ok(())
    } else {
        Err(Error::new_spanned(ident, "unsupported export identifier"))
    }
}

fn checked_type_name(ident: &Ident) -> syn::Result<()> {
    checked_ident(ident)?;
    let name = ident.to_string();
    if integer_or_float(&name)
        || [
            "String",
            "Bytes",
            "Vec",
            "Option",
            "BTreeMap",
            "Result",
            "Outcome",
            "Clone",
            "Debug",
            "PartialEq",
            "str",
            "char",
            "usize",
            "isize",
            "i128",
            "u128",
            "f16",
            "f128",
            "Ok",
            "Err",
            "Some",
            "None",
        ]
        .contains(&name.as_str())
    {
        Err(Error::new_spanned(ident, "reserved export type name"))
    } else {
        Ok(())
    }
}
