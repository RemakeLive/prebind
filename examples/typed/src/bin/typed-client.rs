#![forbid(unsafe_code)]

use std::io::{Error, ErrorKind};
use std::path::Path;
use std::time::Duration;

use prebind::{json, Result, Runtime};
use prebind_typed_example::{Example, SampleClient, SampleService};

fn main() -> Result<()> {
    let args: Vec<_> = std::env::args_os().skip(1).collect();
    let runtime = match args.as_slice() {
        [] => Runtime::local(SampleService(Example)),
        [path, pin] => Runtime::spawn(
            Path::new(path),
            pin.to_str().ok_or(ErrorKind::InvalidInput)?,
            Duration::from_secs(5),
        )?,
        _ => {
            return Err(Error::new(
                ErrorKind::InvalidInput,
                "usage: typed-client [PROVIDER_PATH SHA256]",
            ))
        }
    };
    let mut api = SampleClient::resolve(runtime)?;
    println!("{}", api.title("typed link".into())?);
    println!("{}", api.double(21)?);
    println!("{}", api.runtime_mut().call("double", json!({"n":7}))?);
    Ok(())
}
