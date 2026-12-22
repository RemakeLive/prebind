use std::env;
use std::ffi::OsString;
use std::fs::{self, File, Metadata};
use std::io::{self, BufRead, BufReader, ErrorKind, Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use prebind::{serde_json, Value, PROTOCOL_VERSION};
use sha2::{Digest, Sha256};

use crate::{invalid, usage};

#[derive(Debug, Default)]
pub(crate) struct Options<'a> {
    target: Option<&'a str>,
    manifest: Option<&'a Path>,
    bin: Option<&'a str>,
}

pub(crate) fn parse(args: &[OsString]) -> io::Result<Options<'_>> {
    let mut options = Options::default();
    let mut args = args.iter().peekable();
    if args
        .peek()
        .is_some_and(|arg| !arg.to_string_lossy().starts_with('-'))
    {
        options.target = Some(word(args.next().expect("peeked argument"))?);
    }
    while let Some(flag) = args.next() {
        match flag.to_str() {
            Some("--manifest-path") if options.manifest.is_none() => {
                let value = args
                    .next()
                    .filter(|arg| !arg.is_empty() && !arg.to_string_lossy().starts_with('-'))
                    .ok_or_else(usage)?;
                options.manifest = Some(Path::new(value));
            }
            Some("--bin") if options.bin.is_none() => {
                options.bin = Some(word(args.next().ok_or_else(usage)?)?);
            }
            _ => return Err(usage()),
        }
    }
    Ok(options)
}

pub(crate) fn label(value: &str) -> bool {
    value.starts_with(|c: char| c.is_ascii_alphanumeric() || c == '_')
        && value
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
}

fn word(value: &OsString) -> io::Result<&str> {
    value
        .to_str()
        .filter(|value| label(value))
        .ok_or_else(usage)
}

pub(crate) fn tool(name: &str, key: &str) -> Command {
    Command::new(env::var_os(key).unwrap_or_else(|| name.into()))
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
    String::from_utf8(output.stdout).map_err(|e| invalid(e.to_string()))
}

pub(crate) fn host() -> io::Result<String> {
    let output = rustc(&["-vV"])?;
    host_from(&output)
}

pub(crate) fn host_from(output: &str) -> io::Result<String> {
    output
        .lines()
        .find_map(|line| line.strip_prefix("host: "))
        .filter(|target| label(target))
        .map(str::to_owned)
        .ok_or_else(|| invalid("rustc did not report a valid host target"))
}

pub(crate) fn run(options: Options<'_>) -> io::Result<()> {
    let default_host;
    let target = match options.target {
        Some(target) => target,
        None => {
            default_host = host()?;
            &default_host
        }
    };
    let cfg = rustc(&["--print", "cfg", "--target", target])?;
    let suffix = if cfg.lines().any(|line| line == "target_os=\"windows\"") {
        ".exe"
    } else if cfg.lines().any(|line| line == "target_os=\"linux\"") {
        ""
    } else {
        return Err(io::Error::new(
            ErrorKind::Unsupported,
            "only Linux and Windows targets are supported",
        ));
    };

    let root = workspace()?;
    let builtin = root.join("crates/prebind-provider/Cargo.toml");
    let default_bin = options.manifest.is_none().then_some("prebind-provider");
    let manifest = regular_file(options.manifest.unwrap_or(&builtin))?;
    let directory = manifest.parent().expect("absolute manifest path");
    let metadata = tool("cargo", "CARGO")
        .current_dir(directory)
        .args([
            "metadata",
            "--no-deps",
            "--format-version=1",
            "--locked",
            "--manifest-path",
        ])
        .arg(&manifest)
        .stderr(Stdio::inherit())
        .output()?;
    if !metadata.status.success() {
        return Err(io::Error::other(format!(
            "Cargo metadata failed: {}",
            metadata.status
        )));
    }
    let metadata = serde_json::from_slice(&metadata.stdout)?;
    let bin = select_bin(&metadata, &manifest, options.bin.or(default_bin))?;
    let target_dir = ensure_tree(&root, &["target", "providers", &bin.replace('-', "_")])?;
    let filename = format!("{bin}{suffix}");
    let source = compile(&manifest, &target_dir, target, bin, Profile::Release)?;
    let (staged, digest) = stage(&source, &root, target, &filename)?;
    let display = staged
        .to_str()
        .filter(|path| !path.contains(['\r', '\n']))
        .ok_or_else(|| invalid("staged path cannot be represented in the report"))?;
    println!("artifact={display}");
    println!("sha256={digest}");
    println!("protocol={PROTOCOL_VERSION}");
    println!("target={target}");
    println!("size={}", fs::metadata(staged)?.len());
    Ok(())
}

pub(crate) enum Profile<'a> {
    Release,
    OfflineRelease,
    OfflineDebug,
    Capture(&'a Path),
    ForgeDebug,
    CraneliftDebug,
    Watch(&'a [PathBuf]),
    Packaged(bool),
}

pub(crate) fn compile(
    manifest: &Path,
    target_dir: &Path,
    target: &str,
    bin: &str,
    profile: Profile<'_>,
) -> io::Result<PathBuf> {
    compile_dev(manifest, target_dir, target, bin, profile, false)
}

pub(crate) fn compile_dev(
    manifest: &Path,
    target_dir: &Path,
    target: &str,
    bin: &str,
    profile: Profile<'_>,
    persistent: bool,
) -> io::Result<PathBuf> {
    let directory = manifest.parent().expect("absolute manifest path");
    let (option, folder, sources) = match profile {
        Profile::Release | Profile::OfflineRelease => ("--release", "release", None),
        Profile::OfflineDebug
        | Profile::Capture(_)
        | Profile::ForgeDebug
        | Profile::CraneliftDebug => ("--offline", "debug", None),
        Profile::Watch(sources) => ("--offline", "debug", Some(sources)),
        Profile::Packaged(true) => ("--release", "release", None),
        Profile::Packaged(false) => ("--offline", "debug", None),
    };
    let suffix = if target.contains("-windows-") {
        ".exe"
    } else {
        ""
    };
    let filename = format!("{bin}{suffix}");
    let expected = ensure_tree(target_dir, &[target, folder])?.join(filename);
    match fs::symlink_metadata(&expected) {
        Ok(metadata) if symlink(&metadata) || !metadata.is_file() => {
            return Err(invalid("Cargo executable path must be a regular file"));
        }
        Ok(_) => {}
        Err(e) if e.kind() == ErrorKind::NotFound => {}
        Err(e) => return Err(e),
    }
    let mut command = if matches!(profile, Profile::ForgeDebug) {
        let mut forge = Command::new("forge");
        forge.args(["build", "--no-llvm-fallback"]);
        forge
    } else {
        let mut cargo = tool("cargo", "CARGO");
        cargo.arg(if matches!(profile, Profile::CraneliftDebug) {
            "rustc"
        } else {
            "build"
        });
        cargo
    };
    if matches!(profile, Profile::OfflineRelease | Profile::Packaged(true)) {
        command.arg("--offline");
    }
    if matches!(profile, Profile::Packaged(_)) {
        command.env("PREBIND_PACKAGED", "1");
    }
    if persistent {
        command
            .env("PREBIND_DEV_PERSIST", "1")
            .env_remove("PREBIND_PACKAGED");
    } else {
        command.env_remove("PREBIND_DEV_PERSIST");
    }
    if let Profile::Capture(path) = profile {
        command
            .env("RUSTC", "rustc")
            .env("RUSTC_WORKSPACE_WRAPPER", env::current_exe()?)
            .env(crate::project_run::direct::CAPTURE, path);
    }
    let mut child = command
        .current_dir(directory)
        .env("CARGO_TARGET_DIR", target_dir)
        .args([
            "--locked",
            option,
            "-j2",
            "--target",
            target,
            "--bin",
            bin,
            "--message-format=json-render-diagnostics",
            "--manifest-path",
        ])
        .arg(manifest)
        .args(if matches!(profile, Profile::CraneliftDebug) {
            &["--", "-Zcodegen-backend=cranelift"][..]
        } else {
            &[]
        })
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .spawn()?;
    let reported = artifact(
        BufReader::new(child.stdout.take().expect("piped Cargo stdout")),
        manifest,
        bin,
        &expected,
        sources,
    );
    let status = child.wait()?;
    if !status.success() {
        return Err(io::Error::other(format!(
            "provider build for {target} failed: {status}"
        )));
    }
    let source = regular_file(&reported?)?;
    if source != expected {
        return Err(invalid("unexpected Cargo executable location"));
    }
    Ok(source)
}

pub(crate) fn workspace() -> io::Result<PathBuf> {
    if env::current_exe()?
        .file_stem()
        .is_some_and(|name| name == "cargo-prebind")
    {
        return Err(invalid(
            "this command requires the source checkout's cargo prebind alias",
        ));
    }
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .ancestors()
        .nth(2)
        .expect("builder resides under crates/prebind-builder")
        .canonicalize()
}

fn same_path(value: &Value, expected: &Path) -> bool {
    value.as_str().map(Path::new).is_some_and(|path| {
        path.is_absolute() && (path == expected || path.canonicalize().is_ok_and(|p| p == expected))
    })
}

fn binary(target: &Value) -> bool {
    target["kind"]
        .as_array()
        .is_some_and(|kinds| kinds.iter().any(|kind| kind == "bin"))
}

pub(crate) fn select_bin<'a>(
    metadata: &'a Value,
    manifest: &Path,
    name: Option<&str>,
) -> io::Result<&'a str> {
    let mut matching = metadata["packages"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|package| same_path(&package["manifest_path"], manifest))
        .flat_map(|package| package["targets"].as_array().into_iter().flatten())
        .filter(|target| binary(target))
        .filter_map(|target| target["name"].as_str())
        .filter(|candidate| name.is_none_or(|name| *candidate == name));
    let bin = matching
        .next()
        .filter(|bin| label(bin))
        .ok_or_else(|| invalid("manifest does not contain the requested bin"))?;
    if matching.next().is_some() {
        return Err(invalid(
            "manifest contains multiple binaries; select one with --bin",
        ));
    }
    Ok(bin)
}

fn artifact(
    mut reader: impl BufRead,
    manifest: &Path,
    bin: &str,
    expected: &Path,
    sources: Option<&[PathBuf]>,
) -> io::Result<PathBuf> {
    let mut reported = None;
    let mut duplicate = false;
    const MAX_MESSAGE: u64 = 8 * 1024 * 1024;
    let mut line = String::new();
    loop {
        line.clear();
        if (&mut reader).take(MAX_MESSAGE + 1).read_line(&mut line)? == 0 {
            break;
        }
        if line.len() as u64 > MAX_MESSAGE {
            return Err(invalid("Cargo build message exceeds its size limit"));
        }
        let Ok(event) = serde_json::from_str::<Value>(&line) else {
            eprint!("{line}");
            continue;
        };
        match event["reason"].as_str() {
            Some("compiler-message") => {
                if let Some(rendered) = event["message"]["rendered"].as_str() {
                    eprint!("{rendered}");
                }
            }
            Some("compiler-artifact")
                if same_path(&event["manifest_path"], manifest)
                    && binary(&event["target"])
                    && event["target"]["name"] == bin
                    && event["profile"]["test"] == false
                    && sources.is_none_or(|paths| {
                        paths
                            .iter()
                            .any(|path| same_path(&event["target"]["src_path"], path))
                    })
                    && same_path(&event["executable"], expected) =>
            {
                duplicate |= reported
                    .replace(PathBuf::from(
                        event["executable"].as_str().expect("matched path"),
                    ))
                    .is_some();
            }
            _ => {}
        }
    }
    if duplicate {
        return Err(invalid(
            "Cargo reported multiple matching executable artifacts",
        ));
    }
    reported.ok_or_else(|| invalid(format!("Cargo did not report {}", expected.display())))
}

pub(crate) fn symlink(metadata: &Metadata) -> bool {
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        const REPARSE_POINT: u32 = 0x400;
        if metadata.file_attributes() & REPARSE_POINT != 0 {
            return true;
        }
    }
    metadata.file_type().is_symlink()
}

pub(crate) fn regular_file(path: &Path) -> io::Result<PathBuf> {
    if path
        .ancestors()
        .filter(|ancestor| !ancestor.as_os_str().is_empty())
        .try_fold(false, |found, ancestor| {
            fs::symlink_metadata(ancestor).map(|meta| found || symlink(&meta))
        })?
        || !fs::symlink_metadata(path)?.is_file()
    {
        return Err(invalid(format!(
            "not a regular, non-symlink file: {}",
            path.display()
        )));
    }
    path.canonicalize()
}

pub(crate) fn ensure_tree(root: &Path, components: &[&str]) -> io::Result<PathBuf> {
    let mut path = root.to_owned();
    for component in components {
        path.push(component);
        match fs::create_dir(&path) {
            Ok(()) => {}
            Err(e) if e.kind() == ErrorKind::AlreadyExists => {}
            Err(e) => return Err(e),
        }
        let info = fs::symlink_metadata(&path)?;
        if !info.is_dir() || symlink(&info) {
            return Err(invalid("artifact directory must not be a symlink"));
        }
    }
    Ok(path)
}

fn stage(
    source: &Path,
    root: &Path,
    target: &str,
    filename: &str,
) -> io::Result<(PathBuf, String)> {
    let digest = prebind::digest(source)?;
    let dir = ensure_tree(root, &["dist", target, &digest])?;
    let dest = dir.join(filename);
    copy_pinned(source, &dest, &digest)?;
    Ok((dest, digest))
}

pub(crate) fn copy_pinned(source: &Path, dest: &Path, digest: &str) -> io::Result<()> {
    copy_executable(source, dest, Some(digest), Staging::Durable)
}

pub(crate) fn stage_dev_executable(source: &Path, dest: &Path) -> io::Result<()> {
    copy_executable(source, dest, None, Staging::Session)
}

enum Staging {
    Durable,
    Session,
}

fn copy_and_hash(source: &mut File, dest: &mut File) -> io::Result<String> {
    let mut hasher = Sha256::new();
    let mut buffer = vec![0u8; 64 * 1024];
    loop {
        let count = source.read(&mut buffer)?;
        if count == 0 {
            break;
        }
        hasher.update(&buffer[..count]);
        dest.write_all(&buffer[..count])?;
    }
    Ok(format!("{:x}", hasher.finalize()))
}

fn copy_executable(
    source: &Path,
    dest: &Path,
    expected: Option<&str>,
    staging: Staging,
) -> io::Result<()> {
    let mut temporary =
        tempfile::NamedTempFile::new_in(dest.parent().expect("destination parent"))?;
    let copied = copy_and_hash(&mut File::open(source)?, temporary.as_file_mut())?;
    let digest = expected.unwrap_or(&copied);
    if copied != digest {
        return Err(invalid("executable digest mismatch while staging"));
    }
    temporary.flush()?;
    if prebind::digest(temporary.path())? != digest {
        return Err(invalid("executable digest mismatch while staging"));
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        temporary
            .as_file()
            .set_permissions(fs::Permissions::from_mode(0o500))?;
    }
    // Application session copies are never reused after the process exits.
    if matches!(staging, Staging::Durable) {
        temporary.as_file().sync_all()?;
    }
    match temporary.persist_noclobber(dest) {
        Ok(_) => {}
        Err(e) if e.error.kind() == ErrorKind::AlreadyExists => {
            let existing = regular_file(dest)?;
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                if fs::metadata(&existing)?.permissions().mode() & 0o777 != 0o500 {
                    return Err(invalid(
                        "existing staged executable has unexpected permissions",
                    ));
                }
            }
            if prebind::digest(&existing)? != digest {
                return Err(invalid(
                    "existing staged executable does not match its digest",
                ));
            }
        }
        Err(e) => return Err(e.error),
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use prebind::json;

    use super::*;

    #[test]
    fn options_and_exact_manifest_binary_selection_are_checked() {
        let args = [
            "x86_64-unknown-linux-gnu",
            "--manifest-path",
            "app/Cargo.toml",
            "--bin",
            "run-me",
        ]
        .map(OsString::from);
        let options = parse(&args).unwrap();
        assert_eq!(options.target, Some("x86_64-unknown-linux-gnu"));
        assert_eq!(options.manifest, Some(Path::new("app/Cargo.toml")));
        assert_eq!(options.bin, Some("run-me"));
        for invalid in [
            vec!["--bin"],
            vec!["--bin", "a", "--bin", "b"],
            vec!["--manifest-path", "--bin"],
            vec!["../target"],
            vec!["--bin", "../program"],
        ] {
            let args: Vec<_> = invalid.into_iter().map(OsString::from).collect();
            assert!(parse(&args).is_err());
        }

        let root = tempfile::tempdir().unwrap();
        let manifest = root.path().canonicalize().unwrap().join("Cargo.toml");
        let metadata = json!({"packages":[
            {"manifest_path":manifest, "targets":[
                {"name":"first","kind":["bin"]},
                {"name":"second","kind":["bin"]},
                {"name":"not-bin","kind":["example"]}
            ]},
            {"manifest_path":manifest.with_file_name("other.toml"), "targets":[
                {"name":"unrelated","kind":["bin"]}
            ]}
        ]});
        assert!(select_bin(&metadata, &manifest, None).is_err());
        assert!(select_bin(&metadata, &manifest, Some("unrelated")).is_err());
        assert_eq!(
            select_bin(&metadata, &manifest, Some("second")).unwrap(),
            "second"
        );
    }

    #[test]
    fn cargo_message_must_name_current_manifest_binary_and_profile_executable() {
        let root = tempfile::tempdir().unwrap();
        let root = root.path().canonicalize().unwrap();
        let manifest = root.join("Cargo.toml");
        let expected = root.join("release").join("expected");
        let event = json!({"reason":"compiler-artifact", "manifest_path":manifest,
            "target":{"kind":["bin"],"name":"expected"}, "profile":{"test":false},
            "executable":expected,
        });
        let select = |message: Value| {
            artifact(
                message.to_string().as_bytes(),
                &manifest,
                "expected",
                &expected,
                None,
            )
        };
        assert_eq!(select(event.clone()).unwrap(), expected);
        for (field, replacement) in [
            ("executable", json!(root.join("debug/expected"))),
            ("manifest_path", json!(root.join("different/Cargo.toml"))),
            ("target", json!({"kind":["bin"],"name":"different"})),
            ("profile", json!({"test":true})),
        ] {
            let mut wrong = event.clone();
            wrong[field] = replacement;
            assert!(select(wrong).is_err());
        }
        let duplicate = format!("{event}\n{event}");
        assert!(artifact(duplicate.as_bytes(), &manifest, "expected", &expected, None).is_err());
    }

    #[test]
    fn staging_is_idempotent_and_does_not_replace_existing_content() {
        let root = tempfile::tempdir().unwrap();
        let root = root.path().canonicalize().unwrap();
        let source = root.join("source");
        fs::write(&source, b"first").unwrap();
        let (first, _) = stage(&source, &root, "target", "provider").unwrap();
        assert_eq!(
            stage(&source, &root, "target", "provider").unwrap().0,
            first
        );
        fs::write(&source, b"second").unwrap();
        let (second, _) = stage(&source, &root, "target", "provider").unwrap();
        assert_ne!(first, second);
        assert_eq!(fs::read(first).unwrap(), b"first");
        fs::remove_file(&second).unwrap();
        fs::write(&second, b"different").unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            fs::set_permissions(&second, fs::Permissions::from_mode(0o500)).unwrap();
        }
        assert!(stage(&source, &root, "target", "provider").is_err());
        assert_eq!(fs::read(second).unwrap(), b"different");
    }

    #[test]
    fn durable_and_session_executables_are_checked_copies_that_never_clobber() -> io::Result<()> {
        for staging in [Staging::Durable, Staging::Session] {
            let root = tempfile::tempdir()?;
            let source = root.path().join("source");
            let dest = root.path().join("dest");
            fs::write(&source, b"first")?;
            let digest = prebind::digest(&source)?;
            fs::write(&source, b"changed before copy")?;
            let error = copy_executable(&source, &dest, Some(&digest), staging).unwrap_err();
            assert!(error.to_string().contains("digest mismatch while staging"));
            assert_eq!(fs::read_dir(root.path())?.count(), 1);
        }

        let root = tempfile::tempdir()?;
        let source = root.path().join("source");
        let durable = root.path().join("durable");
        let session = root.path().join("session");
        fs::write(&source, b"original")?;
        copy_pinned(&source, &durable, &prebind::digest(&source)?)?;
        stage_dev_executable(&source, &session)?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::{symlink, PermissionsExt};
            for file in [&durable, &session] {
                assert_eq!(fs::metadata(file)?.permissions().mode() & 0o777, 0o500);
            }
            let alias = root.path().join("alias");
            symlink(&session, &alias)?;
            assert!(copy_pinned(&source, &alias, &prebind::digest(&source)?).is_err());
            assert!(stage_dev_executable(&source, &alias).is_err());
            assert_eq!(fs::read_link(&alias)?, session);
        }
        fs::write(&source, b"updated")?;
        assert!(copy_pinned(&source, &durable, &prebind::digest(&source)?).is_err());
        assert!(stage_dev_executable(&source, &session).is_err());
        assert_eq!(fs::read(&durable)?, b"original");
        assert_eq!(fs::read(&session)?, b"original");
        Ok(())
    }

    #[cfg(unix)]
    #[test]
    fn artifact_directories_and_manifest_symlinks_are_refused() {
        use std::os::unix::fs::symlink;
        let root = tempfile::tempdir().unwrap();
        let root = root.path().canonicalize().unwrap();
        let actual = root.join("actual");
        fs::create_dir(&actual).unwrap();
        fs::write(actual.join("Cargo.toml"), b"manifest").unwrap();
        symlink(&actual, root.join("alias")).unwrap();
        assert!(regular_file(&root.join("alias/Cargo.toml")).is_err());
        symlink(&actual, root.join("dist")).unwrap();
        assert!(ensure_tree(&root, &["dist", "extra"]).is_err());
        assert!(!actual.join("extra").exists());
    }
}
