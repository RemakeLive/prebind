use std::io::{Read, Write};
use std::path::Path;
use std::process::{Command, Stdio};
use std::time::Duration;

#[path = "fixtures/history_wire.rs"]
mod fixture;

pub mod old {
    #[prebind::library(name = "history", version = 1)]
    pub trait Old {
        fn read(&mut self, key: String) -> prebind::Result<u64>;
    }
}

pub mod current {
    #[prebind::library(name = "history", version = 1)]
    pub trait Current {
        fn current(&mut self, _key: String) -> prebind::Result<u64>;
        #[deprecated(note = "Use current instead")]
        fn read(&mut self, key: String) -> prebind::Result<u64>;
    }
}

fn pinned(path: &Path) -> prebind::Result<prebind::Runtime> {
    prebind::Runtime::spawn(path, &prebind::digest(path)?, Duration::from_secs(5))
}

#[test]
fn old_client_binds_by_name_when_new_provider_assigns_a_different_id() -> prebind::Result<()> {
    let provider = Path::new(env!("CARGO_BIN_EXE_prebind-history-v2"));
    let mut client = old::OldClient::resolve(pinned(provider)?)?;
    assert_eq!(client.read(String::new())?, 42);

    let mut child = Command::new(provider)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()?;
    let mut output = child.stdout.take().unwrap();
    let mut input = child.stdin.take().unwrap();
    let result = (|| -> prebind::Result<()> {
        let mut prefix = [0; 4];
        output.read_exact(&mut prefix)?;
        let size = u32::from_le_bytes(prefix) as usize;
        assert!((1..4096).contains(&size));
        let mut hello = vec![0; size];
        output.read_exact(&mut hello)?;
        let hello: prebind::Value = prebind::serde_json::from_slice(&hello)?;
        let old: prebind::Value = prebind::serde_json::from_str(fixture::V1_HELLO)?;
        assert_eq!(hello["protocol"], old["protocol"]);
        assert_eq!(
            hello["contract"]["methods"][1],
            old["contract"]["methods"][0]
        );
        input.write_all(fixture::V2_READ)?;
        let mut result = [0; 6];
        output.read_exact(&mut result)?;
        assert_eq!(result, fixture::SUCCESS_42);
        Ok(())
    })();
    drop(input);
    let status = child.wait()?;
    result?;
    assert!(status.success());
    Ok(())
}

#[test]
fn new_client_selects_old_method_but_full_negotiation_refuses_missing_method() -> prebind::Result<()>
{
    let provider = Path::new(env!("CARGO_BIN_EXE_prebind-history-v1"));
    let full = current::CurrentClient::contract();
    let mut subset = full.clone();
    subset.methods.retain(|method| method.name == "read");
    let mut runtime = pinned(provider)?;
    let [id] = runtime.bind(subset, ["read"])?;
    assert_eq!(fixture::V1_READ[5], id as u8);
    assert_eq!(runtime.call_typed::<u64>(id, ("",))?, 42);
    let missing = current::CurrentClient::resolve(pinned(provider)?)
        .err()
        .unwrap();
    assert!(missing
        .to_string()
        .contains("missing method: current (history v1)"));
    Ok(())
}
