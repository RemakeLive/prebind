use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Write;
use std::io;

use super::{
    invalid, resource, rust, Artifact, Case, DefinitionKind, Function, Member, Payload, Primitive,
    Shape,
};

pub(super) fn generate(artifact: &Artifact, contract: &prebind::Contract) -> io::Result<String> {
    let definitions: BTreeMap<_, _> = artifact
        .types
        .iter()
        .map(|def| (def.id.as_str(), &def.kind))
        .collect();
    let mut names: BTreeSet<_> = artifact
        .methods
        .iter()
        .map(|method| method.name.clone())
        .collect();
    let authored = names.clone();
    for method in &artifact.methods {
        for (enabled, suffix) in [
            (
                method
                    .params
                    .iter()
                    .any(|param| buffer(&definitions, &param.shape).is_some()),
                "ref",
            ),
            (buffer(&definitions, &method.output).is_some(), "into"),
        ] {
            if enabled && !names.insert(format!("{}_{suffix}", method.name)) {
                return Err(invalid(format!(
                    "Lite helper name collision: {}_{suffix}",
                    method.name
                )));
            }
        }
    }
    let schema = prebind::serde_json::to_string(contract)?;
    if schema.len() > prebind::MAX_FRAME - 4 {
        return Err(invalid("Lite wire schema exceeds frame limit"));
    }
    let mut out = String::new();
    rust::definitions(artifact, &mut out, true);
    for definition in &artifact.types {
        let name = &definition.name;
        if let DefinitionKind::Alias(_) = &definition.kind {
            continue;
        }
        writeln!(out, "impl ::prebind::codec::Wire for {name} {{").unwrap();
        writeln!(
            out,
            "    fn encode(&self, w: &mut ::prebind::codec::Writer<'_>) -> ::prebind::Result<()> {{"
        )
        .unwrap();
        match &definition.kind {
            DefinitionKind::Struct(fields) => {
                encode_record(&mut out, fields, |index| {
                    format!("&self.{}", fields[index].name)
                });
                writeln!(out, "Ok(())").unwrap();
            }
            DefinitionKind::Enum(cases) | DefinitionKind::Error(cases) => {
                encode_enum(&mut out, cases)
            }
            DefinitionKind::Alias(_) => unreachable!(),
        }
        writeln!(
            out,
            "}}\nfn decode(r: &mut ::prebind::codec::Reader<'_>) -> ::prebind::Result<Self> {{"
        )
        .unwrap();
        match &definition.kind {
            DefinitionKind::Struct(fields) => decode_record(&mut out, fields, "Self"),
            DefinitionKind::Enum(cases) | DefinitionKind::Error(cases) => {
                decode_enum(&mut out, cases)
            }
            DefinitionKind::Alias(_) => unreachable!(),
        }
        writeln!(out, "}}\n}}\n").unwrap();
    }
    rust::interface(artifact, &mut out, true);
    let client = format!("{}Client", artifact.api);
    let count = artifact.methods.len();
    let method_names = artifact
        .methods
        .iter()
        .map(|method| format!("{:?}", method.name))
        .collect::<Vec<_>>()
        .join(", ");
    writeln!(
        out,
        "
pub struct {client}(::prebind::Runtime, [u32; {count}]);

impl {client} {{
    pub fn resolve(runtime: ::prebind::Runtime) -> ::prebind::Result<Self> {{
        let ids = runtime.bind({schema:?}, [{method_names}])?;
        Ok(Self(runtime, ids))
    }}

    pub fn runtime_mut(&mut self) -> &mut ::prebind::Runtime {{ &mut self.0 }}
"
    )
    .unwrap();
    for (index, method) in artifact.methods.iter().enumerate() {
        let borrows: Vec<_> = method
            .params
            .iter()
            .map(|field| buffer(&definitions, &field.shape))
            .collect();
        let mut order: Vec<_> = (0..method.params.len()).collect();
        order.sort_unstable_by_key(|&index| &method.params[index].name);
        emit_method(
            &mut out,
            method,
            index,
            &order,
            &vec![None; borrows.len()],
            None,
            "",
        );
        if borrows.iter().any(Option::is_some) {
            emit_method(&mut out, method, index, &order, &borrows, None, "_ref");
        }
        if let Some(kind) = buffer(&definitions, &method.output) {
            emit_method(
                &mut out,
                method,
                index,
                &order,
                &borrows,
                Some(kind),
                "_into",
            );
        }
        if !authored.contains(&format!("{}_many", method.name)) {
            emit_batch(&mut out, method, index, &order);
        }
    }
    writeln!(out, "}}").unwrap();
    resource::generate(artifact, &mut out, true);
    super::pipeline::generate(artifact, &mut out);
    rust::checked_source(out)
}

fn encode_record(out: &mut String, fields: &[Member], binding: impl Fn(usize) -> String) {
    let mut order: Vec<_> = (0..fields.len()).collect();
    order.sort_unstable_by_key(|&index| &fields[index].name);
    writeln!(out, "w.map({})?;", fields.len()).unwrap();
    for index in order {
        writeln!(
            out,
            "w.text({:?})?; ::prebind::codec::Wire::encode({}, w)?;",
            fields[index].name,
            binding(index)
        )
        .unwrap();
    }
}

fn decode_record(out: &mut String, fields: &[Member], constructor: &str) {
    writeln!(out, "r.map_exact({})?;", fields.len()).unwrap();
    if !fields.is_empty() {
        for index in 0..fields.len() {
            writeln!(out, "let mut f{index} = None;").unwrap();
        }
        writeln!(out, "for _ in 0..{} {{ match r.text()? {{", fields.len()).unwrap();
        for (index, field) in fields.iter().enumerate() {
            writeln!(
                out,
                "{:?} if f{index}.is_none() => f{index} = Some(::prebind::codec::Wire::decode(r)?),",
                field.name
            )
            .unwrap();
        }
        writeln!(out, "_ => return Err(::prebind::codec::bad()), }} }}").unwrap();
    }
    write!(out, "Ok({constructor} {{").unwrap();
    for (index, field) in fields.iter().enumerate() {
        write!(
            out,
            "{}: f{index}.ok_or_else(::prebind::codec::bad)?,",
            field.name
        )
        .unwrap();
    }
    writeln!(out, "}})").unwrap();
}

fn encode_enum(out: &mut String, cases: &[Case]) {
    writeln!(out, "match self {{").unwrap();
    for case in cases {
        let name = &case.name;
        let prefix = format!("w.map(1)?; w.text({name:?})?;");
        match &case.payload {
            Payload::Unit => writeln!(out, "Self::{name} => w.text({name:?}),").unwrap(),
            Payload::Single(_) => writeln!(
                out,
                "Self::{name}(value) => {{ {prefix} ::prebind::codec::Wire::encode(value, w) }},"
            )
            .unwrap(),
            Payload::Tuple(items) => {
                let bindings = bindings(items.len());
                writeln!(
                    out,
                    "Self::{name}({}) => {{ {prefix} w.array({})?;",
                    bindings.join(", "),
                    items.len()
                )
                .unwrap();
                for binding in bindings {
                    writeln!(out, "::prebind::codec::Wire::encode({binding}, w)?;").unwrap();
                }
                writeln!(out, "Ok(()) }},").unwrap();
            }
            Payload::Named(fields) => {
                let bindings = bindings(fields.len());
                write!(out, "Self::{name} {{").unwrap();
                for (field, binding) in fields.iter().zip(&bindings) {
                    write!(out, "{}: {binding},", field.name).unwrap();
                }
                writeln!(out, "}} => {{ {prefix}").unwrap();
                encode_record(out, fields, |index| bindings[index].clone());
                writeln!(out, "Ok(()) }},").unwrap();
            }
        }
    }
    writeln!(out, "}}").unwrap();
}

fn decode_enum(out: &mut String, cases: &[Case]) {
    writeln!(out, "match r.tag()? {{").unwrap();
    for case in cases {
        let name = &case.name;
        match &case.payload {
            Payload::Unit => writeln!(out, "(false, {name:?}) => Ok(Self::{name}),").unwrap(),
            Payload::Single(_) => writeln!(
                out,
                "(true, {name:?}) => Ok(Self::{name}(::prebind::codec::Wire::decode(r)?)),"
            )
            .unwrap(),
            Payload::Tuple(items) => {
                write!(
                    out,
                    "(true, {name:?}) => {{ r.array_exact({})?; Ok(Self::{name}(",
                    items.len()
                )
                .unwrap();
                for _ in items {
                    write!(out, "::prebind::codec::Wire::decode(r)?,").unwrap();
                }
                writeln!(out, ")) }},").unwrap();
            }
            Payload::Named(fields) => {
                writeln!(out, "(true, {name:?}) => {{").unwrap();
                decode_record(out, fields, &format!("Self::{name}"));
                writeln!(out, "}},").unwrap();
            }
        }
    }
    writeln!(out, "_ => Err(::prebind::codec::bad()), }}").unwrap();
}

#[derive(Clone, Copy)]
enum Buffer {
    Text,
    Bytes,
}

impl Buffer {
    fn codec(self) -> &'static str {
        match self {
            Self::Text => "text",
            Self::Bytes => "bytes",
        }
    }
    fn borrowed(self) -> &'static str {
        match self {
            Self::Text => "&str",
            Self::Bytes => "&[u8]",
        }
    }
}

fn buffer<'a>(
    definitions: &BTreeMap<&str, &'a DefinitionKind>,
    mut shape: &'a Shape,
) -> Option<Buffer> {
    loop {
        match shape {
            Shape::Primitive(Primitive::String) => return Some(Buffer::Text),
            Shape::Primitive(Primitive::Bytes) => return Some(Buffer::Bytes),
            Shape::Ref(id) => match definitions[id.as_str()] {
                DefinitionKind::Alias(inner) => shape = inner,
                _ => return None,
            },
            _ => return None,
        }
    }
}

fn fresh(method: &Function, mut candidate: String) -> String {
    while method.params.iter().any(|param| param.name == candidate) {
        candidate.push('_');
    }
    candidate
}

fn emit_method(
    out: &mut String,
    method: &Function,
    index: usize,
    order: &[usize],
    borrows: &[Option<Buffer>],
    into: Option<Buffer>,
    suffix: &str,
) {
    let name = &method.name;
    let output = method.output.rust();
    let writer = fresh(method, "__prebind_writer".into());
    let target = fresh(method, "__prebind_output".into());
    if suffix.is_empty() {
        rust::docs(out, &method.docs, "    ");
    }
    rust::deprecation(out, method.deprecated.as_deref());
    write!(out, "pub fn {name}{suffix}(&mut self").unwrap();
    for (field, borrow) in method.params.iter().zip(borrows) {
        let ty = borrow.map_or_else(|| field.shape.rust(), |kind| kind.borrowed().into());
        write!(out, ", {}: {ty}", field.name).unwrap();
    }
    if into.is_some() {
        write!(out, ", {target}: &mut {output}").unwrap();
    }
    let returns = if into.is_some() { "()" } else { &output };
    writeln!(
        out,
        ") -> ::prebind::Result<{returns}> {{ self.0.invoke(self.1[{index}], false, |{writer}| {{"
    )
    .unwrap();
    if order.is_empty() {
        writeln!(out, "::prebind::codec::Wire::encode(&(), {writer})").unwrap();
    } else {
        writeln!(out, "{writer}.array({})?;", order.len()).unwrap();
        for &index in order {
            let arg = &method.params[index].name;
            if let Some(kind) = borrows[index] {
                writeln!(out, "{writer}.{}({arg})?;", kind.codec()).unwrap();
            } else {
                writeln!(out, "::prebind::codec::Wire::encode(&{arg}, {writer})?;").unwrap();
            }
        }
        writeln!(out, "Ok(())").unwrap();
    }
    match into {
        None => writeln!(out, "}}, ::prebind::codec::Wire::decode) }}").unwrap(),
        Some(kind) => {
            let operation = match kind {
                Buffer::Text => format!("{target}.clear(); {target}.push_str(value);"),
                Buffer::Bytes => {
                    format!("{target}.0.clear(); {target}.0.extend_from_slice(value);")
                }
            };
            writeln!(out, "}}, |reader| {{ let value = reader.{}()?; reader.end()?; {operation} Ok(()) }}) }}", kind.codec()).unwrap();
        }
    }
}

fn bindings(len: usize) -> Vec<String> {
    (0..len).map(|index| format!("f{index}")).collect()
}

fn emit_batch(out: &mut String, method: &Function, index: usize, order: &[usize]) {
    rust::deprecation(out, method.deprecated.as_deref());
    let name = &method.name;
    let args = rust::tuple(
        &method
            .params
            .iter()
            .map(|field| field.shape.clone())
            .collect::<Vec<_>>(),
    );
    let destructure = if order.is_empty() {
        "()".into()
    } else {
        format!("({},)", bindings(order.len()).join(", "))
    };
    let output = method.output.rust();
    writeln!(out, "pub fn {name}_many(&mut self, calls: ::std::vec::Vec<({args})>) -> ::prebind::Result<::std::vec::Vec<{output}>> {{
    let count = calls.len();
    self.0.invoke(self.1[{index}], true, |w| {{
        w.batch(count)?;
        for {destructure} in calls {{").unwrap();
    if order.is_empty() {
        writeln!(out, "::prebind::codec::Wire::encode(&(), w)?;").unwrap();
    } else {
        writeln!(out, "w.array({})?;", order.len()).unwrap();
        for &index in order {
            writeln!(out, "::prebind::codec::Wire::encode(&f{index}, w)?;").unwrap();
        }
    }
    writeln!(out, "}} Ok(()) }}, |r| r.batch(count)) }}").unwrap();
}
