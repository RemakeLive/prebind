#![forbid(unsafe_code)]

use std::io::{self, Read, Write};
use std::time::Duration;

fn frame(out: &mut impl Write, binary: bool, body: &[u8]) -> io::Result<()> {
    let size = body.len() as u32 | if binary { 1 << 31 } else { 0 };
    out.write_all(&size.to_le_bytes())?;
    out.write_all(body)?;
    out.flush()
}

fn main() -> io::Result<()> {
    let path = std::env::current_exe()?;
    let mode = path
        .file_stem()
        .and_then(|name| name.to_str())
        .unwrap_or("");
    let mut out = io::stdout().lock();
    let mut input = io::stdin().lock();
    if mode == "slow-hello" {
        std::thread::sleep(Duration::from_secs(10));
        return Ok(());
    }
    let hello = br#"{"kind":"hello","protocol":2,"contract":{"name":"test","version":1,"methods":[{"name":"echo","params":[],"output":{"kind":"u8"}}]}}"#;
    let hello: &[u8] = if mode == "duplicate-hello" {
        br#"{"kind":"hello","protocol":2,"protocol":2,"contract":{"name":"test","version":1,"methods":[]}}"#
    } else {
        hello
    };
    frame(&mut out, false, hello)?;
    if mode == "blocked-write" {
        std::thread::sleep(Duration::from_secs(10));
        return Ok(());
    }
    loop {
        let mut size = [0; 4];
        if input.read_exact(&mut size).is_err() {
            break;
        }
        let mut data = vec![0; (u32::from_le_bytes(size) & 0x7fff_ffff) as usize];
        input.read_exact(&mut data)?;
        match mode {
            "wrong-size" => {
                out.write_all(&0x8010_0000_u32.to_le_bytes())?;
                out.flush()?;
            }
            "wrong-tag" => frame(&mut out, true, &[2])?,
            "wrong-type" => frame(&mut out, true, &[0, 0xcd, 1, 0])?,
            "trailing" => frame(&mut out, true, &[0, 1, 2])?,
            "wrong-frame" => frame(&mut out, false, &[0, 1])?,
            "invalid-error" => frame(&mut out, true, &[1, 0xff])?,
            "wrong-batch" => frame(&mut out, true, &[0, 0x91, 1])?,
            "call-error" => frame(
                &mut out,
                true,
                if data.last() == Some(&0xc0) {
                    b"\x01retry"
                } else {
                    b"\x00\x01"
                },
            )?,
            _ => frame(&mut out, true, &[0, 1])?,
        }
    }
    Ok(())
}
