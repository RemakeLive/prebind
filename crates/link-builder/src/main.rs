#![forbid(unsafe_code)]

mod bench;
mod build;
mod cache;
mod edit;
mod fetch;
mod import;
mod install;
mod modules_dev;
mod portable;

use std::env;
use std::fs::File;
use std::io::{self, ErrorKind, Read, Write};
use std::path::Path;
use std::time::Duration;

use link::{Contract, Runtime, MAX_FRAME};

fn main() -> io::Result<()> {
    let args: Vec<_> = env::args_os().skip(1).collect();
    match args.as_slice() {
        [cmd, args @ ..] if cmd == "build" => build::run(build::parse(args)?),
        [cmd, args @ ..] if cmd == "install" => install::install(install::manifest(args)?),
        [cmd, args @ ..] if cmd == "cache" => cache::run(args),
        [cmd, name, args @ ..] if cmd == "fetch" => fetch::run(name, install::manifest(args)?),
        [cmd, args @ ..] if cmd == "add" => edit::add(args),
        [cmd, name, args @ ..] if cmd == "remove" => edit::remove(name, install::manifest(args)?),
        [cmd, args @ ..] if cmd == "doctor" => install::doctor(install::manifest(args)?),
        [cmd, mode, args @ ..] if cmd == "dev" && mode == "modules" => modules_dev::run(args),
        [cmd, args @ ..] if cmd == "dev" => bun_script(args, false),
        [cmd, args @ ..] if cmd == "bench" && bench::handles(args) => bench::run(args),
        [cmd, args @ ..] if cmd == "bench" => bun_script(args, true),
        [cmd, args @ ..]
            if matches!(
                cmd.to_str(),
                Some("export" | "generate" | "diff" | "test" | "recipe")
            ) =>
        {
            portable::run(cmd, args)
        }
        [cmd, path, pin] if cmd == "verify" => {
            let pin = pin.to_str().filter(|s| valid_pin(s)).ok_or_else(usage)?;
            let path = build::regular_file(Path::new(path))?;
            let actual = link::digest(&path)?;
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
            let schema = link::serde_json::to_string_pretty(runtime.contract())?;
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
            let contract: Contract = link::serde_json::from_slice(&bytes)?;
            let source = import::generate(contract, name.to_str().ok_or_else(usage)?)?;
            io::stdout().lock().write_all(source.as_bytes())
        }
        _ => Err(usage()),
    }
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
    link::distribution::valid_pin(pin)
}

fn invalid(message: impl Into<String>) -> io::Error {
    io::Error::new(ErrorKind::InvalidData, message.into())
}

fn usage() -> io::Error {
    io::Error::new(ErrorKind::InvalidInput,
        "usage: cargo link build [TARGET] [--manifest-path PATH] [--bin NAME] | verify PATH SHA256 | inspect PATH SHA256 | import SCHEMA_PATH ApiName | export SOURCE.rs ApiName PACKAGE_VERSION | generate FILE.json [--lite] [--methods a,b] | diff OLD NEW | test FILE.json [EXE PIN] | recipe RECIPE.toml [contract|client [--lite] [--methods a,b]|provider] | add NAME [--manifest-path PATH] [--methods a,b] [--cached CONTRACT_SHA256 PROVIDER_SHA256 | --contract FILE --provider EXE --sha256 PIN] | remove NAME [--manifest-path PATH] | cache put CONTRACT EXE PIN | cache list | cache remove CONTRACT_SHA256 PROVIDER_SHA256 [--apply] | fetch NAME [--manifest-path PATH] | install [--manifest-path PATH] | doctor [--manifest-path PATH] | dev [webview|live] | dev modules SPEC.toml [--persistent] [--once] | bench [probe|resources|common]")
}
