use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Write;
use std::io;

use prebind::serde::{Deserialize, Serialize};

use super::{
    invalid, type_name, unique, Artifact, Definition, DefinitionKind, Function, Primitive, Shape,
};

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(crate = "prebind::serde", deny_unknown_fields)]
pub struct Resource {
    pub name: String,
    pub id: String,
    pub constructor: ResourceMethod,
    pub methods: Vec<ResourceMethod>,
    pub close: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(crate = "prebind::serde", deny_unknown_fields)]
pub struct ResourceMethod {
    pub name: String,
    pub method: String,
}

pub(super) fn validate(
    artifact: &Artifact,
    names: &mut BTreeSet<String>,
    defs: &BTreeMap<&str, &Definition>,
) -> io::Result<()> {
    if (!artifact.resources.is_empty() || artifact.image_pipeline)
        && (!names.insert("__Client".into()) || !names.insert("__Provider".into()))
    {
        return Err(invalid(
            "name collides with generated resource type parameter",
        ));
    }
    let mut ids = BTreeSet::new();
    let mut operations = BTreeSet::new();
    let methods: BTreeMap<_, _> = artifact
        .methods
        .iter()
        .map(|method| (method.name.as_str(), method))
        .collect();
    for resource in &artifact.resources {
        type_name(&resource.name)?;
        if !names.insert(resource.name.clone())
            || !ids.insert(&resource.id)
            || !defs
                .get(resource.id.as_str())
                .is_some_and(|def| matches!(def.kind, DefinitionKind::Struct(_)))
        {
            return Err(invalid(format!(
                "invalid or colliding resource name/ID: {}",
                resource.name
            )));
        }
        unique(
            ["close", "close_once", "id"]
                .into_iter()
                .chain([resource.constructor.name.as_str()])
                .chain(resource.methods.iter().map(|method| method.name.as_str())),
        )?;
        let id = Shape::Ref(resource.id.clone());
        let mut find = |name| {
            let method = methods
                .get(name)
                .ok_or_else(|| invalid(format!("unknown resource method: {name}")))?;
            if !operations.insert(method.name.as_str()) {
                return Err(invalid(format!("duplicate resource method: {name}")));
            }
            Ok(*method)
        };
        let constructor = find(resource.constructor.method.as_str())?;
        if constructor.output != id
            && !matches!(&constructor.output, Shape::Outcome { ok, .. } if **ok == id)
        {
            return Err(invalid(
                "resource constructor must return its nominal ID or a typed outcome",
            ));
        }
        let close = find(resource.close.as_str())?;
        if close.params.len() != 1
            || close.params[0].shape != id
            || close.output != Shape::Primitive(Primitive::Unit)
        {
            return Err(invalid(
                "resource close must take only its nominal ID and return unit",
            ));
        }
        for method in &resource.methods {
            let method = find(method.method.as_str())?;
            if !method.params.first().is_some_and(|param| param.shape == id) {
                return Err(invalid("resource method must take its nominal ID first"));
            }
        }
    }
    Ok(())
}

pub(super) fn generate(artifact: &Artifact, out: &mut String, lite: bool) {
    if artifact.resources.is_empty() && !artifact.image_pipeline && !lite {
        return;
    }
    let api = &artifact.api;
    let methods: BTreeMap<_, _> = artifact
        .methods
        .iter()
        .map(|method| (method.name.as_str(), method))
        .collect();
    let mut targets = vec![(format!("{api}Client"), String::new())];
    if !lite {
        targets.push((
            format!("{api}Direct<__Provider>"),
            format!("<__Provider: {api}>"),
        ));
    }
    for (target, generic) in targets {
        writeln!(out, "\nimpl{generic} {api} for {target} {{").unwrap();
        for method in &artifact.methods {
            let name = &method.name;
            let returns = method.output.rust();
            let params = declarations(method, 0);
            let args = arguments(method, 0);
            // Use the inherent method; it performs the generated dispatch.
            let allow = super::rust::allow_deprecated(method.deprecated.as_deref());
            writeln!(out, "{allow}    fn {name}(&mut self{params}) -> ::prebind::Result<{returns}> {{ Self::{name}(self{args}) }}").unwrap();
        }
        writeln!(out, "}}").unwrap();
    }
    for resource in &artifact.resources {
        let name = &resource.name;
        let id = Shape::Ref(resource.id.clone()).rust();
        let close = &resource.close;
        let constructor = methods[resource.constructor.method.as_str()];
        let close_note = methods[close.as_str()].deprecated.as_deref();
        let close_allow = super::rust::allow_deprecated(close_note);
        let new = &resource.constructor.name;
        let new_method = &resource.constructor.method;
        let new_params = declarations(constructor, 0);
        let new_args = arguments(constructor, 0);
        let client_param = fresh_parameter(constructor, "__prebind_client");
        let (returns, start, result) = match &constructor.output {
            Shape::Outcome { err, .. } => (
                format!("::prebind::Outcome<Self, {}>", err.rust()),
                format!("let id = match {api}::{new_method}({client_param}{new_args})? {{
            ::core::result::Result::Ok(id) => id,
            ::core::result::Result::Err(error) => return ::core::result::Result::Ok(::core::result::Result::Err(error)),
        }};"),
                format!("::core::result::Result::Ok(::core::result::Result::Ok(Self {{ client: {client_param}, id: ::core::option::Option::Some(id) }}))"),
            ),
            _ => (
                "Self".into(),
                format!("let id = {api}::{new_method}({client_param}{new_args})?;"),
                format!("::core::result::Result::Ok(Self {{ client: {client_param}, id: ::core::option::Option::Some(id) }})"),
            ),
        };
        writeln!(
            out,
            "
#[must_use]
pub struct {name}<'a, __Client: {api} + ?Sized> {{
    client: &'a mut __Client,
    id: ::core::option::Option<{id}>,
}}

impl<'a, __Client: {api} + ?Sized> {name}<'a, __Client> {{"
        )
        .unwrap();
        super::rust::deprecation(out, constructor.deprecated.as_deref());
        let new_allow = super::rust::allow_deprecated(constructor.deprecated.as_deref());
        writeln!(out, "{new_allow}    pub fn {new}({client_param}: &'a mut __Client{new_params}) -> ::prebind::Result<{returns}> {{
        {start}
        {result}
    }}

    fn id(&self) -> {id} {{ self.id.as_ref().expect(\"open resource\").clone() }}

{close_allow}    fn close_once(&mut self) -> ::prebind::Result<()> {{
        match self.id.take() {{
            ::core::option::Option::Some(id) => {api}::{close}(self.client, id),
            ::core::option::Option::None => ::core::result::Result::Ok(()),
        }}
    }}\n").unwrap();

        super::rust::deprecation(out, close_note);
        writeln!(
            out,
            "    pub fn close(mut self) -> ::prebind::Result<()> {{ self.close_once() }}"
        )
        .unwrap();
        for exposed in &resource.methods {
            let method = methods[exposed.method.as_str()];
            let wrapper = &exposed.name;
            let target = &exposed.method;
            let returns = method.output.rust();
            let params = declarations(method, 1);
            let args = arguments(method, 1);
            let handle = fresh_parameter(method, "__prebind_id");
            super::rust::deprecation(out, method.deprecated.as_deref());
            let allow = super::rust::allow_deprecated(method.deprecated.as_deref());
            writeln!(
                out,
                "{allow}    pub fn {wrapper}(&mut self{params}) -> ::prebind::Result<{returns}> {{
        let {handle} = self.id();
        {api}::{target}(self.client, {handle}{args})
    }}"
            )
            .unwrap();
        }
        writeln!(
            out,
            "}}

impl<__Client: {api} + ?Sized> ::core::ops::Drop for {name}<'_, __Client> {{
    fn drop(&mut self) {{ let _ = self.close_once(); }}
}}"
        )
        .unwrap();
    }
}

fn fresh_parameter(method: &Function, name: &str) -> String {
    let mut name = name.to_owned();
    while method.params.iter().any(|param| param.name == name) {
        name.push('_');
    }
    name
}

pub(super) fn declarations(method: &Function, skip: usize) -> String {
    let mut out = String::new();
    for param in method.params.iter().skip(skip) {
        write!(out, ", {}: {}", param.name, param.shape.rust()).unwrap();
    }
    out
}

fn arguments(method: &Function, skip: usize) -> String {
    let mut out = String::new();
    for param in method.params.iter().skip(skip) {
        write!(out, ", {}", param.name).unwrap();
    }
    out
}
