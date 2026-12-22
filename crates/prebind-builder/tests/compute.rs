#![forbid(unsafe_code)]

mod common;

use common::consumer_target;
use std::fs;
use std::io;
use std::process::Command;

#[test]
fn prepared_compute_denies_gpu_access_by_default_in_a_micro_project() -> io::Result<()> {
    let temp = tempfile::tempdir()?;
    let root = temp.path().canonicalize()?;
    let app = root.join("compute-client");
    let cli = |args: &[&str]| {
        let result = Command::new(env!("CARGO_BIN_EXE_prebind-builder"))
            .current_dir(if args[0] == "new" { &root } else { &app })
            .env("CARGO_NET_OFFLINE", "true")
            .env("PREBIND_CACHE_DIR", root.join("cache"))
            .env("CARGO_TARGET_DIR", consumer_target())
            .env_remove("PREBIND_COMPUTE_GPU")
            .args(args)
            .output()?;
        assert!(
            result.status.success(),
            "{args:?}\n{}\n{}",
            String::from_utf8_lossy(&result.stdout),
            String::from_utf8_lossy(&result.stderr)
        );
        Ok::<_, io::Error>(String::from_utf8(result.stdout).unwrap())
    };
    cli(&["new", "compute-client", "--profile", "micro"])?;
    assert!(cli(&["prepare", "compute"])?.contains("provider=compute"));
    cli(&["add", "compute"])?;
    cli(&["install"])?;
    assert!(cli(&["check"])?.contains("installation=verified"));
    fs::write(
        app.join("src/main.rs"),
        r#"
include!("../.prebind/modules.rs");
fn main() -> prebind::Result<()> {
    compute::with(|api| {
        for error in [
            api.gpu_adapter().unwrap_err(),
            api.gpu_grayscale(vec![0, 64, 255, 17].into()).unwrap_err(),
            api.gpu_invert(vec![0, 64, 255, 17].into()).unwrap_err(),
        ] {
            assert!(error.to_string().contains("Compute GPU access denied"));
        }
        println!("Compute Micro default deny passed");
        Ok(())
    })
}
"#,
    )?;
    assert!(cli(&["run"])?.contains("Compute Micro default deny passed"));
    Ok(())
}
