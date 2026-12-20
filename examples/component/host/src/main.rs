#![forbid(unsafe_code)]

use std::io::{self, ErrorKind};
use std::path::Path;

use link_typed_example::{check_probe, ProbeClient};

fn main() -> io::Result<()> {
    let args: Vec<_> = std::env::args_os().skip(1).collect();
    let [path, pin] = args.as_slice() else {
        return Err(io::Error::new(
            ErrorKind::InvalidInput,
            "usage: link-component PATH SHA256",
        ));
    };
    let runtime = link_component::open(
        Path::new(path),
        pin.to_str().ok_or(ErrorKind::InvalidInput)?,
    )?;
    check_probe(&mut ProbeClient::resolve(runtime)?)?;
    println!("component probe conformance passed");
    Ok(())
}
