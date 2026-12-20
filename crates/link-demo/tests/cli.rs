use std::process::Command;

#[test]
fn cli_requires_an_explicit_artifact_and_pin() {
    let output = Command::new(env!("CARGO_BIN_EXE_link-demo"))
        .arg("unused-artifact")
        .output()
        .unwrap();
    assert!(!output.status.success());
    assert!(String::from_utf8_lossy(&output.stderr).contains("usage: link-demo PATH PIN"));
}

#[test]
#[ignore = "requires explicit LINK_PROVIDER_PATH and LINK_PROVIDER_SHA256 from a trusted local build"]
fn cli_checks_the_independently_built_provider() {
    let artifact = std::env::var_os("LINK_PROVIDER_PATH").expect("explicit local artifact");
    let pin = std::env::var_os("LINK_PROVIDER_SHA256").expect("explicit authorized pin");
    let output = Command::new(env!("CARGO_BIN_EXE_link-demo"))
        .arg(artifact)
        .arg(pin)
        .output()
        .unwrap();
    assert!(output.status.success(), "{output:?}");
    assert!(String::from_utf8_lossy(&output.stdout).contains("v1 conformance passed"));
}
