use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Write;
use std::io;

use super::{
    invalid, type_id, Artifact, Case, Definition, DefinitionKind, Member, Payload, Primitive, Shape,
};

pub(super) const DTO: &str = "
/// An operation in the bounded image preview pipeline.
#[prebind::data]
pub enum ImageStep { Resize { width: u32, height: u32 }, Blur(f32) }

/// The resulting PNG and its verified gzip member.
#[prebind::data]
pub struct PreviewOutput { pub png: prebind::Bytes, pub gzip: prebind::Bytes }
";

pub(super) fn validate(
    artifact: &Artifact,
    names: &BTreeSet<String>,
    definitions: &BTreeMap<&str, &Definition>,
) -> io::Result<()> {
    if !artifact.image_pipeline {
        return Ok(());
    }
    if names.contains("ImagePipeline") {
        return Err(invalid("name collides with ImagePipeline builder"));
    }
    let step_id = type_id(&artifact.name, "ImageStep");
    let preview_id = type_id(&artifact.name, "PreviewOutput");
    let step = definitions.get(step_id.as_str()).map(|def| &def.kind);
    let preview = definitions.get(preview_id.as_str()).map(|def| &def.kind);
    let method = artifact
        .methods
        .iter()
        .find(|method| method.name == "image_pipeline");
    let bytes = Shape::Primitive(Primitive::Bytes);
    let u32_shape = Shape::Primitive(Primitive::U32);
    if !matches!(step, Some(DefinitionKind::Enum(cases)) if matches!(
        cases.as_slice(),
        [Case { name: resize, payload: Payload::Named(fields), .. },
         Case { name: blur, payload: Payload::Single(Shape::Primitive(Primitive::F32)), .. }]
         if resize == "Resize" && blur == "Blur" && members(fields, [("width", &u32_shape), ("height", &u32_shape)])
    )) || !matches!(preview, Some(DefinitionKind::Struct(fields)) if members(fields, [("png", &bytes), ("gzip", &bytes)]))
        || !method.is_some_and(|method| {
            let steps = Shape::List(Box::new(Shape::Ref(step_id)));
            members(&method.params, [("png", &bytes), ("steps", &steps)])
                && method.output == Shape::Ref(preview_id)
        })
    {
        return Err(invalid("image pipeline builder requires the exact ImageStep, PreviewOutput, and image_pipeline declarations"));
    }
    Ok(())
}

fn members<const N: usize>(actual: &[Member], expected: [(&str, &Shape); N]) -> bool {
    actual.len() == N
        && actual
            .iter()
            .zip(expected)
            .all(|(actual, (name, shape))| actual.name == name && &actual.shape == shape)
}

pub(super) fn generate(artifact: &Artifact, out: &mut String) {
    if !artifact.image_pipeline {
        return;
    }
    let api = &artifact.api;
    let note = artifact
        .methods
        .iter()
        .find(|method| method.name == "image_pipeline")
        .and_then(|method| method.deprecated.as_deref());
    let deprecated = note.map_or_else(String::new, |note| {
        format!("    #[deprecated(note = {note:?})]\n")
    });
    let allow = super::rust::allow_deprecated(note);
    writeln!(out, "
/// Submit a sequence of up to eight PNG operations in one typed call.
#[must_use]
pub struct ImagePipeline {{
    png: ::prebind::Bytes,
    steps: ::std::vec::Vec<ImageStep>,
}}

impl ImagePipeline {{
    pub fn load(png: ::prebind::Bytes) -> Self {{
        Self {{ png, steps: ::std::vec::Vec::new() }}
    }}

    fn step(mut self, step: ImageStep) -> Self {{
        if self.steps.len() <= 8 {{ self.steps.push(step); }}
        self
    }}

    pub fn resize(self, width: u32, height: u32) -> Self {{
        self.step(ImageStep::Resize {{ width, height }})
    }}

    pub fn blur(self, sigma: f32) -> Self {{
        self.step(ImageStep::Blur(sigma))
    }}

{deprecated}{allow}    pub fn execute(self, client: &mut (impl {api} + ?Sized)) -> ::prebind::Result<PreviewOutput> {{
        if self.steps.len() > 8 {{
            return Err(::std::io::Error::new(::std::io::ErrorKind::InvalidInput, \"image pipeline exceeds eight steps\"));
        }}
        client.image_pipeline(self.png, self.steps)
    }}
}}
").unwrap();
}
