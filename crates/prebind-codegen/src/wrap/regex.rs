use std::io;
use std::path::Path;

use syn::{FnArg, ImplItem, Item, Type};

use crate::{
    invalid, Case, Definition, DefinitionKind, Payload, Primitive, Resource, Shape, MAX_INPUT,
};

use super::{field, member, primitive, resource_method, scan, unit, Model, Wrapped};

/// The locked, reviewed adapter for crates.io regex 1.12.3.
pub fn wrap_regex(package: &Path, root: &Path, version: &str) -> io::Result<Wrapped> {
    scan::canonical_package(package)?;
    if version != "1.12.3" || root != package.join("src/lib.rs") {
        return Err(invalid(
            "no reviewed Regex adapter for this package version or layout",
        ));
    }
    let root = scan::read(package, root, MAX_INPUT)?;
    let source = scan::read(
        package,
        &package.join("src/regex/string.rs"),
        MAX_INPUT - root.len(),
    )?;
    let error = scan::read(
        package,
        &package.join("src/error.rs"),
        MAX_INPUT - root.len() - source.len(),
    )?;
    let library = scan::syntax(&root)?;
    let mut regex_export = false;
    let mut error_export = false;
    for item in library.items {
        if let Item::Use(import) = item {
            if !scan::public(&import.vis) || !import.attrs.is_empty() {
                continue;
            }
            regex_export |= imported(&import.tree, "", "crate::regex::string::*");
            error_export |= imported(&import.tree, "", "crate::error::Error");
        }
    }
    if !regex_export || !error_export {
        return Err(invalid(
            "locked Regex public exports differ from the reviewed adapter",
        ));
    }
    let mut model = Model::new("regex", version);
    let file = scan::syntax(&source)?;
    let mut methods = std::collections::BTreeSet::new();
    for item in file.items {
        let Item::Impl(block) = item else {
            continue;
        };
        if block.trait_.is_some()
            || !matches!(&*block.self_ty, Type::Path(path) if path.path.is_ident("Regex"))
        {
            continue;
        }
        for item in block.items {
            let ImplItem::Fn(method) = item else {
                continue;
            };
            if !scan::public(&method.vis) {
                continue;
            }
            let name = method.sig.ident.to_string();
            let expected = matches!(name.as_str(), "new" | "is_match" | "find");
            if expected {
                scan::attributes(&method.attrs)?;
                super::safe(&method.sig)?;
                let inputs = &method.sig.inputs;
                let has_string = matches!(inputs.last(), Some(FnArg::Typed(arg)) if matches!(&*arg.ty,
                    Type::Reference(reference) if reference.mutability.is_none()
                        && matches!(&*reference.elem, Type::Path(path) if path.path.is_ident("str"))));
                let receiver = name == "new"
                    || matches!(inputs.first(), Some(FnArg::Receiver(arg)) if arg.reference.is_some() && arg.mutability.is_none());
                if !has_string
                    || !receiver
                    || inputs.len() != if name == "new" { 1 } else { 2 }
                    || !methods.insert(name.clone())
                {
                    return Err(invalid(
                        "locked Regex signatures differ from the reviewed adapter",
                    ));
                }
                model.note(
                    format!("Regex::{name}"),
                    "wrapped",
                    if name == "find" {
                        "reviewed projection of a borrowed match to owned text"
                    } else {
                        "reviewed bounded Regex resource operation"
                    },
                );
            } else {
                model.note(format!("Regex::{name}"), "unsupported", "not part of the reviewed Regex subset; iterators and other APIs need manual adapters");
            }
        }
    }
    let errors = scan::syntax(&error)?;
    if methods.len() != 3 || !errors.items.iter().any(|item| matches!(item, Item::Enum(error)
        if scan::public(&error.vis) && error.ident == "Error" && error.variants.iter().any(|variant| variant.ident == "Syntax")
            && error.variants.iter().any(|variant| variant.ident == "CompiledTooBig"))) {
        return Err(invalid("locked Regex declarations do not match the reviewed adapter"));
    }
    model.note(
        "Error".into(),
        "wrapped",
        "reviewed error projection with a catch-all for non-exhaustive variants",
    );
    let error_id = "regex::RegexError";
    let errors = [
        ("Syntax", Primitive::String),
        ("CompiledTooBig", Primitive::U64),
        ("Other", Primitive::String),
    ]
    .into_iter()
    .map(|(name, shape)| Case {
        name: name.into(),
        docs: Vec::new(),
        payload: Payload::Single(primitive(shape)),
    })
    .collect();
    model.artifact.types.push(Definition {
        id: error_id.into(),
        name: "RegexError".into(),
        docs: Vec::new(),
        kind: DefinitionKind::Error(errors),
    });
    let id = "regex::RegexId";
    let shape = || Shape::Ref(id.into());
    let text = || primitive(Primitive::String);
    let handle = || member("id", shape());
    let field = field("Regex");
    model.add_handle("RegexId", id);
    model.add("regex_new", vec![member("pattern", text())], Shape::Outcome {
        ok: Box::new(shape()), err: Box::new(Shape::Ref(error_id.into())),
    }, format!("
        if pattern.len() > 64 * 1024 {{ return Err(::std::io::Error::new(::std::io::ErrorKind::InvalidInput, \"regex pattern exceeds 64 KiB\")); }}
        self.{field}.check_insert(1024 * 1024)?;
        let expression = match ::prebind_wrap_source::RegexBuilder::new(&pattern).size_limit(1024 * 1024).build() {{
            Ok(expression) => expression,
            Err(::prebind_wrap_source::Error::Syntax(message)) => return Ok(Err(RegexError::Syntax(message))),
            Err(::prebind_wrap_source::Error::CompiledTooBig(limit)) => return Ok(Err(RegexError::CompiledTooBig(limit as u64))),
            Err(error) => return Ok(Err(RegexError::Other(error.to_string()))),
        }};
        Ok(Ok(self.{field}.insert(expression, 1024 * 1024)?.into()))
    "), Vec::new())?;
    model.add(
        "regex_is_match",
        vec![handle(), member("haystack", text())],
        primitive(Primitive::Bool),
        format!(
            "Ok(::prebind_wrap_source::Regex::is_match(self.{field}.get(id.into())?, &haystack))"
        ),
        Vec::new(),
    )?;
    model.add("regex_find", vec![handle(), member("haystack", text())], Shape::Optional(Box::new(text())),
        format!("Ok(::prebind_wrap_source::Regex::find(self.{field}.get(id.into())?, &haystack).map(|matched| matched.as_str().to_owned()))"), Vec::new())?;
    model.add(
        "regex_close",
        vec![handle()],
        unit(),
        format!("self.{field}.remove(id.into())?; Ok(())"),
        Vec::new(),
    )?;
    model.resources.push((
        Resource {
            name: "Regex".into(),
            id: id.into(),
            constructor: resource_method("new", "regex_new"),
            close: "regex_close".into(),
            methods: vec![
                resource_method("is_match", "regex_is_match"),
                resource_method("find", "regex_find"),
            ],
        },
        "Regex".into(),
    ));
    model.finish()
}

fn imported(tree: &syn::UseTree, prefix: &str, expected: &str) -> bool {
    match tree {
        syn::UseTree::Path(path) => {
            imported(&path.tree, &format!("{prefix}{}::", path.ident), expected)
        }
        syn::UseTree::Group(group) => group
            .items
            .iter()
            .any(|item| imported(item, prefix, expected)),
        syn::UseTree::Name(name) => format!("{prefix}{}", name.ident) == expected,
        syn::UseTree::Glob(_) => format!("{prefix}*") == expected,
        _ => false,
    }
}
