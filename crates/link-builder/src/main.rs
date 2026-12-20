#![forbid(unsafe_code)]

use std::env;
use std::ffi::OsString;
use std::fs::{self, File};
use std::io::{self, BufRead, BufReader, ErrorKind, Seek};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use serde_json::Value;
use sha2::{Digest, Sha256};

fn main() -> io::Result<()> {
    let args: Vec<_> = env::args_os().skip(1).collect();
    match args.as_slice() {
        [cmd, args @ ..] if cmd == "build" => {
            let (target, manifest) = build_args(args)?;
            build(target, manifest)
        }
        [cmd, path, pin] if cmd == "verify" => {
            let pin = pin
                .to_str()
                .filter(|pin| valid_pin(pin))
                .ok_or_else(usage)?;
            let check = digest(Path::new(path))?;
            if !check.eq_ignore_ascii_case(pin) {
                return Err(io::Error::new(
                    ErrorKind::PermissionDenied,
                    "artifact SHA-256 pin mismatch",
                ));
            }
            println!("sha256={check}");
            Ok(())
        }
        _ => Err(usage()),
    }
}

fn usage() -> io::Error {
    io::Error::new(
        ErrorKind::InvalidInput,
        "usage: link-builder build [target-triple] [--manifest-path PATH] | verify PATH SHA256",
    )
}

fn build_args(args: &[OsString]) -> io::Result<(Option<&str>, Option<&Path>)> {
    let (target, manifest) = match args {
        [] => (None, None),
        [flag, path] if flag == "--manifest-path" => (None, Some(Path::new(path))),
        [target] => (Some(target), None),
        [target, flag, path] if flag == "--manifest-path" => (Some(target), Some(Path::new(path))),
        _ => return Err(usage()),
    };
    let target = target
        .map(|target| {
            target
                .to_str()
                .filter(|target| {
                    target.starts_with(|c: char| c.is_ascii_alphanumeric())
                        && target
                            .bytes()
                            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
                })
                .ok_or_else(usage)
        })
        .transpose()?;
    if manifest.is_some_and(|p| p.as_os_str().is_empty()) {
        return Err(usage());
    }
    Ok((target, manifest))
}

fn valid_pin(pin: &str) -> bool {
    pin.len() == 64 && pin.bytes().all(|byte| byte.is_ascii_hexdigit())
}

fn tool(name: &str, key: &str) -> Command {
    if let Some(toolchain) = env::var_os("RUSTUP_TOOLCHAIN") {
        let mut cmd = Command::new("rustup");
        cmd.arg("run").arg(toolchain).arg(name);
        cmd
    } else {
        Command::new(env::var_os(key).unwrap_or_else(|| name.into()))
    }
}

fn rustc(args: &[&str]) -> io::Result<String> {
    let output = tool("rustc", "RUSTC").args(args).output()?;
    if !output.status.success() {
        return Err(io::Error::other(format!(
            "rustc {} failed: {}",
            args.join(" "),
            String::from_utf8_lossy(&output.stderr)
        )));
    }
    String::from_utf8(output.stdout).map_err(|err| io::Error::new(ErrorKind::InvalidData, err))
}

fn build(target: Option<&str>, custom_manifest: Option<&Path>) -> io::Result<()> {
    let host;
    let target = match target {
        Some(target) => target,
        None => {
            host = rustc(&["-vV"])?;
            host.lines()
                .find_map(|line| line.strip_prefix("host: "))
                .ok_or_else(|| io::Error::other("rustc did not report a host target"))?
        }
    };
    let cfg = rustc(&["--print", "cfg", "--target", target])?;
    let has = |flag| cfg.lines().any(|line| line == flag);
    let root = Path::new(env!("CARGO_MANIFEST_DIR"))
        .ancestors()
        .nth(2)
        .expect("builder resides under crates/link-builder")
        .canonicalize()?;
    let (manifest, lib, target_dir) = if let Some(manifest) = custom_manifest {
        let manifest = manifest.canonicalize()?;
        let lib = custom_library(&manifest)?;
        let dir = root.join("target/providers").join(&lib);
        (manifest, lib, dir)
    } else {
        (
            root.join("crates/link-provider/Cargo.toml"),
            "link_provider".to_owned(),
            root.join("target"),
        )
    };
    let (source, staged) = if has("target_os=\"windows\"") {
        let dll = format!("{lib}.dll");
        (dll.clone(), dll)
    } else if has("target_os=\"linux\"") {
        (format!("lib{lib}.so"), format!("{lib}.so"))
    } else {
        return Err(io::Error::new(
            ErrorKind::Unsupported,
            "only Linux and Windows targets are supported",
        ));
    };

    let mut cargo = tool("cargo", "CARGO");
    cargo.env("CARGO_TARGET_DIR", &target_dir).args([
        "build",
        "--locked",
        "--release",
        "-j2",
        "--target",
        target,
        "--message-format=json-render-diagnostics",
    ]);
    if custom_manifest.is_some() {
        cargo
            .current_dir(manifest.parent().expect("absolute manifest path"))
            .arg("--manifest-path")
            .arg(&manifest)
            .arg("--lib");
    } else {
        cargo.current_dir(&root).args(["-p", "link-provider"]);
    }
    if has("target_env=\"musl\"") {
        if let Some(mut flags) =
            env::var_os("CARGO_ENCODED_RUSTFLAGS").filter(|flags| !flags.is_empty())
        {
            flags.push("\x1f-C\x1ftarget-feature=-crt-static");
            cargo.env("CARGO_ENCODED_RUSTFLAGS", flags);
        } else {
            let mut flags = env::var_os("RUSTFLAGS").unwrap_or_default();
            flags.push(" -C target-feature=-crt-static");
            cargo.env("RUSTFLAGS", flags);
        }
    }
    let expected = target_dir.join(target).join("release").join(&source);
    let mut child = cargo.stdout(Stdio::piped()).spawn()?;
    let artifact = cargo_artifact(
        BufReader::new(child.stdout.take().expect("piped Cargo stdout")),
        &manifest,
        &lib,
        &expected,
    );
    let status = child.wait()?;
    if !status.success() {
        return Err(io::Error::other(format!(
            "provider build for {target} failed: {status}"
        )));
    }

    let src = artifact?;
    if src.canonicalize()?
        != target_dir
            .canonicalize()?
            .join(target)
            .join("release")
            .join(source)
        || !fs::symlink_metadata(&src)?.is_file()
    {
        return Err(io::Error::new(
            ErrorKind::InvalidData,
            "unexpected Cargo artifact path",
        ));
    }
    let (dst, hash) = stage(&src, &root.join("dist").join(target), &staged)?;
    println!("artifact={}", dst.display());
    println!("sha256={hash}");
    println!("abi=v1");
    println!("target={target}");
    println!("size={}", fs::metadata(dst)?.len());
    Ok(())
}

fn custom_library(manifest: &Path) -> io::Result<String> {
    let output = tool("cargo", "CARGO")
        .current_dir(manifest.parent().expect("absolute manifest path"))
        .args([
            "metadata",
            "--format-version=1",
            "--no-deps",
            "--locked",
            "--manifest-path",
        ])
        .arg(manifest)
        .stderr(Stdio::inherit())
        .output()?;
    if !output.status.success() {
        return Err(io::Error::other(format!(
            "Cargo metadata failed: {}",
            output.status
        )));
    }
    let metadata = serde_json::from_slice(&output.stdout)?;
    library_from_metadata(&metadata, manifest)
}

fn library_from_metadata(metadata: &Value, manifest: &Path) -> io::Result<String> {
    let mut libraries = metadata["packages"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|package| same_path(&package["manifest_path"], manifest))
        .flat_map(|package| package["targets"].as_array().into_iter().flatten())
        .filter(|target| is_cdylib(target));
    let library = libraries.next().and_then(|target| target["name"].as_str());
    let Some(name) = library.filter(|name| {
        !name.is_empty()
            && name
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
    }) else {
        return Err(io::Error::new(
            ErrorKind::InvalidInput,
            "manifest must name a package with a cdylib target",
        ));
    };
    if libraries.next().is_some() {
        return Err(io::Error::new(
            ErrorKind::InvalidInput,
            "manifest must have exactly one cdylib target",
        ));
    }
    Ok(name.replace('-', "_"))
}

fn same_path(value: &Value, expected: &Path) -> bool {
    value.as_str().map(Path::new).is_some_and(|path| {
        path.is_absolute() && (path == expected || path.canonicalize().is_ok_and(|p| p == expected))
    })
}

fn is_cdylib(target: &Value) -> bool {
    ["crate_types", "kind"].iter().all(|field| {
        target[field]
            .as_array()
            .is_some_and(|types| types.iter().any(|kind| kind == "cdylib"))
    })
}

fn cargo_artifact(
    stdout: impl BufRead,
    provider_manifest: &Path,
    library: &str,
    expected: &Path,
) -> io::Result<PathBuf> {
    let mut artifact = None;
    for line in stdout.lines() {
        let line = line?;
        let Ok(message) = serde_json::from_str::<Value>(&line) else {
            eprintln!("{line}");
            continue;
        };
        match message["reason"].as_str() {
            Some("compiler-message") => {
                if let Some(rendered) = message["message"]["rendered"].as_str() {
                    eprint!("{rendered}");
                }
            }
            Some("compiler-artifact")
                if same_path(&message["manifest_path"], provider_manifest)
                    && message["target"]["name"]
                        .as_str()
                        .is_some_and(|name| name.replace('-', "_") == library)
                    && is_cdylib(&message["target"]) =>
            {
                if let Some(files) = message["filenames"].as_array() {
                    artifact = files
                        .iter()
                        .find(|path| same_path(path, expected))
                        .and_then(Value::as_str)
                        .map(PathBuf::from)
                        .or(artifact);
                }
            }
            _ => {}
        }
    }
    artifact.ok_or_else(|| {
        io::Error::new(
            ErrorKind::NotFound,
            format!(
                "Cargo did not report the {library} cdylib at {}",
                expected.display()
            ),
        )
    })
}

fn digest(path: &Path) -> io::Result<String> {
    if !fs::metadata(path)?.is_file() {
        return Err(io::Error::new(
            ErrorKind::InvalidInput,
            "artifact must be a regular file",
        ));
    }
    digest_reader(File::open(path)?)
}

fn digest_reader(mut input: impl io::Read) -> io::Result<String> {
    let mut hash = Sha256::new();
    io::copy(&mut input, &mut hash)?;
    Ok(format!("{:x}", hash.finalize()))
}

fn ensure_directory(path: &Path) -> io::Result<()> {
    match fs::create_dir(path) {
        Ok(()) => Ok(()),
        Err(err)
            if err.kind() == ErrorKind::AlreadyExists && fs::symlink_metadata(path)?.is_dir() =>
        {
            Ok(())
        }
        Err(err) => Err(err),
    }
}

fn stage(src: &Path, target_dir: &Path, filename: &str) -> io::Result<(PathBuf, String)> {
    let mut source = File::open(src)?;
    if !source.metadata()?.is_file() {
        return Err(io::Error::new(
            ErrorKind::InvalidInput,
            "artifact must be a regular file",
        ));
    }
    let hash = digest_reader(&mut source)?;
    source.rewind()?;
    let dir = target_dir.join(&hash);
    ensure_directory(target_dir.parent().expect("dist directory"))?;
    ensure_directory(target_dir)?;
    ensure_directory(&dir)?;
    let dst = dir.join(filename);
    let mut tmp = tempfile::NamedTempFile::new_in(dir)?;
    io::copy(&mut source, tmp.as_file_mut())?;
    tmp.as_file().sync_all()?;
    tmp.as_file_mut().rewind()?;
    if digest_reader(tmp.as_file_mut())? != hash {
        return Err(io::Error::new(
            ErrorKind::InvalidData,
            "built artifact changed while staging",
        ));
    }
    match tmp.persist_noclobber(&dst) {
        Ok(_) => Ok((dst, hash)),
        Err(err) if err.error.kind() == ErrorKind::AlreadyExists => {
            if fs::symlink_metadata(&dst)?.is_file() && digest(&dst)? == hash {
                return Ok((dst, hash));
            }
            Err(io::Error::new(
                ErrorKind::AlreadyExists,
                format!("refusing to replace mismatched artifact {}", dst.display()),
            ))
        }
        Err(err) => Err(err.error),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn artifact_must_be_reported_by_this_cargo_invocation() {
        let temp = tempfile::tempdir().unwrap();
        let manifest = temp.path().join("Cargo.toml");
        let source = temp.path().join("liblink_provider.so");
        let mut event = json!({
            "reason": "compiler-artifact", "manifest_path": manifest,
            "target": { "name": "link_provider", "crate_types": ["cdylib"], "kind": ["cdylib"] },
            "filenames": [source], "fresh": true
        });
        let parse = |event: &Value| {
            cargo_artifact(
                event.to_string().as_bytes(),
                &manifest,
                "link_provider",
                &source,
            )
        };
        assert_eq!(parse(&event).unwrap(), source);
        event["filenames"][0] = json!("/wrong/release/liblink_provider.so");
        assert_eq!(parse(&event).unwrap_err().kind(), ErrorKind::NotFound);
        event["filenames"][0] = json!(source);
        event["target"]["crate_types"] = json!(["rlib"]);
        assert_eq!(parse(&event).unwrap_err().kind(), ErrorKind::NotFound);
        assert!(parse(&json!({"reason":"build-finished","success":true})).is_err());
    }

    #[test]
    fn build_options_require_a_target_or_complete_manifest_flag() {
        let args = [
            "x86_64-unknown-linux-gnu",
            "--manifest-path",
            "external/Cargo.toml",
        ]
        .map(OsString::from);
        assert_eq!(
            build_args(&args).unwrap(),
            (
                Some("x86_64-unknown-linux-gnu"),
                Some(Path::new("external/Cargo.toml"))
            )
        );
        for malformed in [
            vec!["--manifest-path"],
            vec!["--wrong"],
            vec!["--manifest-path", ""],
            vec!["target", "another"],
        ] {
            let malformed: Vec<_> = malformed.into_iter().map(OsString::from).collect();
            assert_eq!(
                build_args(&malformed).unwrap_err().kind(),
                ErrorKind::InvalidInput
            );
        }
    }

    #[test]
    fn metadata_selects_only_the_requested_package_cdylib() {
        let temp = tempfile::tempdir().unwrap();
        let manifest = temp.path().join("Cargo.toml");
        fs::write(&manifest, "").unwrap();
        let metadata = json!({"packages": [
            {"manifest_path": temp.path().join("other/Cargo.toml"), "targets": [
                {"name":"unrelated", "kind":["cdylib"], "crate_types":["cdylib"]}
            ]},
            {"manifest_path": manifest, "targets": [
                {"name":"also_a_bin", "kind":["bin"], "crate_types":["bin"]},
                {"name":"example-lib", "kind":["cdylib"], "crate_types":["cdylib"]}
            ]}
        ]});
        assert_eq!(
            library_from_metadata(&metadata, &manifest).unwrap(),
            "example_lib"
        );
        assert!(library_from_metadata(&metadata, &temp.path().join("wrong/Cargo.toml")).is_err());
    }

    #[test]
    fn staging_is_idempotent_and_preserves_other_builds() {
        let tmp = tempfile::tempdir().unwrap();
        let src = tmp.path().join("source");
        let dir = tmp.path().join("dist/triple");
        fs::write(&src, b"one").unwrap();
        let first = stage(&src, &dir, "plugin").unwrap();
        assert_eq!(first, stage(&src, &dir, "plugin").unwrap());
        fs::write(&src, b"two").unwrap();
        let second = stage(&src, &dir, "plugin").unwrap();
        assert_ne!(first, second);
        assert_eq!(fs::read(first.0).unwrap(), b"one");
        assert_eq!(fs::read(second.0).unwrap(), b"two");
    }

    #[test]
    fn staging_never_clobbers_mismatched_content() {
        let tmp = tempfile::tempdir().unwrap();
        let src = tmp.path().join("source");
        let dir = tmp.path().join("dist/triple");
        fs::write(&src, b"trusted").unwrap();
        let dst = dir.join(digest(&src).unwrap()).join("plugin");
        fs::create_dir_all(dst.parent().unwrap()).unwrap();
        fs::write(&dst, b"other").unwrap();
        assert_eq!(
            stage(&src, &dir, "plugin").unwrap_err().kind(),
            ErrorKind::AlreadyExists
        );
        assert_eq!(fs::read(dst).unwrap(), b"other");
    }
}
