#![forbid(unsafe_code)]

use std::io::{self, ErrorKind, Write};
use std::path::PathBuf;

use prebind_typed_example::{check_probe, ProbeClient};

fn open_artifact(prefix: &str) -> io::Result<ProbeClient> {
    let path = PathBuf::from(
        std::env::var_os(format!("PREBIND_{prefix}_PATH")).expect("locally built component"),
    );
    let pin = std::env::var(format!("PREBIND_{prefix}_SHA256")).expect("approved component pin");
    ProbeClient::resolve(prebind_component::open(&path, &pin)?)
}

#[test]
fn rejects_wrong_pin_and_oversized_file_without_compiling() -> io::Result<()> {
    let mut file = tempfile::NamedTempFile::new()?;
    file.write_all(b"not a component")?;
    file.flush()?;
    assert!(matches!(prebind_component::open(file.path(), &"0".repeat(64)),
        Err(e) if e.kind() == ErrorKind::PermissionDenied));
    file.as_file().set_len(8 * 1024 * 1024 + 1)?;
    assert!(matches!(prebind_component::open(file.path(), &"0".repeat(64)),
        Err(e) if e.kind() == ErrorKind::InvalidInput));
    Ok(())
}

#[test]
#[ignore = "requires a locally built and explicitly pinned probe component"]
fn shared_probe_over_component_model() -> io::Result<()> {
    check_probe(&mut open_artifact("COMPONENT_TEST")?)
}

#[test]
#[ignore = "requires a locally built and explicitly pinned trap-fixture component"]
fn traps_enforce_fuel_memory_and_instance_lifecycle() -> io::Result<()> {
    for (input, reason) in [
        (u64::MAX - 1, "fuel"),
        (u64::MAX - 2, "unreachable"),
        (u64::MAX - 3, "grow"),
    ] {
        let mut client = open_artifact("COMPONENT_TRAP")?;
        let error = client.increment(input).unwrap_err();
        assert!(
            error.to_string().contains(reason),
            "expected {reason}, got {error}"
        );
        assert!(client
            .noop()
            .unwrap_err()
            .to_string()
            .contains("disabled after a trap"));
    }
    Ok(())
}
