use std::collections::BTreeMap;
use std::ffi::OsString;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use prebind::distribution::{hash, valid_pin, TARGET};
use prebind::serde::{Deserialize, Serialize};

use crate::{build, cache, invalid, package, scaffold, usage};

const CRATES: [&str; 3] = ["prebind", "prebind-lite", "prebind-macros"];
const INVENTORY: &str = "sdk.json";
const MAX_SOURCE: usize = 1024 * 1024;
const MAX_FILES: usize = 256;

#[derive(Deserialize, Serialize)]
#[serde(crate = "prebind::serde", deny_unknown_fields)]
struct Inventory {
    format: u32,
    target: String,
    files: BTreeMap<String, String>,
}

fn executable_name() -> String {
    format!("bin/cargo-prebind{}", std::env::consts::EXE_SUFFIX)
}

pub(crate) fn installed_root() -> io::Result<Option<PathBuf>> {
    let exe = std::env::current_exe()?;
    if exe.file_stem().is_none_or(|name| name != "cargo-prebind") {
        return Ok(None);
    }
    let root = exe
        .parent()
        .filter(|bin| bin.file_name().is_some_and(|name| name == "bin"))
        .and_then(Path::parent)
        .ok_or_else(|| invalid("installed cargo-prebind must reside in SDK_ROOT/bin"))?;
    let root = cache::absolute_tree(root, false)?;
    verify_inventory(&root, &exe, None)?;
    Ok(Some(root))
}

pub(crate) fn run(args: &[OsString]) -> io::Result<()> {
    match args {
        [cmd, output] if cmd == "export" && !output.is_empty() => export(Path::new(output)),
        [cmd, input, pin] if cmd == "verify" && !input.is_empty() => {
            let root = cache::absolute_tree(&std::env::current_dir()?.join(input), false)?;
            verify_inventory(
                &root,
                &root.join(executable_name()),
                Some(cache::word(pin)?),
            )?;
            println!("sdk=verified\ntarget={TARGET}");
            Ok(())
        }
        [cmd, input, pin, output]
            if cmd == "install" && !input.is_empty() && !output.is_empty() =>
        {
            install(Path::new(input), cache::word(pin)?, Path::new(output))
        }
        _ => Err(usage()),
    }
}

fn verify_inventory(
    root: &Path,
    exe: &Path,
    pin: Option<&str>,
) -> io::Result<(Inventory, Vec<u8>)> {
    let raw = cache::read_bounded(&root.join(INVENTORY), MAX_SOURCE)?;
    if pin.is_some_and(|pin| !valid_pin(pin) || !hash(&raw).eq_ignore_ascii_case(pin)) {
        return Err(invalid("SDK index SHA-256 mismatch"));
    }
    let expected: Inventory = prebind::serde_json::from_slice(&raw)?;
    if expected.format != 1 || expected.target != TARGET {
        return Err(invalid("unsupported SDK inventory format or target"));
    }
    if expected.files != inventory(root, exe)?.files {
        return Err(invalid("Prebind SDK files differ from sdk.json"));
    }
    Ok((expected, raw))
}

fn new_destination(output: &Path) -> io::Result<PathBuf> {
    let destination = package::absolute_destination(&std::env::current_dir()?.join(output))?;
    if cache::exists(&destination)? {
        return Err(io::Error::new(
            io::ErrorKind::AlreadyExists,
            "SDK output already exists",
        ));
    }
    Ok(destination)
}

fn stage(destination: &Path) -> io::Result<tempfile::TempDir> {
    cache::private_temp(
        destination.parent().expect("absolute destination"),
        ".prebind-sdk-",
    )
}

fn publish(stage: &Path, destination: &Path, body: &[u8]) -> io::Result<()> {
    package::publish(stage, destination)?;
    println!("sdk={}\nindex_sha256={}", destination.display(), hash(body));
    Ok(())
}

fn export(output: &Path) -> io::Result<()> {
    let destination = new_destination(output)?;
    let root = match installed_root()? {
        Some(root) => root,
        None => build::workspace()?,
    };
    let exe = build::regular_file(&std::env::current_exe()?)?;
    let stage = stage(&destination)?;
    let bin = stage.path().join(executable_name());
    fs::create_dir(bin.parent().expect("bin parent"))?;
    if fs::metadata(&exe)?.len() > cache::MAX_EXE {
        return Err(invalid("SDK executable exceeds 128 MiB"));
    }
    build::copy_pinned(&exe, &bin, &prebind::digest(&exe)?)?;
    for path in sources(&root)? {
        let destination = stage.path().join(&path);
        fs::create_dir_all(destination.parent().expect("source parent"))?;
        scaffold::create(&destination, &read_source(&root, &path)?)?;
    }
    let index = inventory(stage.path(), &bin)?;
    let body = prebind::serde_json::to_vec_pretty(&index)?;
    scaffold::create(&stage.path().join(INVENTORY), &body)?;
    publish(stage.path(), &destination, &body)
}

fn install(input: &Path, pin: &str, output: &Path) -> io::Result<()> {
    let root = cache::absolute_tree(&std::env::current_dir()?.join(input), false)?;
    let destination = new_destination(output)?;
    let executable = executable_name();
    let (index, body) = verify_inventory(&root, &root.join(&executable), Some(pin))?;
    let stage = stage(&destination)?;
    for (path, digest) in index.files {
        let destination = stage.path().join(&path);
        fs::create_dir_all(destination.parent().expect("inventory file parent"))?;
        if path == executable {
            let source = build::regular_file(&root.join(&path))?;
            if fs::metadata(&source)?.len() > cache::MAX_EXE {
                return Err(invalid("SDK executable exceeds 128 MiB"));
            }
            build::copy_pinned(&source, &destination, &digest)?;
        } else {
            let source = read_source(&root, &path)?;
            if hash(&source) != digest {
                return Err(invalid("SDK source digest mismatch while staging"));
            }
            scaffold::create(&destination, &source)?;
        }
    }
    scaffold::create(&stage.path().join(INVENTORY), &body)?;
    verify_inventory(stage.path(), &stage.path().join(&executable), Some(pin))?;
    publish(stage.path(), &destination, &body)
}

fn inventory(root: &Path, exe: &Path) -> io::Result<Inventory> {
    let exe = build::regular_file(exe)?;
    if fs::metadata(&exe)?.len() > cache::MAX_EXE {
        return Err(invalid("SDK executable exceeds 128 MiB"));
    }
    let mut files = BTreeMap::from([(executable_name(), prebind::digest(&exe)?)]);
    for path in sources(root)? {
        let digest = hash(&read_source(root, &path)?);
        files.insert(path, digest);
    }
    Ok(Inventory {
        format: 1,
        target: TARGET.into(),
        files,
    })
}

fn read_source(root: &Path, path: &str) -> io::Result<Vec<u8>> {
    cache::read_bounded(&root.join(path), MAX_SOURCE)
        .map_err(|error| io::Error::new(error.kind(), format!("SDK source {path}: {error}")))
}

fn sources(root: &Path) -> io::Result<Vec<String>> {
    let mut paths = Vec::new();
    for name in CRATES {
        let base = format!("crates/{name}");
        paths.push(format!("{base}/Cargo.toml"));
        let script = format!("{base}/build.rs");
        if name == "prebind" || cache::exists(&root.join(&script))? {
            paths.push(script);
        }
        walk(root, &format!("{base}/src"), 0, &mut paths)?;
        build::regular_file(&root.join(format!("{base}/src/lib.rs")))?;
    }
    paths.sort_unstable();
    Ok(paths)
}

fn walk(root: &Path, relative: &str, depth: usize, paths: &mut Vec<String>) -> io::Result<()> {
    if depth > 16 {
        return Err(invalid("SDK source tree exceeds depth limit"));
    }
    for entry in fs::read_dir(cache::absolute_tree(&root.join(relative), false)?)? {
        let entry = entry?;
        let name = entry
            .file_name()
            .into_string()
            .map_err(|_| invalid("SDK source filename must be UTF-8"))?;
        let path = format!("{relative}/{name}");
        let info = fs::symlink_metadata(entry.path())?;
        if build::symlink(&info) {
            return Err(invalid("SDK source tree contains a symlink"));
        }
        if info.is_dir() {
            walk(root, &path, depth + 1, paths)?;
        } else if info.is_file() && paths.len() < MAX_FILES {
            paths.push(path);
        } else {
            return Err(invalid("invalid or oversized SDK source tree"));
        }
    }
    Ok(())
}
