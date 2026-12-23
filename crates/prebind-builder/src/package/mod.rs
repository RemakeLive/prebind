mod bundle;
mod inventory;
mod native;

use std::ffi::OsString;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use prebind::distribution::{self, Lock};

use crate::{build, cache, install, invalid};

use bundle::{Role, Stage};
use inventory::Metadata;

struct Options<'a> {
    release: bool,
    bin: Option<&'a str>,
    out: Option<&'a Path>,
    manifest: &'a Path,
}

fn options(mut args: &[OsString]) -> io::Result<Options<'_>> {
    let mut options = Options {
        release: false,
        bin: None,
        out: None,
        manifest: Path::new("Cargo.toml"),
    };
    let mut manifest = false;
    while !args.is_empty() {
        args = match args {
            [flag, rest @ ..] if flag == "--release" && !options.release => {
                options.release = true;
                rest
            }
            [flag, value, rest @ ..] if flag == "--bin" && options.bin.is_none() => {
                options.bin = Some(cache::word(value)?);
                rest
            }
            [flag, value, rest @ ..] if flag == "--out" && options.out.is_none() && !value.is_empty() => {
                options.out = Some(Path::new(value));
                rest
            }
            [flag, value, rest @ ..] if flag == "--manifest-path" && !manifest && !value.is_empty() => {
                options.manifest = Path::new(value);
                manifest = true;
                rest
            }
            _ => return Err(invalid("expected package [--release] [--bin NAME] [--out NEW_DIR] [--manifest-path Cargo.toml] or package verify DIR INDEX_SHA256")),
        };
    }
    Ok(options)
}

pub(crate) fn run(args: &[OsString]) -> io::Result<()> {
    if let [command, dir, pin] = args {
        if command == "verify" {
            let directory = std::env::current_dir()?.join(dir);
            let root = cache::absolute_tree(&directory, false)?;
            let index = bundle::verify(&root, cache::word(pin)?, distribution::TARGET)?;
            println!(
                "package=verified\ntarget={}\nfiles={}",
                index.target,
                index.files.len()
            );
            return Ok(());
        }
    }
    create(options(args)?)
}

fn create(options: Options<'_>) -> io::Result<()> {
    let host = install::current_host()?;
    if !matches!(std::env::consts::OS, "linux" | "windows") {
        return Err(invalid("packaging supports native Linux and Windows only"));
    }
    let project = install::Project::open(options.manifest)?;
    let metadata = Metadata::read(&project, &host)?;
    let bin = build::select_bin(&metadata.value, &project.manifest, options.bin)?;
    let app_name = format!("{bin}{}", std::env::consts::EXE_SUFFIX);
    bundle::path(&app_name)?;
    let resources = metadata.resources()?;
    let destination = match options.out {
        Some(path) => absolute_destination(&std::env::current_dir()?.join(path))?,
        None => build::ensure_tree(&project.root, &["dist"])?.join(bin),
    };
    match fs::symlink_metadata(&destination) {
        Ok(_) => {
            return Err(io::Error::new(
                io::ErrorKind::AlreadyExists,
                "package output already exists",
            ))
        }
        Err(error) if error.kind() == io::ErrorKind::NotFound => {}
        Err(error) => return Err(error),
    }
    let display = destination
        .to_str()
        .filter(|path| !path.contains(['\r', '\n']))
        .ok_or_else(|| invalid("output path cannot be represented in package report"))?;
    let before = install::ensure_open(&project, &host)?;
    if let Some(lock) = &before {
        bundle::managed(&project.root, lock)?;
    }
    let target_dir = build::ensure_tree(&project.root, &["target", "prebind-package"])?;
    let exe = build::compile(
        &project.manifest,
        &target_dir,
        &host,
        bin,
        build::Profile::Packaged(options.release),
    )?;
    let locked = install::check_open(&project, &host)?;
    if generation(before.as_ref()) != generation(locked.as_ref()) {
        return Err(invalid("installed generation changed during package build"));
    }
    metadata.verify_inputs()?;
    let parent = destination.parent().expect("absolute destination");
    let temporary = cache::private_temp(parent, ".prebind-package-")?;
    let bundled = locked
        .as_ref()
        .filter(|lock| !lock.index.entries.is_empty());
    let mut stage = Stage::new(temporary.path(), &host, generation(bundled));
    stage.copy(&exe, &app_name, Role::Application)?;
    if let Some(lock) = bundled {
        for (path, role) in bundle::managed(&project.root, lock)? {
            let source = distribution::asset(
                &project.root,
                Path::new(path.strip_prefix(".prebind/").expect("managed prefix")),
            )?;
            stage.copy(&source, &path, role)?;
        }
    }
    for path in resources {
        stage.copy(&project.root.join(&path), &path, Role::Resource)?;
    }
    let artifacts = inventory::artifacts(&stage, bundled)?;
    let (inventory, sbom) = metadata.documents(bin, &stage, &artifacts)?;
    stage.document("inventory.json", Role::Inventory, &inventory)?;
    stage.document("sbom.cdx.json", Role::Sbom, &sbom)?;
    let pin = stage.finish()?;
    bundle::verify(temporary.path(), &pin, &host)?;
    publish(temporary.path(), &destination)?;
    println!("package={display}\nindex_sha256={pin}\ntarget={host}");
    Ok(())
}

fn generation(lock: Option<&Lock>) -> Option<&str> {
    lock.map(|lock| lock.generation.as_str())
}

pub(crate) fn absolute_destination(path: &Path) -> io::Result<PathBuf> {
    let filename = path
        .file_name()
        .ok_or_else(|| invalid("expected a new output directory"))?;
    let parent = cache::absolute_tree(
        path.parent()
            .ok_or_else(|| invalid("missing output parent"))?,
        false,
    )?;
    Ok(parent.join(filename))
}

pub(crate) fn publish(source: &Path, destination: &Path) -> io::Result<()> {
    #[cfg(target_os = "linux")]
    {
        use rustix::fs::{renameat_with, RenameFlags, CWD};
        renameat_with(CWD, source, CWD, destination, RenameFlags::NOREPLACE)?;
        Ok(())
    }
    #[cfg(windows)]
    {
        // On Windows rename does not replace an existing destination directory.
        fs::rename(source, destination)
    }
    #[cfg(not(any(target_os = "linux", windows)))]
    {
        let _ = (source, destination);
        Err(invalid(
            "atomic no-replace publication is unavailable on this platform",
        ))
    }
}
