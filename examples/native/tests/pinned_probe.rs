#![deny(unsafe_op_in_unsafe_fn)]

use std::path::PathBuf;
use std::time::Duration;

use prebind::{json, Result, Runtime};
use prebind_typed_example::{check_probe, ProbeClient};

fn artifact(prefix: &str) -> (PathBuf, String) {
    let path = std::env::var_os(format!("PREBIND_{prefix}_TEST_PATH")).expect("explicit test path");
    let pin = std::env::var(format!("PREBIND_{prefix}_TEST_SHA256")).expect("explicit test pin");
    (path.into(), pin)
}

fn probe(runtime: Runtime, native: bool) -> Result<()> {
    let mut client = ProbeClient::resolve(runtime)?;
    check_probe(&mut client)?;
    let dynamic = client.runtime_mut().call("increment", json!({"n": 41}));
    if native {
        assert_eq!(dynamic.unwrap_err().kind(), std::io::ErrorKind::Unsupported);
    } else {
        assert_eq!(dynamic?, json!(42));
    }
    Ok(())
}

#[test]
#[ignore = "requires explicit authorization of the release artifacts built from this checkout"]
fn pinned_native_and_ipc_probe() -> Result<()> {
    let (library, native_pin) = artifact("NATIVE");
    let (executable, ipc_pin) = artifact("IPC");
    // SAFETY: This ignored test is only run with the explicitly authorized
    // release probe library built from this checkout and its independent pin.
    probe(
        unsafe { prebind_native::load(&library, &native_pin)? },
        true,
    )?;
    probe(
        Runtime::spawn(&executable, &ipc_pin, Duration::from_secs(5))?,
        false,
    )
}
