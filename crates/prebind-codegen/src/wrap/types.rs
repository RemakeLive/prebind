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
            Bridge::Blob => format!("::prebind::Bytes({expression})"),
            Bridge::StrRef if input => format!("({expression}).as_str()"),
            Bridge::StrRef => format!("({expression}).to_owned()"),
            Bridge::ByteRef if input => format!("({expression}).as_ref()"),
            Bridge::ByteRef => format!("::prebind::Bytes(({expression}).to_vec())"),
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
        if let Type::Path(path) = ty {
            if path.qself.is_none() && builtin(module, &path.path).as_deref() == Some("Option") {
                return Err(invalid(
                    "Option is supported inside tuples and records, not as the adapter item",
                ));
            }
        }
        let mut remaining = 32;
        let mut ancestors = Vec::new();
        let byte_cost =
            self.adapter_value_cost(module, ty, "__wrap_value", &mut ancestors, &mut remaining)?;
        let source_type = self.adapter_source_type(module, ty)?;
        let plan = self.plan(module, ty, None, false, 0)?;
        Ok(AdapterItem {
            source_type,
            converted: plan.convert("__wrap_value", false),
            shape: plan.shape,
            byte_cost: Some(byte_cost),
        })
    }

    fn adapter_value_cost(
        &self,
        module: &Module,
        ty: &Type,
        access: &str,
        ancestors: &mut Vec<String>,
        remaining: &mut usize,
    ) -> io::Result<String> {
        match ty {
            Type::Tuple(tuple) if (1..=12).contains(&tuple.elems.len()) => {
                let mut cost = String::from("0usize");
                for (index, element) in tuple.elems.iter().enumerate() {
                    let term = self.adapter_field_cost(
                        module,
                        element,
                        &format!("{access}.{index}"),
                        ancestors,
                        remaining,
                    )?;
                    write!(cost, ".saturating_add({term})").unwrap();
                }
                return Ok(cost);
            }
            Type::Path(path)
                if path.qself.is_none()
                    && builtin(module, &path.path).as_deref() == Some("Option") =>
            {
                let arguments = type_arguments(&path.path)?;
                if let [inner] = arguments.as_slice() {
                    let inner_cost = self.adapter_field_cost(
                        module,
                        inner,
                        "__wrap_inner",
                        ancestors,
                        remaining,
                    )?;
                    return Ok(format!(
                        "match &{access} {{ ::std::option::Option::Some(__wrap_inner) => 1usize.saturating_add({inner_cost}), ::std::option::Option::None => 1usize }}"
                    ));
                }
            }
            _ => {}
        }
        self.adapter_named_cost(module, ty, access, ancestors, remaining)
            .map(|(_, cost)| cost)
    }

    fn adapter_source_type(&self, module: &Module, ty: &Type) -> io::Result<String> {
        if let Ok(scalar) = adapter_item(module, ty) {
            return Ok(primitive(scalar).rust());
        }
        if adapter_bytes(module, ty) {
            return Ok("::std::vec::Vec<u8>".into());
        }
        match ty {
            Type::Tuple(tuple) if (1..=12).contains(&tuple.elems.len()) => {
                let parts = tuple
                    .elems
                    .iter()
                    .map(|element| self.adapter_source_type(module, element))
                    .collect::<io::Result<Vec<_>>>()?;
                if parts.len() == 1 {
                    return Ok(format!("({},)", parts[0]));
                }
                return Ok(format!("({})", parts.join(", ")));
            }
            Type::Path(path)
                if path.qself.is_none()
                    && builtin(module, &path.path).as_deref() == Some("Option") =>
            {
                let arguments = type_arguments(&path.path)?;
                if let [inner] = arguments.as_slice() {
                    return Ok(format!(
                        "::std::option::Option<{}>",
                        self.adapter_source_type(module, inner)?
                    ));
                }
            }
            Type::Path(path) if path.qself.is_none() => {
                let resolved = self.path(&path.path, module).filter(|resolved| {
                    !module.glob
                        && !resolved.split("::").any(|part| part.starts_with("__wrap_"))
                        && matches!(
                            self.declaration(resolved),
                            Some(Decl::Struct(_) | Decl::Enum(_))
                        )
                });
                if let Some(resolved) = resolved {
                    return Ok(format!("::prebind_wrap_source::{resolved}"));
                }
            }
            _ => {}
        }
        Err(invalid(
            "expected an unshadowed scalar, Vec<u8>, tuple, Option, or a directly named public record or enum",
        ))
    }

    fn adapter_named_cost(
        &self,
        module: &Module,
        ty: &Type,
        access: &str,
        ancestors: &mut Vec<String>,
        remaining: &mut usize,
    ) -> io::Result<(String, String)> {
        let expected = || {
            invalid(
                "expected an unshadowed scalar, Vec<u8>, tuple, Option, or a directly named public record or enum",
            )
        };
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
        let (scope, _) = path.rsplit_once("::").unwrap_or(("", &path));
        let defined_in = &self.modules[scope];
        match self.declaration(&path) {
            Some(Decl::Struct(decl)) => {
                let syn::Fields::Named(fields) = &decl.fields else {
                    return Err(expected());
                };
                if !(1..=16).contains(&fields.named.len()) {
                    return Err(invalid("adapter records require 1–16 public named fields"));
                }
                *remaining = remaining
                    .checked_sub(fields.named.len())
                    .ok_or_else(|| invalid("adapter records exceed 32 expanded fields"))?;
                ancestors.push(path.clone());
                let mut cost = String::from("0usize");
                for field in &fields.named {
                    if !scan::public(&field.vis) {
                        return Err(invalid("DTO field is private"));
                    }
                    let name = field.ident.as_ref().expect("named field").to_string();
                    crate::identifier(&name)?;
                    if name.starts_with("__wrap_") {
                        return Err(invalid("reserved adapter field prefix"));
                    }
                    let term = self.adapter_field_cost(
                        defined_in,
                        &field.ty,
                        &format!("{access}.{name}"),
                        ancestors,
                        remaining,
                    )?;
                    write!(cost, ".saturating_add({term})").unwrap();
                }
                ancestors.pop();
                Ok((path, cost))
            }
            Some(Decl::Enum(decl)) => {
                if decl.variants.is_empty() || decl.variants.len() > 16 {
                    return Err(invalid("adapter enums require 1–16 public variants"));
                }
                let fields: usize = decl.variants.iter().map(|case| case.fields.len()).sum();
                *remaining = remaining
                    .checked_sub(fields.max(1))
                    .ok_or_else(|| invalid("adapter records exceed 32 expanded fields"))?;
                ancestors.push(path.clone());
                let mut arms = String::new();
                for case in &decl.variants {
                    if case.discriminant.is_some() {
                        return Err(invalid("explicit enum discriminants are unsupported"));
                    }
                    let label = case.ident.to_string();
                    crate::identifier(&label)?;
                    if label.starts_with("__wrap_") {
                        return Err(invalid("reserved adapter field prefix"));
                    }
                    let mut bindings = Vec::new();
                    let mut terms = String::new();
                    for (i, field) in case.fields.iter().enumerate() {
                        let binding = format!("__wrap_case{i}");
                        if let Some(name) = &field.ident {
                            bindings.push(format!("{name}: {binding}"));
                        } else {
                            bindings.push(binding.clone());
                        }
                        let term = self.adapter_field_cost(
                            defined_in, &field.ty, &binding, ancestors, remaining,
                        )?;
                        write!(terms, ".saturating_add({term})").unwrap();
                    }
                    let pattern = match &case.fields {
                        syn::Fields::Unit => format!("::prebind_wrap_source::{path}::{label}"),
                        syn::Fields::Unnamed(_) => {
                            format!(
                                "::prebind_wrap_source::{path}::{label}({})",
                                bindings.join(",")
                            )
                        }
                        syn::Fields::Named(_) => format!(
                            "::prebind_wrap_source::{path}::{label} {{ {} }}",
                            bindings.join(",")
                        ),
                    };
                    let cost = if case.fields.is_empty() {
                        "0usize".into()
                    } else {
                        format!("0usize{terms}")
                    };
                    write!(arms, "{pattern} => {cost},").unwrap();
                }
                ancestors.pop();
                Ok((path, format!("match &{access} {{ {arms} }}")))
            }
            _ => Err(expected()),
        }
    }

    fn adapter_field_cost(
        &self,
        module: &Module,
        ty: &Type,
        access: &str,
        ancestors: &mut Vec<String>,
        remaining: &mut usize,
    ) -> io::Result<String> {
        let scalar = adapter_item(module, ty);
        if matches!(scalar, Ok(Primitive::String)) || adapter_bytes(module, ty) {
            return Ok(format!("{access}.len()"));
        }
        if let Ok(scalar) = scalar {
            let width = match scalar {
                Primitive::Bool | Primitive::I8 | Primitive::U8 => "1",
                Primitive::I16 | Primitive::U16 => "2",
                Primitive::I32 | Primitive::U32 => "4",
                Primitive::I64 | Primitive::U64 => "8",
                _ => unreachable!(),
            };
            return Ok(width.into());
        }
        self.adapter_value_cost(module, ty, access, ancestors, remaining)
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
        let foreign = format!("::prebind_wrap_source::{path}");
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
        let foreign = format!("::prebind_wrap_source::{path}");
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
    let foreign = format!("::prebind_wrap_source::{path}");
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

    fn mixed_module(
        records: impl IntoIterator<Item = syn::ItemStruct>,
        enums: impl IntoIterator<Item = syn::ItemEnum>,
    ) -> BTreeMap<String, Module> {
        let mut modules = record_module(records);
        let module = modules.get_mut("").expect("root module");
        for item in enums {
            module
                .types
                .insert(item.ident.to_string(), Decl::Enum(item));
        }
        modules
    }

    #[test]
    fn adapter_enums_build_variant_costs_and_reject_unsupported_shapes() -> io::Result<()> {
        let modules = mixed_module(
            [syn::parse_quote!(
                pub struct Detail {
                    pub label: String,
                }
            )],
            [
                syn::parse_quote!(
                    pub enum Phase {
                        Idle,
                        Ticks(u32),
                        Notice {
                            text: String,
                            payload: Vec<u8>,
                            detail: Detail,
                        },
                    }
                ),
                syn::parse_quote!(
                    pub enum Numbered {
                        First = 1,
                        Second,
                    }
                ),
                syn::parse_quote!(
                    pub enum Empty {}
                ),
                syn::parse_quote!(
                    pub enum Boxed {
                        Nested(Box<Phase>),
                    }
                ),
                syn::parse_quote!(
                    pub enum Cycle {
                        Next(Cycle),
                    }
                ),
            ],
        );
        let mut context = Context::new("test", &modules);
        let adapter = context.adapter_record(&modules[""], &syn::parse_quote!(Phase))?;
        let cost = adapter.byte_cost.unwrap();
        assert!(cost.starts_with("match &__wrap_value {"));
        assert!(cost.contains("::prebind_wrap_source::Phase::Idle => 0usize"));
        assert!(cost.contains(
            "::prebind_wrap_source::Phase::Ticks(__wrap_case0) => 0usize.saturating_add(4),"
        ));
        assert!(cost.contains("text: __wrap_case0"));
        assert!(cost.contains("__wrap_case0.len()"));
        assert!(cost.contains("__wrap_case1.len()"));
        assert!(cost.contains("__wrap_case2.label.len()"));
        for (invalid, expected) in [
            ("Numbered", "explicit enum discriminants are unsupported"),
            ("Empty", "adapter enums require 1–16 public variants"),
            (
                "Boxed",
                "expected an unshadowed scalar, Vec<u8>, tuple, Option, or a directly named public record or enum",
            ),
            ("Cycle", "recursive adapter record"),
        ] {
            let ty = syn::parse_str::<syn::Type>(invalid).expect("fixture type");
            let Err(error) = context.adapter_record(&modules[""], &ty) else {
                panic!("{invalid} was accepted as an adapter item");
            };
            assert_eq!(error.to_string(), expected, "{invalid}");
        }
        Ok(())
    }

    #[test]
    fn adapter_tuples_and_options_build_costs_and_source_types() -> io::Result<()> {
        let modules = mixed_module(
            [syn::parse_quote!(
                pub struct Detail {
                    pub label: String,
                }
            )],
            [],
        );
        let mut context = Context::new("test", &modules);
        let tuple: syn::Type = syn::parse_quote!((u32, String, Vec<u8>));
        let adapter = context.adapter_record(&modules[""], &tuple)?;
        assert_eq!(
            adapter.source_type,
            "(::core::primitive::u32, ::std::string::String, ::std::vec::Vec<u8>)"
        );
        assert_eq!(
            adapter.byte_cost.unwrap(),
            "0usize.saturating_add(4).saturating_add(__wrap_value.1.len()).saturating_add(__wrap_value.2.len())"
        );
        let single: syn::Type = syn::parse_quote!((Detail,));
        let adapter = context.adapter_record(&modules[""], &single)?;
        assert_eq!(adapter.source_type, "(::prebind_wrap_source::Detail,)");
        let option: syn::Type = syn::parse_quote!(Option<Detail>);
        let Err(error) = context.adapter_record(&modules[""], &option) else {
            panic!("top-level Option was accepted");
        };
        assert_eq!(
            error.to_string(),
            "Option is supported inside tuples and records, not as the adapter item"
        );
        let wrapped: syn::Type = syn::parse_quote!((Option<Detail>, Option<(u32, Option<String>)>));
        let adapter = context.adapter_record(&modules[""], &wrapped)?;
        assert_eq!(
            adapter.source_type,
            "(::std::option::Option<::prebind_wrap_source::Detail>, ::std::option::Option<(::core::primitive::u32, ::std::option::Option<::std::string::String>)>)"
        );
        let cost = adapter.byte_cost.unwrap();
        assert!(cost.contains(
            "::std::option::Option::Some(__wrap_inner) => 1usize.saturating_add(0usize.saturating_add(__wrap_inner.label.len()))"
        ));
        assert!(cost.contains("match &__wrap_value.1 {"));
        assert!(cost.contains("match &__wrap_inner.1 {"));
        let thirteen = "(u8, u8, u8, u8, u8, u8, u8, u8, u8, u8, u8, u8, u8)";
        let too_long: syn::Type = syn::parse_str(thirteen).expect("tuple type");
        let Err(error) = context.adapter_record(&modules[""], &too_long) else {
            panic!("13-element tuple was accepted");
        };
        assert!(error
            .to_string()
            .contains("expected an unshadowed scalar, Vec<u8>, tuple, Option"));
        let unsupported: syn::Type = syn::parse_quote!((Option<Vec<u16>>,));
        let Err(error) = context.adapter_record(&modules[""], &unsupported) else {
            panic!("Option<Vec<u16>> was accepted");
        };
        assert!(error
            .to_string()
            .contains("expected an unshadowed scalar, Vec<u8>, tuple, Option"));
        Ok(())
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
