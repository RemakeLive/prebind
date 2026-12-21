#![forbid(unsafe_code)]

use std::fs;
use std::io;
use std::process::Command;

#[test]
fn prepared_inference_is_denied_without_pinned_assets_in_a_micro_project() -> io::Result<()> {
    let temp = tempfile::tempdir()?;
    let root = temp.path().canonicalize()?;
    let app = root.join("client");
    let cli = |args: &[&str]| {
        let result = Command::new(env!("CARGO_BIN_EXE_link-builder"))
            .current_dir(if args[0] == "new" { &root } else { &app })
            .env("CARGO_NET_OFFLINE", "true")
            .env("LINK_CACHE_DIR", root.join("cache"))
            .env("CARGO_TARGET_DIR", root.join("target"))
            .env_remove("LINK_INFERENCE_RUNTIME")
            .env_remove("LINK_INFERENCE_RUNTIME_SHA256")
            .env_remove("LINK_INFERENCE_MODEL")
            .env_remove("LINK_INFERENCE_MODEL_SHA256")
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
    cli(&["new", "client", "--profile", "micro"])?;
    assert!(cli(&["prepare", "inference"])?.contains("provider=inference"));
    cli(&["add", "inference"])?;
    cli(&["install"])?;
    assert!(cli(&["check"])?.contains("installation=verified"));
    fs::write(
        app.join("src/main.rs"),
        r#"
include!("../.link/modules.rs");
fn main() -> link::Result<()> {
    let mut shape = inference::connect()?;
    assert!(shape.model_shape().unwrap_err().to_string().contains("Inference access denied"));
    let mut predict = inference::connect()?;
    assert!(predict.model_predict(vec![1.0, 2.0]).unwrap_err().to_string().contains("Inference access denied"));
    println!("Inference Micro default deny passed");
    Ok(())
}
"#,
    )?;
    assert!(cli(&["run"])?.contains("Inference Micro default deny passed"));
    Ok(())
}
