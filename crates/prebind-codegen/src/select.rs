use std::collections::{BTreeMap, BTreeSet};
use std::io;

use crate::{invalid, Artifact, Definition, DefinitionKind, Member, Payload, Shape};

impl Artifact {
    /// Select a nonempty set of methods and the declarations needed to use them.
    ///
    /// Selecting any resource method also keeps that resource's constructor and close.
    /// The library identity and the original declaration order are unchanged.
    pub fn select_methods(&self, names: &[&str]) -> io::Result<Self> {
        self.contract()?;
        if names.is_empty() {
            return Err(invalid("expected at least one selected method"));
        }
        let available: BTreeSet<_> = self
            .methods
            .iter()
            .map(|method| method.name.as_str())
            .collect();
        let mut selected = BTreeSet::new();
        for name in names {
            if !available.contains(name) {
                return Err(invalid(format!("unknown selected method: {name}")));
            }
            if !selected.insert(*name) {
                return Err(invalid(format!("duplicate selected method: {name}")));
            }
        }
        let mut result = self.clone();
        result.resources = self
            .resources
            .iter()
            .filter_map(|resource| {
                let used = selected.contains(resource.constructor.method.as_str())
                    || selected.contains(resource.close.as_str())
                    || resource
                        .methods
                        .iter()
                        .any(|operation| selected.contains(operation.method.as_str()));
                used.then(|| {
                    let mut retained = resource.clone();
                    retained
                        .methods
                        .retain(|operation| selected.contains(operation.method.as_str()));
                    selected.extend([
                        resource.constructor.method.as_str(),
                        resource.close.as_str(),
                    ]);
                    retained
                })
            })
            .collect();
        result.image_pipeline &= selected.contains("image_pipeline");
        result
            .methods
            .retain(|method| selected.contains(method.name.as_str()));
        let mut types = Reachable {
            definitions: self.types.iter().map(|ty| (ty.id.as_str(), ty)).collect(),
            ids: BTreeSet::new(),
        };
        for method in &result.methods {
            types.members(&method.params);
            types.shape(&method.output);
        }
        result
            .types
            .retain(|definition| types.ids.contains(definition.id.as_str()));
        result.contract()?;
        Ok(result)
    }
}

struct Reachable<'a> {
    definitions: BTreeMap<&'a str, &'a Definition>,
    ids: BTreeSet<String>,
}

impl Reachable<'_> {
    fn members(&mut self, members: &[Member]) {
        for member in members {
            self.shape(&member.shape);
        }
    }

    fn shape(&mut self, shape: &Shape) {
        match shape {
            Shape::Ref(id) if self.ids.insert(id.clone()) => {
                match &self.definitions[id.as_str()].kind {
                    DefinitionKind::Alias(shape) => self.shape(shape),
                    DefinitionKind::Struct(members) => self.members(members),
                    DefinitionKind::Enum(cases) | DefinitionKind::Error(cases) => {
                        for case in cases {
                            match &case.payload {
                                Payload::Unit => {}
                                Payload::Single(shape) => self.shape(shape),
                                Payload::Tuple(shapes) => {
                                    for shape in shapes {
                                        self.shape(shape);
                                    }
                                }
                                Payload::Named(members) => self.members(members),
                            }
                        }
                    }
                }
            }
            Shape::Primitive(_) | Shape::Ref(_) => {}
            Shape::List(inner)
            | Shape::Map(inner)
            | Shape::Optional(inner)
            | Shape::Array { element: inner, .. } => self.shape(inner),
            Shape::Tuple(shapes) => {
                for shape in shapes {
                    self.shape(shape);
                }
            }
            Shape::Outcome { ok, err } => {
                self.shape(ok);
                self.shape(err);
            }
        }
    }
}
