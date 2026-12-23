use std::collections::{btree_map::Entry, BTreeMap};
use std::ffi::OsString;
use std::fmt::Write as _;
use std::io::{self, Read as _, Write};
use std::path::Path;
use std::time::Duration;

use prebind::distribution::{self, Installed, Lock};
use prebind::{Contract, Method, Registry, Runtime, Value};
use prebind_codegen::{Artifact, DefinitionKind, Payload, Shape};

use crate::{build, cache, install, invalid};

const MAX_STEPS: usize = 16;
const MAX_JSON: usize = 256 * 1024;
const DEADLINE: Duration = Duration::from_secs(2);

struct Step<'a> {
    provider: &'a Installed,
    method: &'a Method,
    input: &'a Shape,
    output: &'a Shape,
}

struct Portable {
    artifact: Artifact,
    wire: Contract,
}

pub(crate) fn run(args: &[OsString]) -> io::Result<()> {
    let [action, selectors @ ..] = args else {
        return Err(usage());
    };
    let action = action.to_str().ok_or_else(usage)?;
    if !(1..=MAX_STEPS).contains(&selectors.len())
        || !matches!(action, "check" | "run" | "generate")
    {
        return Err(usage());
    }
    let selectors = selectors
        .iter()
        .map(|arg| selector(cache::word(arg)?))
        .collect::<io::Result<Vec<_>>>()?;
    let cwd = std::env::current_dir()?;
    let manifest = build::regular_file(&cwd.join("Cargo.toml"))?;
    let project = if action == "generate" {
        install::Project::open_read_only(&manifest)?
    } else {
        install::Project::open(&manifest)?
    };
    let lock = install::check_open(&project, &install::current_host()?)?
        .ok_or_else(|| invalid("pipeline requires installed portable providers"))?;
    let schemas = lock.verify(&project.root, true)?;
    let resolved = selectors
        .iter()
        .map(|(provider, method)| {
            provider_index(&lock, provider)
                .map(|i| (i, *method))
                .ok_or_else(|| invalid(format!("unknown pipeline provider: {provider}")))
        })
        .collect::<io::Result<Vec<_>>>()?;
    let mut portable = BTreeMap::new();
    for &(i, _) in &resolved {
        if let Entry::Vacant(slot) = portable.entry(i) {
            let entry = &lock.index.entries[i];
            let pin = entry.contract_sha256.as_deref().ok_or_else(|| {
                invalid(format!(
                    "pipeline requires a portable contract for {}",
                    entry.name
                ))
            })?;
            let path = lock
                .bindings()
                .join(format!("{}.portable.json", entry.name));
            let bytes = distribution::read_asset(&project.root, &path, prebind_codegen::MAX_INPUT)?;
            if distribution::hash(&bytes) != pin {
                return Err(invalid(format!(
                    "portable contract digest mismatch: {}",
                    entry.name
                )));
            }
            let artifact = Artifact::parse(&bytes)?;
            if artifact.name != entry.name || artifact.version != entry.version {
                return Err(invalid(
                    "portable contract identity differs from installed provider",
                ));
            }
            let wire = artifact.contract()?;
            slot.insert(Portable { artifact, wire });
        }
    }
    let steps = resolved
        .iter()
        .map(|&(i, method)| step(&lock.index.entries[i], &schemas[i], &portable[&i], method))
        .collect::<io::Result<Vec<_>>>()?;
    for pair in steps.windows(2) {
        if !compatible(pair[0].output, pair[1].input) {
            return Err(invalid(format!(
                "pipeline shape mismatch: {}.{} -> {}.{}",
                pair[0].provider.name,
                pair[0].method.name,
                pair[1].provider.name,
                pair[1].method.name
            )));
        }
    }

    if action == "check" {
        let steps: Vec<_> = steps
            .iter()
            .map(|step| {
                prebind::json!({
                    "provider": step.provider.name, "method": step.method.name,
                    "input": step.input, "output": step.output,
                })
            })
            .collect();
        return write_json(&prebind::serde_json::to_vec(
            &prebind::json!({ "generation": lock.generation, "steps": steps }),
        )?);
    }
    if action == "generate" {
        let guard = if project.profile()?.aot() {
            let bytes = distribution::read_asset(
                &project.root,
                Path::new("prebind.lock"),
                distribution::MAX_LOCK,
            )?;
            let prefix = lock_prefix(&lock, &bytes)?;
            Guard::Aot(prefix)
        } else {
            Guard::Standard
        };
        let source = generate(&lock.generation, guard, &steps)?;
        return io::stdout().lock().write_all(source.as_bytes());
    }

    let input = read_input(io::stdin().lock(), &steps[0])?;
    let registry = Registry::installed_for_selected(&project.root, &lock.generation, |name| {
        steps.iter().any(|step| step.provider.name == name)
    })?;
    let runtimes = bind(&registry, &steps)?;
    drop(project);
    write_json(&execute(runtimes, &steps, input)?)
}

fn usage() -> io::Error {
    io::Error::new(
        io::ErrorKind::InvalidInput,
        "usage: cargo prebind pipeline check|run|generate NAME.METHOD ... (1 to 16 steps)",
    )
}

enum Guard {
    Standard,
    Aot(String),
}

fn lock_prefix(lock: &Lock, bytes: &[u8]) -> io::Result<String> {
    let canonical = prebind::serde_json::to_string_pretty(lock)?;
    let generation = prebind::serde_json::to_string(&lock.generation)?;
    let prefix = format!("{{\n  \"generation\": {generation}");
    if !canonical.starts_with(&prefix) || !bytes.starts_with(prefix.as_bytes()) {
        return Err(invalid(
            "unexpected Prebind lock format; rerun cargo prebind install before generating the pipeline",
        ));
    }
    Ok(prefix)
}

fn generate(generation: &str, guard: Guard, steps: &[Step<'_>]) -> io::Result<String> {
    let input = steps[0].input.installed_rust_type()?;
    let output = steps[steps.len() - 1].output.installed_rust_type()?;
    let mut source = format!("pub const GENERATION: &str = {generation:?};\n\nconst _: () = {{\n");
    match guard {
        Guard::Standard => source.push_str(
            "    let actual = env!(\"PREBIND_BINDING_GENERATION\").as_bytes();\n    let expected = GENERATION.as_bytes();\n    let matches_length = actual.len() == expected.len();\n",
        ),
        Guard::Aot(prefix) => {
            source.push_str("    let actual = include_bytes!(concat!(env!(\"CARGO_MANIFEST_DIR\"), \"/.prebind/prebind.lock\"));\n");
            writeln!(source, "    let expected = {prefix:?}.as_bytes();").unwrap();
            source.push_str("    let matches_length = actual.len() >= expected.len();\n");
        }
    }
    source.push_str(
        "    let mut same = matches_length;
    let mut i = 0;
    while same && i < expected.len() {
        same = actual[i] == expected[i];
        i += 1;
    }
    if !same {
        panic!(\"stale Prebind pipeline; regenerate with cargo prebind pipeline generate\");
    }
};

",
    );
    writeln!(
        source,
        "pub fn run(input: {input}) -> ::prebind::Result<{output}> {{"
    )
    .unwrap();
    let mut providers = BTreeMap::new();
    let mut indent = 4;
    for step in steps {
        let name = step.provider.name.as_str();
        install::module_name(name)?;
        crate::import::ident(&step.method.name)?;
        let next = providers.len();
        if let Entry::Vacant(slot) = providers.entry(name) {
            slot.insert(next);
            writeln!(
                source,
                "{:indent$}crate::{name}::with(|__prebind_{next}| {{",
                ""
            )
            .unwrap();
            indent += 4;
        }
    }
    for (index, step) in steps.iter().enumerate() {
        let session = providers[step.provider.name.as_str()];
        let method = &step.method.name;
        let arg = if index == 0 { "input" } else { "value" };
        if index + 1 == steps.len() {
            writeln!(source, "{:indent$}__prebind_{session}.{method}({arg})", "").unwrap();
        } else {
            writeln!(
                source,
                "{:indent$}let value = __prebind_{session}.{method}({arg})?;",
                ""
            )
            .unwrap();
        }
    }
    for _ in providers {
        indent -= 4;
        writeln!(source, "{:indent$}}})", "").unwrap();
    }
    source.push_str("}\n");
    syn::parse_file(&source)
        .map_err(|error| invalid(format!("invalid generated pipeline: {error}")))?;
    Ok(source)
}

fn selector(arg: &str) -> io::Result<(&str, &str)> {
    let (name, method) = arg.split_once('.').ok_or_else(usage)?;
    if !distribution::module_name(name)
        || method.len() > 96
        || crate::import::ident(method).is_err()
    {
        return Err(usage());
    }
    Ok((name, method))
}

fn provider_index(lock: &Lock, name: &str) -> Option<usize> {
    lock.index
        .entries
        .iter()
        .position(|entry| entry.name == name || entry.aliases.iter().any(|alias| alias == name))
}

fn step<'a>(
    provider: &'a Installed,
    schema: &'a Contract,
    portable: &'a Portable,
    name: &str,
) -> io::Result<Step<'a>> {
    let method = schema
        .methods
        .iter()
        .find(|method| method.name == name)
        .ok_or_else(|| {
            invalid(format!(
                "pipeline method is not installed: {}.{name}",
                provider.name
            ))
        })?;
    let artifact = &portable.artifact;
    let function = artifact
        .methods
        .iter()
        .find(|method| method.name == name)
        .ok_or_else(|| {
            invalid(format!(
                "pipeline method is absent from portable contract: {}.{name}",
                provider.name
            ))
        })?;
    if !portable
        .wire
        .methods
        .iter()
        .any(|expected| expected == method)
    {
        return Err(invalid(format!(
            "pipeline signature differs from portable contract: {}.{name}",
            provider.name
        )));
    }
    if artifact.resources.iter().any(|resource| {
        resource.constructor.method == name
            || resource.close == name
            || resource
                .methods
                .iter()
                .any(|operation| operation.method == name)
    }) {
        return Err(invalid(format!(
            "pipeline does not support resource methods: {}.{name}",
            provider.name
        )));
    }
    let [input] = function.params.as_slice() else {
        return Err(invalid(format!(
            "pipeline requires one input parameter: {}.{name}",
            provider.name
        )));
    };
    if !artifact.resources.is_empty()
        && (contains_handle(artifact, &input.shape) || contains_handle(artifact, &function.output))
    {
        return Err(invalid(format!(
            "pipeline does not support resource handles: {}.{name}",
            provider.name
        )));
    }
    Ok(Step {
        provider,
        method,
        input: &input.shape,
        output: &function.output,
    })
}

fn contains_handle(artifact: &Artifact, shape: &Shape) -> bool {
    let contains = |shape| contains_handle(artifact, shape);
    match shape {
        Shape::Primitive(_) => false,
        Shape::Ref(id) => {
            artifact.resources.iter().any(|resource| resource.id == *id)
                || artifact
                    .types
                    .iter()
                    .find(|definition| definition.id == *id)
                    .is_some_and(|definition| match &definition.kind {
                        DefinitionKind::Alias(shape) => contains(shape),
                        DefinitionKind::Struct(fields) => {
                            fields.iter().any(|field| contains(&field.shape))
                        }
                        DefinitionKind::Enum(cases) | DefinitionKind::Error(cases) => {
                            cases.iter().any(|case| match &case.payload {
                                Payload::Unit => false,
                                Payload::Single(shape) => contains(shape),
                                Payload::Tuple(items) => items.iter().any(contains),
                                Payload::Named(fields) => {
                                    fields.iter().any(|field| contains(&field.shape))
                                }
                            })
                        }
                    })
        }
        Shape::List(inner)
        | Shape::Map(inner)
        | Shape::Optional(inner)
        | Shape::Array { element: inner, .. } => contains(inner),
        Shape::Tuple(items) => items.iter().any(contains),
        Shape::Outcome { ok, err } => contains(ok) || contains(err),
    }
}

fn compatible(output: &Shape, input: &Shape) -> bool {
    output == input
}

fn read_input(reader: impl io::Read, step: &Step<'_>) -> io::Result<Value> {
    let mut bytes = Vec::new();
    reader.take(MAX_JSON as u64 + 1).read_to_end(&mut bytes)?;
    if bytes.len() > MAX_JSON {
        return Err(oversized());
    }
    let value = prebind::serde_json::from_slice(&bytes)?;
    if !step.method.params[0].ty.accepts(&value) {
        return Err(invalid("pipeline input does not match the first parameter"));
    }
    Ok(value)
}

fn bind<'a>(registry: &Registry, steps: &[Step<'a>]) -> io::Result<BTreeMap<&'a str, Runtime>> {
    let mut required: BTreeMap<&str, Contract> = BTreeMap::new();
    for step in steps {
        let name = &step.provider.name;
        let contract = required.entry(name).or_insert_with(|| Contract {
            name: name.clone(),
            version: step.provider.version,
            methods: Vec::new(),
        });
        if !contract.methods.contains(step.method) {
            contract.methods.push(step.method.clone());
        }
    }
    required
        .into_iter()
        .map(|(name, contract)| {
            let runtime = registry.dynamic(name, contract.version, DEADLINE)?;
            runtime.require(contract)?;
            Ok((name, runtime))
        })
        .collect()
}

fn execute(
    mut runtimes: BTreeMap<&str, Runtime>,
    steps: &[Step<'_>],
    mut value: Value,
) -> io::Result<Vec<u8>> {
    let mut encoded = BoundedJson(Vec::new());
    for step in steps {
        let key = step.provider.name.as_str();
        let args = Value::Object(
            [(step.method.params[0].name.clone(), value)]
                .into_iter()
                .collect(),
        );
        value = runtimes
            .get_mut(key)
            .expect("bound pipeline provider")
            .call(&step.method.name, args)?;
        encoded.0.clear();
        prebind::serde_json::to_writer(&mut encoded, &value)?;
    }
    Ok(encoded.0)
}

struct BoundedJson(Vec<u8>);

impl Write for BoundedJson {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        if bytes.len() > MAX_JSON - self.0.len() {
            return Err(oversized());
        }
        self.0.write(bytes)
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

fn oversized() -> io::Error {
    invalid("pipeline JSON exceeds 256 KiB")
}

fn write_json(bytes: &[u8]) -> io::Result<()> {
    let mut out = io::stdout().lock();
    out.write_all(bytes)?;
    out.write_all(b"\n")
}

#[cfg(test)]
mod tests {
    use super::*;
    use prebind_codegen::{Primitive, Resource, ResourceMethod};

    #[test]
    fn pipeline_aot_guard_requires_exact_pretty_generation_prefix() -> io::Result<()> {
        let lock = Lock::new(distribution::Index {
            format: distribution::LOCK_FORMAT,
            protocol: prebind::PROTOCOL_VERSION,
            target: distribution::TARGET.into(),
            root_sha256: distribution::hash(b""),
            entries: vec![],
        })?;
        let pretty = prebind::serde_json::to_vec_pretty(&lock)?;
        let prefix = lock_prefix(&lock, &pretty)?;
        assert!(pretty.starts_with(prefix.as_bytes()));
        assert!(prefix.ends_with('"'));
        let reordered = format!(
            "{{\n  \"index\": {{}},\n  \"generation\": {:?}\n}}",
            lock.generation
        );
        let extended = format!("{{\n  \"generation\": \"{}x\"", lock.generation);
        for invalid in [
            prebind::serde_json::to_vec(&lock)?,
            reordered.into_bytes(),
            extended.into_bytes(),
        ] {
            let error = lock_prefix(&lock, &invalid).unwrap_err();
            assert!(error.to_string().contains("rerun cargo prebind install"));
        }
        Ok(())
    }

    #[test]
    fn pipeline_requires_exact_portable_shapes() {
        let optional = |id: &str| Shape::Optional(Box::new(Shape::Ref(id.into())));
        assert!(compatible(
            &optional("first::Text"),
            &optional("first::Text")
        ));
        assert!(!compatible(
            &optional("first::Text"),
            &optional("second::Text")
        ));
        assert!(!compatible(
            &Shape::Ref("first::Text".into()),
            &Shape::Primitive(Primitive::String)
        ));
        assert!(!compatible(
            &Shape::Primitive(Primitive::Timestamp),
            &Shape::Primitive(Primitive::I64)
        ));
        assert!(!compatible(
            &Shape::Primitive(Primitive::Bytes),
            &Shape::Primitive(Primitive::String)
        ));
    }

    #[test]
    fn pipeline_resolves_aliases_and_excludes_resources_and_nonunary_methods() -> io::Result<()> {
        let mut artifact = prebind_codegen::export(
            r#"
use prebind::Result;
#[prebind::data]
pub struct Handle { pub slot: u32 }
#[prebind::data]
pub struct Wrapped { pub id: Option<Handle> }
#[prebind::library(name = "engine", version = 1)]
pub trait Engine {
    fn open(&mut self, seed: u32) -> Result<Handle>;
    fn next(&mut self, handle: Handle) -> Result<u32>;
    fn close(&mut self, handle: Handle) -> Result<()>;
    fn nested(&mut self, value: Wrapped) -> Result<u32>;
    fn two(&mut self, first: u32, second: u32) -> Result<u32>;
    fn fresh(&mut self, value: u32) -> Result<u32>;
    fn hidden(&mut self, value: u32) -> Result<u32>;
}
"#,
            "Engine",
            "1.0.0",
        )?;
        artifact.resources.push(Resource {
            name: "Stream".into(),
            id: "engine::Handle".into(),
            constructor: ResourceMethod {
                name: "new".into(),
                method: "open".into(),
            },
            methods: vec![ResourceMethod {
                name: "next".into(),
                method: "next".into(),
            }],
            close: "close".into(),
        });
        let wire = artifact.contract()?;
        let mut subset = wire.clone();
        subset.methods.retain(|method| method.name != "hidden");
        let portable = Portable { artifact, wire };
        let lock = Lock::new(distribution::Index {
            format: 1,
            protocol: prebind::PROTOCOL_VERSION,
            target: distribution::TARGET.into(),
            root_sha256: String::new(),
            entries: vec![Installed {
                name: "engine".into(),
                version: 1,
                api: "Engine".into(),
                path: String::new(),
                sha256: String::new(),
                schema_sha256: String::new(),
                source_sha256: String::new(),
                contract_sha256: None,
                bundle_sha256: None,
                aliases: vec!["alias".into()],
            }],
        })?;
        assert_eq!(
            provider_index(&lock, "alias"),
            provider_index(&lock, "engine")
        );
        assert_eq!(provider_index(&lock, "absent"), None);
        let provider = &lock.index.entries[0];
        let check = |name| {
            step(provider, &subset, &portable, name)
                .err()
                .unwrap()
                .to_string()
        };
        for method in ["open", "next", "close"] {
            assert!(check(method).contains("resource methods"));
        }
        assert!(check("nested").contains("resource handles"));
        assert!(check("two").contains("one input parameter"));
        assert!(check("hidden").contains("not installed"));
        assert!(step(provider, &subset, &portable, "fresh").is_ok());
        Ok(())
    }
}
