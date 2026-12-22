use std::ffi::{OsStr, OsString};
use std::fs::File;
use std::io::{self, Read, Write};
use std::path::Path;
use std::time::Duration;

use prebind_codegen::{Artifact, MAX_INPUT};

use crate::{build, invalid, usage};

pub(crate) fn run(cmd: &OsStr, args: &[OsString]) -> io::Result<()> {
    let word = |arg: &OsStr| arg.to_str().map(str::to_owned).ok_or_else(usage);
    match (cmd.to_str(), args) {
        (Some("export"), [path, api, version]) => {
            let input = read(path)?;
            let source = std::str::from_utf8(&input).map_err(|err| invalid(err.to_string()))?;
            let artifact = prebind_codegen::export(source, &word(api)?, &word(version)?)?;
            let json = prebind::serde_json::to_string_pretty(&artifact)?;
            if json.len() >= MAX_INPUT {
                return Err(invalid("formatted artifact exceeds 1 MiB"));
            }
            println!("{json}");
        }
        (Some("generate"), [path, options @ ..]) => {
            let source = generate(artifact(path)?, options)?;
            io::stdout().lock().write_all(source.as_bytes())?;
        }
        (Some(command @ ("diff" | "compat")), [old, new]) => {
            let (old, new) = (artifact(old)?, artifact(new)?);
            let changes = if command == "compat" {
                prebind_codegen::compatibility::check(&old, &new)?
            } else {
                prebind_codegen::diff(&old, &new)?
            };
            if command == "compat" {
                println!(
                    "release compatible: {} package {} -> {}, wire {} -> {}",
                    old.name, old.package_version, new.package_version, old.version, new.version
                );
            }
            for change in &changes {
                let label = if change.breaking {
                    "breaking"
                } else {
                    "compatible"
                };
                println!("{label}: {}", change.description);
            }
            if command == "diff" && changes.iter().any(|change| change.breaking) {
                return Err(invalid("breaking contract changes"));
            }
            if changes.is_empty() {
                println!("no contract changes");
            }
        }
        (Some("test"), [path]) => {
            artifact(path)?.contract()?;
            println!("portable artifact validated offline");
        }
        (Some("test"), [path, executable, pin]) => {
            let expected = artifact(path)?.contract()?;
            let executable = build::regular_file(Path::new(executable))?;
            let runtime =
                prebind::Runtime::spawn(&executable, &word(pin)?, Duration::from_secs(5))?;
            runtime.require(expected)?;
            println!("pinned provider matches required wire signatures");
        }
        (Some("recipe"), [path, output @ ..]) => {
            let (output, options) = match output {
                [] => ("contract", &[][..]),
                [value] if value == "contract" || value == "provider" => {
                    (crate::cache::word(value)?, &[][..])
                }
                [value, options @ ..] if value == "client" => ("client", options),
                _ => return Err(usage()),
            };
            let input = read(path)?;
            let recipe = prebind_codegen::recipe(
                std::str::from_utf8(&input).map_err(|err| invalid(err.to_string()))?,
            )?;
            let mut stdout = io::stdout().lock();
            match output {
                "contract" => writeln!(
                    stdout,
                    "{}",
                    prebind::serde_json::to_string_pretty(&recipe.artifact)?
                )?,
                "client" => stdout.write_all(generate(recipe.artifact, options)?.as_bytes())?,
                "provider" => {
                    stdout.write_all(recipe.artifact.generate()?.as_bytes())?;
                    stdout.write_all(recipe.provider.as_bytes())?;
                }
                _ => return Err(usage()),
            }
        }
        _ => return Err(usage()),
    }
    Ok(())
}

pub(crate) fn method_names(value: &OsStr) -> io::Result<Vec<&str>> {
    let value = crate::cache::word(value)?;
    if value.len() > MAX_INPUT {
        return Err(invalid("method list exceeds size limit"));
    }
    let names: Vec<_> = value.split(',').collect();
    if names.iter().any(|name| name.is_empty()) {
        return Err(invalid("expected a comma-separated list of method names"));
    }
    Ok(names)
}

fn generate(mut artifact: Artifact, mut args: &[OsString]) -> io::Result<String> {
    let mut lite = false;
    let mut methods = None;
    while !args.is_empty() {
        match args {
            [flag, rest @ ..] if flag == "--lite" && !lite => {
                lite = true;
                args = rest;
            }
            [flag, names, rest @ ..] if flag == "--methods" && methods.is_none() => {
                methods = Some(method_names(names)?);
                args = rest;
            }
            _ => return Err(usage()),
        }
    }
    if let Some(methods) = methods {
        artifact = artifact.select_methods(&methods)?;
    }
    if lite {
        artifact.generate_lite()
    } else {
        artifact.generate()
    }
}

fn artifact(path: &OsStr) -> io::Result<Artifact> {
    Artifact::parse(&read(path)?)
}

fn read(path: &OsStr) -> io::Result<Vec<u8>> {
    let mut bytes = Vec::new();
    File::open(build::regular_file(Path::new(path))?)?
        .take(MAX_INPUT as u64 + 1)
        .read_to_end(&mut bytes)?;
    if bytes.len() > MAX_INPUT {
        return Err(invalid("input exceeds 1 MiB"));
    }
    Ok(bytes)
}
