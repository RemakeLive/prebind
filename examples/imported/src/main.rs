#![forbid(unsafe_code)]

use std::io::{self, ErrorKind};
use std::path::Path;
use std::time::Duration;

use imported::ImportedClient;
use link::Registry;

pub mod imported;

fn main() -> link::Result<()> {
    let args: Vec<_> = std::env::args_os().skip(1).collect();
    let [path, pin] = args.as_slice() else {
        return Err(io::Error::new(
            ErrorKind::InvalidInput,
            "usage: link-imported-example PATH SHA256",
        ));
    };
    let pin = pin.to_str().ok_or(ErrorKind::InvalidInput)?;
    let mut registry = Registry::default();
    registry.register("catalog", 1, Path::new(path), pin)?;
    let mut api = registry.resolve::<ImportedClient>(Duration::from_secs(5))?;
    let upper = api.text_upper("Straße".into())?;
    let architecture = api.system_info()?.architecture;
    assert_eq!(upper, "STRASSE");
    assert_eq!(architecture, std::env::consts::ARCH);
    println!("generated client: {upper}, architecture={architecture}");
    Ok(())
}
