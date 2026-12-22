use std::collections::BTreeSet;
use std::fmt::Write;
use std::io;

use toml_edit::DocumentMut;

use super::{bounded, export, invalid, pipeline, resource, Artifact, Resource, ResourceMethod};

pub struct Recipe {
    pub artifact: Artifact,
    /// Trusted provider adapter, included in the same module as the generated client.
    pub provider: String,
    pub uses_common: bool,
    pub uses_engines: bool,
}

/// Compile an allowlisted recipe without Cargo, discovery, or engine execution.
pub fn recipe(source: &str) -> io::Result<Recipe> {
    named_recipe("studio", source)
}

/// Compile a recipe under a distinct, validated wire library identity.
pub fn named_recipe(library: &str, source: &str) -> io::Result<Recipe> {
    if library.len() > 64
        || !library.starts_with(|c: char| c.is_ascii_lowercase())
        || !library
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_')
    {
        return Err(invalid(
            "recipe library must be a lowercase Rust module identifier",
        ));
    }
    super::identifier(library)?;
    bounded(source.len())?;
    let spec = source
        .parse::<DocumentMut>()
        .map_err(|error| invalid(error.to_string()))?;
    if spec.len() != 2 || spec.get("format").and_then(toml_edit::Item::as_integer) != Some(1) {
        return Err(invalid("expected recipe format 1 and adapters"));
    }
    let adapters = spec
        .get("adapters")
        .and_then(toml_edit::Item::as_array)
        .ok_or_else(|| invalid("expected an array of versioned adapters"))?;
    if adapters.is_empty() || adapters.len() > CATALOG.len() {
        return Err(invalid(format!("expected 1–{} adapters", CATALOG.len())));
    }
    let mut selected = BTreeSet::new();
    for adapter in adapters {
        let id = adapter
            .as_str()
            .ok_or_else(|| invalid("adapter ID must be a string"))?;
        if !CATALOG.iter().any(|entry| entry.id == id) || !selected.insert(id) {
            return Err(invalid(format!("unknown or repeated adapter: {id:?}")));
        }
    }
    let image_pipeline = selected.contains("image-pipeline@1");
    if image_pipeline && !(selected.contains("png@1") && selected.contains("compression@1")) {
        return Err(invalid("image-pipeline@1 requires png@1 and compression@1"));
    }
    let adapters: Vec<_> = CATALOG
        .iter()
        .filter(|entry| selected.contains(entry.id))
        .collect();
    let use_engines = adapters.iter().any(|entry| !entry.common);
    let use_common = adapters.iter().any(|entry| entry.common);
    let mut declarations = String::new();
    let mut signatures = String::new();
    let mut resources = Vec::new();
    for adapter in &adapters {
        declarations.push_str(adapter.dto);
        if let Some((name, id, ctor, ctor_method, close)) = adapter.resource {
            writeln!(declarations, "#[prebind::data] pub struct {id} {{ pub session: u64, pub slot: u32, pub generation: u64 }}").unwrap();
            resources.push(Resource {
                name: name.into(),
                id: format!("{library}::{id}"),
                constructor: resource_method(ctor, ctor_method),
                close: close.into(),
                methods: adapter
                    .calls
                    .iter()
                    .filter_map(|call| call.wrapper.map(|name| resource_method(name, call.name)))
                    .collect(),
            });
        }
        for call in adapter.calls {
            writeln!(
                signatures,
                "fn {}(&mut self{}) -> prebind::Result<{}>;",
                call.name, call.params, call.output
            )
            .unwrap();
        }
    }
    writeln!(
        declarations,
        "#[prebind::library(name = {library:?}, version = 1)] pub trait Studio {{ {signatures} }}"
    )
    .unwrap();
    let mut artifact = export(&declarations, "Studio", "1.0.0")?;
    artifact.resources = resources;
    artifact.image_pipeline = image_pipeline;
    artifact.contract()?;

    let mut provider = if !use_common {
        String::from(
            "
use ::prebind_resources::Resources as _;

#[derive(Default)]
pub struct Adapter(::prebind_resources_provider::Engines);

pub fn direct() -> StudioDirect<Adapter> { StudioDirect(Adapter::default()) }
",
        )
    } else if use_engines {
        String::from(
            "
use ::prebind_resources::Resources as _;

pub struct Adapter(::prebind_resources_provider::Engines, ::prebind_common::Direct);

impl Default for Adapter {
    fn default() -> Self { Self(::prebind_resources_provider::Engines::default(), ::prebind_common::direct()) }
}

impl Adapter {
    fn common(&mut self) -> &mut ::prebind_common::Direct { &mut self.1 }
}

pub fn direct() -> StudioDirect<Adapter> { StudioDirect(Adapter::default()) }
",
        )
    } else {
        String::from(
            "
pub struct Adapter(::prebind_common::Direct);

impl Default for Adapter {
    fn default() -> Self { Self(::prebind_common::direct()) }
}

impl Adapter {
    fn common(&mut self) -> &mut ::prebind_common::Direct { &mut self.0 }
}

pub fn direct() -> StudioDirect<Adapter> { StudioDirect(Adapter::default()) }
",
        )
    };
    for res in &artifact.resources {
        let id = res
            .id
            .split_once("::")
            .map(|(_, id)| id)
            .expect("catalog resource ID");
        writeln!(provider, "
impl From<{id}> for ::prebind_resources::{id} {{
    fn from(id: {id}) -> Self {{ Self {{ session: id.session, slot: id.slot, generation: id.generation }} }}
}}
impl From<::prebind_resources::{id}> for {id} {{
    fn from(id: ::prebind_resources::{id}) -> Self {{ Self {{ session: id.session, slot: id.slot, generation: id.generation }} }}
}}").unwrap();
    }
    if selected.contains("sqlite@1") {
        provider.push_str(CELL_ADAPTER);
    }
    if image_pipeline {
        provider.push_str(include_str!("recipe_preview.rs"));
    }
    writeln!(provider, "\nimpl Studio for Adapter {{").unwrap();
    let calls = adapters.iter().flat_map(|entry| entry.calls);
    for (call, method) in calls.zip(&artifact.methods) {
        let params = resource::declarations(method, 0);
        let ty = method.output.rust();
        writeln!(
            provider,
            "    fn {}(&mut self{params}) -> ::prebind::Result<{ty}> {{ {} }}",
            call.name, call.body
        )
        .unwrap();
    }
    writeln!(provider, "}}").unwrap();
    Ok(Recipe {
        artifact,
        provider,
        uses_common: use_common,
        uses_engines: use_engines,
    })
}

fn resource_method(name: &str, method: &str) -> ResourceMethod {
    ResourceMethod {
        name: name.into(),
        method: method.into(),
    }
}

const CELL: &str = "
/// An owned SQLite value. Real values must be finite.
#[prebind::data]
pub enum Cell { Null, Integer(i64), Real(f64), Text(String), Blob(prebind::Bytes) }
";

const CELL_ADAPTER: &str = "
macro_rules! convert_cell {
    ($from:path, $to:path) => {
        impl From<$from> for $to {
            fn from(value: $from) -> Self {
                use $from as Source;
                match value {
                    Source::Null => Self::Null,
                    Source::Integer(value) => Self::Integer(value),
                    Source::Real(value) => Self::Real(value),
                    Source::Text(value) => Self::Text(value),
                    Source::Blob(value) => Self::Blob(value),
                }
            }
        }
    };
}
convert_cell!(Cell, ::prebind_resources_provider::Cell);
convert_cell!(::prebind_resources_provider::Cell, Cell);

fn convert_params(params: Vec<Cell>) -> ::prebind::Result<Vec<::prebind_resources_provider::Cell>> {
    if params.len() > ::prebind_resources_provider::MAX_SQLITE_PARAMS {
        return Err(::std::io::Error::new(::std::io::ErrorKind::InvalidInput, \"too many SQLite parameters\"));
    }
    Ok(params.into_iter().map(Into::into).collect())
}
";

struct Adapter {
    id: &'static str,
    dto: &'static str,
    resource: Option<ResourceTemplate>,
    calls: &'static [Call],
    common: bool,
}

type ResourceTemplate = (
    &'static str,
    &'static str,
    &'static str,
    &'static str,
    &'static str,
);

struct Call {
    name: &'static str,
    wrapper: Option<&'static str>,
    params: &'static str,
    output: &'static str,
    body: &'static str,
}

macro_rules! call {
    ($name:ident $([$wrapper:literal])?, $params:literal, $output:literal, $body:literal) => {
        Call { name: stringify!($name), wrapper: call!(@wrapper $($wrapper)?), params: $params, output: $output, body: $body }
    };
    (@wrapper $name:literal) => { Some($name) };
    (@wrapper) => { None };
}

const CATALOG: &[Adapter] = &[
    Adapter {
        id: "sqlite@1", common: false, dto: CELL, resource: Some(("Database", "DatabaseId", "open", "db_open", "db_close")),
        calls: &[
            call!(db_open, ", path: String", "DatabaseId", "self.0.db_open(path).map(Into::into)"),
            call!(db_execute ["execute"], ", id: DatabaseId, sql: String, params: Vec<Cell>", "u64", "self.0.execute_typed(id.into(), sql, convert_params(params)?)"),
            call!(db_query ["query"], ", id: DatabaseId, sql: String, params: Vec<Cell>, limit: u32", "Vec<Vec<Cell>>", "self.0.query_typed(id.into(), sql, convert_params(params)?, limit).map(|rows| rows.into_iter().map(|row| row.into_iter().map(Into::into).collect()).collect())"),
            call!(db_close, ", id: DatabaseId", "()", "self.0.db_close(id.into())"),
        ],
    },
    Adapter {
        id: "png@1", common: false, dto: "", resource: Some(("Image", "ImageId", "load", "image_load", "image_close")),
        calls: &[
            call!(image_load, ", png: prebind::Bytes", "ImageId", "self.0.image_load(png).map(Into::into)"),
            call!(image_resize ["resize"], ", id: ImageId, width: u32, height: u32", "()", "self.0.image_resize(id.into(), width, height)"),
            call!(image_blur ["blur"], ", id: ImageId, sigma: f32", "()", "self.0.image_blur(id.into(), sigma)"),
            call!(image_encode ["encode"], ", id: ImageId", "prebind::Bytes", "self.0.image_encode(id.into())"),
            call!(image_close, ", id: ImageId", "()", "self.0.image_close(id.into())"),
        ],
    },
    Adapter {
        id: "regex@1", common: false, dto: "", resource: Some(("Regex", "RegexId", "compile", "regex_compile", "regex_close")),
        calls: &[
            call!(regex_compile, ", pattern: String", "RegexId", "self.0.regex_compile(pattern).map(Into::into)"),
            call!(regex_test ["test"], ", id: RegexId, text: String", "bool", "self.0.regex_test(id.into(), text)"),
            call!(regex_find ["find"], ", id: RegexId, text: String", "Option<String>", "self.0.regex_find(id.into(), text)"),
            call!(regex_close, ", id: RegexId", "()", "self.0.regex_close(id.into())"),
        ],
    },
    Adapter {
        id: "wav@1", common: false, dto: "", resource: Some(("Audio", "AudioId", "load", "audio_load", "audio_close")),
        calls: &[
            call!(audio_load, ", wav: prebind::Bytes", "AudioId", "self.0.audio_load(wav).map(Into::into)"),
            call!(audio_gain ["gain"], ", id: AudioId, gain: f32", "()", "self.0.audio_gain(id.into(), gain)"),
            call!(audio_encode ["encode"], ", id: AudioId", "prebind::Bytes", "self.0.audio_encode(id.into())"),
            call!(audio_close, ", id: AudioId", "()", "self.0.audio_close(id.into())"),
        ],
    },
    Adapter {
        id: "http@1", common: false, dto: "", resource: None,
        calls: &[call!(http_get, ", url: String", "prebind::Bytes", "self.0.http_get(url)")],
    },
    Adapter {
        id: "compression@1", common: true, dto: "", resource: None,
        calls: &[
            call!(gzip, ", bytes: prebind::Bytes", "prebind::Bytes", "self.common().gzip(bytes)"),
            call!(gunzip, ", bytes: prebind::Bytes, limit: u32", "prebind::Bytes", "self.common().gunzip(bytes, limit)"),
        ],
    },
    Adapter {
        id: "encoding@1", common: true, dto: "", resource: None,
        calls: &[
            call!(base64_encode, ", bytes: prebind::Bytes", "String", "self.common().base64_encode(bytes)"),
            call!(base64_decode, ", text: String", "prebind::Bytes", "self.common().base64_decode(text)"),
            call!(hex_encode, ", bytes: prebind::Bytes", "String", "self.common().hex_encode(bytes)"),
            call!(hex_decode, ", text: String", "prebind::Bytes", "self.common().hex_decode(text)"),
            call!(url_encode, ", bytes: prebind::Bytes", "String", "self.common().url_encode(bytes)"),
            call!(url_decode, ", text: String", "prebind::Bytes", "self.common().url_decode(text)"),
        ],
    },
    Adapter {
        id: "crypto@1", common: true, dto: "", resource: None,
        calls: &[
            call!(sha256, ", bytes: prebind::Bytes", "prebind::Bytes", "self.common().sha256(bytes)"),
            call!(sha256_batch, ", records: Vec<prebind::Bytes>", "Vec<prebind::Bytes>", "self.common().sha256_batch(records)"),
            call!(sha256_packed, ", records: prebind::Bytes, width: u32", "prebind::Bytes", "self.common().sha256_packed(records, width)"),
        ],
    },
    Adapter {
        id: "json@1", common: true, dto: "", resource: None,
        calls: &[call!(json_basenames, ", text: String", "String", "self.common().json_basenames(text)")],
    },
    Adapter {
        id: "image-pipeline@1", common: false, dto: pipeline::DTO, resource: None,
        calls: &[call!(image_pipeline, ", png: prebind::Bytes, steps: Vec<ImageStep>", "PreviewOutput", "self.preview(png, steps)")],
    },
];
