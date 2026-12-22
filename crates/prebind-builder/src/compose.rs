use std::ffi::OsString;
use std::fs;
use std::io;
use std::path::Path;

use toml_edit::{value, DocumentMut, InlineTable, Item, Table};

use crate::{build, cache, install, invalid, package, scaffold, usage};

const MAX_GROUPS: usize = 16;
const MAIN: &str = "\nfn main() -> ::prebind::Result<()> {\n    ::prebind::serve(StudioService(Adapter::default()))\n}\n";

pub(crate) fn run(args: &[OsString]) -> io::Result<()> {
    let [spec, flag, out] = args else {
        return Err(usage());
    };
    if flag != "--out" || spec.is_empty() || out.is_empty() {
        return Err(usage());
    }
    let pwd = std::env::current_dir()?;
    let bytes = cache::read_bounded(&pwd.join(spec), prebind_codegen::MAX_INPUT)?;
    let text = std::str::from_utf8(&bytes).map_err(io::Error::other)?;
    let doc = text.parse::<DocumentMut>().map_err(io::Error::other)?;
    if doc.len() != 2 || doc.get("format").and_then(Item::as_integer) != Some(1) {
        return Err(invalid("expected compose format 1 and groups"));
    }
    let groups = doc
        .get("groups")
        .and_then(Item::as_table_like)
        .filter(|groups| (1..=MAX_GROUPS).contains(&groups.len()))
        .ok_or_else(|| invalid("expected one to sixteen compose groups"))?;
    let destination = package::absolute_destination(&pwd.join(out))?;
    if cache::exists(&destination)? {
        return Err(io::Error::new(
            io::ErrorKind::AlreadyExists,
            "compose output already exists",
        ));
    }
    let checkout = build::workspace()?;
    let stage = cache::private_temp(
        destination.parent().expect("absolute destination"),
        ".prebind-compose-",
    )?;
    for (group, spec) in groups.iter() {
        install::module_name(group)?;
        let adapters = spec
            .as_table_like()
            .filter(|table| table.len() == 1)
            .and_then(|table| table.get("adapters"))
            .and_then(Item::as_array)
            .ok_or_else(|| invalid("expected a versioned adapters array in each group"))?;
        let mut recipe = DocumentMut::new();
        recipe["format"] = value(1);
        recipe["adapters"] = value(adapters.clone());
        let recipe = prebind_codegen::named_recipe(group, &recipe.to_string())?;
        let standard = recipe.artifact.generate()?;
        let lite = recipe.artifact.generate_lite()?;
        let contract = prebind::serde_json::to_vec_pretty(&recipe.artifact)?;
        let main = format!("{standard}\n{}{MAIN}", recipe.provider);
        let dir = stage.path().join(group);
        fs::create_dir(&dir)?;
        fs::create_dir(dir.join("src"))?;
        let cargo = manifest(&checkout, group, &recipe)?;
        for (name, bytes) in [
            ("Cargo.toml", cargo.as_bytes()),
            ("contract.json", contract.as_slice()),
            ("client.rs", standard.as_bytes()),
            ("client-lite.rs", lite.as_bytes()),
            ("src/main.rs", main.as_bytes()),
        ] {
            if bytes.len() > prebind_codegen::MAX_INPUT {
                return Err(invalid("composed source exceeds size limit"));
            }
            scaffold::create(&dir.join(name), bytes)?;
        }
    }
    package::publish(stage.path(), &destination)?;
    println!("groups={}\nout={}", groups.len(), destination.display());
    Ok(())
}

fn manifest(checkout: &Path, group: &str, recipe: &prebind_codegen::Recipe) -> io::Result<String> {
    let mut cargo = DocumentMut::new();
    cargo["package"]["name"] = value(format!("prebind-{group}-provider"));
    cargo["package"]["version"] = value("1.0.0");
    cargo["package"]["edition"] = value("2021");
    cargo["package"]["publish"] = value(false);
    cargo["workspace"] = Item::Table(Table::new());
    for (name, path, enabled) in [
        ("prebind", "crates/prebind", true),
        (
            "prebind-common",
            "crates/prebind-common",
            recipe.uses_common,
        ),
        (
            "prebind-resources",
            "crates/prebind-resources",
            recipe.uses_engines,
        ),
        (
            "prebind-resources-provider",
            "examples/resources/provider",
            recipe.uses_engines,
        ),
    ] {
        if !enabled {
            continue;
        }
        let path = checkout.join(path);
        let mut dependency = InlineTable::new();
        dependency.insert(
            "path",
            path.to_str()
                .ok_or_else(|| invalid("non-UTF-8 dependency path"))?
                .into(),
        );
        if name == "prebind" {
            dependency.insert("default-features", false.into());
            dependency.insert(
                "features",
                ["macros"].into_iter().collect::<toml_edit::Array>().into(),
            );
        }
        cargo["dependencies"][name] = value(dependency);
    }
    Ok(cargo.to_string())
}
