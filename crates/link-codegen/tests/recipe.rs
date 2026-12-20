#![forbid(unsafe_code)]

use link_codegen::{diff, recipe, Artifact};

const STUDIO: &str = include_str!("../../../recipes/studio.toml");

#[test]
fn recipes_are_deterministic_and_only_allow_fixed_catalog_ids() {
    let all = recipe(STUDIO).unwrap();
    let reversed = recipe(
        r#"format = 1
adapters = ["http@1", "wav@1", "regex@1", "png@1", "sqlite@1"]"#,
    )
    .unwrap();
    assert_eq!(all.artifact, reversed.artifact);
    assert_eq!(all.provider, reversed.provider);
    let bytes = link::serde_json::to_vec(&all.artifact).unwrap();
    let artifact = Artifact::parse(&bytes).unwrap();
    assert_eq!(artifact, all.artifact);
    assert_eq!(artifact.resources.len(), 4);
    assert_eq!(artifact.contract().unwrap().methods.len(), 18);
    let client = artifact.generate().unwrap();
    assert!(client.contains("pub struct Database"));
    assert!(client.contains("pub fn close(mut self)"));
    assert!(!client.contains("link_resources_provider"));

    let http = recipe("format = 1\nadapters = [\"http@1\"]").unwrap();
    assert_eq!(http.artifact.methods[0].name, "http_get");
    assert!(http.artifact.resources.is_empty());
    assert!(!http.provider.contains("db_open"));
    for input in [
        "format = 2\nadapters = [\"http@1\"]",
        "format = 1\nadapters = []",
        "format = 1\nadapters = [\"http@1\", \"http@1\"]",
        "format = 1\nadapters = [\"sqlite@2\"]",
        "format = 1\nadapters = [\"std::fs\"]",
        "format = 1\nadapters = [\"http@1\"]\nname = \"anything\"",
    ] {
        assert!(recipe(input).is_err(), "{input}");
    }
}

#[test]
fn lifecycle_references_and_generated_names_are_validated_and_diffed() {
    let old = recipe(STUDIO).unwrap().artifact;
    for candidate in [
        ("StudioClient", "db_open", "db_query", "db_close"),
        ("Database", "regex_compile", "db_query", "db_close"),
        ("Database", "db_open", "image_resize", "db_close"),
        ("Database", "db_open", "db_query", "db_execute"),
        ("Database", "db_open", "db_query", "missing"),
    ] {
        let mut artifact = old.clone();
        let resource = &mut artifact.resources[0];
        resource.name = candidate.0.into();
        resource.constructor.method = candidate.1.into();
        resource.methods[0].method = candidate.2.into();
        resource.close = candidate.3.into();
        assert!(artifact.generate().is_err(), "{candidate:?}");
    }
    let mut changed = old.clone();
    changed.resources[0].constructor.name = "connect".into();
    assert_eq!(old.contract().unwrap(), changed.contract().unwrap());
    let changes = diff(&old, &changed).unwrap();
    assert!(changes
        .iter()
        .any(|change| change.breaking
            && change.description == "resource lifecycle changed: Database"));
    changed.resources.remove(0);
    let changes = diff(&old, &changed).unwrap();
    assert!(changes
        .iter()
        .any(|change| change.breaking && change.description == "resource removed: Database"));
}
