use std::ffi::{OsStr, OsString};
use std::fs::File;
use std::io::{self, Read, Write};
use std::path::Path;
use std::time::Duration;

use link_codegen::{Artifact, MAX_INPUT};

use crate::{build, invalid, usage};

pub(crate) fn run(cmd: &OsStr, args: &[OsString]) -> io::Result<()> {
    let word = |arg: &OsStr| arg.to_str().map(str::to_owned).ok_or_else(usage);
    match (cmd.to_str(), args) {
        (Some("export"), [path, api, version]) => {
            let input = read(path)?;
            let source = std::str::from_utf8(&input).map_err(|err| invalid(err.to_string()))?;
            let artifact = link_codegen::export(source, &word(api)?, &word(version)?)?;
            let json = link::serde_json::to_string_pretty(&artifact)?;
            if json.len() >= MAX_INPUT {
                return Err(invalid("formatted artifact exceeds 1 MiB"));
            }
            println!("{json}");
        }
        (Some("generate"), [path]) => {
            let source = artifact(path)?.generate()?;
            io::stdout().lock().write_all(source.as_bytes())?;
        }
        (Some("generate"), [path, mode]) if mode == "--lite" => {
            let source = artifact(path)?.generate_lite()?;
            io::stdout().lock().write_all(source.as_bytes())?;
        }
        (Some("diff"), [old, new]) => {
            let changes = link_codegen::diff(&artifact(old)?, &artifact(new)?)?;
            for change in &changes {
                let label = if change.breaking {
                    "breaking"
                } else {
                    "compatible"
                };
                println!("{label}: {}", change.description);
            }
            if changes.iter().any(|change| change.breaking) {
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
            let runtime = link::Runtime::spawn(&executable, &word(pin)?, Duration::from_secs(5))?;
            runtime.require(expected)?;
            println!("pinned provider matches required wire signatures");
        }
        (Some("recipe"), [path, output @ ..]) => {
            let output = match output {
                [] => "contract",
                [value] if value == "contract" || value == "client" || value == "provider" => {
                    value.to_str().ok_or_else(usage)?
                }
                [value, mode] if value == "client" && mode == "--lite" => "lite",
                _ => return Err(usage()),
            };
            let input = read(path)?;
            let recipe = link_codegen::recipe(
                std::str::from_utf8(&input).map_err(|err| invalid(err.to_string()))?,
            )?;
            let mut stdout = io::stdout().lock();
            match output {
                "contract" => writeln!(
                    stdout,
                    "{}",
                    link::serde_json::to_string_pretty(&recipe.artifact)?
                )?,
                "client" => stdout.write_all(recipe.artifact.generate()?.as_bytes())?,
                "lite" => stdout.write_all(recipe.artifact.generate_lite()?.as_bytes())?,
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
