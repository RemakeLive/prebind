use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Write as _;
use std::io;

use syn::{GenericArgument, Path, PathArguments, ReturnType, Type};

use crate::{invalid, Case, Definition, DefinitionKind, Payload, Primitive, Shape};

use super::{
    adapter_bytes, adapter_item, member, primitive,
    scan::{self, Decl, Module},
    unit, AdapterItem, Model,
};

#[derive(Clone)]
pub(super) struct Plan {
    pub shape: Shape,
    bridge: Bridge,
}

#[derive(Clone)]
enum Bridge {
    Same,
    Blob,
    StrRef,
    ByteRef,
    Dto(String),
    List(Box<Plan>),
    Map(Box<Plan>),
    Optional(Box<Plan>),
    Array(Box<Plan>),
    Tuple(Vec<Plan>),
    Outcome(Box<Plan>, Box<Plan>),
}

impl Plan {
    fn simple(shape: Shape) -> Self {
        Self {
            shape,
            bridge: Bridge::Same,
        }
    }

    pub fn convert(&self, expression: &str, input: bool) -> String {
        match &self.bridge {
            Bridge::Same => expression.into(),
            Bridge::Blob if input => format!("({expression}).0"),
            Bridge::Blob => format!("::link::Bytes({expression})"),
            Bridge::StrRef if input => format!("({expression}).as_str()"),
            Bridge::StrRef => format!("({expression}).to_owned()"),
            Bridge::ByteRef if input => format!("({expression}).as_ref()"),
            Bridge::ByteRef => format!("::link::Bytes(({expression}).to_vec())"),
            Bridge::Dto(name) => {
                let direction = if input { "to" } else { "from" };
                format!("__wrap_{direction}_{name}({expression})")
            }
            Bridge::List(item) | Bridge::Map(item) | Bridge::Optional(item) | Bridge::Array(item)
                if matches!(item.bridge, Bridge::Same) => expression.into(),
            Bridge::List(item) => format!("({expression}).into_iter().map(|__wrap_item| {}).collect()", item.convert("__wrap_item", input)),
            Bridge::Map(item) => format!("({expression}).into_iter().map(|(__wrap_key, __wrap_item)| (__wrap_key, {})).collect()", item.convert("__wrap_item", input)),
            Bridge::Optional(item) | Bridge::Array(item) => format!("({expression}).map(|__wrap_item| {})", item.convert("__wrap_item", input)),
            Bridge::Tuple(items) if items.iter().all(|item| matches!(item.bridge, Bridge::Same)) => expression.into(),
            Bridge::Tuple(items) => {
                let mut names = String::new();
                let mut converted = String::new();
                for (i, item) in items.iter().enumerate() {
                    let name = format!("__wrap_item{i}");
                    write!(names, "{name},").unwrap();
                    write!(converted, "{},", item.convert(&name, input)).unwrap();
                }
                format!("{{ let ({names}) = {expression}; ({converted}) }}")
            }
            Bridge::Outcome(ok, err) => {
                let mut value = format!("({expression})");
                for (method, item) in [("map", ok), ("map_err", err)] {
                    if !matches!(item.bridge, Bridge::Same) {
                        write!(value, ".{method}(|__wrap_item| {})", item.convert("__wrap_item", input)).unwrap();
                    }
                }
                value
            }
        }
    }
}

pub(super) struct Context<'a> {
    name: &'a str,
    modules: &'a BTreeMap<String, Module>,
    built: BTreeMap<String, (Definition, String)>,
    visiting: BTreeSet<String>,
}

type Specialization<'a> = Option<(&'a str, &'a Plan)>;

impl<'a> Context<'a> {
    pub fn new(name: &'a str, modules: &'a BTreeMap<String, Module>) -> Self {
        Self {
            name,
            modules,
            built: BTreeMap::new(),
            visiting: BTreeSet::new(),
        }
    }

    pub fn path(&self, path: &Path, module: &Module) -> Option<String> {
        if path.leading_colon.is_some()
            || path
                .segments
                .iter()
                .any(|part| !matches!(part.arguments, PathArguments::None))
        {
            return None;
        }
        let mut parts = path
            .segments
            .iter()
            .map(|part| part.ident.to_string())
            .collect::<Vec<_>>();
        let mut base = module
            .path
            .split("::")
            .filter(|part| !part.is_empty())
            .map(str::to_owned)
            .collect::<Vec<_>>();
        match parts.first()?.as_str() {
            "crate" => {
                base.clear();
                parts.remove(0);
            }
            "self" => {
                parts.remove(0);
            }
            "super" => {
                while parts.first().is_some_and(|part| part == "super") {
                    base.pop()?;
                    parts.remove(0);
                }
            }
            _ => {}
        }
        base.extend(parts);
        let name = base.join("::");
        self.declaration(&name).map(|_| name)
    }

    pub fn declaration(&self, name: &str) -> Option<&'a Decl> {
        let (module, leaf) = name.rsplit_once("::").unwrap_or(("", name));
        self.modules.get(module)?.types.get(leaf)
    }

    pub fn adapter_record(&mut self, module: &Module, ty: &Type) -> io::Result<AdapterItem> {
        let mut byte_cost = String::from("0usize");
        let mut remaining = 32;
        let path = self.adapter_fields(
            module,
            ty,
            "__wrap_value",
            &mut Vec::new(),
            &mut remaining,
            &mut byte_cost,
        )?;
        let plan = self.dto(&path, 0)?;
        Ok(AdapterItem {
            source_type: format!("::link_wrap_source::{path}"),
            converted: plan.convert("__wrap_value", false),
            shape: plan.shape,
            byte_cost: Some(byte_cost),
        })
    }

    fn adapter_fields(
        &self,
        module: &Module,
        ty: &Type,
        access: &str,
        ancestors: &mut Vec<String>,
        remaining: &mut usize,
        cost: &mut String,
    ) -> io::Result<String> {
        let expected =
            || invalid("expected an unshadowed scalar, Vec<u8>, or a directly named public record");
        let Type::Path(ty) = ty else {
            return Err(expected());
        };
        let path = self
            .path(&ty.path, module)
            .filter(|path| {
                ty.qself.is_none()
                    && !module.glob
                    && !path.split("::").any(|part| part.starts_with("__wrap_"))
            })
            .ok_or_else(expected)?;
        if ancestors.contains(&path) {
            return Err(invalid("recursive adapter record"));
        }
        if ancestors.len() >= 4 {
            return Err(invalid("adapter records exceed 4 record levels"));
        }
        let Some(Decl::Struct(decl)) = self.declaration(&path) else {
            return Err(expected());
        };
        let syn::Fields::Named(fields) = &decl.fields else {
            return Err(expected());
        };
        if !(1..=16).contains(&fields.named.len()) {
            return Err(invalid("adapter records require 1–16 public named fields"));
        }
        *remaining = remaining
            .checked_sub(fields.named.len())
            .ok_or_else(|| invalid("adapter records exceed 32 expanded fields"))?;
        let (scope, _) = path.rsplit_once("::").unwrap_or(("", &path));
        let defined_in = &self.modules[scope];
        ancestors.push(path.clone());
        for field in &fields.named {
            if !scan::public(&field.vis) {
                return Err(invalid("DTO field is private"));
            }
            let name = field.ident.as_ref().expect("named field").to_string();
            crate::identifier(&name)?;
            if name.starts_with("__wrap_") {
                return Err(invalid("reserved adapter field prefix"));
            }
            let access = format!("{access}.{name}");
            let scalar = adapter_item(defined_in, &field.ty);
            if matches!(scalar, Ok(Primitive::String)) || adapter_bytes(defined_in, &field.ty) {
                write!(cost, ".saturating_add({access}.len())").unwrap();
                continue;
            }
            let Ok(scalar) = scalar else {
                self.adapter_fields(defined_in, &field.ty, &access, ancestors, remaining, cost)?;
                continue;
            };
            let width = match scalar {
                Primitive::Bool | Primitive::I8 | Primitive::U8 => "1",
                Primitive::I16 | Primitive::U16 => "2",
                Primitive::I32 | Primitive::U32 => "4",
                Primitive::I64 | Primitive::U64 => "8",
                _ => unreachable!(),
            };
            write!(cost, ".saturating_add({width})").unwrap();
        }
        ancestors.pop();
        Ok(path)
    }

    pub fn specialization(text: &str) -> io::Result<Plan> {
        if text.len() > 512 {
            return Err(invalid("specialization exceeds size limit"));
        }
        let tokens = text
            .parse::<proc_macro2::TokenStream>()
            .map_err(|error| invalid(error.to_string()))?;
        crate::source::check_nesting(tokens, 0)?;
        let ty = syn::parse_str::<Type>(text).map_err(|error| invalid(error.to_string()))?;
        Context::new("", &BTreeMap::new()).plan(&Module::default(), &ty, None, false, 0)
    }

    pub fn output(
        &mut self,
        module: &Module,
        output: &ReturnType,
        specialize: Specialization<'_>,
    ) -> io::Result<Plan> {
        let ReturnType::Type(_, ty) = output else {
            return Ok(Plan::simple(unit()));
        };
        if let Some([ok, err]) = result(module, ty) {
            let ok = self.plan(module, ok, specialize, true, 0)?;
            let err = self.domain(module, err, specialize)?;
            return Ok(Plan {
                shape: Shape::Outcome {
                    ok: Box::new(ok.shape.clone()),
                    err: Box::new(err.shape.clone()),
                },
                bridge: Bridge::Outcome(Box::new(ok), Box::new(err)),
            });
        }
        self.plan(module, ty, specialize, true, 0)
    }

    fn domain(
        &mut self,
        module: &Module,
        ty: &Type,
        specialize: Specialization<'_>,
    ) -> io::Result<Plan> {
        let plan = self.plan(module, ty, specialize, false, 0)?;
        let mut shape = &plan.shape;
        while let Shape::Ref(id) = shape {
            match self
                .built
                .values()
                .find(|(def, _)| &def.id == id)
                .map(|(def, _)| &def.kind)
            {
                Some(DefinitionKind::Enum(_)) => return Ok(plan),
                Some(DefinitionKind::Alias(inner)) => shape = inner,
                _ => break,
            }
        }
        Err(invalid(
            "Result errors must be a supported public domain enum",
        ))
    }

    pub fn constructor_output(
        &mut self,
        module: &Module,
        path: &str,
        output: &ReturnType,
    ) -> io::Result<Option<Plan>> {
        let ReturnType::Type(_, ty) = output else {
            return Err(invalid(
                "constructor must return Self or Result<Self, PublicEnum>",
            ));
        };
        let (ok, err) = match result(module, ty) {
            Some([ok, err]) => (ok, Some(err)),
            None => (ty.as_ref(), None),
        };
        if !matches!(ok, Type::Path(ty) if ty.qself.is_none() &&
            (ty.path.is_ident("Self") || self.path(&ty.path, module).as_deref() == Some(path)))
        {
            return Err(invalid(
                "constructor must return Self or Result<Self, PublicEnum>",
            ));
        }
        err.map(|ty| self.domain(module, ty, None)).transpose()
    }

    pub fn plan(
        &mut self,
        module: &Module,
        ty: &Type,
        specialize: Specialization<'_>,
        top: bool,
        depth: usize,
    ) -> io::Result<Plan> {
        if depth > 20 {
            return Err(invalid("type nesting exceeds wrap limit"));
        }
        match ty {
            Type::Reference(reference) if top && reference.lifetime.is_none() && reference.mutability.is_none() => {
                if matches!(reference.elem.as_ref(), Type::Path(path) if path.qself.is_none() && builtin(module, &path.path).as_deref() == Some("str")) {
                    return Ok(Plan { shape: primitive(Primitive::String), bridge: Bridge::StrRef });
                }
                if matches!(reference.elem.as_ref(), Type::Slice(slice) if matches!(slice.elem.as_ref(),
                    Type::Path(path) if path.qself.is_none() && builtin(module, &path.path).as_deref() == Some("u8"))) {
                    return Ok(Plan { shape: primitive(Primitive::Bytes), bridge: Bridge::ByteRef });
                }
                Err(invalid("only top-level shared &str and &[u8] borrows are supported"))
            }
            Type::Tuple(tuple) if tuple.elems.is_empty() => Ok(Plan::simple(unit())),
            Type::Tuple(tuple) if tuple.elems.len() <= 12 => {
                let items = tuple.elems.iter().map(|ty| self.plan(module, ty, specialize, false, depth + 1)).collect::<io::Result<Vec<_>>>()?;
                Ok(Plan { shape: Shape::Tuple(items.iter().map(|item| item.shape.clone()).collect()), bridge: Bridge::Tuple(items) })
            }
            Type::Array(array) => {
                let syn::Expr::Lit(syn::ExprLit { lit: syn::Lit::Int(len), .. }) = &array.len else {
                    return Err(invalid("array length must be a bounded integer literal"));
                };
                let len = len.base10_parse::<u32>().map_err(|_| invalid("invalid array length"))?;
                if !(1..=8192).contains(&len) { return Err(invalid("array length outside wrap limits")); }
                let item = self.plan(module, &array.elem, specialize, false, depth + 1)?;
                Ok(Plan { shape: Shape::Array { element: Box::new(item.shape.clone()), len }, bridge: Bridge::Array(Box::new(item)) })
            }
            Type::Path(ty) if ty.qself.is_none() => {
                if let Some((name, plan)) = specialize {
                    if ty.path.is_ident(name) { return Ok(plan.clone()); }
                }
                if let Some(path) = self.path(&ty.path, module) {
                    return self.dto(&path, depth + 1);
                }
                let Some(name) = builtin(module, &ty.path) else {
                    return Err(invalid("unresolved, imported or nonpublic type"));
                };
                let arguments = type_arguments(&ty.path)?;
                if arguments.is_empty() {
                    if let Some(value) = Primitive::parse(&name).filter(|value| *value != Primitive::Bytes) {
                        return Ok(Plan::simple(primitive(value)));
                    }
                }
                let nested = |this: &mut Self, ty| this.plan(module, ty, specialize, false, depth + 1);
                match (name.as_str(), arguments.as_slice()) {
                    ("Vec", [item]) => {
                        let item = nested(self, item)?;
                        if item.shape == primitive(Primitive::U8) {
                            Ok(Plan { shape: primitive(Primitive::Bytes), bridge: Bridge::Blob })
                        } else {
                            Ok(Plan { shape: Shape::List(Box::new(item.shape.clone())), bridge: Bridge::List(Box::new(item)) })
                        }
                    }
                    ("Option", [item]) => {
                        let item = nested(self, item)?;
                        Ok(Plan { shape: Shape::Optional(Box::new(item.shape.clone())), bridge: Bridge::Optional(Box::new(item)) })
                    }
                    ("BTreeMap", [key, item]) => {
                        if nested(self, key)?.shape != primitive(Primitive::String) {
                            return Err(invalid("only BTreeMap<String, T> is supported"));
                        }
                        let item = nested(self, item)?;
                        Ok(Plan { shape: Shape::Map(Box::new(item.shape.clone())), bridge: Bridge::Map(Box::new(item)) })
                    }
                    _ => Err(invalid("unsupported scalar, generic type or container")),
                }
            }
            _ => Err(invalid("pointers, nested borrows, explicit lifetimes, opaque and macro types need manual adapters")),
        }
    }

    fn dto(&mut self, path: &str, depth: usize) -> io::Result<Plan> {
        let (scope, name) = path.rsplit_once("::").unwrap_or(("", path));
        crate::type_name(name)?;
        let id = format!("{}::{name}", self.name);
        if !self.built.contains_key(path) {
            if depth > 20 || !self.visiting.insert(path.into()) {
                return Err(invalid("recursive or deeply nested DTO"));
            }
            if self.built.values().any(|(def, _)| def.id == id) {
                self.visiting.remove(path);
                return Err(io::Error::new(
                    io::ErrorKind::AlreadyExists,
                    format!("generated DTO name collision: {name}"),
                ));
            }
            let module = &self.modules[scope];
            let declaration = self
                .declaration(path)
                .expect("resolved declaration")
                .clone();
            let result = match &declaration {
                Decl::Struct(decl) => self.record(module, decl, path, name, depth),
                Decl::Enum(decl) => self.enumeration(module, decl, path, name, depth),
                Decl::Alias(decl) => self
                    .plan(module, &decl.ty, None, false, depth + 1)
                    .map(|plan| alias(path, name, plan)),
                Decl::Reexport(target, _) => self
                    .path(target, module)
                    .ok_or_else(|| {
                        invalid("reexport target is not a supported public crate-local type")
                    })
                    .and_then(|target| self.dto(&target, depth + 1))
                    .map(|plan| alias(path, name, plan)),
            };
            self.visiting.remove(path);
            let (kind, source) = result?;
            if self.built.values().any(|(def, _)| def.id == id) {
                return Err(io::Error::new(
                    io::ErrorKind::AlreadyExists,
                    format!("generated DTO name collision: {name}"),
                ));
            }
            self.built.insert(
                path.into(),
                (
                    Definition {
                        id: id.clone(),
                        name: name.into(),
                        docs: declaration.docs(),
                        kind,
                    },
                    source,
                ),
            );
        }
        Ok(Plan {
            shape: Shape::Ref(id),
            bridge: Bridge::Dto(name.into()),
        })
    }

    fn record(
        &mut self,
        module: &Module,
        decl: &syn::ItemStruct,
        path: &str,
        name: &str,
        depth: usize,
    ) -> io::Result<(DefinitionKind, String)> {
        let syn::Fields::Named(fields) = &decl.fields else {
            return Err(invalid("DTO structs require public named fields"));
        };
        if fields.named.is_empty() {
            return Err(invalid("DTO structs require at least one field"));
        }
        let mut plans = Vec::new();
        for field in &fields.named {
            if !scan::public(&field.vis) {
                return Err(invalid("DTO field is private"));
            }
            scan::attributes(&field.attrs)?;
            let name = field.ident.as_ref().expect("named field").to_string();
            crate::identifier(&name)?;
            plans.push((
                name,
                self.plan(module, &field.ty, None, false, depth + 1)?,
                scan::docs(&field.attrs),
            ));
        }
        let foreign = format!("::link_wrap_source::{path}");
        let mut source = String::new();
        for (direction, from, to, input) in [
            ("to", name, foreign.as_str(), true),
            ("from", foreign.as_str(), name, false),
        ] {
            writeln!(source, "#[allow(non_snake_case)] pub fn __wrap_{direction}_{name}(__wrap_value: {from}) -> {to} {{ {to} {{").unwrap();
            for (field, plan, _) in &plans {
                writeln!(
                    source,
                    "{field}: {},",
                    plan.convert(&format!("__wrap_value.{field}"), input)
                )
                .unwrap();
            }
            source.push_str("} }\n");
        }
        Ok((
            DefinitionKind::Struct(
                plans
                    .into_iter()
                    .map(|(name, plan, docs)| crate::Member {
                        name,
                        shape: plan.shape,
                        docs,
                    })
                    .collect(),
            ),
            source,
        ))
    }

    fn enumeration(
        &mut self,
        module: &Module,
        decl: &syn::ItemEnum,
        path: &str,
        name: &str,
        depth: usize,
    ) -> io::Result<(DefinitionKind, String)> {
        if decl.variants.is_empty() {
            return Err(invalid("empty domain enum"));
        }
        let mut variants = Vec::new();
        for case in &decl.variants {
            scan::attributes(&case.attrs)?;
            if case.discriminant.is_some() {
                return Err(invalid("explicit enum discriminants are unsupported"));
            }
            let label = case.ident.to_string();
            crate::identifier(&label)?;
            let mut fields = Vec::new();
            for (i, field) in case.fields.iter().enumerate() {
                scan::attributes(&field.attrs)?;
                let name = field
                    .ident
                    .as_ref()
                    .map_or_else(|| format!("__wrap_field{i}"), ToString::to_string);
                crate::identifier(&name)?;
                fields.push((name, self.plan(module, &field.ty, None, false, depth + 1)?));
            }
            let style = match &case.fields {
                syn::Fields::Unit => 0,
                syn::Fields::Unnamed(_) => 1,
                syn::Fields::Named(_) => 2,
            };
            let payload = match (style, fields.len()) {
                (0, _) => Payload::Unit,
                (_, 0) => return Err(invalid("empty non-unit enum payload")),
                (1, 1) => Payload::Single(fields[0].1.shape.clone()),
                (1, _) => {
                    Payload::Tuple(fields.iter().map(|(_, plan)| plan.shape.clone()).collect())
                }
                _ => Payload::Named(
                    fields
                        .iter()
                        .map(|(name, plan)| member(name, plan.shape.clone()))
                        .collect(),
                ),
            };
            variants.push((
                Case {
                    name: label,
                    docs: scan::docs(&case.attrs),
                    payload,
                },
                style,
                fields,
            ));
        }
        let foreign = format!("::link_wrap_source::{path}");
        let mut source = String::new();
        for (direction, from, to, input) in [
            ("to", name, foreign.as_str(), true),
            ("from", foreign.as_str(), name, false),
        ] {
            writeln!(source, "#[allow(non_snake_case)] pub fn __wrap_{direction}_{name}(__wrap_value: {from}) -> {to} {{ match __wrap_value {{").unwrap();
            for (case, style, fields) in &variants {
                let label = &case.name;
                let (open, close) = match style {
                    0 => ("", ""),
                    1 => ("(", ")"),
                    _ => ("{", "}"),
                };
                let names = fields
                    .iter()
                    .enumerate()
                    .map(|(i, (name, _))| {
                        if *style == 2 {
                            format!("{name}: __wrap_case{i}")
                        } else {
                            format!("__wrap_case{i}")
                        }
                    })
                    .collect::<Vec<_>>()
                    .join(",");
                let expressions = fields
                    .iter()
                    .enumerate()
                    .map(|(i, (name, plan))| {
                        let value = plan.convert(&format!("__wrap_case{i}"), input);
                        if *style == 2 {
                            format!("{name}: {value}")
                        } else {
                            value
                        }
                    })
                    .collect::<Vec<_>>()
                    .join(",");
                writeln!(source, "{from}::{label}{open}{names}{close} => {to}::{label}{open}{expressions}{close},").unwrap();
            }
            source.push_str("} }\n");
        }
        Ok((
            DefinitionKind::Enum(variants.into_iter().map(|(case, _, _)| case).collect()),
            source,
        ))
    }

    pub fn finish(self, model: &mut Model) {
        let mut used = BTreeSet::new();
        for method in &model.artifact.methods {
            for param in &method.params {
                refs(&param.shape, &mut used);
            }
            refs(&method.output, &mut used);
        }
        let mut size = 0;
        while size != used.len() {
            size = used.len();
            for (def, _) in self.built.values() {
                if used.contains(&def.id) {
                    definition_refs(def, &mut used);
                }
            }
        }
        for module in self.modules.values() {
            for name in module.types.keys() {
                let path = module.qualified(name);
                if let Some((def, source)) = self
                    .built
                    .get(&path)
                    .filter(|(def, _)| used.contains(&def.id))
                {
                    let reason = if matches!(def.kind, DefinitionKind::Alias(_)) {
                        "public owned type alias"
                    } else {
                        "public owned DTO converted field by field"
                    };
                    model.note(path, "wrapped", reason);
                    model.artifact.types.push(def.clone());
                    model.conversion.push_str(source);
                } else {
                    model.note(
                        path,
                        "skipped",
                        "not used as an owned DTO by a wrapped call",
                    );
                }
            }
        }
    }
}

fn alias(path: &str, name: &str, plan: Plan) -> (DefinitionKind, String) {
    let foreign = format!("::link_wrap_source::{path}");
    let to = plan.convert("__wrap_value", true);
    let from = plan.convert("__wrap_value", false);
    let source = format!(
        "#[allow(non_snake_case)] pub fn __wrap_to_{name}(__wrap_value: {name}) -> {foreign} {{ {to} }}\n\
         #[allow(non_snake_case)] pub fn __wrap_from_{name}(__wrap_value: {foreign}) -> {name} {{ {from} }}\n"
    );
    (DefinitionKind::Alias(plan.shape), source)
}

fn refs(shape: &Shape, used: &mut BTreeSet<String>) {
    match shape {
        Shape::Ref(id) => {
            used.insert(id.clone());
        }
        Shape::List(item)
        | Shape::Optional(item)
        | Shape::Map(item)
        | Shape::Array { element: item, .. } => refs(item, used),
        Shape::Tuple(items) => {
            for item in items {
                refs(item, used);
            }
        }
        Shape::Outcome { ok, err } => {
            refs(ok, used);
            refs(err, used);
        }
        Shape::Primitive(_) => {}
    }
}

fn definition_refs(def: &Definition, used: &mut BTreeSet<String>) {
    match &def.kind {
        DefinitionKind::Struct(fields) => {
            for field in fields {
                refs(&field.shape, used);
            }
        }
        DefinitionKind::Enum(cases) | DefinitionKind::Error(cases) => {
            for case in cases {
                match &case.payload {
                    Payload::Single(item) => refs(item, used),
                    Payload::Tuple(items) => {
                        for item in items {
                            refs(item, used);
                        }
                    }
                    Payload::Named(fields) => {
                        for field in fields {
                            refs(&field.shape, used);
                        }
                    }
                    Payload::Unit => {}
                }
            }
        }
        DefinitionKind::Alias(inner) => refs(inner, used),
    }
}

fn type_arguments(path: &Path) -> io::Result<Vec<&Type>> {
    let last = path
        .segments
        .last()
        .ok_or_else(|| invalid("empty type path"))?;
    match &last.arguments {
        PathArguments::None => Ok(Vec::new()),
        PathArguments::AngleBracketed(args) => args
            .args
            .iter()
            .map(|argument| {
                if let GenericArgument::Type(ty) = argument {
                    Ok(ty)
                } else {
                    Err(invalid(
                        "expected owned type arguments, not lifetimes or associated items",
                    ))
                }
            })
            .collect(),
        _ => Err(invalid("unsupported type arguments")),
    }
}

fn builtin(module: &Module, path: &Path) -> Option<String> {
    let parts = path
        .segments
        .iter()
        .map(|segment| segment.ident.to_string())
        .collect::<Vec<_>>();
    let last = parts.last()?;
    if path
        .segments
        .iter()
        .take(parts.len() - 1)
        .any(|segment| !matches!(segment.arguments, PathArguments::None))
    {
        return None;
    }
    if path.leading_colon.is_none() && (module.bindings.contains(&parts[0]) || module.glob) {
        return None;
    }
    if parts.len() == 1 && path.leading_colon.is_none() {
        return Some(last.clone());
    }
    let joined = parts.join("::");
    match joined.as_str() {
        "std::string::String"
        | "alloc::string::String"
        | "std::vec::Vec"
        | "alloc::vec::Vec"
        | "std::option::Option"
        | "core::option::Option"
        | "std::result::Result"
        | "core::result::Result"
        | "std::collections::BTreeMap"
        | "alloc::collections::BTreeMap" => Some(last.clone()),
        _ => None,
    }
}

fn result<'a>(module: &Module, ty: &'a Type) -> Option<[&'a Type; 2]> {
    let Type::Path(ty) = ty else {
        return None;
    };
    if ty.qself.is_some() || builtin(module, &ty.path).as_deref() != Some("Result") {
        return None;
    }
    type_arguments(&ty.path).ok()?.try_into().ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn record_module(
        records: impl IntoIterator<Item = syn::ItemStruct>,
    ) -> BTreeMap<String, Module> {
        let mut module = Module::default();
        for item in records {
            module
                .types
                .insert(item.ident.to_string(), Decl::Struct(item));
        }
        BTreeMap::from([(String::new(), module)])
    }

    #[test]
    fn adapter_records_reject_cycles_before_dto_conversion() {
        let modules = record_module([
            syn::parse_quote!(
                pub struct A {
                    pub b: B,
                }
            ),
            syn::parse_quote!(
                pub struct B {
                    pub a: A,
                }
            ),
        ]);
        let mut context = Context::new("test", &modules);
        let Err(error) = context.adapter_record(&modules[""], &syn::parse_quote!(A)) else {
            panic!("recursive adapter record was accepted");
        };
        assert_eq!(error.to_string(), "recursive adapter record");
        assert!(context.built.is_empty());
    }

    #[test]
    fn adapter_records_accept_four_levels_and_exactly_32_expanded_fields() -> io::Result<()> {
        let modules = record_module([
            syn::parse_quote!(
                pub struct Root {
                    pub first: Mid,
                    pub second: Mid,
                }
            ),
            syn::parse_quote!(
                pub struct Mid {
                    pub tail: Tail,
                }
            ),
            syn::parse_quote!(
                pub struct Tail {
                    pub leaf: Leaf,
                }
            ),
            syn::parse_quote!(
                pub struct Leaf {
                    pub a: bool,
                    pub b: bool,
                    pub c: bool,
                    pub d: bool,
                    pub e: bool,
                    pub f: bool,
                    pub g: bool,
                    pub h: bool,
                    pub i: bool,
                    pub j: bool,
                    pub k: bool,
                    pub l: bool,
                    pub m: String,
                }
            ),
        ]);
        let mut context = Context::new("test", &modules);
        let adapter = context.adapter_record(&modules[""], &syn::parse_quote!(Root))?;
        let cost = adapter.byte_cost.unwrap();
        assert_eq!(cost.matches(".saturating_add(1)").count(), 24);
        assert!(cost.contains("__wrap_value.first.tail.leaf.m.len()"));
        assert!(cost.contains("__wrap_value.second.tail.leaf.m.len()"));
        Ok(())
    }
}
