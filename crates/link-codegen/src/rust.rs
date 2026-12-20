use std::fmt::Write;
use std::io;

use super::{Artifact, DefinitionKind, Member, Payload, Primitive, Shape};

pub(super) fn generate(artifact: &Artifact) -> io::Result<String> {
    let mut out = String::new();
    for def in &artifact.types {
        docs(&mut out, &def.docs, "");
        match &def.kind {
            DefinitionKind::Alias(ty) => {
                writeln!(out, "pub type {} = {};", def.name, ty.rust()).unwrap()
            }
            DefinitionKind::Struct(fields) => {
                writeln!(
                    out,
                    "#[::link::data]\n#[derive(Clone, Debug, PartialEq)]\npub struct {} {{",
                    def.name
                )
                .unwrap();
                members(&mut out, fields, "    ", "pub ");
                writeln!(out, "}}").unwrap();
            }
            DefinitionKind::Enum(cases) | DefinitionKind::Error(cases) => {
                let attr = if matches!(def.kind, DefinitionKind::Error(_)) {
                    "error"
                } else {
                    "data"
                };
                writeln!(
                    out,
                    "#[::link::{attr}]\n#[derive(Clone, Debug, PartialEq)]\npub enum {} {{",
                    def.name
                )
                .unwrap();
                for case in cases {
                    docs(&mut out, &case.docs, "    ");
                    write!(out, "    {}", case.name).unwrap();
                    match &case.payload {
                        Payload::Unit => {}
                        Payload::Single(ty) => write!(out, "({})", ty.rust()).unwrap(),
                        Payload::Tuple(items) => write!(out, "({})", tuple(items)).unwrap(),
                        Payload::Named(fields) => {
                            writeln!(out, " {{").unwrap();
                            members(&mut out, fields, "        ", "");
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
    docs(&mut out, &artifact.docs, "");
    writeln!(
        out,
        "#[::link::library(name = {:?}, version = {})]\npub trait {} {{",
        artifact.name, artifact.version, artifact.api
    )
    .unwrap();
    for method in &artifact.methods {
        docs(&mut out, &method.docs, "    ");
        for param in &method.params {
            for doc in &param.docs {
                let line = format!("Parameter `{}`: {}", param.name, doc.trim_start());
                docs(&mut out, &[line], "    ");
            }
        }
        write!(out, "    fn {}(&mut self", method.name).unwrap();
        for param in &method.params {
            write!(out, ", {}: {}", param.name, param.shape.rust()).unwrap();
        }
        writeln!(out, ") -> ::link::Result<{}>;", method.output.rust()).unwrap();
    }
    writeln!(out, "}}").unwrap();
    super::resource::generate(artifact, &mut out);
    syn::parse_file(&out)
        .map_err(|error| super::invalid(format!("invalid generated source: {error}")))?;
    Ok(out)
}

fn docs(out: &mut String, docs: &[String], indent: &str) {
    for doc in docs {
        writeln!(out, "{indent}#[doc = {doc:?}]").unwrap();
    }
}

fn members(out: &mut String, fields: &[Member], indent: &str, vis: &str) {
    for field in fields {
        docs(out, &field.docs, indent);
        writeln!(out, "{indent}{vis}{}: {},", field.name, field.shape.rust()).unwrap();
    }
}

fn tuple(items: &[Shape]) -> String {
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
