#![forbid(unsafe_code)]

mod bench;
mod build;
mod cache;
mod catalog;
mod compose;
mod edit;
mod fetch;
mod import;
mod install;
mod modules_dev;
mod package;
mod pipeline;
mod portable;
mod prepare;
mod project_info;
mod project_run;
mod scaffold;
mod sdk;
mod wrap;

use std::env;
use std::fs::File;
use std::io::{self, ErrorKind, Read, Write};
use std::path::Path;
use std::time::Duration;

use prebind::{Contract, Runtime, MAX_FRAME};

fn main() -> std::process::ExitCode {
    let args: Vec<_> = env::args_os().skip(1).collect();
    if let Some(result) = project_run::direct::wrapper(&args) {
        return match result {
            Ok(status) => std::process::ExitCode::from(
                status
                    .code()
                    .and_then(|code| u8::try_from(code).ok())
                    .unwrap_or(1),
            ),
            Err(error) => {
                eprintln!("PREBIND-E105: rustc capture: {error}");
                std::process::ExitCode::FAILURE
            }
        };
    }
    let args = if args.first().is_some_and(|word| word == "prebind") {
        &args[1..]
    } else {
        &args[..]
    };
    if let Err(error) = run(args) {
        let code = match args.first().and_then(|word| word.to_str()) {
            Some("package") => "PREBIND-E109",
            Some("wrap") => "PREBIND-E108",
            Some("prepare") => "PREBIND-E106",
            Some("compat") => "PREBIND-E110",
            _ if error.kind() == ErrorKind::InvalidInput
                && error.to_string().starts_with("usage:") =>
            {
                "PREBIND-E100"
            }
            Some("new" | "init") => "PREBIND-E101",
            Some("check" | "doctor" | "install") => "PREBIND-E102",
            Some("run") => "PREBIND-E103",
            Some("update" | "rollback" | "outdated") => "PREBIND-E104",
            Some("dev") => "PREBIND-E105",
            Some("add" | "remove") => "PREBIND-E107",
            Some("export" | "generate" | "import" | "diff" | "recipe" | "test") => "PREBIND-E111",
            Some("cache" | "fetch") => "PREBIND-E112",
            Some("build" | "verify" | "inspect") => "PREBIND-E113",
            Some("tree" | "info") => "PREBIND-E114",
            Some("bench") => "PREBIND-E115",
            Some("sdk" | "catalog") => "PREBIND-E116",
            Some("compose") => "PREBIND-E117",
            Some("explain") | None => "PREBIND-E100",
            _ => "PREBIND-E199",
        };
        if error.kind() == ErrorKind::NotFound {
            eprintln!("{code}: NotFound: {error}");
        } else {
            eprintln!("{code}: {error}");
        }
        std::process::ExitCode::FAILURE
    } else {
        std::process::ExitCode::SUCCESS
    }
}

fn run(args: &[std::ffi::OsString]) -> io::Result<()> {
    match args {
        [cmd, path, args @ ..] if cmd == "new" => scaffold::new(Path::new(path), args),
        [cmd, args @ ..] if cmd == "init" => scaffold::init(args),
        [cmd, args @ ..] if cmd == "run" => project_run::run(args),
        [cmd, args @ ..] if cmd == "sdk" => sdk::run(args),
        [cmd, args @ ..] if cmd == "catalog" => catalog::run(args),
        [cmd, args @ ..] if cmd == "compose" => compose::run(args),
        [cmd, args @ ..] if cmd == "pipeline" => pipeline::run(args),
        [cmd, args @ ..] if cmd == "wrap" => wrap::run(args),
        [cmd, args @ ..] if cmd == "package" => package::run(args),
        [cmd, args @ ..] if cmd == "check" => project_info::check(install::manifest(args)?),
        [cmd, args @ ..] if cmd == "tree" || cmd == "outdated" => {
            project_info::list(cache::word(cmd)?, install::manifest(args)?, None)
        }
        [cmd, name, args @ ..] if cmd == "info" => {
            project_info::list("info", install::manifest(args)?, Some(name))
        }
        [cmd, name, args @ ..] if cmd == "update" || cmd == "rollback" => {
            let direction = if cmd == "rollback" {
                project_info::Direction::Rollback
            } else {
                project_info::Direction::Update
            };
            project_info::change(name, args, direction)
        }
        [cmd, name, args @ ..] if cmd == "prepare" => {
            let (flags, refresh) = match args {
                [flag, rest @ ..] if flag == "--refresh" => (rest, true),
                [rest @ .., flag] if flag == "--refresh" => (rest, true),
                _ => (args, false),
            };
            prepare::run(cache::word(name)?, install::manifest(flags)?, refresh)
        }
        [cmd, code] if cmd == "explain" => explain(cache::word(code)?),
        [cmd, args @ ..] if cmd == "build" => build::run(build::parse(args)?),
        [cmd, args @ ..] if cmd == "install" => install::install(install::manifest(args)?),
        [cmd, args @ ..] if cmd == "cache" => cache::run(args),
        [cmd, name, args @ ..] if cmd == "fetch" => fetch::run(name, install::manifest(args)?),
        [cmd, args @ ..] if cmd == "add" => edit::add(args),
        [cmd, name, args @ ..] if cmd == "remove" => edit::remove(name, install::manifest(args)?),
        [cmd, args @ ..] if cmd == "doctor" => install::doctor(install::manifest(args)?),
        [cmd, mode, args @ ..] if cmd == "dev" && mode == "modules" => modules_dev::run(args),
        [cmd, mode] if cmd == "dev" && (mode == "webview" || mode == "live") => {
            bun_script(&args[1..], false)
        }
        [cmd]
            if cmd == "dev"
                && build::workspace()
                    .is_ok_and(|root| env::current_dir().ok().as_ref() == Some(&root)) =>
        {
            bun_script(&[], false)
        }
        [cmd, args @ ..] if cmd == "dev" => project_run::dev(args),
        [cmd, args @ ..] if cmd == "bench" && bench::handles(args) => bench::run(args),
        [cmd, args @ ..] if cmd == "bench" => bun_script(args, true),
        [cmd, args @ ..]
            if matches!(
                cmd.to_str(),
                Some("export" | "generate" | "diff" | "compat" | "test" | "recipe")
            ) =>
        {
            portable::run(cmd, args)
        }
        [cmd, path, pin] if cmd == "verify" => {
            let pin = pin.to_str().filter(|s| valid_pin(s)).ok_or_else(usage)?;
            let path = build::regular_file(Path::new(path))?;
            let actual = prebind::digest(&path)?;
            if !actual.eq_ignore_ascii_case(pin) {
                return Err(io::Error::new(
                    ErrorKind::PermissionDenied,
                    "artifact SHA-256 pin mismatch",
                ));
            }
            println!("sha256={actual}");
            Ok(())
        }
        [cmd, path, pin] if cmd == "inspect" => {
            let pin = pin.to_str().filter(|s| valid_pin(s)).ok_or_else(usage)?;
            let path = build::regular_file(Path::new(path))?;
            let runtime = Runtime::spawn(&path, pin, Duration::from_secs(5))?;
            let schema = prebind::serde_json::to_string_pretty(runtime.contract())?;
            if schema.len() >= MAX_FRAME {
                return Err(invalid("pretty contract exceeds import size limit"));
            }
            println!("{schema}");
            Ok(())
        }
        [cmd, schema, name] if cmd == "import" => {
            let mut bytes = Vec::new();
            File::open(build::regular_file(Path::new(schema))?)?
                .take((MAX_FRAME + 1) as u64)
                .read_to_end(&mut bytes)?;
            if bytes.len() > MAX_FRAME {
                return Err(invalid("contract exceeds maximum size"));
            }
            let contract: Contract = prebind::serde_json::from_slice(&bytes)?;
            let source = import::generate(contract, name.to_str().ok_or_else(usage)?)?;
            io::stdout().lock().write_all(source.as_bytes())
        }
        _ => Err(usage()),
    }
}

fn explain(code: &str) -> io::Result<()> {
    let help = match code {
        "PREBIND-E100" => "Invalid command arguments. Match the command usage and provide required paths and options.",
        "PREBIND-E101" => "Project setup failed. Use a standalone Cargo package with no conflicting Prebind dependency or Cargo alias.",
        "PREBIND-E102" => "Installation is missing, stale, or invalid. Check pins and project metadata, then run cargo prebind install and rebuild.",
        "PREBIND-E103" => "The project did not run. Check cargo prebind check and the offline Cargo diagnostics.",
        "PREBIND-E104" => "Provider update or rollback was unavailable or rejected. Check trusted Prebind.toml pins, cache content, and contract compatibility.",
        "PREBIND-E105" => "Project watch, build, or launch failed. Fix the reported configuration or source problem and retry.",
        "PREBIND-E106" => "Provider preparation failed. See docs/guides/catalog.md for supported names and make the trusted checkout's locked build dependencies available offline.",
        "PREBIND-E107" => "Provider metadata could not be edited. Check the explicit catalog or cache pins and any conflicting provider entry.",
        "PREBIND-E108" => "Rust wrapper generation failed. Use an explicit locked Cargo package or direct dependency, review unsupported signatures, and select a new output directory.",
        "PREBIND-E109" => "Package creation or verification failed. Use a locked native project, a new output directory, and an independently trusted bundle.json SHA-256 pin.",
        "PREBIND-E110" => "Contract release check failed. Validate both portable artifacts, review cargo prebind diff, and bump the package minor for additions or both package and wire major versions for breaks.",
        "PREBIND-E111" => "Contract export, generation, inspection or comparison failed. Validate the portable artifact with cargo prebind test, check the supported Rust declarations, and use cargo prebind compat to check release versions.",
        "PREBIND-E112" => "Cache or opt-in fetch failed. Check the host target, authorized contract and provider hashes, and the project Prebind.toml release fields. A fetch requires verified GitHub attestations.",
        "PREBIND-E113" => "Provider build or binary verification failed. Check the exact target, executable, independently authorized pin, and offline Cargo diagnostics.",
        "PREBIND-E114" => "Project provider inspection failed. Check the provider name, selected manifest, and cargo prebind check.",
        "PREBIND-E115" => "The requested benchmark command failed. Read its usage and inspect the explicitly pinned inputs.",
        "PREBIND-E116" => "SDK or catalog transfer failed. Use a new export directory, valid host payloads, and an independently trusted SDK or catalog index pin.",
        "PREBIND-E117" => "Provider composition failed. Use a format-1 group file with distinct, allowlisted adapters and a new output directory.",
        "PREBIND-E199" => "A Prebind command failed. Read the included diagnostic and verify its inputs.",
        _ => return Err(invalid("unknown Prebind diagnostic code")),
    };
    println!("{code}: {help}");
    Ok(())
}

fn bun_script(args: &[std::ffi::OsString], bench: bool) -> io::Result<()> {
    let option = match args {
        [] => {
            if bench {
                "probe"
            } else {
                "webview"
            }
        }
        [name] => name.to_str().ok_or_else(usage)?,
        _ => return Err(usage()),
    };
    let argv: &[&str] = match (bench, option) {
        (false, "webview") => &["tooling/webview.ts", "dev"],
        (false, "live") => &["tooling/live.ts"],
        (true, "probe") => &["tooling/bench/probe.ts"],
        (true, "resources") => &["tooling/bench/resources.ts"],
        (true, "common") => &["tooling/bench/common.ts", "results/common-binary"],
        _ => return Err(usage()),
    };
    let status = build::tool("bun", "BUN")
        .current_dir(build::workspace()?)
        .args(argv)
        .status()?;
    if !status.success() {
        #[cfg(unix)]
        use std::os::unix::process::ExitStatusExt;
        #[cfg(unix)]
        let code = status
            .code()
            .or_else(|| status.signal().map(|signal| 128 + signal));
        #[cfg(not(unix))]
        let code = status.code();
        std::process::exit(code.unwrap_or(1));
    }
    Ok(())
}

fn valid_pin(pin: &str) -> bool {
    prebind::distribution::valid_pin(pin)
}

fn invalid(message: impl Into<String>) -> io::Error {
    io::Error::new(ErrorKind::InvalidData, message.into())
}

fn usage() -> io::Error {
    const PACKAGE: &str = "package [--release] [--bin NAME] [--out NEW_DIR] [--manifest-path Cargo.toml] | package verify DIR INDEX_SHA256";
    const DISTRIBUTION: &str = "sdk export NEW_DIR | sdk verify DIR INDEX_SHA256 | sdk install SDK_DIR INDEX_SHA256 NEW_DIR | catalog export NEW_DIR [--manifest-path PATH] | catalog preview DIR INDEX_SHA256 [--manifest-path PATH] | catalog import DIR INDEX_SHA256 [--expect-plan PLAN_SHA256] [--replace] [--manifest-path PATH] | catalog fetch OWNER/REPO TAG INDEX_SHA256 [--manifest-path PATH] | add NAME NAME... [--manifest-path PATH] | compose GROUPS.toml --out NEW_DIR";
    const PIPELINE: &str = "pipeline check|run|generate NAME.METHOD ...";
    const WRAP: &str = "wrap CRATE_OR_MANIFEST [--out NEW_DIR] | wrap analyze CRATE_OR_MANIFEST [--rustdoc-json FILE] (both accept [--manifest-path Cargo.toml] [--features a,b] [--contract-name MODULE] [--async PATH] [--stream PATH] [--events PATH] [--specialize function=TYPE]; --contract-name requires an explicit local manifest)";
    const DEV: &str = "dev [--once | [--turbo] [--timings] [--persist NAME]...] [--release] [--backend cargo|forge|cranelift|rustc|auto | --forge] [-- args]";
    const MODULES: &str = "dev modules SPEC.toml [--persistent] [--once | --stdio]";
    const CHANGE: &str =
        "update|rollback NAME [--manifest-path PATH] [--apply [--expect-plan SHA256]]";
    io::Error::new(ErrorKind::InvalidInput,
        format!("usage: cargo prebind new PATH [--profile micro|lite|standard] [--lean (requires --profile micro)] | init [--manifest-path PATH] [--profile micro|lite|standard] | run [--release] [--backend cargo|forge | --forge] [-- args] | {DEV} | check | tree | info NAME | outdated | {CHANGE} | prepare NAME [--refresh] [--manifest-path PATH] | {PACKAGE} | {DISTRIBUTION} | {PIPELINE} | explain PREBIND-EXXX | {WRAP} | build [TARGET] [--manifest-path PATH] [--bin NAME] | verify PATH SHA256 | inspect PATH SHA256 | import SCHEMA_PATH ApiName | export SOURCE.rs ApiName PACKAGE_VERSION | generate FILE.json [--lite] [--methods a,b] | diff OLD NEW | compat OLD NEW | test FILE.json [EXE PIN] | recipe RECIPE.toml [contract|client [--lite] [--methods a,b]|provider] | add NAME [--manifest-path PATH] [--methods a,b] [--cached CONTRACT_SHA256 PROVIDER_SHA256 | --contract FILE --provider EXE --sha256 PIN [--bundle-sha256 PIN]] | remove NAME [--manifest-path PATH] | cache put CONTRACT EXE PIN | cache list | cache remove CONTRACT_SHA256 PROVIDER_SHA256 [--apply] | fetch NAME [--manifest-path PATH] | install [--manifest-path PATH] | doctor [--manifest-path PATH] | dev [webview|live] | {MODULES} | bench [probe|resources|common]"))
}
