#![forbid(unsafe_code)]

use prebind::serde_json;
use prebind_codegen::{
    diff, export, Artifact, Case, Definition, DefinitionKind, Payload, Primitive, Shape,
};

#[test]
fn explicit_parallel_metadata_is_preserved_selected_and_diffed() -> std::io::Result<()> {
    let source = r#"
        #[prebind::exports(name="tasks", version=1, api=Tasks)] pub mod tasks {
            #[prebind::export(concurrency="parallel")]
            pub fn add(value: u64) -> u64 { value + 1 }
            #[prebind::export]
            pub fn state() -> u64 { 0 }
            #[prebind::export(name=number, ty=u64, concurrency="parallel")]
            #[prebind::export(name=text, ty=String)]
            pub fn echo<T>(value: T) -> T { value }
        }
    "#;
    let artifact = prebind_codegen::export(source, "Tasks", "1.0.0")?;
    assert_eq!(
        artifact
            .methods
            .iter()
            .filter(|method| method.parallel)
            .map(|method| method.name.as_str())
            .collect::<Vec<_>>(),
        ["add", "number"]
    );
    let generated = artifact.select_methods(&["number", "state"])?.generate()?;
    assert!(generated.contains(r#"PREBIND_PARALLEL_METHODS: &[&str] = &["number"]"#));
    let exclusive = prebind_codegen::export(
        &source.replace("concurrency=\"parallel\"", "concurrency=\"exclusive\""),
        "Tasks",
        "1.0.1",
    )?;
    assert_eq!(artifact.contract()?, exclusive.contract()?);
    assert!(prebind_codegen::diff(&artifact, &exclusive)?
        .iter()
        .any(|change| change.breaking));
    assert!(!prebind_codegen::diff(&exclusive, &artifact)?
        .iter()
        .any(|change| change.breaking));
    for invalid in [
        "concurrency=\"automatic\"",
        "concurrency=\"parallel\", concurrency=\"exclusive\"",
    ] {
        assert!(prebind_codegen::export(
            &source.replacen("concurrency=\"parallel\"", invalid, 1),
            "Tasks",
            "1.0.0"
        )
        .is_err());
    }
    Ok(())
}

const SOURCE: &str = include_str!("../../../examples/portable/src/lib.rs");
const GOLDEN: &[u8] = include_bytes!("../../../examples/portable/users.golden.json");
const EXPORTS: &str = include_str!("../../../examples/portable/src/math.rs");

fn fixture() -> Artifact {
    Artifact::parse(GOLDEN).unwrap()
}

#[test]
fn method_selection_preserves_declaration_order_and_transitive_types() {
    let artifact = fixture();
    let selected = artifact.select_methods(&["product", "lookup"]).unwrap();
    assert_eq!(selected.docs, artifact.docs);
    assert_eq!(selected.methods, artifact.methods[..2]);
    assert_eq!(
        selected.types,
        artifact
            .types
            .iter()
            .filter(|def| ["UserId", "User", "Product", "LookupError"].contains(&def.name.as_str()))
            .cloned()
            .collect::<Vec<_>>(),
    );
    let reordered = artifact.select_methods(&["lookup", "product"]).unwrap();
    assert_eq!(selected, reordered);
    assert_eq!(selected.generate().unwrap(), reordered.generate().unwrap());
    assert_eq!(
        selected.generate_lite().unwrap(),
        reordered.generate_lite().unwrap()
    );
    for bad in [&[][..], &["lookup", "lookup"], &["no_such_method"]] {
        assert!(artifact.select_methods(bad).is_err());
    }
}

#[test]
fn lite_generation_is_deterministic_and_rejects_helper_collisions() {
    let artifact = export(EXPORTS, "Math", "1.0.0").unwrap();
    let generated = artifact.generate_lite().unwrap();
    assert_eq!(generated, artifact.generate_lite().unwrap());
    assert!(!generated.contains("#[::prebind::"));
    assert!(!generated.contains("serde"));
    assert!(generated.contains("pub fn echo_string_ref(&mut self, value: &str)"));
    assert!(generated.contains("pub fn echo_string_into(&mut self, value: &str"));
    let mut colliding = artifact;
    let mut method = colliding.methods[0].clone();
    method.name = "echo_string_ref".into();
    colliding.methods.push(method);
    assert!(colliding.generate().is_ok());
    assert!(colliding
        .generate_lite()
        .unwrap_err()
        .to_string()
        .contains("helper name collision"));
}

#[test]
fn exported_functions_lower_to_the_same_portable_ir_as_a_trait() {
    let artifact = export(EXPORTS, "Math", "1.0.0").unwrap();
    let generated = artifact.generate().unwrap();
    assert_eq!(artifact, export(&generated, "Math", "1.0.0").unwrap());
    assert_eq!(
        artifact
            .methods
            .iter()
            .map(|method| method.name.as_str())
            .collect::<Vec<_>>(),
        [
            "add",
            "lookup",
            "echo_u64",
            "echo_string",
            "echo_batch",
            "pair_names",
            "noop",
            "checked"
        ]
    );
    assert!(generated.contains("Add two numbers without overflowing."));
    assert!(!generated.contains("add_values"));
    assert!(matches!(artifact.methods[1].output, Shape::Outcome { .. }));
    assert_eq!(artifact.methods[2].output, Shape::Primitive(Primitive::U64));
    assert_eq!(artifact.methods[5].params[0].name, "given");
    assert_eq!(
        artifact.methods[6].output,
        Shape::Primitive(Primitive::Unit)
    );
    assert_eq!(artifact.methods[7].output, Shape::Primitive(Primitive::U64));
    assert!(export(EXPORTS, "NotMath", "1.0.0").is_err());
}

#[test]
fn inline_exports_reject_ambiguous_or_nonportable_declarations() {
    for (old, new) in [
        ("name = echo_string", "name = echo_u64"),
        ("name = echo_string", "name = resolve"),
        ("name = echo_string, ty = String", "name = echo_string"),
        ("ty = u64", "ty = T"),
        ("ty = u64", "ty = std::time::Duration"),
        ("ty = u64", "ty = &u64"),
        ("ty = u64", "ty = Vec<Missing>"),
        ("ty = u64", "ty = [u8; 33]"),
        ("ty = u64", "ty = Option<Option<u64>>"),
        ("echo<T>", "echo<T, U>"),
        ("echo<T>", "echo<T: Clone>"),
        ("echo<T>", "echo<const T: usize>"),
        (
            "echo<T>(value: T) -> T",
            "echo<T>(value: T) -> T where T: Clone",
        ),
        ("fn add_values", "pub fn add_values"),
        ("pub fn add(", "pub async fn add("),
        ("pub fn add(", "pub unsafe fn add("),
        ("pub fn add(", "pub extern \"C\" fn add("),
        (
            "pub fn add(a: u64, b: u64)",
            "pub fn add((a, b): (u64, u64))",
        ),
        ("pub fn add(a: u64, b: u64)", "pub fn add(a: &u64, b: u64)"),
        ("pub type Ticket = u64;", "pub type MathProvider = u64;"),
        ("pub type Ticket = u64;", "pub type Ticket = other::Ticket;"),
        (
            "pub type Ticket = u64;",
            "pub type Ticket = u64; pub use other::Thing;",
        ),
        ("pub fn noop() {}", "#[cfg(unix)] pub fn noop() {}"),
        ("-> prebind::Result<u64>", "-> Result<u64>"),
    ] {
        assert!(EXPORTS.contains(old), "{old}");
        assert!(
            export(&EXPORTS.replace(old, new), "Math", "1.0.0").is_err(),
            "{new}"
        );
    }
    assert!(export(
        "#[prebind::exports(name = \"math\", version = 1, api = Math)] pub mod math;",
        "Math",
        "1.0.0"
    )
    .is_err());
}

#[test]
fn export_and_generate_preserve_nominal_types_and_source_order() {
    let artifact = export(SOURCE, "Users", "1.0.0").unwrap();
    assert_eq!(artifact, fixture());
    let generated = artifact.generate().unwrap();
    assert_eq!(generated, fixture().generate().unwrap());
    assert!(generated.contains("pub type UserId"));
    assert!(generated.contains("pub struct User"));
    assert!(generated.contains("pub struct Product"));
    assert!(generated.contains("One((UserId,))"));
    assert!(generated.contains("Range(UserId, UserId)"));
    assert!(generated.contains("requested: UserId, fallback: UserId"));
    assert_eq!(export(&generated, "Users", "1.0.0").unwrap(), artifact);
    let contract = artifact.contract().unwrap();
    let lookup = contract
        .methods
        .iter()
        .find(|method| method.name == "lookup")
        .unwrap();
    assert_eq!(lookup.params[0].name, "fallback");

    let source = include_str!("../../prebind-catalog/src/lib.rs");
    let catalog = export(source, "Catalog", "2.0.0").unwrap();
    let generated = catalog.generate().unwrap();
    assert!(generated.contains(
        "fn read_request(&mut self, request: ReadRequest) -> ::prebind::Result<::prebind::Bytes>;"
    ));
    assert!(!generated.contains("self.fs_read"));
}

#[test]
fn semantic_scalars_are_breaking_when_replaced_with_their_raw_wire_types() {
    let original = fixture();
    let generated = original.generate().unwrap();
    let raw = [
        (
            "Uuid",
            Shape::Array {
                element: Box::new(Shape::Primitive(Primitive::U8)),
                len: 16,
            },
        ),
        ("Date", Shape::Primitive(Primitive::I32)),
        ("Timestamp", Shape::Primitive(Primitive::I64)),
        ("Duration", Shape::Primitive(Primitive::U64)),
    ];
    for (index, (name, shape)) in raw.into_iter().enumerate() {
        assert!(generated.contains(&format!("::prebind::{name}")));
        let mut changed = original.clone();
        let appointment = changed
            .types
            .iter_mut()
            .find(|definition| definition.name == "Appointment")
            .unwrap();
        let DefinitionKind::Struct(fields) = &mut appointment.kind else {
            panic!("appointment record")
        };
        fields[index].shape = shape;
        assert_eq!(original.contract().unwrap(), changed.contract().unwrap());
        let changes = diff(&original, &changed).unwrap();
        assert!(changes
            .iter()
            .any(|change| change.breaking
                && change.description == "type changed: users::Appointment"));
    }

    for path in [
        "std::time::Duration",
        "core::primitive::Duration",
        "elsewhere::Duration",
    ] {
        assert!(export(
            &generated.replace("::prebind::Duration", path),
            "Users",
            "1.0.0"
        )
        .is_err());
    }
    let local_type = generated.replace("::prebind::Date", "Date") + "\npub type Date = i32;\n";
    let local_artifact = export(&local_type, "Users", "1.0.0").unwrap();
    assert!(local_artifact.generate().unwrap().contains("pub day: Date"));
}

#[test]
fn rejects_malformed_artifacts_and_source_syntax() {
    for text in [
        SOURCE.replace("pub struct User", "pub struct UsersClient"),
        SOURCE.replace("pub struct User", "#[cfg(unix)] pub struct User"),
        SOURCE.replace(
            "pub struct User",
            "#[serde(rename = \"U\")] pub struct User",
        ),
        SOURCE.replace("pub id: UserId", "pub id: &UserId"),
        SOURCE.replace("pub id: UserId", "pub id: Vec<'static>"),
        SOURCE.replace("pub id: UserId", "pub id: other::UserId"),
        SOURCE.replace("pub id: UserId", "pub id: Unknown"),
        SOURCE.replace("pub type UserId = u64;", "pub type UserId = User;"),
        SOURCE.replace("fn product", "fn resolve"),
        SOURCE.replace(
            "id: UserId) -> prebind::Result<Product>",
            "id: UserId, id: UserId) -> prebind::Result<Product>",
        ),
        SOURCE.replace("fn product", "async fn product"),
        SOURCE.replace(
            "pub id: UserId",
            &format!("pub id: {}u8{}", "Vec<".repeat(80), ">".repeat(80)),
        ),
    ] {
        assert!(export(&text, "Users", "1.0.0").is_err(), "{text}");
    }
    for text in [
        String::from_utf8_lossy(GOLDEN).replace("\"format\": 1", "\"format\": 2"),
        String::from_utf8_lossy(GOLDEN).replace("\"format\": 1", "\"format\": 1, \"format\": 1"),
        String::from_utf8_lossy(GOLDEN).replace("\"format\": 1", "\"format\": 1, \"extra\": 0"),
        String::from_utf8_lossy(GOLDEN).replace("\"name\":\"User\"", "\"name\":\"User\\n{}\""),
        String::from_utf8_lossy(GOLDEN).replace("users::UserId", "other::UserId"),
        String::from_utf8_lossy(GOLDEN).replace("\"kind\":\"primitive\",\"shape\":\"u64\"", "\"kind\":\"array\",\"shape\":{\"element\":{\"kind\":\"primitive\",\"shape\":\"u8\"},\"len\":0,\"injected\":true}"),
    ] {
        assert!(Artifact::parse(text.as_bytes()).is_err(), "{text}");
    }
    assert!(export(SOURCE, "Users", "invalid").is_err());
    assert!(Artifact::parse(&vec![b' '; prebind_codegen::MAX_INPUT + 1]).is_err());
}

#[test]
fn docs_are_escaped_and_expansion_is_bounded() {
    let mut artifact = fixture();
    artifact
        .docs
        .push("Zoë \"]\ncompile_error!(\"not code\");\u{1}".into());
    let generated = artifact.generate().unwrap();
    assert!(generated.contains(r#"#[doc = "Zoë \"]\ncompile_error!(\"not code\");\u{1}"]"#));
    assert_eq!(export(&generated, "Users", "1.0.0").unwrap(), artifact);

    let mut previous = "users::UserId".to_owned();
    for n in 0..15 {
        let name = format!("Dag{n}");
        let id = format!("users::{name}");
        artifact.types.push(Definition {
            id: id.clone(),
            name,
            docs: vec![],
            kind: DefinitionKind::Alias(Shape::Tuple(vec![
                Shape::Ref(previous.clone()),
                Shape::Ref(previous),
            ])),
        });
        previous = id;
    }
    let bytes = serde_json::to_vec(&artifact).unwrap();
    assert!(bytes.len() < prebind_codegen::MAX_INPUT);
    assert!(Artifact::parse(&bytes)
        .unwrap_err()
        .to_string()
        .contains("expansion budget"));
}

#[test]
fn compatibility_checks_api_changes_even_when_wire_signatures_match() {
    let old = fixture();
    let mut new = old.clone();
    new.methods[0].params.swap(0, 1);
    let Shape::Outcome { ok, .. } = &mut new.methods[0].output else {
        panic!("outcome")
    };
    **ok = Shape::Ref("users::Product".into());
    assert_eq!(old.contract().unwrap(), new.contract().unwrap());
    assert!(diff(&old, &new)
        .unwrap()
        .iter()
        .any(|change| change.breaking));

    let mut new = old.clone();
    new.package_version = "1.0.1".into();
    new.docs.push("Docs only.".into());
    new.methods[0].params[0]
        .docs
        .push("Parameter documentation.".into());
    let mut method = new.methods[1].clone();
    method.name = "alternate".into();
    new.methods.push(method);
    let changes = diff(&old, &new).unwrap();
    assert!(changes.len() >= 3);
    assert!(changes.iter().all(|change| !change.breaking));
    assert!(changes
        .windows(2)
        .all(|pair| pair[0].description < pair[1].description));

    let mut batch = new.methods[1].clone();
    batch.name = "lookup_many".into();
    new.methods.push(batch);
    assert!(diff(&old, &new)
        .unwrap()
        .iter()
        .any(|change| change.breaking && change.description.contains("batch helper")));
    let DefinitionKind::Enum(cases) = &mut new.types[4].kind else {
        panic!("enum")
    };
    cases.push(Case {
        name: "New".into(),
        docs: vec![],
        payload: Payload::Unit,
    });
    let DefinitionKind::Alias(alias) = &mut new.types[0].kind else {
        panic!("alias")
    };
    *alias = Shape::Primitive(Primitive::U32);
    let DefinitionKind::Struct(fields) = &mut new.types[1].kind else {
        panic!("struct")
    };
    fields[0].shape = Shape::Optional(Box::new(fields[0].shape.clone()));
    new.version = 2;
    new.methods.remove(1);
    let changes = diff(&old, &new).unwrap();
    for label in [
        "type changed: users::UserId",
        "type changed: users::User",
        "type changed: users::Selection",
        "method removed: product",
        "library major changed: 1 -> 2",
    ] {
        assert!(
            changes
                .iter()
                .any(|change| change.breaking && change.description == label),
            "{label}"
        );
    }
}
