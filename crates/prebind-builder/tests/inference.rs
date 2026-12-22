#![forbid(unsafe_code)]

mod common;

use common::consumer_target;
use std::fs;
use std::io;
use std::process::Command;

#[path = "../../../examples/inference/provider/src/tests/candle_fixture.rs"]
mod candle_fixture;
#[path = "../../../examples/inference/provider/src/tests/tokenizer_fixture.rs"]
mod tokenizer_fixture;

#[test]
fn prepared_inference_uses_independently_pinned_tokenizer_and_candle_in_micro() -> io::Result<()> {
    let temp = tempfile::tempdir()?;
    let root = temp.path().canonicalize()?;
    let app = root.join("inference-client");
    let tokenizer = root.join("tokenizer.json");
    let bytes = prebind::serde_json::to_vec(&tokenizer_fixture::wordlevel())?;
    let pin = prebind::distribution::hash(&bytes);
    fs::write(&tokenizer, bytes)?;
    let candle = root.join("model.safetensors");
    let bytes = candle_fixture::dense_relu();
    let candle_pin = prebind::distribution::hash(&bytes);
    fs::write(&candle, bytes)?;
    let cli = |args: &[&str], tokenizer_pin: Option<&str>, model_pin: Option<&str>| {
        let mut command = Command::new(env!("CARGO_BIN_EXE_prebind-builder"));
        command
            .current_dir(if args[0] == "new" { &root } else { &app })
            .env("CARGO_NET_OFFLINE", "true")
            .env("PREBIND_CACHE_DIR", root.join("cache"))
            .env("CARGO_TARGET_DIR", consumer_target())
            .env_remove("PREBIND_INFERENCE_RUNTIME")
            .env_remove("PREBIND_INFERENCE_RUNTIME_SHA256")
            .env_remove("PREBIND_INFERENCE_MODEL")
            .env_remove("PREBIND_INFERENCE_MODEL_SHA256")
            .env_remove("PREBIND_INFERENCE_TOKENIZER")
            .env_remove("PREBIND_INFERENCE_TOKENIZER_SHA256")
            .env_remove("PREBIND_INFERENCE_CANDLE_MODEL")
            .env_remove("PREBIND_INFERENCE_CANDLE_MODEL_SHA256")
            .args(args);
        if let Some(pin) = tokenizer_pin {
            command
                .env("PREBIND_INFERENCE_TOKENIZER", &tokenizer)
                .env("PREBIND_INFERENCE_TOKENIZER_SHA256", pin);
        }
        if let Some(pin) = model_pin {
            command
                .env("PREBIND_INFERENCE_CANDLE_MODEL", &candle)
                .env("PREBIND_INFERENCE_CANDLE_MODEL_SHA256", pin);
        }
        let result = command.output()?;
        assert!(
            result.status.success(),
            "{args:?}\n{}\n{}",
            String::from_utf8_lossy(&result.stdout),
            String::from_utf8_lossy(&result.stderr)
        );
        Ok::<_, io::Error>(String::from_utf8(result.stdout).unwrap())
    };
    cli(
        &["new", "inference-client", "--profile", "micro"],
        None,
        None,
    )?;
    assert!(cli(&["prepare", "inference"], None, None)?.contains("provider=inference"));
    cli(&["add", "inference"], None, None)?;
    cli(&["install"], None, None)?;
    assert!(cli(&["check"], None, None)?.contains("installation=verified"));
    let info = cli(&["info", "inference"], None, None)?;
    assert!(info.contains("package_version=1.2.0"));
    assert!(info.contains("method=tokenize"));
    assert!(info.contains("method=detokenize"));
    assert!(info.contains("method=candle_shape"));
    assert!(info.contains("method=candle_predict"));
    fs::write(
        app.join("src/main.rs"),
        r#"
include!("../.prebind/modules.rs");
fn main() -> prebind::Result<()> {
    let mut api = inference::connect()?;
    assert!(api.model_shape().unwrap_err().to_string().contains("Inference access denied"));
    let mut predict = inference::connect()?;
    assert!(predict.model_predict(vec![1.0, 2.0]).unwrap_err().to_string().contains("Inference access denied"));
    match std::env::var("PREBIND_INFERENCE_CANDLE_MODEL_SHA256").as_deref() {
        Err(_) => {
            assert!(api.candle_shape().unwrap_err().to_string().contains("Candle access denied"));
            println!("Inference Micro Candle default deny passed");
        }
        Ok(pin) if pin.bytes().all(|byte| byte == b'0') => {
            assert!(api.candle_shape().unwrap_err().to_string().contains("Candle model pin mismatch"));
            println!("Inference Micro wrong Candle pin denied");
        }
        Ok(_) => {
            assert_eq!(api.candle_shape()?, (2, 3));
            assert_eq!(api.candle_predict(vec![2.0, 1.0])?, [0.0, 11.0, 0.0]);
            assert!(api.candle_predict(vec![1.0]).is_err());
            assert!(api.candle_predict(vec![0.0, f32::NAN]).is_err());
            assert_eq!(api.candle_predict(vec![-3.0, -2.0])?, [1.0, 0.0, 1.0]);
            println!("Inference Micro Candle passed without ONNX assets");
        }
    }
    match std::env::var("PREBIND_INFERENCE_TOKENIZER_SHA256").as_deref() {
        Err(_) => {
            assert!(api.tokenize("café".into()).unwrap_err().to_string().contains("Tokenizer access denied"));
            println!("Inference Micro default deny passed");
        }
        Ok(pin) if pin.bytes().all(|byte| byte == b'0') => {
            assert!(api.tokenize("café".into()).unwrap_err().to_string().contains("Tokenizer pin mismatch"));
            println!("Inference Micro wrong tokenizer pin denied");
        }
        Ok(_) => {
            for (text, ids) in [("café 世界", vec![1, 2]), ("世界 café", vec![2, 1])] {
                assert_eq!(api.tokenize(text.into())?, ids);
                assert_eq!(api.detokenize(ids)?, text);
            }
            assert_eq!(api.detokenize(vec![3, 1, 4])?, "[CLS] café [SEP]");
            assert!(api.detokenize(vec![999]).unwrap_err().to_string().contains("Unknown tokenizer ID"));
            assert!(api.model_predict(vec![1.0]).is_err());
            assert_eq!(api.tokenize("café".into())?, [1]);
            println!("Inference Micro tokenizer passed without ONNX assets");
        }
    }
    Ok(())
}
"#,
    )?;
    let denied = cli(&["run"], None, None)?;
    assert!(denied.contains("Inference Micro default deny passed"));
    assert!(denied.contains("Inference Micro Candle default deny passed"));
    let wrong = "0".repeat(64);
    let candle_only = cli(&["run"], Some(&wrong), Some(&candle_pin))?;
    assert!(candle_only.contains("Inference Micro wrong tokenizer pin denied"));
    assert!(candle_only.contains("Inference Micro Candle passed without ONNX assets"));
    let tokenizer_only = cli(&["run"], Some(&pin), Some(&wrong))?;
    assert!(tokenizer_only.contains("Inference Micro wrong Candle pin denied"));
    assert!(tokenizer_only.contains("Inference Micro tokenizer passed without ONNX assets"));
    let lock = fs::read_to_string(app.join("Cargo.lock"))?;
    assert!(!lock.contains("name = \"tokenizers\""));
    assert!(!lock.contains("name = \"ort\""));
    assert!(!lock.contains("name = \"candle-core\""));
    assert!(!lock.contains("name = \"safetensors\""));
    Ok(())
}
