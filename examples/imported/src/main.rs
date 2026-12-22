#![forbid(unsafe_code)]

use std::io::{self, ErrorKind};
use std::path::Path;
use std::time::Duration;

use imported::ImportedClient;
use prebind::Registry;

pub mod imported;

fn main() -> prebind::Result<()> {
    let args: Vec<_> = std::env::args_os().skip(1).collect();
    let [path, pin] = args.as_slice() else {
        return Err(io::Error::new(
            ErrorKind::InvalidInput,
            "usage: prebind-imported-example PATH SHA256",
        ));
    };
    let pin = pin.to_str().ok_or(ErrorKind::InvalidInput)?;
    let mut registry = Registry::default();
    registry.register("catalog", 2, Path::new(path), pin)?;
    let mut api = registry.resolve::<ImportedClient>(Duration::from_secs(5))?;
    let upper = api.text_upper("Straße".into())?;
    let architecture = api.system_info()?.architecture;
    let bytes: prebind::Bytes = api.bytes_reverse(vec![0, 255].into())?;
    let manifest = Path::new(env!("CARGO_MANIFEST_DIR")).join("Cargo.toml");
    let prefix = api.fs_read(
        1,
        0,
        manifest.to_str().ok_or(ErrorKind::InvalidInput)?.into(),
    )?;
    assert_eq!(upper, "STRASSE");
    assert_eq!(architecture, std::env::consts::ARCH);
    assert_eq!(&*bytes, &[255, 0]);
    assert_eq!(&*prefix, b"[");
    println!("generated client: {upper}, architecture={architecture}");
    Ok(())
}
