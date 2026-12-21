use std::fmt::Write;
use std::io;

use super::{Artifact, DefinitionKind, Member, Payload, Primitive, Shape};

pub(super) fn generate(artifact: &Artifact) -> io::Result<String> {
    let mut out = String::new();
    definitions(artifact, &mut out, false);
    interface(artifact, &mut out, false);
    if artifact.methods.iter().any(|method| method.parallel) {
        let names: Vec<_> = artifact
            .methods
            .iter()
            .filter(|method| method.parallel)
            .map(|method| method.name.as_str())
            .collect();
        writeln!(
            out,
            "pub const LINK_PARALLEL_METHODS: &[&str] = &{names:?};"
        )
        .unwrap();
    }
    super::resource::generate(artifact, &mut out, false);
    super::pipeline::generate(artifact, &mut out);
    checked_source(out)
}

pub(super) fn definitions(artifact: &Artifact, out: &mut String, lite: bool) {
    for def in &artifact.types {
        docs(out, &def.docs, "");
        match &def.kind {
            DefinitionKind::Alias(ty) => {
                writeln!(out, "pub type {} = {};", def.name, ty.rust()).unwrap()
            }
            DefinitionKind::Struct(fields) => {
                if !lite {
                    writeln!(out, "#[::link::data]").unwrap();
                }
                writeln!(
                    out,
                    "#[derive(Clone, Debug, PartialEq)]\npub struct {} {{",
                    def.name
                )
                .unwrap();
                members(out, fields, "    ", "pub ");
                writeln!(out, "}}").unwrap();
            }
            DefinitionKind::Enum(cases) | DefinitionKind::Error(cases) => {
                let attr = if matches!(def.kind, DefinitionKind::Error(_)) {
                    "error"
                } else {
                    "data"
                };
                if !lite {
                    writeln!(out, "#[::link::{attr}]").unwrap();
                }
                writeln!(
                    out,
                    "#[derive(Clone, Debug, PartialEq)]\npub enum {} {{",
                    def.name
                )
                .unwrap();
                for case in cases {
                    docs(out, &case.docs, "    ");
                    write!(out, "    {}", case.name).unwrap();
                    match &case.payload {
                        Payload::Unit => {}
                        Payload::Single(ty) => write!(out, "({})", ty.rust()).unwrap(),
                        Payload::Tuple(items) => write!(out, "({})", tuple(items)).unwrap(),
                        Payload::Named(fields) => {
                            writeln!(out, " {{").unwrap();
                            members(out, fields, "        ", "");
                            write!(out, "    }}").unwrap();
                        }
                    }
                    writeln!(out, ",").unwrap();
                }
                writeln!(out, "}}").unwrap();
            }
        }
        out.push('\n');
    }
}

pub(super) fn interface(artifact: &Artifact, out: &mut String, lite: bool) {
    docs(out, &artifact.docs, "");
    if !lite {
        writeln!(
            out,
            "#[::link::library(name = {:?}, version = {})]",
            artifact.name, artifact.version
        )
        .unwrap();
    }
    writeln!(out, "pub trait {} {{", artifact.api).unwrap();
    for method in &artifact.methods {
        docs(out, &method.docs, "    ");
        deprecation(out, method.deprecated.as_deref());
        for param in &method.params {
            for doc in &param.docs {
                let line = format!("Parameter `{}`: {}", param.name, doc.trim_start());
                docs(out, &[line], "    ");
            }
        }
        write!(out, "    fn {}(&mut self", method.name).unwrap();
        for param in &method.params {
            write!(out, ", {}: {}", param.name, param.shape.rust()).unwrap();
        }
        writeln!(out, ") -> ::link::Result<{}>;", method.output.rust()).unwrap();
    }
    writeln!(out, "}}").unwrap();
}

pub(super) fn checked_source(out: String) -> io::Result<String> {
    syn::parse_file(&out)
        .map_err(|error| super::invalid(format!("invalid generated source: {error}")))?;
    Ok(out)
}

pub(super) fn docs(out: &mut String, docs: &[String], indent: &str) {
    for doc in docs {
        writeln!(out, "{indent}#[doc = {doc:?}]").unwrap();
    }
}

pub(super) fn deprecation(out: &mut String, note: Option<&str>) {
    if let Some(note) = note {
        writeln!(out, "    #[deprecated(note = {note:?})]").unwrap();
    }
}

pub(super) fn allow_deprecated(note: Option<&str>) -> &'static str {
    if note.is_some() {
        "    #[allow(deprecated)]\n"
    } else {
        ""
    }
}

fn members(out: &mut String, fields: &[Member], indent: &str, vis: &str) {
    for field in fields {
        docs(out, &field.docs, indent);
        writeln!(out, "{indent}{vis}{}: {},", field.name, field.shape.rust()).unwrap();
    }
}

pub(super) fn tuple(items: &[Shape]) -> String {
    let mut out = items.iter().map(Shape::rust).collect::<Vec<_>>().join(", ");
    if items.len() == 1 {
        out.push(',');
    }
    out
}

impl Shape {
    pub(super) fn rust(&self) -> String {
        match self {
            Self::Primitive(Primitive::Unit) => "()".into(),
            Self::Primitive(Primitive::String) => "::std::string::String".into(),
            Self::Primitive(Primitive::Bytes) => "::link::Bytes".into(),
            Self::Primitive(primitive) if primitive.is_semantic() => {
                format!("::link::{}", primitive.name())
            }
            Self::Primitive(primitive) => format!("::core::primitive::{}", primitive.name()),
            Self::Ref(id) => id.rsplit_once("::").expect("validated type ID").1.into(),
            Self::List(ty) => format!("::std::vec::Vec<{}>", ty.rust()),
            Self::Map(ty) => format!(
                "::std::collections::BTreeMap<::std::string::String, {}>",
                ty.rust()
            ),
            Self::Optional(ty) => format!("::core::option::Option<{}>", ty.rust()),
            Self::Tuple(items) => format!("({})", tuple(items)),
            Self::Array { element, len } => format!("[{}; {len}]", element.rust()),
            Self::Outcome { ok, err } => format!("::link::Outcome<{}, {}>", ok.rust(), err.rust()),
        }
    }
}
