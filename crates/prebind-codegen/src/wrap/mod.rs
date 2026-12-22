mod regex;
mod scan;
mod types;

use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Write as _;
use std::io;
use std::path::Path;

use prebind::serde::Serialize;
use syn::{FnArg, GenericArgument, GenericParam, Pat, PathArguments, ReturnType, Signature, Type};

use crate::{
    invalid, Artifact, Definition, DefinitionKind, Function, Member, Primitive, Resource,
    ResourceMethod, Shape, FORMAT,
};
use scan::{Decl, Item, Module, Scan};
use types::{Context, Plan};

pub use regex::wrap_regex;

const MAX_ADAPTER_BYTES: usize = 64 * 1024;

struct AdapterItem {
    shape: Shape,
    source_type: String,
    converted: String,
    byte_cost: Option<String>,
}

#[derive(Clone, Debug, Serialize)]
#[serde(crate = "prebind::serde")]
pub struct Compatibility {
    pub item: String,
    pub classification: &'static str,
    pub reason: String,
}

pub struct Wrapped {
    pub artifact: Artifact,
    pub provider: String,
    pub compatibility: Vec<Compatibility>,
    pub free_functions: BTreeSet<String>,
}

#[derive(Default)]
pub struct WrapOptions {
    pub async_functions: BTreeSet<String>,
    pub streams: BTreeSet<String>,
    pub events: BTreeSet<String>,
}

/// Inspect a library root within its package without invoking the compiler or Cargo.
pub fn wrap_rust(
    package: &Path,
    root: &Path,
    name: &str,
    version: &str,
    specializations: &BTreeMap<String, String>,
) -> io::Result<Wrapped> {
    wrap(
        package,
        root,
        name,
        version,
        specializations,
        None,
        &WrapOptions::default(),
    )
}

/// Inspect a local library with its resolved Cargo features, without executing source.
pub fn wrap_rust_with_features(
    package: &Path,
    root: &Path,
    name: &str,
    version: &str,
    specializations: &BTreeMap<String, String>,
    features: &[&str],
) -> io::Result<Wrapped> {
    wrap_rust_with_async(
        package,
        root,
        name,
        version,
        specializations,
        features,
        &BTreeSet::new(),
    )
}

/// Inspect a local library and explicitly adapt selected async free functions with Tokio.
pub fn wrap_rust_with_async(
    package: &Path,
    root: &Path,
    name: &str,
    version: &str,
    specializations: &BTreeMap<String, String>,
    features: &[&str],
    async_functions: &BTreeSet<String>,
) -> io::Result<Wrapped> {
    wrap_rust_with_options(
        package,
        root,
        name,
        version,
        specializations,
        features,
        &WrapOptions {
            async_functions: async_functions.clone(),
            ..WrapOptions::default()
        },
    )
}

/// Inspect a local library with explicitly selected async, iterator and callback adapters.
pub fn wrap_rust_with_options(
    package: &Path,
    root: &Path,
    name: &str,
    version: &str,
    specializations: &BTreeMap<String, String>,
    features: &[&str],
    options: &WrapOptions,
) -> io::Result<Wrapped> {
    for (kind, paths) in [
        ("async", &options.async_functions),
        ("stream", &options.streams),
        ("events", &options.events),
    ] {
        if paths.len() > 64
            || paths
                .iter()
                .any(|path| path.trim().is_empty() || path.len() > 256)
        {
            return Err(invalid(format!(
                "expected at most 64 named {kind} functions (up to 256 bytes each)"
            )));
        }
    }
    if let Some(path) = options.streams.union(&options.events).find(|path| {
        options.streams.contains(*path) && options.events.contains(*path)
            || options.async_functions.contains(*path)
            || specializations.contains_key(*path)
    }) {
        return Err(invalid(format!("conflicting adapter selections: {path}")));
    }
    wrap(
        package,
        root,
        name,
        version,
        specializations,
        Some(features),
        options,
    )
}

fn wrap(
    package: &Path,
    root: &Path,
    name: &str,
    version: &str,
    specializations: &BTreeMap<String, String>,
    features: Option<&[&str]>,
    options: &WrapOptions,
) -> io::Result<Wrapped> {
    let scan = Scan::read(package, root, features)?;
    let mut model = Model::new(name, version);
    model.report = scan.reports;
    let mut context = Context::new(name, &scan.modules);
    let root = &scan.modules[""];
    let std_may_be_shadowed = root.bindings.contains("std") || root.glob;
    let mut used = BTreeSet::new();
    let mut matched = BTreeSet::new();
    let mut resources = BTreeMap::<String, Vec<(&Module, &syn::ImplItemFn)>>::new();
    for module in scan.modules.values() {
        for item in &module.items {
            match item {
                Item::Function(function) => {
                    let name = function.sig.ident.to_string();
                    let path = module.qualified(&name);
                    let specialize = specializations.get(&path).map(String::as_str);
                    let adapt_async = options.async_functions.contains(&path);
                    let stream = options.streams.contains(&path);
                    let events = options.events.contains(&path);
                    if specialize.is_some() {
                        used.insert(path.clone());
                    }
                    if adapt_async || stream || events {
                        matched.insert(path.clone());
                    }
                    let result = if stream || events {
                        model.adapter(&mut context, module, function, stream, std_may_be_shadowed)
                    } else {
                        model.function(&mut context, module, function, specialize, adapt_async)
                    };
                    if specialize.is_some() || adapt_async || stream || events {
                        if let Err(error) = &result {
                            return Err(invalid(format!("{path}: {error}")));
                        }
                    }
                    if result.is_ok() {
                        model.free_functions.insert(path.clone());
                    }
                    model.record(path, result)?;
                }
                Item::Impl(block) => {
                    let Type::Path(ty) = block.self_ty.as_ref() else {
                        continue;
                    };
                    let path = context.path(&ty.path, module);
                    if !path
                        .as_deref()
                        .and_then(|path| context.declaration(path))
                        .is_some_and(|decl| matches!(decl, Decl::Struct(_)))
                    {
                        let scope = ty
                            .path
                            .segments
                            .last()
                            .map_or_else(|| "<type>".into(), |part| part.ident.to_string());
                        for item in &block.items {
                            if let syn::ImplItem::Fn(method) = item {
                                model.note(
                                    module.qualified(&format!("{scope}::{}", method.sig.ident)),
                                    "skipped",
                                    "impl target is not a supported public resource struct",
                                );
                            }
                        }
                        continue;
                    }
                    let resolved = path.expect("resolved public struct");
                    let methods = resources.entry(resolved.clone()).or_default();
                    for item in &block.items {
                        let syn::ImplItem::Fn(method) = item else {
                            continue;
                        };
                        if !scan::public(&method.vis) {
                            methods.push((module, method));
                            continue;
                        }
                        match scan::item_enabled(&method.attrs, features) {
                            Ok(true) => methods.push((module, method)),
                            Ok(false) => model.note(
                                format!("{resolved}::{}", method.sig.ident),
                                "skipped",
                                "required Cargo feature is disabled",
                            ),
                            Err(error) => model.note(
                                format!("{resolved}::{}", method.sig.ident),
                                "unsupported",
                                &error.to_string(),
                            ),
                        }
                    }
                }
            }
        }
    }
    for (path, methods) in resources {
        let mut constructors = methods
            .iter()
            .filter(|(_, method)| method.sig.ident == "new" && scan::public(&method.vis));
        let Some((module, constructor)) = constructors.next() else {
            for (_, method) in methods {
                model.note(
                    format!("{path}::{}", method.sig.ident),
                    "skipped",
                    "no supported public new constructor",
                );
            }
            continue;
        };
        if constructors.next().is_some() {
            return Err(invalid(format!(
                "ambiguous resource constructor: {path}::new"
            )));
        }
        let mut resource = match model.constructor(&mut context, module, &path, constructor) {
            Ok(resource) => resource,
            Err(error) => {
                let reason = error.to_string();
                model.record(format!("{path}::new"), Err(error))?;
                for (_, method) in methods
                    .iter()
                    .filter(|(_, method)| method.sig.ident != "new")
                {
                    model.note(format!("{path}::{}", method.sig.ident), "skipped", &reason);
                }
                continue;
            }
        };
        for (module, method) in methods {
            if method.sig.ident == "new" {
                continue;
            }
            let name = method.sig.ident.to_string();
            let result = model.operation(&mut context, module, &mut resource, method);
            model.record(format!("{path}::{name}"), result)?;
        }
        model.resources.push(resource);
    }
    if let Some(unused) = specializations.keys().find(|name| !used.contains(*name)) {
        return Err(invalid(format!(
            "specialization did not match a public function: {unused}"
        )));
    }
    for (kind, paths) in [
        ("async", &options.async_functions),
        ("stream", &options.streams),
        ("events", &options.events),
    ] {
        if let Some(unmatched) = paths.difference(&matched).next() {
            return Err(invalid(format!(
                "{kind} selection did not match a supported public free function: {unmatched}"
            )));
        }
    }
    context.finish(&mut model);
    model.finish()
}

struct Model {
    artifact: Artifact,
    names: BTreeSet<String>,
    bodies: Vec<String>,
    resources: Vec<(Resource, String)>,
    streams: BTreeMap<String, String>,
    free_functions: BTreeSet<String>,
    conversion: String,
    report: Vec<Compatibility>,
}

impl Model {
    fn new(name: &str, version: &str) -> Self {
        Self {
            artifact: Artifact {
                format: FORMAT,
                protocol: prebind::PROTOCOL_VERSION,
                package_version: version.into(),
                name: name.into(),
                version: 1,
                api: "WrappedApi".into(),
                docs: Vec::new(),
                types: Vec::new(),
                methods: Vec::new(),
                resources: Vec::new(),
                image_pipeline: false,
            },
            names: BTreeSet::new(),
            bodies: Vec::new(),
            resources: Vec::new(),
            streams: BTreeMap::new(),
            free_functions: BTreeSet::new(),
            conversion: String::new(),
            report: Vec::new(),
        }
    }

    fn add(
        &mut self,
        name: &str,
        params: Vec<Member>,
        output: Shape,
        body: String,
        docs: Vec<String>,
    ) -> io::Result<()> {
        crate::identifier(name)?;
        if !self.names.insert(name.into()) {
            return Err(io::Error::new(
                io::ErrorKind::AlreadyExists,
                format!("generated method name collision: {name}"),
            ));
        }
        let mut source = format!("fn {name}(&mut self");
        for param in &params {
            write!(source, ", {}: {}", param.name, param.shape.rust()).unwrap();
        }
        writeln!(
            source,
            ") -> ::prebind::Result<{}> {{ {body} }}",
            output.rust()
        )
        .unwrap();
        self.bodies.push(source);
        self.artifact.methods.push(Function {
            name: name.into(),
            docs,
            params,
            output,
            parallel: false,
            deprecated: None,
        });
        Ok(())
    }

    fn function(
        &mut self,
        context: &mut Context<'_>,
        module: &Module,
        function: &syn::ItemFn,
        specialize: Option<&str>,
        adapt_async: bool,
    ) -> io::Result<()> {
        let sig = &function.sig;
        if adapt_async {
            let mut checked = sig.clone();
            if checked.asyncness.take().is_none() {
                return Err(invalid("expected an async free function"));
            }
            safe(&checked)?;
        } else {
            safe(sig)?;
        }
        let specialization =
            match (
                sig.generics.params.len(),
                &sig.generics.where_clause,
                specialize,
            ) {
                (0, None, None) => None,
                (1, None, Some(text)) => {
                    let Some(GenericParam::Type(parameter)) = sig.generics.params.first() else {
                        return Err(invalid(
                            "only one unconstrained type parameter can be specialized",
                        ));
                    };
                    if !parameter.bounds.is_empty()
                        || parameter.default.is_some()
                        || !parameter.attrs.is_empty()
                    {
                        return Err(invalid(
                            "only one unconstrained type parameter can be specialized",
                        ));
                    }
                    let plan = Context::specialization(text)?;
                    Some((parameter.ident.to_string(), plan, text))
                }
                _ => return Err(invalid(
                    "generic functions need one explicit unconstrained owned type specialization",
                )),
            };
        let concrete = specialization
            .as_ref()
            .map(|(name, plan, _)| (name.as_str(), plan));
        let (params, args, _) = arguments(context, module, sig, concrete, false)?;
        let output = context.output(module, &sig.output, concrete)?;
        let generics = specialization
            .as_ref()
            .map_or(String::new(), |(_, _, ty)| format!("::<{ty}>"));
        let path = module.qualified(&sig.ident.to_string());
        let call = format!("::prebind_wrap_source::{path}{generics}({args})");
        let call = if adapt_async {
            format!(
                "::prebind_wrap_tokio::runtime::Builder::new_current_thread().enable_all().build()?\
                 .block_on(async {{ ::prebind_wrap_tokio::time::timeout(::std::time::Duration::from_secs(2), {call}).await }})\
                 .map_err(|_| ::std::io::Error::new(::std::io::ErrorKind::TimedOut, \"async adapter deadline exceeded\"))?"
            )
        } else {
            call
        };
        let body = returned(&output, &call);
        self.add(
            &path.replace("::", "_"),
            params,
            output.shape,
            body,
            scan::docs(&function.attrs),
        )
    }

    fn constructor(
        &mut self,
        context: &mut Context<'_>,
        module: &Module,
        path: &str,
        method: &syn::ImplItemFn,
    ) -> io::Result<(Resource, String)> {
        nongeneric(&method.sig)?;
        let (params, args, _) = arguments(context, module, &method.sig, None, false)?;
        let name = path.rsplit("::").next().expect("resource type");
        let id_name = format!("{name}Id");
        let field = field(path);
        let id = format!("{}::{id_name}", self.artifact.name);
        let closed = format!("{}_close", field.trim_start_matches("__wrap_"));
        let opened = format!("{}_new", field.trim_start_matches("__wrap_"));
        let error = context.constructor_output(module, path, &method.sig.output)?;
        let output = match &error {
            Some(error) => Shape::Outcome {
                ok: Box::new(Shape::Ref(id.clone())),
                err: Box::new(error.shape.clone()),
            },
            None => Shape::Ref(id.clone()),
        };
        for candidate in [&closed, &opened] {
            if self.names.contains(candidate) {
                return Err(io::Error::new(
                    io::ErrorKind::AlreadyExists,
                    format!("generated method name collision: {candidate}"),
                ));
            }
        }
        let insert = format!("self.{field}.insert(__wrap_value, 0)?.into()");
        let body = if let Some(error) = error {
            format!(
                "match ::prebind_wrap_source::{path}::new({args}) {{
                Ok(__wrap_value) => Ok(Ok({insert})),
                Err(__wrap_error) => Ok(Err({})),
            }}",
                error.convert("__wrap_error", false)
            )
        } else {
            format!("let __wrap_value = ::prebind_wrap_source::{path}::new({args}); Ok({insert})")
        };
        self.add(
            &opened,
            params,
            output,
            format!("self.{field}.check_insert(0)?; {body}"),
            scan::docs(&method.attrs),
        )?;
        self.add(
            &closed,
            vec![member("__wrap_id", Shape::Ref(id.clone()))],
            unit(),
            format!("self.{field}.remove(__wrap_id.into())?; Ok(())"),
            Vec::new(),
        )?;
        self.add_handle(&id_name, &id);
        self.note(
            format!("{path}::new"),
            "wrapped",
            "bounded typed resource constructor",
        );
        Ok((
            Resource {
                name: format!("{name}Handle"),
                id,
                constructor: resource_method("new", &opened),
                methods: Vec::new(),
                close: closed,
            },
            path.into(),
        ))
    }

    fn adapter(
        &mut self,
        context: &mut Context<'_>,
        module: &Module,
        function: &syn::ItemFn,
        stream: bool,
        std_may_be_shadowed: bool,
    ) -> io::Result<()> {
        let sig = &function.sig;
        let path = module.qualified(&sig.ident.to_string());
        if sig.constness.is_some() || path.split("::").any(|part| part.starts_with("__wrap_")) {
            return Err(invalid(
                "unsupported const function or reserved adapter prefix",
            ));
        }
        scan::attributes(&function.attrs)?;
        nongeneric(sig)?;
        let method = path.replace("::", "_");
        let docs = scan::docs(&function.attrs);
        if stream {
            let ReturnType::Type(_, result) = &sig.output else {
                return Err(invalid("expected impl Iterator<Item = T>"));
            };
            let ty = iterator_bound(module, result, std_may_be_shadowed)?;
            let item = adapter_plan(context, module, ty)?;
            owned_arguments(sig)?;
            let (params, args, _) = arguments(context, module, sig, None, false)?;
            let name: String = method
                .split('_')
                .filter(|part| !part.is_empty())
                .map(|part| {
                    let mut parts = part.chars();
                    parts.next().unwrap().to_ascii_uppercase().to_string() + parts.as_str()
                })
                .collect();
            let id_name = format!("{name}StreamId");
            let id = format!("{}::{id_name}", self.artifact.name);
            let field = field(&path);
            let opened = format!("{method}_open");
            let next = format!("{method}_next");
            let closed = format!("{method}_close");
            self.add(
                &opened,
                params,
                Shape::Ref(id.clone()),
                format!(
                    "self.{field}.check_insert(0)?;
                 let __wrap_iter = ::std::iter::Iterator::fuse(::prebind_wrap_source::{path}({args}));
                 Ok(self.{field}.insert(::std::boxed::Box::new(__wrap_iter), 0)?.into())"
                ),
                docs,
            )?;
            let pull =
                format!("::std::iter::Iterator::next(self.{field}.get_mut(__wrap_id.into())?)");
            let body = if let Some(cost) = &item.byte_cost {
                let output = if item.converted == "__wrap_value" {
                    "__wrap_next".into()
                } else {
                    format!("__wrap_next.map(|__wrap_value| {})", item.converted)
                };
                format!(
                    "let __wrap_next = {pull};
                     if __wrap_next.as_ref().is_some_and(|__wrap_value| ({cost}) > {MAX_ADAPTER_BYTES}) {{
                         return Err(::std::io::Error::other(\"stream item exceeded 64 KiB\"));
                     }}
                     Ok({output})"
                )
            } else {
                format!("Ok({pull})")
            };
            self.add(
                &next,
                vec![member("__wrap_id", Shape::Ref(id.clone()))],
                Shape::Optional(Box::new(item.shape)),
                body,
                Vec::new(),
            )?;
            self.add(
                &closed,
                vec![member("__wrap_id", Shape::Ref(id.clone()))],
                unit(),
                format!("self.{field}.remove(__wrap_id.into())?; Ok(())"),
                Vec::new(),
            )?;
            self.add_handle(&id_name, &id);
            self.streams.insert(path.clone(), item.source_type);
            self.resources.push((
                Resource {
                    name: format!("{name}Stream"),
                    id,
                    constructor: resource_method("open", &opened),
                    methods: vec![resource_method("next", &next)],
                    close: closed,
                },
                path,
            ));
        } else {
            if !matches!(&sig.output, ReturnType::Default)
                && !matches!(&sig.output, ReturnType::Type(_, ty) if matches!(ty.as_ref(), Type::Tuple(tuple) if tuple.elems.is_empty()))
            {
                return Err(invalid("an events producer must return unit"));
            }
            let mut owned = sig.clone();
            let Some(FnArg::Typed(callback)) =
                owned.inputs.pop().map(syn::punctuated::Pair::into_value)
            else {
                return Err(invalid("expected a final impl FnMut(T) parameter"));
            };
            parameter(&callback)?;
            let ty = callback_bound(module, &callback.ty, std_may_be_shadowed)?;
            let item = adapter_plan(context, module, ty)?;
            owned_arguments(&owned)?;
            let (params, args, _) = arguments(context, module, &owned, None, false)?;
            let separation = if args.is_empty() { "" } else { ", " };
            let (byte_counter, check_bytes) = if let Some(cost) = &item.byte_cost {
                let kind = match item.shape {
                    Shape::Primitive(Primitive::String) => "text",
                    Shape::Primitive(Primitive::Bytes) => "binary data",
                    _ => "record data",
                };
                (
                    "let mut __wrap_bytes = 0usize;",
                    format!(
                        "__wrap_bytes = __wrap_bytes.saturating_add({cost});
                         if __wrap_bytes > {MAX_ADAPTER_BYTES} {{
                             __wrap_error = Some(\"event adapter exceeded 64 KiB of {kind}\");
                             return;
                         }}"
                    ),
                )
            } else {
                ("", String::new())
            };
            let AdapterItem {
                shape,
                source_type,
                converted,
                ..
            } = item;
            self.add(
                &format!("{method}_events"),
                params,
                Shape::List(Box::new(shape)),
                format!(
                    "let mut __wrap_values = ::std::vec::Vec::new();
                 let mut __wrap_error = None;
                 {byte_counter}
                 ::prebind_wrap_source::{path}({args}{separation}|__wrap_value: {source_type}| {{
                     if __wrap_error.is_some() {{ return; }}
                     if __wrap_values.len() == 1024 {{
                         __wrap_error = Some(\"event adapter exceeded 1024 values\");
                         return;
                     }}
                     {check_bytes}
                     __wrap_values.push({converted});
                 }});
                 if let Some(message) = __wrap_error {{
                     Err(::std::io::Error::other(message))
                 }} else {{ Ok(__wrap_values) }}"
                ),
                docs,
            )?;
        }
        Ok(())
    }

    fn operation(
        &mut self,
        context: &mut Context<'_>,
        module: &Module,
        resource: &mut (Resource, String),
        method: &syn::ImplItemFn,
    ) -> io::Result<()> {
        if !scan::public(&method.vis) {
            return Err(invalid("private method"));
        }
        nongeneric(&method.sig)?;
        let name = method.sig.ident.to_string();
        if matches!(name.as_str(), "close" | "close_once" | "id") {
            return Err(invalid("reserved resource operation name"));
        }
        let (mut params, args, receiver) = arguments(context, module, &method.sig, None, true)?;
        let output = context.output(module, &method.sig.output, None)?;
        let (resource, path) = resource;
        let field = field(path);
        let wire = format!("{}_{name}", field.trim_start_matches("__wrap_"));
        params.insert(0, member("__wrap_id", Shape::Ref(resource.id.clone())));
        let get = if receiver { "get_mut" } else { "get" };
        let call = format!(
            "::prebind_wrap_source::{path}::{name}(self.{field}.{get}(__wrap_id.into())?{}{})",
            if args.is_empty() { "" } else { ", " },
            args
        );
        let body = returned(&output, &call);
        self.add(&wire, params, output.shape, body, scan::docs(&method.attrs))?;
        resource.methods.push(resource_method(&name, &wire));
        Ok(())
    }

    fn add_handle(&mut self, name: &str, id: &str) {
        self.artifact.types.push(Definition {
            id: id.into(),
            name: name.into(),
            docs: Vec::new(),
            kind: DefinitionKind::Struct(vec![
                member("session", primitive(Primitive::U64)),
                member("slot", primitive(Primitive::U32)),
                member("generation", primitive(Primitive::U64)),
            ]),
        });
        writeln!(
            self.conversion,
            "
impl From<::prebind_resources::PoolKey> for {name} {{
    fn from(key: ::prebind_resources::PoolKey) -> Self {{
        Self {{ session: key.session, slot: key.slot, generation: key.generation }}
    }}
}}
impl From<{name}> for ::prebind_resources::PoolKey {{
    fn from(id: {name}) -> Self {{
        Self {{ session: id.session, slot: id.slot, generation: id.generation }}
    }}
}}"
        )
        .unwrap();
    }

    fn note(&mut self, item: String, classification: &'static str, reason: &str) {
        self.report.push(Compatibility {
            item,
            classification,
            reason: reason.into(),
        });
    }

    fn record(&mut self, item: String, result: io::Result<()>) -> io::Result<()> {
        match result {
            Ok(()) => self.note(item, "wrapped", "supported Rust signature"),
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => return Err(error),
            Err(error) => self.note(item, "unsupported", &error.to_string()),
        }
        Ok(())
    }

    fn finish(mut self) -> io::Result<Wrapped> {
        self.artifact.resources = self
            .resources
            .iter()
            .map(|(resource, _)| resource.clone())
            .collect();
        self.artifact.contract()?;
        let mut source = format!(
            "#![forbid(unsafe_code)]\ninclude!(\"client.rs\");\n{}\n",
            self.conversion
        );
        source.push_str("#[derive(Default)]\nstruct Adapter {\n");
        let mut fields = BTreeSet::new();
        for (_, path) in &self.resources {
            let field = field(path);
            if !fields.insert(field.clone()) {
                return Err(invalid(format!(
                    "generated resource field collision: {path}"
                )));
            }
            let ty = if let Some(item) = self.streams.get(path) {
                format!("::std::boxed::Box<dyn ::std::iter::Iterator<Item = {item}>>")
            } else {
                format!("::prebind_wrap_source::{path}")
            };
            writeln!(source, "{field}: ::prebind_resources::Pool<{ty}>,").unwrap();
        }
        source.push_str("}\nimpl WrappedApi for Adapter {\n");
        for body in &self.bodies {
            source.push_str(body);
        }
        source.push_str("}\nfn main() -> ::prebind::Result<()> { ::prebind::serve(WrappedApiService(Adapter::default())) }\n");
        self.report.sort_by(|a, b| {
            a.item
                .cmp(&b.item)
                .then(a.classification.cmp(b.classification))
        });
        Ok(Wrapped {
            artifact: self.artifact,
            provider: crate::rust::checked_source(source)?,
            compatibility: self.report,
            free_functions: self.free_functions,
        })
    }
}

fn field(path: &str) -> String {
    format!("__wrap_{}", path.replace("::", "_").to_lowercase())
}
fn returned(output: &Plan, call: &str) -> String {
    if output.shape == unit() {
        format!("{call}; Ok(())")
    } else {
        format!("Ok({})", output.convert(call, false))
    }
}
fn primitive(value: Primitive) -> Shape {
    Shape::Primitive(value)
}
fn unit() -> Shape {
    primitive(Primitive::Unit)
}
fn member(name: &str, shape: Shape) -> Member {
    Member {
        name: name.into(),
        docs: Vec::new(),
        shape,
    }
}
fn resource_method(name: &str, wire: &str) -> ResourceMethod {
    ResourceMethod {
        name: name.into(),
        method: wire.into(),
    }
}

fn safe(sig: &Signature) -> io::Result<()> {
    if sig.asyncness.is_some()
        || sig.unsafety.is_some()
        || sig.abi.is_some()
        || sig.variadic.is_some()
    {
        return Err(invalid(
            "async, unsafe, extern and variadic declarations are unsupported",
        ));
    }
    Ok(())
}

fn nongeneric(sig: &Signature) -> io::Result<()> {
    safe(sig)?;
    if !sig.generics.params.is_empty() || sig.generics.where_clause.is_some() {
        return Err(invalid(
            "generic methods and explicit lifetimes need a manual adapter",
        ));
    }
    Ok(())
}

fn exact_bound<'a>(
    module: &Module,
    ty: &'a Type,
    bare: &str,
    qualified: &[&str],
    std_may_be_shadowed: bool,
) -> Option<&'a PathArguments> {
    let Type::ImplTrait(item) = ty else {
        return None;
    };
    let mut bounds = item.bounds.iter();
    let Some(syn::TypeParamBound::Trait(bound)) = bounds.next() else {
        return None;
    };
    if bounds.next().is_some()
        || bound.paren_token.is_some()
        || bound.lifetimes.is_some()
        || !matches!(bound.modifier, syn::TraitBoundModifier::None)
        || module.glob
    {
        return None;
    }
    let path = &bound.path;
    let names = path
        .segments
        .iter()
        .map(|part| part.ident.to_string())
        .collect::<Vec<_>>();
    let names = names.iter().map(String::as_str).collect::<Vec<_>>();
    if !(names == [bare] && path.leading_colon.is_none()
        || names == qualified && !std_may_be_shadowed && !module.bindings.contains("std"))
        || path.leading_colon.is_none() && module.bindings.contains(names[0])
        || path
            .segments
            .iter()
            .take(names.len() - 1)
            .any(|part| !part.arguments.is_empty())
    {
        return None;
    }
    path.segments.last().map(|part| &part.arguments)
}

fn adapter_item(module: &Module, ty: &Type) -> io::Result<Primitive> {
    let unsupported = || invalid("expected an unshadowed bool, fixed-width integer or String item");
    let Type::Path(path) = ty else {
        return Err(unsupported());
    };
    let name = path
        .path
        .get_ident()
        .filter(|_| path.qself.is_none())
        .map(ToString::to_string)
        .ok_or_else(unsupported)?;
    if adapter_shadowed(module, &name) {
        return Err(unsupported());
    }
    match Primitive::parse(&name) {
        Some(
            item @ (Primitive::Bool
            | Primitive::I8
            | Primitive::I16
            | Primitive::I32
            | Primitive::I64
            | Primitive::U8
            | Primitive::U16
            | Primitive::U32
            | Primitive::U64
            | Primitive::String),
        ) => Ok(item),
        _ => Err(unsupported()),
    }
}

fn adapter_shadowed(module: &Module, name: &str) -> bool {
    module.glob || module.bindings.contains(name) || module.bindings.contains(&format!("r#{name}"))
}

fn adapter_bytes(module: &Module, ty: &Type) -> bool {
    let Type::Path(path) = ty else {
        return false;
    };
    if path.qself.is_some()
        || path.path.leading_colon.is_some()
        || path.path.segments.len() != 1
        || adapter_shadowed(module, "Vec")
    {
        return false;
    }
    let segment = &path.path.segments[0];
    if segment.ident != "Vec" {
        return false;
    }
    let PathArguments::AngleBracketed(args) = &segment.arguments else {
        return false;
    };
    args.colon2_token.is_none()
        && args.args.len() == 1
        && matches!(args.args.first(), Some(GenericArgument::Type(item)) if adapter_item(module, item).is_ok_and(|scalar| scalar == Primitive::U8))
}

fn adapter_plan(context: &mut Context<'_>, module: &Module, ty: &Type) -> io::Result<AdapterItem> {
    if let Ok(item) = adapter_item(module, ty) {
        let shape = primitive(item);
        Ok(AdapterItem {
            source_type: shape.rust(),
            shape,
            converted: "__wrap_value".into(),
            byte_cost: (item == Primitive::String).then(|| "__wrap_value.len()".into()),
        })
    } else if adapter_bytes(module, ty) {
        Ok(AdapterItem {
            shape: primitive(Primitive::Bytes),
            source_type: "::std::vec::Vec<u8>".into(),
            converted: "::prebind::Bytes(__wrap_value)".into(),
            byte_cost: Some("__wrap_value.len()".into()),
        })
    } else {
        context.adapter_record(module, ty)
    }
}

fn iterator_bound<'a>(
    module: &Module,
    ty: &'a Type,
    std_may_be_shadowed: bool,
) -> io::Result<&'a Type> {
    let expected = || invalid("expected unshadowed impl Iterator<Item = T>");
    let Some(PathArguments::AngleBracketed(args)) = exact_bound(
        module,
        ty,
        "Iterator",
        &["std", "iter", "Iterator"],
        std_may_be_shadowed,
    ) else {
        return Err(expected());
    };
    if args.colon2_token.is_some() || args.args.len() != 1 {
        return Err(expected());
    }
    match args.args.first() {
        Some(GenericArgument::AssocType(assoc))
            if assoc.ident == "Item" && assoc.generics.is_none() =>
        {
            Ok(&assoc.ty)
        }
        _ => Err(expected()),
    }
}

fn callback_bound<'a>(
    module: &Module,
    ty: &'a Type,
    std_may_be_shadowed: bool,
) -> io::Result<&'a Type> {
    if let Some(PathArguments::Parenthesized(args)) = exact_bound(
        module,
        ty,
        "FnMut",
        &["std", "ops", "FnMut"],
        std_may_be_shadowed,
    ) {
        if args.inputs.len() == 1 && matches!(args.output, ReturnType::Default) {
            return Ok(&args.inputs[0]);
        }
    }
    Err(invalid(
        "expected a final unshadowed impl FnMut(T) parameter",
    ))
}

fn parameter(argument: &syn::PatType) -> io::Result<String> {
    let Pat::Ident(pattern) = argument.pat.as_ref() else {
        return Err(invalid("destructuring parameters need a manual adapter"));
    };
    if pattern.by_ref.is_some() || pattern.subpat.is_some() || !argument.attrs.is_empty() {
        return Err(invalid("unsupported parameter pattern or attributes"));
    }
    let name = pattern.ident.to_string();
    crate::identifier(&name)?;
    if name.starts_with("__wrap_") {
        return Err(invalid("parameter uses a reserved adapter prefix"));
    }
    Ok(name)
}

fn owned_arguments(sig: &Signature) -> io::Result<()> {
    if sig.inputs.iter().any(
        |arg| matches!(arg, FnArg::Typed(arg) if matches!(arg.ty.as_ref(), Type::Reference(_))),
    ) {
        return Err(invalid(
            "stream and events adapters require owned parameters",
        ));
    }
    Ok(())
}

fn arguments(
    context: &mut Context<'_>,
    module: &Module,
    sig: &Signature,
    specialization: Option<(&str, &Plan)>,
    receiver: bool,
) -> io::Result<(Vec<Member>, String, bool)> {
    let mut iter = sig.inputs.iter();
    let mut mutable = false;
    if receiver {
        let Some(FnArg::Receiver(this)) = iter.next() else {
            return Err(invalid("expected &self or &mut self"));
        };
        if !matches!(this.reference, Some((_, None)))
            || this.colon_token.is_some()
            || !this.attrs.is_empty()
        {
            return Err(invalid(
                "expected &self or &mut self without an explicit lifetime",
            ));
        }
        mutable = this.mutability.is_some();
    }
    let mut params = Vec::new();
    let mut args = Vec::new();
    for argument in iter {
        let FnArg::Typed(argument) = argument else {
            return Err(invalid("unexpected receiver"));
        };
        let name = parameter(argument)?;
        let plan = context.plan(module, &argument.ty, specialization, true, 0)?;
        args.push(plan.convert(&name, true));
        params.push(member(&name, plan.shape));
    }
    Ok((params, args.join(", "), mutable))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn adapter_items_are_bare_unshadowed_owned_scalars() -> io::Result<()> {
        let mut module = Module::default();
        for (name, expected) in [
            ("bool", Primitive::Bool),
            ("i8", Primitive::I8),
            ("i16", Primitive::I16),
            ("i32", Primitive::I32),
            ("i64", Primitive::I64),
            ("u8", Primitive::U8),
            ("u16", Primitive::U16),
            ("u32", Primitive::U32),
            ("u64", Primitive::U64),
            ("String", Primitive::String),
        ] {
            let ty = syn::parse_str(name).unwrap();
            assert_eq!(adapter_item(&module, &ty)?, expected);
            module.bindings.insert(name.into());
            assert!(adapter_item(&module, &ty).is_err(), "{name}");
            module.bindings.clear();
        }
        for unsupported in [
            "f32",
            "u128",
            "isize",
            "Bytes",
            "&str",
            "(u8,)",
            "Vec<u8>",
            "String<>",
            "::std::string::String",
            "<T as Trait>::String",
        ] {
            let ty = syn::parse_str(unsupported).unwrap();
            assert!(adapter_item(&module, &ty).is_err(), "{unsupported}");
        }
        Ok(())
    }

    #[test]
    fn adapter_blobs_are_exactly_bare_unshadowed_byte_vectors() {
        let mut module = Module::default();
        let bytes = syn::parse_str("Vec<u8>").unwrap();
        assert!(adapter_bytes(&module, &bytes));
        for unsupported in [
            "Vec",
            "Vec<u16>",
            "Vec<Vec<u8>>",
            "Vec<u8, A>",
            "Vec<&u8>",
            "Vec::<u8>",
            "::Vec<u8>",
            "std::vec::Vec<u8>",
            "Vec<std::primitive::u8>",
            "<T as Trait>::Vec<u8>",
            "&[u8]",
            "Bytes",
        ] {
            let ty = syn::parse_str(unsupported).unwrap();
            assert!(!adapter_bytes(&module, &ty), "{unsupported}");
        }
        for shadowed in ["Vec", "u8", "r#Vec", "r#u8"] {
            module.bindings.insert(shadowed.into());
            assert!(!adapter_bytes(&module, &bytes), "{shadowed}");
            module.bindings.clear();
        }
        module.glob = true;
        assert!(!adapter_bytes(&module, &bytes));
    }
}
