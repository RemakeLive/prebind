#![forbid(unsafe_code)]

use std::io::{self, Write};
use std::time::Duration;

use link::{json, Field, Method, Result, Type, Value};
use link_typed_example::SampleClient;

fn send(out: &mut impl Write, message: Value) -> Result<()> {
    let bytes = link::serde_json::to_vec(&message)?;
    out.write_all(&(bytes.len() as u32).to_le_bytes())?;
    out.write_all(&bytes)?;
    out.flush()
}

fn main() -> Result<()> {
    let path = std::env::current_exe()?;
    let mode = path
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or_default();
    let mut out = io::stdout().lock();
    if mode == "pin" {
        std::fs::write(path.with_extension("launched"), b"started")?;
        return Ok(());
    }
    if mode == "slow-hello" {
        std::thread::sleep(Duration::from_secs(30));
        return Ok(());
    }
    if mode == "oversize" {
        out.write_all(&(link::MAX_FRAME as u32).to_le_bytes())?;
        return out.flush();
    }
    if mode == "truncated" {
        out.write_all(&[9, 0, 0, 0, b'{'])?;
        return out.flush();
    }
    let mut contract = SampleClient::contract();
    let protocol = if mode == "wire-version" { 2 } else { 1 };
    match mode {
        "wrong-name" => contract.name = "other".into(),
        "wrong-major" => contract.version += 1,
        "missing" => contract.methods.retain(|m| m.name != "title"),
        "signature" => contract.methods[0].params[0].ty = Type::String,
        "duplicate" => contract.methods.push(contract.methods[0].clone()),
        "extra" => contract.methods.push(Method {
            name: "extra".into(),
            params: vec![Field {
                name: "flag".into(),
                ty: Type::Bool,
            }],
            output: Type::Unit,
        }),
        _ => {}
    }
    let mut hello = json!({"kind":"hello","protocol":protocol,"contract":contract});
    if mode == "envelope-extra" {
        hello["extra"] = json!(true);
    }
    send(&mut out, hello)?;
    if mode == "blocked-write" {
        std::thread::sleep(Duration::from_secs(30));
    } else if mode == "bad-result" || mode == "slow-call" {
        let mut input = io::stdin().lock();
        let _: Value = read(&mut input)?;
        if mode == "slow-call" {
            std::thread::sleep(Duration::from_secs(30));
        } else {
            send(&mut out, json!({"kind":"ok","value":"wrong type"}))?;
        }
    }
    Ok(())
}

fn read(reader: &mut impl io::Read) -> Result<Value> {
    let mut size = [0; 4];
    reader.read_exact(&mut size)?;
    let size = u32::from_le_bytes(size) as usize;
    if size > link::MAX_FRAME - 4 {
        return Err(io::ErrorKind::InvalidData.into());
    }
    let mut bytes = vec![0; size];
    reader.read_exact(&mut bytes)?;
    Ok(link::serde_json::from_slice(&bytes)?)
}
