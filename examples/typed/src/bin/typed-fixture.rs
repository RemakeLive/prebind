#![forbid(unsafe_code)]

use std::io::{self, Write};
use std::time::Duration;

use prebind::{json, Field, Method, Result, Type, Value, PROTOCOL_VERSION};
use prebind_typed_example::{Example, SampleClient, SampleService};

fn send(out: &mut impl Write, message: Value) -> Result<()> {
    let bytes = prebind::serde_json::to_vec(&message)?;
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
        out.write_all(&(prebind::MAX_FRAME as u32).to_le_bytes())?;
        return out.flush();
    }
    if mode == "truncated" {
        out.write_all(&[9, 0, 0, 0, b'{'])?;
        return out.flush();
    }
    let mut contract = SampleClient::contract();
    let protocol = if mode == "wire-version" {
        1
    } else {
        PROTOCOL_VERSION
    };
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
        "bad-bytes" => {
            contract.methods = vec![Method {
                name: "echo".into(),
                params: vec![Field {
                    name: "value".into(),
                    ty: Type::Bytes,
                }],
                output: Type::Bytes,
            }]
        }
        _ => {}
    }
    let mut hello = json!({"kind":"hello","protocol":protocol,"contract":contract});
    if mode == "envelope-extra" {
        hello["extra"] = json!(true);
    }
    send(&mut out, hello)?;
    if mode == "blocked-write" {
        std::thread::sleep(Duration::from_secs(30));
    } else if matches!(
        mode,
        "bad-result" | "slow-call" | "bad-bytes" | "extra" | "trailing-title"
    ) {
        let mut input = io::stdin().lock();
        let Some((binary, call)) = read(&mut input)? else {
            return Ok(());
        };
        if mode == "slow-call" {
            assert!(binary);
            std::thread::sleep(Duration::from_secs(30));
        } else if mode == "bad-bytes" {
            assert!(!binary);
            let call: Value = prebind::serde_json::from_slice(&call)?;
            assert_eq!(call["args"], json!({"value":"AP8="}));
            send(&mut out, json!({"kind":"ok","value":"AP9="}))?;
        } else if mode == "extra" {
            assert!(binary);
            let mut service = FixtureService;
            send_binary(&mut out, &prebind::dispatch_binary(&mut service, &call)?)?;
        } else if mode == "trailing-title" {
            assert!(binary);
            send_binary(&mut out, &[0, 0xa1, b'x', 0])?;
        } else {
            assert!(binary);
            send_binary(&mut out, &[0, 0xa1, b'x'])?;
        }
    }
    Ok(())
}

struct FixtureService;

impl prebind::Service for FixtureService {
    fn contract(&self) -> prebind::Contract {
        let mut contract = SampleClient::contract();
        contract.methods.push(Method {
            name: "extra".into(),
            params: vec![Field {
                name: "flag".into(),
                ty: Type::Bool,
            }],
            output: Type::Unit,
        });
        contract
    }

    fn dispatch(&mut self, name: &str, args: Value) -> Result<Value> {
        SampleService(Example).dispatch(name, args)
    }

    fn dispatch_typed(
        &mut self,
        name: &str,
        request: prebind::binary::BinaryRequest<'_>,
    ) -> Result<Vec<u8>> {
        SampleService(Example).dispatch_typed(name, request)
    }
}

fn send_binary(out: &mut impl Write, body: &[u8]) -> Result<()> {
    out.write_all(&((body.len() as u32) | 1 << 31).to_le_bytes())?;
    out.write_all(body)?;
    out.flush()
}

fn read(reader: &mut impl io::Read) -> Result<Option<(bool, Vec<u8>)>> {
    let mut size = [0; 4];
    match reader.read_exact(&mut size[..1]) {
        Ok(()) => {}
        Err(e) if e.kind() == io::ErrorKind::UnexpectedEof => return Ok(None),
        Err(e) => return Err(e),
    }
    reader.read_exact(&mut size[1..])?;
    let size = u32::from_le_bytes(size);
    let binary = size & (1 << 31) != 0;
    let size = (size & !(1 << 31)) as usize;
    if size > prebind::MAX_FRAME - 4 {
        return Err(io::ErrorKind::InvalidData.into());
    }
    let mut bytes = vec![0; size];
    reader.read_exact(&mut bytes)?;
    Ok(Some((binary, bytes)))
}
