#![forbid(unsafe_code)]

use std::io::{self, BufRead, Read};
use std::path::Path;
use std::time::Duration;

use prebind::{serde, serde_json, Result};
use prebind_live::LiveHost;

const TIMEOUT: Duration = Duration::from_secs(5);
const MAX_LINE: usize = 8192;

#[derive(serde::Deserialize)]
#[serde(
    crate = "prebind::serde",
    tag = "op",
    rename_all = "snake_case",
    deny_unknown_fields
)]
enum Input {
    Command { name: String },
    View,
    Reload { path: String, pin: String },
    Recover,
    Quit,
}

fn main() -> Result<()> {
    let args: Vec<_> = std::env::args_os().skip(1).collect();
    let pin = |pin: &std::ffi::OsStr| {
        pin.to_str()
            .filter(|pin| pin.len() == 64 && pin.bytes().all(|b| b.is_ascii_hexdigit()))
            .map(str::to_owned)
            .ok_or_else(usage)
    };
    match args.as_slice() {
        [flag, path, sha] if flag == "--watch" => {
            watch(LiveHost::start(Path::new(path), &pin(sha)?, TIMEOUT)?)
        }
        [first, first_pin, second, second_pin] => {
            let host = LiveHost::start(Path::new(first), &pin(first_pin)?, TIMEOUT)?;
            demo(host, Path::new(second), &pin(second_pin)?)
        }
        _ => Err(usage()),
    }
}

fn usage() -> io::Error {
    io::Error::new(
        io::ErrorKind::InvalidInput,
        "usage: live-host PATH1 PIN1 PATH2 PIN2 | live-host --watch PATH PIN",
    )
}

fn demo(mut host: LiveHost, next: &Path, pin: &str) -> Result<()> {
    host.command("increment".into())?;
    host.command("increment".into())?;
    host.command("label ".into())?;
    assert!(host.reload(next, pin).is_err());
    assert_eq!(host.generation(), 1);
    assert_eq!(host.view()?, "v1 : 2");
    host.command("label demo".into())?;
    let wrong_pin = if pin.starts_with('0') { "1" } else { "0" };
    assert!(host
        .reload(next, &format!("{wrong_pin}{}", &pin[1..]))
        .is_err());
    assert_eq!(host.view()?, "v1 demo: 2");
    host.reload(next, pin)?;
    assert_eq!(host.view()?, "v2 demo: 2");
    host.command("increment".into())?;
    assert_eq!(host.view()?, "v2 demo: 4");
    show(&mut host)
}

fn watch(mut host: LiveHost) -> Result<()> {
    show(&mut host)?;
    let mut stdin = io::stdin().lock();
    let mut line = Vec::new();
    loop {
        line.clear();
        if stdin
            .by_ref()
            .take((MAX_LINE + 1) as u64)
            .read_until(b'\n', &mut line)?
            == 0
        {
            return Ok(());
        }
        if line.len() > MAX_LINE {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "watch line exceeds 8 KiB",
            ));
        }
        let result = match serde_json::from_slice::<Input>(&line) {
            Ok(Input::Quit) => return Ok(()),
            Ok(Input::Command { name }) => host.command(name),
            Ok(Input::View) => Ok(()),
            Ok(Input::Reload { path, pin }) => host.reload(Path::new(&path), &pin),
            Ok(Input::Recover) => host.recover(),
            Err(error) => Err(error.into()),
        };
        if let Err(error) = result.and_then(|()| show(&mut host)) {
            eprintln!("live-host: {error}");
        }
    }
}

fn show(host: &mut LiveHost) -> Result<()> {
    let generation = host.generation();
    let version = host.confirmed().version;
    let view = host.view()?;
    println!("live-host: generation={generation} version={version} view={view}");
    Ok(())
}
