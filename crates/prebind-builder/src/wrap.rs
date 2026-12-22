mod rustdoc;

use std::collections::{BTreeMap, BTreeSet};
use std::ffi::OsString;
use std::fs::{self, File};
use std::io::{self, Read, Write};
use std::path::{Component, Path, PathBuf};
use std::process::Stdio;

use prebind::serde_json::{self, Value};
use prebind_codegen::{WrapOptions, Wrapped};
use toml_edit::{value, Array, DocumentMut, InlineTable, Item, Table};

use crate::{build, cache, invalid};

const MAX_METADATA: usize = 16 * 1024 * 1024;
const CRATES_IO: &str = "registry+https://github.com/rust-lang/crates.io-index";

struct Options<'a> {
    requested: &'a str,
    manifest: Option<&'a Path>,
    out: Option<&'a Path>,
    features: Option<&'a str>,
    contract_name: Option<&'a str>,
    specialize: BTreeMap<String, String>,
    adapters: WrapOptions,
    analyze: bool,
    rustdoc: Option<&'a Path>,
}

impl<'a> Options<'a> {
    fn parse(args: &'a [OsString]) -> io::Result<Self> {
        let analyze = args.first().is_some_and(|arg| arg == "analyze");
        let args = if analyze { &args[1..] } else { args };
        let [requested, rest @ ..] = args else {
            return Err(options_error());
        };
        let mut rest = rest;
        let mut values = Self {
            requested: cache::word(requested)?,
            manifest: None,
            out: None,
            features: None,
            contract_name: None,
            specialize: BTreeMap::new(),
            adapters: WrapOptions::default(),
            analyze,
            rustdoc: None,
        };
        while let [flag, arg, remainder @ ..] = rest {
            if arg.is_empty() {
                return Err(options_error());
            }
            match flag.to_str() {
                Some("--out") if !analyze && values.out.is_none() => {
                    values.out = Some(Path::new(arg))
                }
                Some("--rustdoc-json") if analyze && values.rustdoc.is_none() => {
                    values.rustdoc = Some(Path::new(arg))
                }
                Some("--manifest-path") if values.manifest.is_none() => {
                    values.manifest = Some(Path::new(arg))
                }
                Some("--features") if values.features.is_none() => {
                    let features = cache::word(arg)?;
                    feature_names(features)?;
                    values.features = Some(features);
                }
                Some("--contract-name") if values.contract_name.is_none() => {
                    let name = cache::word(arg)?;
                    crate::install::module_name(name)?;
                    values.contract_name = Some(name);
                }
                Some("--specialize") if values.specialize.len() < 64 => {
                    let (name, ty) = cache::word(arg)?
                        .split_once('=')
                        .ok_or_else(options_error)?;
                    if name.is_empty()
                        || name.len() > 256
                        || ty.trim().is_empty()
                        || ty.len() > 512
                        || values
                            .specialize
                            .insert(name.to_owned(), ty.trim().to_owned())
                            .is_some()
                    {
                        return Err(options_error());
                    }
                }
                Some(flag @ ("--async" | "--stream" | "--events")) => {
                    let selected = match flag {
                        "--async" => &mut values.adapters.async_functions,
                        "--stream" => &mut values.adapters.streams,
                        _ => &mut values.adapters.events,
                    };
                    let path = cache::word(arg)?;
                    if selected.len() >= 64
                        || path.trim().is_empty()
                        || path.len() > 256
                        || !selected.insert(path.to_owned())
                    {
                        return Err(options_error());
                    }
                }
                _ => return Err(options_error()),
            }
            rest = remainder;
        }
        if !rest.is_empty() {
            return Err(options_error());
        }
        Ok(values)
    }
}

fn options_error() -> io::Error {
    invalid("expected wrap [analyze] CRATE_OR_MANIFEST [--manifest-path Cargo.toml] [--features a,b] [--contract-name MODULE] [--async PATH] [--stream PATH] [--events PATH] [--specialize function=TYPE]; --out only for wrap, --rustdoc-json only for analyze; --contract-name and adapters require an explicit local manifest")
}

fn feature_names(features: &str) -> io::Result<BTreeSet<&str>> {
    let mut seen = BTreeSet::new();
    for name in features.split(',') {
        if seen.len() == 16
            || name.is_empty()
            || name.len() > 64
            || !name
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_'))
            || !seen.insert(name)
        {
            return Err(invalid("expected 1–16 distinct simple Cargo feature names"));
        }
    }
    Ok(seen)
}

pub(crate) fn run(args: &[OsString]) -> io::Result<()> {
    let args = Options::parse(args)?;
    let checkout = build::workspace()?;
    let cwd = std::env::current_dir()?;
    let requested = Path::new(args.requested);
    let local = requested
        .file_name()
        .is_some_and(|name| name == "Cargo.toml");
    if (!local
        && (!build::label(args.requested)
            || args.features.is_some()
            || args.contract_name.is_some()
            || !args.adapters.async_functions.is_empty()
            || !args.adapters.streams.is_empty()
            || !args.adapters.events.is_empty()))
        || (local && args.manifest.is_some())
    {
        return Err(options_error());
    }
    let manifest = match (local, args.requested, args.manifest) {
        (true, _, _) => cwd.join(requested),
        (false, "regex", None) => checkout.join("examples/resources/provider/Cargo.toml"),
        (false, _, explicit) => cwd.join(explicit.unwrap_or(Path::new("Cargo.toml"))),
    };
    let manifest = regular_manifest(&manifest)?;
    let meta = metadata(&checkout, &manifest, args.features)?;
    let package = source(
        &meta,
        &manifest,
        if local { None } else { Some(args.requested) },
    )?;
    if let Some(requested) = args.features {
        if !feature_names(requested)?
            .iter()
            .all(|name| package.features.contains(name))
        {
            return Err(invalid(
                "requested feature missing from resolved local Cargo package",
            ));
        }
    }
    let wrapped = if !local && args.requested == "regex" {
        if package.name != "regex"
            || package.registry != Some(CRATES_IO)
            || !args.specialize.is_empty()
        {
            return Err(invalid("the reviewed regex adapter requires the locked crates.io package without specializations"));
        }
        prebind_codegen::wrap_regex(&package.root, &package.library, package.version)?
    } else if local {
        prebind_codegen::wrap_rust_with_options(
            &package.root,
            &package.library,
            args.contract_name.unwrap_or(package.name),
            package.version,
            &args.specialize,
            &package.features,
            &args.adapters,
        )?
    } else {
        prebind_codegen::wrap_rust(
            &package.root,
            &package.library,
            package.name,
            package.version,
            &args.specialize,
        )?
    };
    if args.analyze {
        let rustdoc = args
            .rustdoc
            .map(|path| {
                rustdoc::analyze(
                    &cwd.join(path),
                    package.library_name,
                    package.version,
                    &wrapped.free_functions,
                )
            })
            .transpose()?;
        let mut features = package.features.clone();
        features.sort_unstable();
        features.dedup();
        let mut report = prebind::json!({
            "format": 1,
            "package": package.name,
            "version": package.version,
            "features": features,
            "methods": wrapped.artifact.methods.iter().map(|item| &item.name).collect::<Vec<_>>(),
            "resources": wrapped.artifact.resources.iter().map(|item| &item.name).collect::<Vec<_>>(),
            "types": wrapped.artifact.types.iter().map(|item| &item.name).collect::<Vec<_>>(),
            "items": wrapped.compatibility,
            "rustdoc": rustdoc,
        });
        if let Some(name) = args.contract_name {
            report["contract_name"] = Value::from(name);
        }
        let mut out = io::stdout().lock();
        serde_json::to_writer_pretty(&mut out, &report)?;
        return writeln!(out);
    }
    let default = PathBuf::from(format!("{}-prebind", package.name));
    let out = cwd.join(args.out.unwrap_or(&default));
    let parent = cache::absolute_tree(out.parent().ok_or_else(options_error)?, false)?;
    let out = parent.join(out.file_name().ok_or_else(options_error)?);
    let files = files(
        &checkout,
        &package,
        wrapped,
        &args.adapters,
        args.contract_name,
    )?;
    let directory = fs::DirBuilder::new();
    #[cfg(unix)]
    let directory = {
        use std::os::unix::fs::DirBuilderExt;
        let mut directory = directory;
        directory.mode(0o700);
        directory
    };
    directory.create(&out)?;
    let result: io::Result<()> = (|| {
        for (name, bytes) in files {
            let path = out.join(name);
            let mut file = File::options().write(true).create_new(true).open(&path)?;
            file.write_all(&bytes)?;
        }
        Ok(())
    })();
    if result.is_err() {
        let _ = fs::remove_dir_all(&out);
    }
    result?;
    println!(
        "wrapped={}\nversion={}\nout={}",
        package.name,
        package.version,
        out.display()
    );
    if let Some(name) = args.contract_name {
        println!("contract_name={name}");
    }
    println!("Review compatibility.json and the generated adapter before building. No source code was executed.");
    Ok(())
}

fn regular_manifest(path: &Path) -> io::Result<PathBuf> {
    if path.file_name().is_none_or(|name| name != "Cargo.toml") {
        return Err(invalid("expected an explicit Cargo.toml path"));
    }
    let parent = cache::absolute_tree(path.parent().ok_or_else(options_error)?, false)?;
    build::regular_file(&parent.join("Cargo.toml"))
}

fn metadata(checkout: &Path, manifest: &Path, features: Option<&str>) -> io::Result<Value> {
    let mut command = build::tool("cargo", "CARGO");
    command
        .current_dir(checkout)
        .env("RUSTC_WRAPPER", "")
        .env("RUSTC_WORKSPACE_WRAPPER", "")
        .args([
            "metadata",
            "--format-version",
            "1",
            "--locked",
            "--offline",
            "--manifest-path",
        ])
        .arg(manifest)
        .arg("--filter-platform")
        .arg(build::host()?);
    if let Some(features) = features {
        command.args(["--features", features]);
    }
    let mut child = command
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .spawn()?;
    let mut bytes = Vec::new();
    let result = child
        .stdout
        .take()
        .expect("piped metadata")
        .take(MAX_METADATA as u64 + 1)
        .read_to_end(&mut bytes);
    if result.is_err() || bytes.len() > MAX_METADATA {
        let _ = child.kill();
        let _ = child.wait();
        result?;
        return Err(invalid("locked Cargo metadata exceeds size limit"));
    }
    if !child.wait()?.success() {
        return Err(invalid("offline locked Cargo metadata failed; resolve the project's Cargo.lock and pre-cache dependencies explicitly"));
    }
    Ok(serde_json::from_slice(&bytes)?)
}

struct Package<'a> {
    name: &'a str,
    version: &'a str,
    registry: Option<&'a str>,
    root: PathBuf,
    library: PathBuf,
    library_name: &'a str,
    features: Vec<&'a str>,
}

fn source<'a>(meta: &'a Value, manifest: &Path, name: Option<&str>) -> io::Result<Package<'a>> {
    fn string(value: &Value) -> io::Result<&str> {
        value
            .as_str()
            .ok_or_else(|| invalid("invalid locked Cargo metadata"))
    }
    let packages = meta["packages"]
        .as_array()
        .ok_or_else(|| invalid("missing locked package list"))?;
    let root = packages
        .iter()
        .find(|package| {
            package["manifest_path"]
                .as_str()
                .map(Path::new)
                .is_some_and(|path| {
                    path == manifest || path.canonicalize().is_ok_and(|path| path == manifest)
                })
        })
        .ok_or_else(|| invalid("expected a package manifest, not a virtual workspace"))?;
    let graph = meta["resolve"]["nodes"]
        .as_array()
        .ok_or_else(|| invalid("missing locked Cargo resolve graph"))?;
    let node = |pkg| {
        graph
            .iter()
            .find(|node| node["id"].as_str() == Some(pkg))
            .ok_or_else(|| invalid("missing selected package in resolve graph"))
    };
    let selected = if let Some(name) = name {
        let alias = name.replace('-', "_");
        let dependencies = node(string(&root["id"])?)?["deps"]
            .as_array()
            .ok_or_else(|| invalid("missing direct dependency list"))?;
        let mut matching = Vec::new();
        for dependency in dependencies.iter().filter(|dep| {
            dep["dep_kinds"]
                .as_array()
                .is_some_and(|kinds| kinds.iter().any(|kind| kind["kind"].is_null()))
        }) {
            let pkg = packages
                .iter()
                .find(|package| package["id"] == dependency["pkg"])
                .ok_or_else(|| invalid("unresolved Cargo dependency"))?;
            if (pkg["name"].as_str() == Some(name)
                || dependency["name"].as_str() == Some(alias.as_str()))
                && !matching.contains(&pkg)
            {
                matching.push(pkg);
            }
        }
        match matching.as_slice() {
            [selected] => *selected,
            _ => {
                return Err(invalid(
                    "name must identify one locked, enabled direct dependency",
                ))
            }
        }
    } else {
        root
    };
    let registry = selected["source"].as_str();
    if registry.is_some_and(|source| source != CRATES_IO) {
        return Err(invalid(
            "only local and crates.io Cargo sources are supported",
        ));
    }
    let name = string(&selected["name"])?;
    if !build::label(name) || name.len() > 80 {
        return Err(invalid("unsupported Cargo package name"));
    }
    let version = string(&selected["version"])?;
    let selected_manifest = regular_manifest(Path::new(string(&selected["manifest_path"])?))?;
    let targets = selected["targets"]
        .as_array()
        .ok_or_else(|| invalid("missing Cargo targets"))?;
    let mut libraries = targets.iter().filter(|target| {
        target["kind"].as_array().is_some_and(|kinds| {
            kinds
                .iter()
                .any(|kind| matches!(kind.as_str(), Some("lib" | "rlib")))
        })
    });
    let library = libraries
        .next()
        .filter(|_| libraries.next().is_none())
        .ok_or_else(|| invalid("expected one ordinary Rust library target"))?;
    let library_name = string(&library["name"])?;
    let library = Path::new(string(&library["src_path"])?);
    if !library.is_absolute()
        || library
            .components()
            .any(|part| matches!(part, Component::ParentDir | Component::CurDir))
    {
        return Err(invalid("unsafe library source path in Cargo metadata"));
    }
    let library = build::regular_file(library)?;
    let features = node(string(&selected["id"])?)?["features"]
        .as_array()
        .ok_or_else(|| invalid("missing resolved Cargo features"))?
        .iter()
        .map(string)
        .collect::<io::Result<Vec<_>>>()?;
    Ok(Package {
        name,
        version,
        registry,
        root: selected_manifest
            .parent()
            .expect("manifest parent")
            .to_owned(),
        library,
        library_name,
        features,
    })
}

fn files(
    checkout: &Path,
    package: &Package<'_>,
    mut wrapped: Wrapped,
    adapters: &WrapOptions,
    contract_name: Option<&str>,
) -> io::Result<Vec<(&'static str, Vec<u8>)>> {
    let name = format!("{}-prebind", package.name);
    let path = |path: &Path| {
        path.to_str()
            .map(str::to_owned)
            .ok_or_else(|| invalid("non-UTF-8 dependency path"))
    };
    let mut cargo = DocumentMut::new();
    cargo["package"]["name"] = value(&name);
    cargo["package"]["version"] = value("0.1.0");
    cargo["package"]["edition"] = value("2021");
    cargo["package"]["publish"] = value(false);
    cargo["workspace"] = Item::Table(Table::new());
    let mut bin = Table::new();
    bin.insert("name", value(&name));
    bin.insert("path", value("provider.rs"));
    cargo["bin"] = Item::ArrayOfTables([bin].into_iter().collect());
    let mut table = InlineTable::new();
    table.insert("path", path(&checkout.join("crates/prebind"))?.into());
    cargo["dependencies"]["prebind"] = value(table);
    if !wrapped.artifact.resources.is_empty() {
        let mut dep = InlineTable::new();
        dep.insert(
            "path",
            path(&checkout.join("crates/prebind-resources"))?.into(),
        );
        cargo["dependencies"]["prebind-resources"] = value(dep);
    }
    let mut original = InlineTable::new();
    original.insert("package", package.name.into());
    original.insert("version", format!("={}", package.version).into());
    if package.registry.is_none() {
        original.insert("path", path(&package.root)?.into());
    }
    original.insert("default-features", false.into());
    let mut features = package.features.clone();
    features.sort_unstable();
    features.dedup();
    original.insert(
        "features",
        features.iter().copied().collect::<Array>().into(),
    );
    cargo["dependencies"]["prebind_wrap_source"] = value(original);
    let mut catalog = DocumentMut::new();
    catalog["source"]["name"] = value(package.name);
    if let Some(name) = contract_name {
        catalog["source"]["contract_name"] = value(name);
    }
    catalog["source"]["version"] = value(package.version);
    catalog["source"]["features"] = value(features.into_iter().collect::<Array>());
    if !adapters.async_functions.is_empty() {
        let mut tokio = InlineTable::new();
        tokio.insert("package", "tokio".into());
        tokio.insert("version", "=1.54.2".into());
        tokio.insert("default-features", false.into());
        tokio.insert(
            "features",
            ["rt", "time", "net"].into_iter().collect::<Array>().into(),
        );
        cargo["dependencies"]["prebind_wrap_tokio"] = value(tokio);
    }
    for (kind, paths) in [
        ("async", &adapters.async_functions),
        ("streams", &adapters.streams),
        ("events", &adapters.events),
    ] {
        if !paths.is_empty() {
            catalog["source"][kind] = value(paths.iter().map(String::as_str).collect::<Array>());
        }
    }
    catalog["source"]["identity"] = value(
        package
            .registry
            .map(str::to_owned)
            .map_or_else(|| path(&package.root), Ok)?,
    );
    catalog["source"]["contract"] = value("contract.json");
    let instructions = format!(
        "# Inspect this wrapper before building\n\n\
        Review `compatibility.json`, `provider.rs`, the original source and dependencies. \
        Building later may execute the original crate's build scripts and procedural macros. \
        `Prebind.toml` records provenance only; it does not authorize provider or contract pins.\n\n\
        ```sh\ncargo generate-lockfile --offline\ncargo build --locked --offline -j2\n\
        # Review the result and authorize its executable pin separately.\n\
        cargo prebind test contract.json target/debug/{name} SHA256\n```\n"
    );
    if wrapped.artifact.methods.is_empty() {
        wrapped.compatibility.push(prebind_codegen::Compatibility {
            item: package.name.into(),
            classification: "unsupported",
            reason: "no compatible calls found; review before use".into(),
        });
    }
    let mut contract = serde_json::to_vec_pretty(&wrapped.artifact)?;
    contract.push(b'\n');
    let mut compatibility = serde_json::to_vec_pretty(&wrapped.compatibility)?;
    compatibility.push(b'\n');
    let bound = prebind::distribution::MAX_SOURCE;
    let files = vec![
        ("Cargo.toml", cargo.to_string().into_bytes()),
        ("Prebind.toml", catalog.to_string().into_bytes()),
        ("contract.json", contract),
        ("provider.rs", wrapped.provider.into_bytes()),
        ("client.rs", wrapped.artifact.generate()?.into_bytes()),
        (
            "client-lite.rs",
            wrapped.artifact.generate_lite()?.into_bytes(),
        ),
        ("compatibility.json", compatibility),
        ("README.md", instructions.into_bytes()),
    ];
    if files.iter().any(|(_, bytes)| bytes.len() > bound)
        || files[2].1.len() > prebind_codegen::MAX_INPUT
    {
        return Err(invalid("generated wrapper exceeds file size limits"));
    }
    Ok(files)
}
