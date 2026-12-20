use std::collections::HashMap;
use std::fmt::Write;
use std::io;

use link::{Contract, Type};

use crate::invalid;

pub(crate) fn ident(name: &str) -> io::Result<&str> {
    if !name.is_empty()
        && name.bytes().enumerate().all(|(index, byte)| {
            byte == b'_' || byte.is_ascii_alphabetic() || (index > 0 && byte.is_ascii_digit())
        })
        && name != "gen"
        && syn::parse_str::<syn::Ident>(name).is_ok()
    {
        Ok(name)
    } else {
        Err(invalid(format!("unsupported Rust identifier: {name:?}")))
    }
}

#[derive(Default)]
struct Types<'a> {
    names: HashMap<&'a Type, String>,
    definitions: String,
    sequence: usize,
}

impl<'a> Types<'a> {
    fn lower(&mut self, ty: &'a Type, api: &str) -> io::Result<String> {
        let builtin = match ty {
            Type::Invalid => return Err(invalid("invalid wire type")),
            Type::Unit => "()",
            Type::Bool => "::core::primitive::bool",
            Type::String => "::std::string::String",
            Type::Bytes => "::link::Bytes",
            Type::I8 => "::core::primitive::i8",
            Type::I16 => "::core::primitive::i16",
            Type::I32 => "::core::primitive::i32",
            Type::I64 => "::core::primitive::i64",
            Type::U8 => "::core::primitive::u8",
            Type::U16 => "::core::primitive::u16",
            Type::U32 => "::core::primitive::u32",
            Type::U64 => "::core::primitive::u64",
            Type::F32 => "::core::primitive::f32",
            Type::F64 => "::core::primitive::f64",
            Type::Vec(inner) => return Ok(format!("::std::vec::Vec<{}>", self.lower(inner, api)?)),
            Type::Option(inner) => {
                return Ok(format!(
                    "::std::option::Option<{}>",
                    self.lower(inner, api)?
                ))
            }
            Type::Map(inner) => {
                return Ok(format!(
                    "::std::collections::BTreeMap<::std::string::String, {}>",
                    self.lower(inner, api)?
                ))
            }
            Type::Record(_) | Type::Enum(_) => return self.dto(ty, api),
        };
        Ok(builtin.into())
    }

    fn dto(&mut self, ty: &'a Type, api: &str) -> io::Result<String> {
        if let Some(name) = self.names.get(ty) {
            return Ok(name.clone());
        }
        let (kind, prefix) = if matches!(ty, Type::Record(_)) {
            ("struct", "LinkRecord")
        } else {
            ("enum", "LinkEnum")
        };
        let name = loop {
            let name = format!("{prefix}{}", self.sequence);
            self.sequence += 1;
            if name != api {
                break name;
            }
        };
        self.names.insert(ty, name.clone());
        let mut body = String::new();
        match ty {
            Type::Record(fields) => {
                for field in fields {
                    let field_type = self.lower(&field.ty, api)?;
                    writeln!(body, "    pub {}: {field_type},", ident(&field.name)?).unwrap();
                }
            }
            Type::Enum(variants) => {
                for variant in variants {
                    writeln!(body, "    {},", ident(variant)?).unwrap();
                }
            }
            _ => return Err(invalid("expected a record or unit enum")),
        }
        writeln!(
            self.definitions,
            "#[::link::data]\n#[derive(Clone, Debug, PartialEq)]\npub {kind} {name} {{\n{body}}}\n"
        )
        .unwrap();
        Ok(name)
    }
}

pub(crate) fn generate(mut contract: Contract, api: &str) -> io::Result<String> {
    contract.normalize()?;
    let api = ident(api)?;
    let mut types = Types::default();
    let mut methods = String::new();
    for method in &contract.methods {
        let name = ident(&method.name)?;
        if ["contract", "resolve", "runtime_mut"].contains(&name) {
            return Err(invalid(format!(
                "method collides with generated client: {name}"
            )));
        }
        write!(methods, "    fn {name}(&mut self").unwrap();
        for param in &method.params {
            write!(
                methods,
                ", {}: {}",
                ident(&param.name)?,
                types.lower(&param.ty, api)?
            )
            .unwrap();
        }
        writeln!(
            methods,
            ") -> ::link::Result<{}>;",
            types.lower(&method.output, api)?
        )
        .unwrap();
    }
    let output = format!(
        "{}#[::link::library(name = {:?}, version = {})]\npub trait {api} {{\n{methods}}}\n",
        types.definitions, contract.name, contract.version
    );
    syn::parse_file(&output).map_err(|e| invalid(format!("invalid generated Rust syntax: {e}")))?;
    Ok(output)
}

#[cfg(test)]
mod tests {
    use super::*;
    use link::{Field, Method};

    fn schema() -> Contract {
        let record = Type::Record(vec![
            Field {
                name: "tags".into(),
                ty: Type::Map(Box::new(Type::Vec(Box::new(Type::String)))),
            },
            Field {
                name: "state".into(),
                ty: Type::Option(Box::new(Type::Enum(vec!["On".into(), "Off".into()]))),
            },
        ]);
        Contract {
            name: "demo".into(),
            version: 1,
            methods: vec![Method {
                name: "echo".into(),
                params: vec![Field {
                    name: "value".into(),
                    ty: record.clone(),
                }],
                output: record,
            }],
        }
    }

    #[test]
    fn generates_and_deduplicates_nested_dtos_deterministically() {
        let mut reversed = schema();
        if let Type::Record(fields) = &mut reversed.methods[0].output {
            fields.reverse();
        }
        let source = generate(schema(), "LinkRecord0").unwrap();
        assert_eq!(source, generate(reversed, "LinkRecord0").unwrap());
        assert!(source.contains("pub struct LinkRecord1"));
        assert_eq!(source.matches("pub struct").count(), 1);
        assert_eq!(source.matches("pub enum").count(), 1);
        assert!(source
            .contains("fn echo(&mut self, value: LinkRecord1) -> ::link::Result<LinkRecord1>"));
    }

    #[test]
    fn generates_compact_bytes_and_keeps_byte_sequences_distinct() {
        let mut contract = schema();
        contract.methods[0].params[0].ty = Type::Vec(Box::new(Type::U8));
        contract.methods[0].output = Type::Vec(Box::new(Type::Bytes));
        let source = generate(contract, "Imported").unwrap();
        assert!(source.contains("value: ::std::vec::Vec<::core::primitive::u8>"));
        assert!(source.contains("-> ::link::Result<::std::vec::Vec<::link::Bytes>>"));
    }

    #[test]
    fn invalid_identifiers_reserved_names_duplicates_and_types_are_rejected() {
        for name in [
            "Self", "self", "crate", "super", "gen", "fn", "_", "a::b", "é", "r#type",
        ] {
            assert!(generate(schema(), name).is_err(), "{name}");
        }
        for name in ["contract", "resolve", "runtime_mut", "fn", "x/*injection*/"] {
            let mut contract = schema();
            contract.methods[0].name = name.into();
            assert!(generate(contract, "Imported").is_err(), "{name}");
        }
        let mut duplicate = schema();
        duplicate.methods.push(duplicate.methods[0].clone());
        assert!(generate(duplicate, "Imported").is_err());
        let mut invalid_type = schema();
        invalid_type.methods[0].output = Type::Invalid;
        assert!(generate(invalid_type, "Imported").is_err());
        let mut invalid_variant = schema();
        invalid_variant.methods[0].output = Type::Enum(vec!["crate".into()]);
        assert!(generate(invalid_variant, "Imported").is_err());
    }
}
