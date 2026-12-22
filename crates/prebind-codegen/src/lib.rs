#![forbid(unsafe_code)]

mod compare;
pub mod compatibility;
#[path = "../../prebind-macros/src/deprecation.rs"]
mod deprecation;
mod lite;
mod pipeline;
mod recipe;
mod resource;
mod rust;
mod select;
mod source;
mod wrap;

use std::collections::{BTreeMap, BTreeSet};
use std::io::{self, ErrorKind};

use prebind::serde::{Deserialize, Serialize};
use prebind::{Contract, Field, Method, Type, Variant};

pub use compare::{diff, Change};
pub use recipe::{named_recipe, recipe, Recipe};
pub use resource::{Resource, ResourceMethod};
pub use source::export;
pub use wrap::{
    wrap_regex, wrap_rust, wrap_rust_with_async, wrap_rust_with_features, wrap_rust_with_options,
    Compatibility, WrapOptions, Wrapped,
};

pub const FORMAT: u32 = 1;
pub const MAX_INPUT: usize = 1024 * 1024;
const MAX_DEPTH: usize = 48;
const MAX_EXPANSION: usize = 8192;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(crate = "prebind::serde", deny_unknown_fields)]
pub struct Artifact {
    pub format: u32,
    pub protocol: u32,
    pub package_version: String,
    pub name: String,
    pub version: u32,
    pub api: String,
    pub docs: Vec<String>,
    pub types: Vec<Definition>,
    pub methods: Vec<Function>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub resources: Vec<Resource>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub image_pipeline: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(crate = "prebind::serde", deny_unknown_fields)]
pub struct Definition {
    pub id: String,
    pub name: String,
    pub docs: Vec<String>,
    pub kind: DefinitionKind,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(
    crate = "prebind::serde",
    tag = "kind",
    content = "shape",
    rename_all = "snake_case",
    deny_unknown_fields
)]
pub enum DefinitionKind {
    Alias(Shape),
    Struct(Vec<Member>),
    Enum(Vec<Case>),
    Error(Vec<Case>),
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(crate = "prebind::serde", deny_unknown_fields)]
pub struct Case {
    pub name: String,
    pub docs: Vec<String>,
    pub payload: Payload,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(
    crate = "prebind::serde",
    tag = "kind",
    content = "shape",
    rename_all = "snake_case",
    deny_unknown_fields
)]
pub enum Payload {
    Unit,
    Single(Shape),
    Tuple(Vec<Shape>),
    Named(Vec<Member>),
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(crate = "prebind::serde", deny_unknown_fields)]
pub struct Member {
    pub name: String,
    pub docs: Vec<String>,
    pub shape: Shape,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(crate = "prebind::serde", deny_unknown_fields)]
pub struct Function {
    pub name: String,
    pub docs: Vec<String>,
    pub params: Vec<Member>,
    pub output: Shape,
    #[serde(default, skip_serializing_if = "is_false")]
    pub parallel: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub deprecated: Option<String>,
}

fn is_false(value: &bool) -> bool {
    !value
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(
    crate = "prebind::serde",
    tag = "kind",
    content = "shape",
    rename_all = "snake_case",
    deny_unknown_fields
)]
pub enum Shape {
    Primitive(Primitive),
    Ref(String),
    List(Box<Shape>),
    Map(Box<Shape>),
    Optional(Box<Shape>),
    Tuple(Vec<Shape>),
    Array { element: Box<Shape>, len: u32 },
    Outcome { ok: Box<Shape>, err: Box<Shape> },
}

macro_rules! primitives {
    (
        $($variant:ident => $rust:literal),+;
        $($semantic:ident => $scalar:literal),+
    ) => {
        #[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
        #[serde(crate = "prebind::serde", rename_all = "snake_case")]
        pub enum Primitive { $($variant,)+ $($semantic),+ }

        impl Primitive {
            fn parse(name: &str) -> Option<Self> {
                match name { $($rust => Some(Self::$variant),)+ _ => None }
            }

            fn name(self) -> &'static str {
                match self { $(Self::$variant => $rust,)+ $(Self::$semantic => $scalar),+ }
            }

            fn semantic(name: &str) -> Option<Self> {
                match name { $($scalar => Some(Self::$semantic),)+ _ => None }
            }

            fn is_semantic(self) -> bool {
                matches!(self, $(Self::$semantic)|+)
            }

            fn wire(self) -> Type {
                match self {
                    $(Self::$variant => Type::$variant,)+
                    $(Self::$semantic => <prebind::$semantic as prebind::LinkType>::schema()),+
                }
            }
        }
    };
}

primitives! {
    Unit => "()", Bool => "bool", String => "String", Bytes => "Bytes",
    I8 => "i8", I16 => "i16", I32 => "i32", I64 => "i64",
    U8 => "u8", U16 => "u16", U32 => "u32", U64 => "u64",
    F32 => "f32", F64 => "f64";
    Uuid => "Uuid", Date => "Date", Timestamp => "Timestamp", Duration => "Duration"
}

impl Artifact {
    pub fn parse(bytes: &[u8]) -> io::Result<Self> {
        bounded(bytes.len())?;
        let value: Self = prebind::serde_json::from_slice(bytes)?;
        value.contract()?;
        Ok(value)
    }

    pub fn generate(&self) -> io::Result<String> {
        self.contract()?;
        rust::generate(self)
    }

    /// Generate final Rust source targeting the derive-free Prebind Lite SDK.
    pub fn generate_lite(&self) -> io::Result<String> {
        lite::generate(self, &self.contract()?)
    }

    pub fn contract(&self) -> io::Result<Contract> {
        let defs = self.validate()?;
        let mut lower = Lower {
            defs,
            remaining: MAX_EXPANSION,
            path: Vec::new(),
        };
        let mut types = Contract {
            name: self.name.clone(),
            version: self.version,
            methods: Vec::new(),
        };
        for definition in &self.types {
            types.methods.push(Method {
                name: definition.name.clone(),
                params: Vec::new(),
                output: lower.definition(definition, 0)?,
            });
        }
        types.normalize()?;
        let mut contract = Contract {
            methods: Vec::new(),
            ..types
        };
        for method in &self.methods {
            contract.methods.push(Method {
                name: method.name.clone(),
                params: lower.members(&method.params, 0)?,
                output: lower.shape(&method.output, 0)?,
            });
        }
        contract.normalize()?;
        if prebind::serde_json::to_vec(&contract)?.len() > prebind::MAX_FRAME - 128 {
            return Err(invalid("expanded wire contract exceeds frame limit"));
        }
        Ok(contract)
    }

    fn validate(&self) -> io::Result<BTreeMap<&str, &Definition>> {
        if self.format != FORMAT || self.protocol != prebind::PROTOCOL_VERSION {
            return Err(invalid("unsupported artifact format or wire protocol"));
        }
        if self.version == 0
            || self.package_version.len() > 128
            || semver::Version::parse(&self.package_version).is_err()
            || self.name.is_empty()
            || self.name.len() > 96
            || !self
                .name
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_'))
        {
            return Err(invalid("invalid library identity or package version"));
        }
        type_name(&self.api)?;
        let mut names = BTreeSet::from([
            self.api.clone(),
            format!("{}Client", self.api),
            format!("{}Direct", self.api),
            format!("{}Service", self.api),
        ]);
        if self.methods.iter().any(|method| method.parallel)
            && !names.insert("PREBIND_PARALLEL_METHODS".into())
        {
            return Err(invalid("API collides with the mux allowlist constant"));
        }
        let mut definitions = BTreeMap::new();
        for definition in &self.types {
            type_name(&definition.name)?;
            if definition.id != type_id(&self.name, &definition.name)
                || !names.insert(definition.name.clone())
            {
                return Err(invalid(format!(
                    "invalid ID or colliding type: {}",
                    definition.name
                )));
            }
            definitions.insert(definition.id.as_str(), definition);
            match &definition.kind {
                DefinitionKind::Alias(_) => {}
                DefinitionKind::Struct(fields) => members(fields)?,
                DefinitionKind::Enum(cases) | DefinitionKind::Error(cases) => {
                    if cases.is_empty() {
                        return Err(invalid("empty enum"));
                    }
                    unique(cases.iter().map(|case| case.name.as_str()))?;
                    for case in cases {
                        match &case.payload {
                            Payload::Tuple(items) if !(2..=12).contains(&items.len()) => {
                                return Err(invalid("tuple variants need 2–12 fields; use a single payload for newtypes"));
                            }
                            Payload::Named(fields) => members(fields)?,
                            _ => {}
                        }
                    }
                }
            }
        }
        unique(self.methods.iter().map(|method| method.name.as_str()))?;
        for method in &self.methods {
            if method
                .deprecated
                .as_deref()
                .is_some_and(|note| !deprecation::valid_note(note))
            {
                return Err(invalid(format!(
                    "invalid deprecation note: {}",
                    method.name
                )));
            }
            if ["contract", "resolve", "runtime_mut"].contains(&method.name.as_str()) {
                return Err(invalid(format!(
                    "method collides with generated client: {}",
                    method.name
                )));
            }
            members(&method.params)?;
            if method
                .params
                .iter()
                .any(|param| ["Ok", "Err", "Some", "None"].contains(&param.name.as_str()))
            {
                return Err(invalid("parameter name collides with a prelude variant"));
            }
        }
        resource::validate(self, &mut names, &definitions)?;
        let parallel: BTreeSet<_> = self
            .methods
            .iter()
            .filter(|method| method.parallel)
            .map(|method| method.name.as_str())
            .collect();
        if self.resources.iter().any(|resource| {
            parallel.contains(resource.constructor.method.as_str())
                || parallel.contains(resource.close.as_str())
                || resource
                    .methods
                    .iter()
                    .any(|method| parallel.contains(method.method.as_str()))
        }) {
            return Err(invalid(
                "resource lifecycle and operations cannot be parallel",
            ));
        }
        pipeline::validate(self, &names, &definitions)?;
        Ok(definitions)
    }
}

fn invalid(message: impl Into<String>) -> io::Error {
    io::Error::new(ErrorKind::InvalidData, message.into())
}

fn bounded(len: usize) -> io::Result<()> {
    if len > MAX_INPUT {
        Err(invalid("input exceeds 1 MiB"))
    } else {
        Ok(())
    }
}

fn type_id(library: &str, name: &str) -> String {
    format!("{library}::{name}")
}

fn identifier(name: &str) -> io::Result<()> {
    if name.is_empty()
        || name.len() > 96
        || name == "gen"
        || name == "_"
        || !name
            .bytes()
            .enumerate()
            .all(|(i, b)| b == b'_' || b.is_ascii_alphabetic() || (i > 0 && b.is_ascii_digit()))
        || syn::parse_str::<syn::Ident>(name).is_err()
    {
        return Err(invalid(format!("unsupported identifier: {name:?}")));
    }
    Ok(())
}

fn type_name(name: &str) -> io::Result<()> {
    identifier(name)?;
    if Primitive::parse(name).is_some()
        || [
            "Vec",
            "Option",
            "BTreeMap",
            "Result",
            "Outcome",
            "Ok",
            "Err",
            "Some",
            "None",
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
        ]
        .contains(&name)
    {
        return Err(invalid(format!("type name is reserved: {name}")));
    }
    Ok(())
}

fn unique<'a>(names: impl IntoIterator<Item = &'a str>) -> io::Result<()> {
    let mut seen = BTreeSet::new();
    for name in names {
        identifier(name)?;
        if !seen.insert(name) {
            return Err(invalid(format!("duplicate name: {name}")));
        }
    }
    Ok(())
}

fn members(fields: &[Member]) -> io::Result<()> {
    unique(fields.iter().map(|field| field.name.as_str()))
}

struct Lower<'a> {
    defs: BTreeMap<&'a str, &'a Definition>,
    remaining: usize,
    path: Vec<&'a str>,
}

impl<'a> Lower<'a> {
    fn step(&mut self, depth: usize) -> io::Result<()> {
        if depth > MAX_DEPTH || self.remaining == 0 {
            return Err(invalid(
                "contract expansion budget or nesting limit exceeded",
            ));
        }
        self.remaining -= 1;
        Ok(())
    }

    fn members(&mut self, fields: &[Member], depth: usize) -> io::Result<Vec<Field>> {
        fields
            .iter()
            .map(|field| {
                Ok(Field {
                    name: field.name.clone(),
                    ty: self.shape(&field.shape, depth + 1)?,
                })
            })
            .collect()
    }

    fn definition(&mut self, def: &'a Definition, depth: usize) -> io::Result<Type> {
        self.step(depth)?;
        if self.path.contains(&def.id.as_str()) {
            return Err(invalid(format!("recursive type reference: {}", def.id)));
        }
        self.path.push(&def.id);
        let result = match &def.kind {
            DefinitionKind::Alias(ty) => self.shape(ty, depth + 1),
            DefinitionKind::Struct(fields) => self.members(fields, depth + 1).map(Type::Record),
            DefinitionKind::Enum(cases) | DefinitionKind::Error(cases) => {
                self.cases(cases, depth + 1)
            }
        };
        self.path.pop();
        result
    }

    fn cases(&mut self, cases: &[Case], depth: usize) -> io::Result<Type> {
        if cases
            .iter()
            .all(|case| matches!(case.payload, Payload::Unit))
        {
            for _ in cases {
                self.step(depth)?;
            }
            return Ok(Type::Enum(
                cases.iter().map(|case| case.name.clone()).collect(),
            ));
        }
        let mut variants = Vec::new();
        for case in cases {
            self.step(depth)?;
            let payload = match &case.payload {
                Payload::Unit => None,
                Payload::Single(ty) => Some(self.shape(ty, depth + 1)?),
                Payload::Tuple(items) => Some(self.tuple(items, depth + 1)?),
                Payload::Named(fields) => Some(Type::Record(self.members(fields, depth + 1)?)),
            };
            variants.push(Variant {
                name: case.name.clone(),
                payload,
            });
        }
        Ok(Type::Union(variants))
    }

    fn tuple(&mut self, items: &[Shape], depth: usize) -> io::Result<Type> {
        if !(1..=12).contains(&items.len()) {
            return Err(invalid("tuple arity must be 1–12"));
        }
        let items = items
            .iter()
            .map(|item| self.shape(item, depth + 1))
            .collect::<io::Result<_>>()?;
        Ok(Type::Tuple(items))
    }

    fn shape(&mut self, shape: &Shape, depth: usize) -> io::Result<Type> {
        self.step(depth)?;
        let mut nested = |inner| self.shape(inner, depth + 1).map(Box::new);
        Ok(match shape {
            Shape::Primitive(primitive) => primitive.wire(),
            Shape::Ref(id) => {
                let def = *self
                    .defs
                    .get(id.as_str())
                    .ok_or_else(|| invalid(format!("unknown type reference: {id}")))?;
                self.definition(def, depth + 1)?
            }
            Shape::List(inner) => Type::Vec(nested(inner)?),
            Shape::Map(inner) => Type::Map(nested(inner)?),
            Shape::Optional(inner) => Type::Option(nested(inner)?),
            Shape::Tuple(items) => self.tuple(items, depth + 1)?,
            Shape::Array { element, len } => Type::Array {
                element: nested(element)?,
                len: *len,
            },
            Shape::Outcome { ok, err } => Type::Union(vec![
                Variant {
                    name: "Err".into(),
                    payload: Some(*nested(err)?),
                },
                Variant {
                    name: "Ok".into(),
                    payload: Some(*nested(ok)?),
                },
            ]),
        })
    }
}
