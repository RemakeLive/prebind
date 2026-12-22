#![forbid(unsafe_code)]

use prebind_codegen::{diff, recipe, Artifact};

#[test]
fn named_recipes_rekey_resources_without_changing_the_api() {
    let spec = "format = 1\nadapters = [\"sqlite@1\", \"json@1\"]";
    let result = prebind_codegen::named_recipe("storage", spec).unwrap();
    assert_eq!(result.artifact.contract().unwrap().name, "storage");
    assert_eq!(result.artifact.api, "Studio");
    assert!(result.artifact.resources[0].id.starts_with("storage::"));
    assert!(result.provider.contains("impl From<DatabaseId>"));
    assert!(result.artifact.generate_lite().is_ok());
    for bad in ["..", "Storage", "foo-bar", "self", "_hidden"] {
        assert!(prebind_codegen::named_recipe(bad, spec).is_err(), "{bad}");
    }
}

#[test]
fn portable_artifact_refuses_parallel_resource_methods() -> std::io::Result<()> {
    let recipe = prebind_codegen::recipe("format = 1\nadapters = [\"sqlite@1\"]")?;
    for name in ["db_open", "db_execute", "db_close"] {
        let mut artifact = recipe.artifact.clone();
        artifact
            .methods
            .iter_mut()
            .find(|method| method.name == name)
            .unwrap()
            .parallel = true;
        assert!(artifact
            .contract()
            .unwrap_err()
            .to_string()
            .contains("cannot be parallel"));
    }
    Ok(())
}

const STUDIO: &str = include_str!("../../../recipes/studio.toml");
const MEDIA: &str = include_str!("../../../recipes/media.toml");
const WORKBENCH: &str = include_str!("../../../recipes/workbench.toml");

#[test]
fn selected_resources_keep_only_used_operations_and_lifecycle() {
    let full = recipe(WORKBENCH).unwrap().artifact;
    let picked = full
        .select_methods(&["db_query", "image_pipeline"])
        .unwrap();
    let order = picked
        .methods
        .iter()
        .map(|method| method.name.as_str())
        .collect::<Vec<_>>();
    assert_eq!(order, ["db_open", "db_query", "db_close", "image_pipeline"]);
    assert_eq!(picked.resources.len(), 1);
    assert_eq!(picked.resources[0].name, "Database");
    assert_eq!(picked.resources[0].methods[0].method, "db_query");
    assert_eq!(picked.resources[0].methods.len(), 1);
    assert!(picked.image_pipeline);
    assert_eq!(
        picked,
        full.select_methods(&["image_pipeline", "db_query"])
            .unwrap()
    );
    for text in [picked.generate().unwrap(), picked.generate_lite().unwrap()] {
        assert!(text.contains("pub struct Database"));
        assert!(text.contains("pub struct ImagePipeline"));
        assert!(text.contains("pub enum Cell"));
        assert!(!text.contains("pub struct ImageId"));
        assert!(!text.contains("fn db_execute("));
    }
    let close = full.select_methods(&["db_close"]).unwrap();
    assert!(!close.image_pipeline);
    assert!(close.resources[0].methods.is_empty());
    assert_eq!(close.methods.len(), 2);
    assert!(!close.generate_lite().unwrap().contains("ImagePipeline"));
}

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
    let bytes = prebind::serde_json::to_vec(&all.artifact).unwrap();
    let artifact = Artifact::parse(&bytes).unwrap();
    assert_eq!(artifact, all.artifact);
    assert_eq!(artifact.resources.len(), 4);
    assert_eq!(artifact.contract().unwrap().methods.len(), 18);
    let client = artifact.generate().unwrap();
    assert!(client.contains("pub struct Database"));
    assert!(client.contains("pub fn close(mut self)"));
    assert!(!client.contains("prebind_resources_provider"));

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

#[test]
fn composition_is_explicit_and_pipeline_metadata_is_validated() {
    let studio = recipe(STUDIO).unwrap().artifact;
    assert!(!studio.generate().unwrap().contains("ImagePipeline"));
    let workbench = recipe(WORKBENCH).unwrap();
    let media = recipe(MEDIA).unwrap();
    assert!(!media.provider.contains("db_open"));
    assert!(media.provider.contains("validate_preview_steps"));
    for input in [
        "format = 1\nadapters = [\"image-pipeline@1\"]",
        "format = 1\nadapters = [\"png@1\", \"image-pipeline@1\"]",
        "format = 1\nadapters = [\"compression@1\", \"image-pipeline@1\"]",
        "format = 1\nadapters = [\"image-pipeline@2\", \"compression@1\", \"png@1\"]",
    ] {
        assert!(recipe(input).is_err(), "{input}");
    }
    let common =
        recipe("format = 1\nadapters = [\"compression@1\", \"crypto@1\", \"json@1\"]").unwrap();
    assert!(!common.provider.contains("prebind_resources"));
    assert!(!common.provider.contains("image_pipeline"));
    assert!(diff(&studio, &workbench.artifact)
        .unwrap()
        .iter()
        .all(|change| !change.breaking));
    let parsed =
        Artifact::parse(&prebind::serde_json::to_vec(&workbench.artifact).unwrap()).unwrap();
    for source in [parsed.generate().unwrap(), parsed.generate_lite().unwrap()] {
        assert!(source.contains("pub struct ImagePipeline"));
        assert!(source.contains("client.image_pipeline(self.png, self.steps)"));
    }
    let mut malformed = parsed.clone();
    let method = malformed
        .methods
        .iter_mut()
        .find(|method| method.name == "image_pipeline")
        .unwrap();
    method.params.swap(0, 1);
    assert!(malformed.contract().is_err());
    assert!(malformed.generate_lite().is_err());
    let mut collision = parsed.clone();
    collision.api = "ImagePipeline".into();
    assert!(collision.generate().is_err());
    let mut collision = parsed.clone();
    collision.resources.clear();
    collision.api = "__Provider".into();
    assert!(collision.generate().is_err());
    let mut without_builder = parsed.clone();
    without_builder.image_pipeline = false;
    assert_eq!(
        parsed.contract().unwrap(),
        without_builder.contract().unwrap()
    );
    assert!(diff(&parsed, &without_builder)
        .unwrap()
        .iter()
        .any(|change| change.breaking && change.description == "image pipeline builder removed"));
}
