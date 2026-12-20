#![forbid(unsafe_code)]

mod build;
mod import;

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

fn valid_pin(pin: &str) -> bool {
    pin.len() == 64 && pin.bytes().all(|b| b.is_ascii_hexdigit())
}

fn invalid(message: impl Into<String>) -> io::Error {
    io::Error::new(ErrorKind::InvalidData, message.into())
}

fn usage() -> io::Error {
    io::Error::new(ErrorKind::InvalidInput,
        "usage: link-builder build [TARGET] [--manifest-path PATH] [--bin NAME] | verify PATH SHA256 | inspect PATH SHA256 | import SCHEMA_PATH ApiName")
}
