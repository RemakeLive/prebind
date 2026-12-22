#![forbid(unsafe_code)]

use std::process::Command;

use prebind::Result;

#[test]
#[ignore = "requires explicit authorization of the local abort-fixture library; run with core dumps disabled"]
fn trusted_native_abort_terminates_only_disposable_test_child() -> Result<()> {
    let host = std::env::var_os("PREBIND_ABORT_HOST_PATH").expect("local disposable test host");
    let library = std::env::var_os("PREBIND_ABORT_TEST_PATH").expect("trusted fixture path");
    let pin = std::env::var_os("PREBIND_ABORT_TEST_SHA256").expect("trusted fixture pin");
    let status = Command::new(host).args([library, pin]).status()?;
    #[cfg(unix)]
    {
        use std::os::unix::process::ExitStatusExt;
        assert_eq!(status.signal(), Some(6), "{status}");
    }
    #[cfg(windows)]
    assert!(!status.success(), "{status}");
    Ok(())
}
