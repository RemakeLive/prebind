use std::env;
use std::ffi::OsString;
use std::fs;
use std::io::{self, Write};
use std::path::Path;

use toml_edit::{value, Array, DocumentMut, InlineTable, Item, Table};

use crate::{
    build, cache,
    edit::{self, Manifest},
    install::{Profile, Project},
    invalid, usage,
};

const MAIN: &str = "use prebind::prelude::*;\n\nprebind::import!();\n\nfn main() -> Result<()> {\n    println!(\"Prebind project ready\");\n    Ok(())\n}\n";
const AOT_MAIN: &str = "include!(\"../.prebind/modules.rs\");\n\nfn main() -> prebind::Result<()> {\n    println!(\"Prebind project ready\");\n    Ok(())\n}\n";
const BUILD: &str = "fn main() {\n    let root = std::path::Path::new(env!(\"CARGO_MANIFEST_DIR\"));\n    prebind::installed_bindings(root).expect(\"run cargo prebind install first\");\n}\n";
const LIMIT: usize = 1024 * 1024;
const LEAN_DEV: &str =
    "\n[profile.dev]\ndebug = 0\n\n[profile.dev.package.hmac-sha256]\nopt-level = 3\n";

fn profile_flag(args: &[OsString]) -> io::Result<Option<Profile>> {
    match args {
        [] => Ok(None),
        [flag, value] if flag == "--profile" => Profile::parse(value.to_str()).map(Some),
        _ => Err(usage()),
    }
}

pub(crate) fn new(path: &Path, args: &[OsString]) -> io::Result<()> {
    let (profile_args, lean) = match args {
        [flag, rest @ ..] if flag == "--lean" => (rest, true),
        [rest @ .., flag] if flag == "--lean" => (rest, true),
        _ => (args, false),
    };
    let profile = profile_flag(profile_args)?;
    if lean && profile != Some(Profile::Micro) {
        return Err(invalid(
            "--lean requires an explicit --profile micro with new",
        ));
    }
    let path = env::current_dir()?.join(path);
    let parent = path
        .parent()
        .ok_or_else(|| invalid("new project requires a parent"))?;
    cache::absolute_tree(parent, false)?;
    let mut source = skeleton(&path)?;
    if lean {
        source.push_str(LEAN_DEV);
    }
    fs::create_dir(&path)?;
    let root = path.canonicalize()?;
    let manifest = root.join("Cargo.toml");
    let result =
        create(&manifest, source.as_bytes()).and_then(|()| init_existing(&manifest, profile));
    if result.is_err() {
        let _ = fs::remove_dir_all(root);
    }
    result
}

pub(crate) fn init(args: &[OsString]) -> io::Result<()> {
    let (manifest, profile) = match args {
        [flag, _, rest @ ..] if flag == "--manifest-path" => {
            (crate::install::manifest(&args[..2])?, profile_flag(rest)?)
        }
        [flag, _, rest @ ..] if flag == "--profile" => {
            (crate::install::manifest(rest)?, profile_flag(&args[..2])?)
        }
        [] => (Path::new("Cargo.toml"), None),
        _ => return Err(usage()),
    };
    init_path(manifest, profile)
}

fn init_path(path: &Path, profile: Option<Profile>) -> io::Result<()> {
    let path = env::current_dir()?.join(path);
    if path.file_name().and_then(|name| name.to_str()) != Some("Cargo.toml") {
        return Err(invalid("init expects an explicit Cargo.toml manifest"));
    }
    let root = cache::absolute_tree(path.parent().expect("manifest parent"), false)?;
    let path = root.join("Cargo.toml");
    if cache::exists(&path)? {
        return init_existing(&path, profile);
    }
    let source = skeleton(&root)?;
    create(&path, source.as_bytes())?;
    let result = init_existing(&path, profile);
    if result.is_err() && optional(&path)?.as_deref() == Some(source.as_bytes()) {
        fs::remove_file(path)?;
    }
    result
}

fn skeleton(root: &Path) -> io::Result<String> {
    let name = root
        .file_name()
        .and_then(|part| part.to_str())
        .filter(|part| build::label(part) && part.len() <= 64)
        .ok_or_else(|| {
            invalid("choose a Cargo package name (ASCII letters, digits, '-' or '_')")
        })?;
    Ok(format!(
        "[package]\nname = {name:?}\nversion = \"0.1.0\"\nedition = \"2021\"\n\n[workspace]\n"
    ))
}

fn init_existing(path: &Path, requested: Option<Profile>) -> io::Result<()> {
    let project = Project::open(path)?;
    let installed = crate::sdk::installed_root()?;
    let checkout = match &installed {
        Some(root) => root.clone(),
        None => build::workspace()?,
    };
    let mut manifest = Manifest::read(&project.manifest)?;
    let document = &mut manifest.document;
    let existing = Profile::configured(document)?;
    if let (Some(existing), Some(requested)) = (existing, requested) {
        if existing != requested {
            return Err(invalid(format!(
                "existing Prebind SDK profile is {}; requested {}",
                existing.name(),
                requested.name()
            )));
        }
    }
    let profile = existing.or(requested).unwrap_or_default();
    let sdk = checkout.join("crates").join(profile.package());
    if let Some(table) = edit::prebind_item(document, true)?.as_table_mut() {
        table.set_implicit(false);
    }
    let package = document["package"]
        .as_table_like()
        .expect("validated package");
    if !profile.aot()
        && package.get("build").is_some_and(|build| {
            build.as_str() != Some("build.rs") && build.as_bool() != Some(true)
        })
    {
        return Err(invalid(
            "existing package.build does not use build.rs; integrate Prebind manually",
        ));
    }
    if document.get("workspace").is_none() {
        let output = build::tool("cargo", "CARGO")
            .current_dir(&project.root)
            .args([
                "locate-project",
                "--workspace",
                "--message-format",
                "plain",
                "--manifest-path",
            ])
            .arg(&project.manifest)
            .output()?;
        if output.status.success() {
            let located = String::from_utf8(output.stdout).map_err(io::Error::other)?;
            if !Path::new(located.trim())
                .canonicalize()
                .is_ok_and(|file| file == project.manifest)
            {
                return Err(invalid(
                    "init requires a standalone Cargo package, not a workspace member",
                ));
            }
        }
        document.insert("workspace", Item::Table(Table::new()));
    }
    let sdk_metadata = edit::child(
        edit::child(
            document["package"]
                .as_table_like_mut()
                .expect("validated package"),
            "metadata",
            true,
        )?
        .as_table_like_mut()
        .expect("validated metadata"),
        "prebind-sdk",
        true,
    )?;
    if existing.is_none() {
        sdk_metadata
            .as_table_like_mut()
            .expect("validated Prebind SDK metadata")
            .insert("profile", value(profile.name()));
    }
    let tables: &[_] = if profile.aot() {
        &["dependencies"]
    } else {
        &["dependencies", "build-dependencies"]
    };
    for &table in tables {
        let deps = edit::child(document.as_table_mut(), table, true)?
            .as_table_like_mut()
            .expect("validated table");
        if let Some(dep) = deps.get("prebind") {
            let path = dep.get("path").and_then(Item::as_str);
            let compatible = path.is_some_and(|path| {
                project
                    .root
                    .join(path)
                    .canonicalize()
                    .is_ok_and(|path| path == sdk)
            }) && dep
                .get("package")
                .and_then(Item::as_str)
                .is_none_or(|name| name == profile.package())
                && (dep.get("default-features").and_then(Item::as_bool) == Some(false))
                    == (profile == Profile::Micro)
                && (profile != Profile::Micro
                    || dep
                        .get("features")
                        .and_then(Item::as_array)
                        .is_some_and(|features| {
                            let mut micro = false;
                            let mut fast_pin = false;
                            features.iter().all(|feature| match feature.as_str() {
                                Some("micro") if !micro => {
                                    micro = true;
                                    true
                                }
                                Some("fast-pin") if !fast_pin => {
                                    fast_pin = true;
                                    true
                                }
                                _ => false,
                            }) && micro
                        }))
                && dep.get("optional").and_then(Item::as_bool) != Some(true);
            if !compatible {
                return Err(invalid(format!(
                    "existing {table}.prebind conflicts with the local Prebind SDK"
                )));
            }
        } else {
            let mut dep = InlineTable::new();
            dep.insert("path", path_text(&sdk)?.into());
            if profile.aot() {
                dep.insert("package", profile.package().into());
            }
            if profile == Profile::Micro {
                dep.insert("default-features", false.into());
                dep.insert("features", ["micro"].into_iter().collect::<Array>().into());
            }
            deps.insert("prebind", value(dep));
        }
    }
    let mut files = Vec::new();
    let cargo_dir = project.root.join(".cargo");
    let legacy_config = cargo_dir.join("config");
    let mut config = cargo_dir.join("config.toml");
    if cache::exists(&legacy_config)? {
        if cache::exists(&config)? {
            return Err(invalid("both .cargo/config and .cargo/config.toml exist"));
        }
        config = legacy_config;
    }
    let config_original = optional(&config)?;
    let mut cargo_config = match config_original.as_deref() {
        Some(body) => std::str::from_utf8(body)
            .map_err(io::Error::other)?
            .parse::<DocumentMut>()
            .map_err(io::Error::other)?,
        None => DocumentMut::new(),
    };
    if installed.is_some() {
        if let Some(aliases) = cargo_config.get("alias") {
            let aliases = aliases
                .as_table_like()
                .ok_or_else(|| invalid("expected a Cargo alias table"))?;
            if aliases.contains_key("prebind") {
                return Err(invalid(
                    "existing Cargo alias 'prebind' conflicts with the installed SDK command",
                ));
            }
        }
    } else {
        let aliases = edit::child(cargo_config.as_table_mut(), "alias", true)?
            .as_table_like_mut()
            .expect("validated table");
        let builder = checkout.join("Cargo.toml");
        let nested = project.root.strip_prefix(&checkout).ok();
        let manifest_path = alias_manifest(&builder, nested)?;
        let args = [
            "run",
            "--offline",
            "--locked",
            "-j2",
            "-p",
            "prebind-builder",
            "--manifest-path",
            &manifest_path,
            "--",
        ];
        let command = nested.map(|_| args.join(" "));
        if let Some(alias) = aliases.get("prebind") {
            let owned = match &command {
                Some(command) => alias.as_str() == Some(command),
                None => alias.as_array().is_some_and(|array| {
                    array
                        .iter()
                        .map(|part| part.as_str())
                        .eq(args.into_iter().map(Some))
                }),
            };
            if !owned {
                return Err(invalid(
                    "existing Cargo alias 'prebind' conflicts; keep it or configure Prebind manually",
                ));
            }
        } else {
            let alias = match command {
                Some(command) => value(command),
                None => value(args.into_iter().collect::<Array>()),
            };
            aliases.insert("prebind", alias);
            files.push((
                config,
                config_original,
                cargo_config.to_string().into_bytes(),
            ));
        }
    }
    let build = project.root.join("build.rs");
    if !profile.aot() && optional(&build)?.is_none() {
        files.push((build, None, BUILD.as_bytes().to_vec()));
    }
    let main = project.root.join("src/main.rs");
    if !cache::exists(&main)?
        && !cache::exists(&project.root.join("src/lib.rs"))?
        && document.get("lib").is_none()
        && document.get("bin").is_none()
    {
        files.push((
            main,
            None,
            if profile.aot() { AOT_MAIN } else { MAIN }
                .as_bytes()
                .to_vec(),
        ));
    }
    let lock = project.root.join("Cargo.lock");
    let old_lock = optional(&lock)?;
    let old_manifest = manifest.original.clone();
    let updated_manifest = manifest.document.to_string();
    let mut written = Vec::new();
    let result = (|| {
        for (path, original, body) in &files {
            cache::absolute_tree(path.parent().expect("scaffold parent"), true)?;
            match original {
                Some(original) => edit::replace(path, original, body)?,
                None => create(path, body)?,
            }
            written.push((path, original, body));
        }
        manifest.save()?;
        let result = build::tool("cargo", "CARGO")
            .current_dir(&project.root)
            .args(["tree", "--offline", "--depth", "0", "--manifest-path"])
            .arg(&project.manifest)
            .output();
        match result {
            Ok(output) if output.status.success() => Ok(()),
            result => {
                let error = match result {
                    Ok(output) => invalid(format!(
                        "could not resolve Cargo.lock offline: {}",
                        String::from_utf8_lossy(&output.stderr).trim()
                    )),
                    Err(error) => error,
                };
                edit::replace(
                    &project.manifest,
                    updated_manifest.as_bytes(),
                    &old_manifest,
                )?;
                if let Some(actual) = optional(&lock)? {
                    match old_lock {
                        Some(old) if old != actual => edit::replace(&lock, &actual, &old)?,
                        None => fs::remove_file(&lock)?,
                        _ => {}
                    }
                }
                Err(error)
            }
        }
    })();
    if result.is_err() {
        for (path, original, body) in written.into_iter().rev() {
            match original {
                Some(original) => edit::replace(path, body, original)?,
                None if optional(path)?.as_deref() == Some(body) => fs::remove_file(path)?,
                None => {}
            }
        }
    }
    result?;
    println!("project={}", project.root.display());
    Ok(())
}

fn alias_manifest(builder: &Path, nested: Option<&Path>) -> io::Result<String> {
    let absolute = path_text(builder)?;
    match nested {
        Some(relative) if absolute.contains(char::is_whitespace) => Ok(format!(
            "{}Cargo.toml",
            "../".repeat(relative.components().count())
        )),
        _ => Ok(absolute.to_owned()),
    }
}

fn path_text(path: &Path) -> io::Result<&str> {
    path.to_str()
        .ok_or_else(|| invalid("expected a UTF-8 project path"))
}

pub(crate) fn optional(path: &Path) -> io::Result<Option<Vec<u8>>> {
    if cache::exists(path)? {
        cache::read_bounded(path, LIMIT).map(Some)
    } else {
        Ok(None)
    }
}

pub(crate) fn create(path: &Path, bytes: &[u8]) -> io::Result<()> {
    let parent = path.parent().expect("file parent");
    let mut temp = tempfile::NamedTempFile::new_in(parent)?;
    temp.write_all(bytes)?;
    temp.as_file().sync_all()?;
    temp.persist_noclobber(path).map_err(|error| error.error)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn whitespace_in_checkout_uses_relative_manifest_only_for_nested_projects() -> io::Result<()> {
        let checkout = Path::new("Prebind checkout").join("Cargo.toml");
        assert_eq!(
            alias_manifest(&checkout, Some(Path::new("target/desktop-app")))?,
            "../../Cargo.toml"
        );
        assert_eq!(alias_manifest(&checkout, None)?, path_text(&checkout)?);
        let checkout = Path::new("prebind-checkout").join("Cargo.toml");
        assert_eq!(
            alias_manifest(&checkout, Some(Path::new("target/desktop-app")))?,
            path_text(&checkout)?
        );
        Ok(())
    }
}
