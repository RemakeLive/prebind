#![forbid(unsafe_code)]

use std::fs::{File, OpenOptions};
use std::io::{self, ErrorKind, Read, Write};

use wit_component::ComponentEncoder;

const MAX_COMPONENT: usize = 8 * 1024 * 1024;

fn main() -> io::Result<()> {
    let args: Vec<_> = std::env::args_os().skip(1).collect();
    let [input, output] = args.as_slice() else {
        return Err(io::Error::new(
            ErrorKind::InvalidInput,
            "usage: prebind-component-pack CORE.wasm COMPONENT.wasm",
        ));
    };
    let mut core = Vec::new();
    File::open(input)?
        .take(MAX_COMPONENT as u64 + 1)
        .read_to_end(&mut core)?;
    if core.len() > MAX_COMPONENT {
        return Err(io::Error::new(
            ErrorKind::InvalidInput,
            "core module exceeds 8 MiB",
        ));
    }
    let bytes = ComponentEncoder::default()
        .module(&core)
        .and_then(|encoder| encoder.validate(true).encode())
        .map_err(|error| io::Error::new(ErrorKind::InvalidData, error))?;
    if bytes.len() > MAX_COMPONENT {
        return Err(io::Error::new(
            ErrorKind::InvalidData,
            "component exceeds 8 MiB",
        ));
    }
    OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(output)?
        .write_all(&bytes)?;
    Ok(())
}
