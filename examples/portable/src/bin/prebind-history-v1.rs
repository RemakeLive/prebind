#![forbid(unsafe_code)]

use std::io::{self, Read, Write};

#[path = "../../tests/fixtures/history_wire.rs"]
#[allow(dead_code)]
mod fixture;

fn main() -> io::Result<()> {
    let mut input = io::stdin().lock();
    let mut output = io::stdout().lock();
    let hello = fixture::V1_HELLO.trim_end();
    output.write_all(&(hello.len() as u32).to_le_bytes())?;
    output.write_all(hello.as_bytes())?;
    output.flush()?;
    loop {
        let mut request = [0; 11];
        if input.read(&mut request[..1])? == 0 {
            return Ok(());
        }
        input.read_exact(&mut request[1..])?;
        if request != fixture::V1_READ {
            return Err(io::Error::other("request differs from historical fixture"));
        }
        output.write_all(fixture::SUCCESS_42)?;
        output.flush()?;
    }
}
