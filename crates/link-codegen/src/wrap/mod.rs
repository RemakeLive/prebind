mod regex;
mod scan;
mod types;

use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Write as _;
use std::io;
use std::path::Path;

use link::serde::Serialize;
use syn::{FnArg, GenericParam, Pat, Signature, Type};

use crate::{
    invalid, Artifact, Definition, DefinitionKind, Function, Member, Primitive, Resource,
    ResourceMethod, Shape, FORMAT,
};
use scan::{Decl, Item, Module, Scan};
use types::{Context, Plan};

pub use regex::wrap_regex;

#[derive(Clone, Debug, Serialize)]
#[serde(crate = "link::serde")]
pub struct Compatibility {
    pub item: String,
    pub classification: &'static str,
    pub reason: String,
}

pub struct Wrapped {
    pub artifact: Artifact,
    pub provider: String,
    pub compatibility: Vec<Compatibility>,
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
        &BTreeSet::new(),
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
    if async_functions.len() > 64
        || async_functions
            .iter()
            .any(|path| path.is_empty() || path.len() > 256)
    {
        return Err(invalid(
            "expected at most 64 named async functions (up to 256 bytes each)",
        ));
    }
    wrap(
        package,
        root,
        name,
        version,
        specializations,
        Some(features),
        async_functions,
    )
}

fn wrap(
    package: &Path,
    root: &Path,
    name: &str,
    version: &str,
    specializations: &BTreeMap<String, String>,
    features: Option<&[&str]>,
    async_functions: &BTreeSet<String>,
) -> io::Result<Wrapped> {
    let scan = Scan::read(package, root, features)?;
    let mut model = Model::new(name, version);
    model.report = scan.reports;
    let mut context = Context::new(name, &scan.modules);
    let mut used = BTreeSet::new();
    let mut matched_async = BTreeSet::new();
    let mut resources = BTreeMap::<String, Vec<(&Module, &syn::ImplItemFn)>>::new();
    for module in scan.modules.values() {
        for item in &module.items {
            match item {
                Item::Function(function) => {
                    let name = function.sig.ident.to_string();
                    let path = module.qualified(&name);
                    let specialize = specializations.get(&path).map(String::as_str);
                    let adapt_async = async_functions.contains(&path);
                    if specialize.is_some() {
                        used.insert(path.clone());
                    }
                    if adapt_async {
                        matched_async.insert(path.clone());
                    }
                    let result =
                        model.function(&mut context, module, function, specialize, adapt_async);
                    if specialize.is_some() || adapt_async {
                        if let Err(error) = &result {
                            return Err(invalid(format!("{path}: {error}")));
                        }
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
                    resources
                        .entry(path.expect("resolved public struct"))
                        .or_default()
                        .extend(block.items.iter().filter_map(|item| {
                            if let syn::ImplItem::Fn(f) = item {
                                Some((module, f))
                            } else {
                                None
                            }
                        }));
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
    if let Some(unmatched) = async_functions.difference(&matched_async).next() {
        return Err(invalid(format!(
            "async selection did not match a supported public free function: {unmatched}"
        )));
    }
    context.finish(&mut model);
    model.finish()
}

struct Model {
    artifact: Artifact,
    names: BTreeSet<String>,
    bodies: Vec<String>,
    resources: Vec<(Resource, String)>,
    conversion: String,
    report: Vec<Compatibility>,
}

impl Model {
    fn new(name: &str, version: &str) -> Self {
        Self {
            artifact: Artifact {
                format: FORMAT,
                protocol: link::PROTOCOL_VERSION,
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
            ") -> ::link::Result<{}> {{ {body} }}",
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
        let call = format!("::link_wrap_source::{path}{generics}({args})");
        let call = if adapt_async {
            format!(
                "::link_wrap_tokio::runtime::Builder::new_current_thread().enable_all().build()?\
                 .block_on(async {{ ::link_wrap_tokio::time::timeout(::std::time::Duration::from_secs(2), {call}).await }})\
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
        scan::attributes(&method.attrs)?;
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
                "match ::link_wrap_source::{path}::new({args}) {{
                Ok(__wrap_value) => Ok(Ok({insert})),
                Err(__wrap_error) => Ok(Err({})),
            }}",
                error.convert("__wrap_error", false)
            )
        } else {
            format!("let __wrap_value = ::link_wrap_source::{path}::new({args}); Ok({insert})")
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
        scan::attributes(&method.attrs)?;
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
            "::link_wrap_source::{path}::{name}(self.{field}.{get}(__wrap_id.into())?{}{})",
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
impl From<::link_resources::PoolKey> for {name} {{
    fn from(key: ::link_resources::PoolKey) -> Self {{
        Self {{ session: key.session, slot: key.slot, generation: key.generation }}
    }}
}}
impl From<{name}> for ::link_resources::PoolKey {{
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
        for (_, path) in &self.resources {
            let field = field(path);
            writeln!(
                source,
                "{field}: ::link_resources::Pool<::link_wrap_source::{path}>,"
            )
            .unwrap();
        }
        source.push_str("}\nimpl WrappedApi for Adapter {\n");
        for body in &self.bodies {
            source.push_str(body);
        }
        source.push_str("}\nfn main() -> ::link::Result<()> { ::link::serve(WrappedApiService(Adapter::default())) }\n");
        self.report.sort_by(|a, b| {
            a.item
                .cmp(&b.item)
                .then(a.classification.cmp(b.classification))
        });
        Ok(Wrapped {
            artifact: self.artifact,
            provider: crate::rust::checked_source(source)?,
            compatibility: self.report,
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
        let plan = context.plan(module, &argument.ty, specialization, true, 0)?;
        args.push(plan.convert(&name, true));
        params.push(member(&name, plan.shape));
    }
    Ok((params, args.join(", "), mutable))
}
