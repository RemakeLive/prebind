use std::env;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU32, Ordering};

use prebind::distribution::hash;
use ort::value::{Shape, SymbolicDimensions, TensorElementType, ValueType};

use super::*;
use crate::engine::Dimensions;

mod candle_fixture;
mod tokenizer_fixture;

struct Fixture(PathBuf);

impl Fixture {
    fn new() -> Result<Self> {
        static NEXT: AtomicU32 = AtomicU32::new(0);
        loop {
            let path = env::temp_dir().join(format!(
                "prebind-inference-{}-{}",
                std::process::id(),
                NEXT.fetch_add(1, Ordering::Relaxed)
            ));
            match fs::create_dir(&path) {
                Ok(()) => return Ok(Self(path.canonicalize()?)),
                Err(error) if error.kind() == ErrorKind::AlreadyExists => {}
                Err(error) => return Err(error),
            }
        }
    }

    fn config(&self, runtime: &Path, pin: String, bytes: &[u8]) -> Result<Config> {
        let model = self.0.join("model.onnx");
        fs::write(&model, bytes)?;
        Ok(Config {
            runtime: Some(runtime.into()),
            runtime_pin: Some(pin),
            model: Some(model),
            model_pin: Some(hash(bytes)),
            override_set: false,
        })
    }

    fn tokenizer(&self, bytes: &[u8]) -> Result<tokenizer::Config> {
        let path = self.0.join("tokenizer.json");
        fs::write(&path, bytes)?;
        Ok(tokenizer::Config {
            path: Some(path),
            pin: Some(hash(bytes)),
        })
    }

    fn candle(&self, bytes: &[u8]) -> Result<candle::Config> {
        let path = self.0.join("model.safetensors");
        fs::write(&path, bytes)?;
        Ok(candle::Config {
            path: Some(path),
            pin: Some(hash(bytes)),
        })
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn var(bytes: &mut Vec<u8>, mut value: u64) {
    while value >= 128 {
        bytes.push((value as u8 & 127) | 128);
        value >>= 7;
    }
    bytes.push(value as u8);
}

fn num(bytes: &mut Vec<u8>, field: u64, value: u64) {
    var(bytes, field << 3);
    var(bytes, value);
}

fn message(bytes: &mut Vec<u8>, field: u64, value: &[u8]) {
    var(bytes, (field << 3) | 2);
    var(bytes, value.len() as u64);
    bytes.extend_from_slice(value);
}

fn node(op: &str, output: &str) -> Vec<u8> {
    let mut node = Vec::new();
    message(&mut node, 1, b"x");
    message(&mut node, 2, output.as_bytes());
    message(&mut node, 4, op.as_bytes());
    node
}

fn info(name: &str, dims: &[Option<u64>], element: u64) -> Vec<u8> {
    let mut shape = Vec::new();
    for dim in dims {
        let mut value = Vec::new();
        match dim {
            Some(extent) => num(&mut value, 1, *extent),
            None => message(&mut value, 2, b"axis"),
        }
        message(&mut shape, 1, &value);
    }
    let mut tensor = Vec::new();
    num(&mut tensor, 1, element);
    message(&mut tensor, 2, &shape);
    let mut ty = Vec::new();
    message(&mut ty, 1, &tensor);
    let mut entry = Vec::new();
    message(&mut entry, 1, name.as_bytes());
    message(&mut entry, 2, &ty);
    entry
}

fn wrap_graph(graph: &[u8]) -> Vec<u8> {
    let mut bytes = vec![8, 8];
    message(&mut bytes, 7, graph);
    message(&mut bytes, 8, &[16, 13]);
    bytes
}

fn model(op: &str, dims: &[Option<u64>], inputs: usize, outputs: usize) -> Vec<u8> {
    let mut graph = Vec::new();
    for output in ["y", "z"].into_iter().take(outputs) {
        message(&mut graph, 1, &node(op, output));
    }
    message(&mut graph, 2, b"fixture");
    for input in ["x", "unused"].into_iter().take(inputs) {
        message(&mut graph, 11, &info(input, dims, 1));
    }
    for output in ["y", "z"].into_iter().take(outputs) {
        message(&mut graph, 12, &info(output, dims, 1));
    }
    wrap_graph(&graph)
}

#[test]
fn incomplete_config_and_invalid_input_do_not_start_the_engine() {
    let mut provider = ModelProvider::Pending(Config::default());
    for input in [
        vec![],
        vec![f32::NAN],
        vec![f32::INFINITY],
        vec![0.0; MAX_ELEMENTS + 1],
    ] {
        assert_eq!(
            provider.model_predict(input).unwrap_err().kind(),
            ErrorKind::InvalidInput
        );
        assert!(matches!(provider, ModelProvider::Pending(_)));
    }
    assert_eq!(
        provider.model_shape().unwrap_err().kind(),
        ErrorKind::PermissionDenied
    );
    assert_eq!(
        provider.model_predict(vec![0.0]).unwrap_err().kind(),
        ErrorKind::PermissionDenied
    );
}

#[test]
fn tokenizer_is_lazy_and_independent_with_bounded_unicode_roundtrips() -> Result<()> {
    let mut denied = tokenizer::Session::new(tokenizer::Config::default());
    assert_eq!(
        denied.encode("café").unwrap_err().kind(),
        ErrorKind::PermissionDenied
    );
    let fixture = Fixture::new()?;
    let config = fixture.tokenizer(&prebind::serde_json::to_vec(&tokenizer_fixture::wordlevel())?)?;
    let path = config.path.clone().unwrap();
    let mut provider = Provider {
        model: ModelProvider::Pending(Config::default()),
        tokenizer: tokenizer::Session::new(config),
        candle: candle::Session::new(candle::Config::default()),
    };
    assert_eq!(
        provider
            .tokenize("é".repeat(8 * 1024 + 1))
            .unwrap_err()
            .kind(),
        ErrorKind::InvalidInput
    );
    assert_eq!(
        provider.detokenize(vec![5; 4097]).unwrap_err().kind(),
        ErrorKind::InvalidInput
    );
    assert!(matches!(provider.tokenizer, tokenizer::Session::Pending(_)));
    assert_eq!(
        provider.candle_shape().unwrap_err().kind(),
        ErrorKind::PermissionDenied
    );
    assert_eq!(
        provider.model_shape().unwrap_err().kind(),
        ErrorKind::PermissionDenied
    );
    assert!(matches!(provider.tokenizer, tokenizer::Session::Pending(_)));
    assert_eq!(provider.tokenize("café 世界".into())?, [1, 2]);
    assert_eq!(
        provider.detokenize(vec![3, 1, 2, 4])?,
        "[CLS] café 世界 [SEP]"
    );
    fs::remove_file(path)?;
    assert_eq!(provider.tokenize("世界 café".into())?, [2, 1]);
    assert_eq!(provider.detokenize(vec![2, 1])?, "世界 café");

    assert_eq!(provider.tokenize("é".repeat(8 * 1024))?, [0]);
    assert_eq!(provider.tokenize("a ".repeat(4096))?, vec![5; 4096]);
    assert!(provider
        .tokenize("a ".repeat(4097))
        .unwrap_err()
        .to_string()
        .contains("output exceeds 4096"));
    assert_eq!(provider.detokenize(vec![5; 4096])?.len(), 8191);
    assert!(provider
        .detokenize(vec![1; 4096])
        .unwrap_err()
        .to_string()
        .contains("input exceeds 16 KiB of token text"));
    assert!(provider
        .detokenize(vec![1; 3000])
        .unwrap_err()
        .to_string()
        .contains("output exceeds 16 KiB"));
    assert_eq!(
        provider.detokenize(vec![u32::MAX]).unwrap_err().to_string(),
        "Unknown tokenizer ID"
    );
    assert_eq!(provider.detokenize(vec![1, 2])?, "café 世界");
    Ok(())
}

#[test]
fn candle_is_lazy_independent_and_reuses_validated_weights_after_input_errors() -> Result<()> {
    let fixture = Fixture::new()?;
    let config = fixture.candle(&candle_fixture::dense_relu())?;
    let path = config.path.clone().unwrap();
    let mut provider = Provider {
        model: ModelProvider::Pending(Config::default()),
        tokenizer: tokenizer::Session::new(tokenizer::Config::default()),
        candle: candle::Session::new(config),
    };
    for input in [
        vec![],
        vec![f32::NAN],
        vec![f32::INFINITY],
        vec![0.0; MAX_ELEMENTS + 1],
    ] {
        assert_eq!(
            provider.candle_predict(input).unwrap_err().kind(),
            ErrorKind::InvalidInput
        );
    }
    assert!(matches!(provider.candle, candle::Session::Pending(_)));
    assert_eq!(
        provider.model_shape().unwrap_err().kind(),
        ErrorKind::PermissionDenied
    );
    assert_eq!(
        provider.tokenize("foo".into()).unwrap_err().kind(),
        ErrorKind::PermissionDenied
    );
    assert!(matches!(provider.candle, candle::Session::Pending(_)));
    assert_eq!(provider.candle_shape()?, (2, 3));
    assert_eq!(provider.candle_predict(vec![2.0, 1.0])?, [0.0, 11.0, 0.0]);
    fs::remove_file(path)?;
    assert_eq!(
        provider.candle_predict(vec![1.0]).unwrap_err().kind(),
        ErrorKind::InvalidInput
    );
    assert_eq!(
        provider
            .candle_predict(vec![0.0, f32::NAN])
            .unwrap_err()
            .kind(),
        ErrorKind::InvalidInput
    );
    assert_eq!(provider.candle_predict(vec![-3.0, -2.0])?, [1.0, 0.0, 1.0]);
    Ok(())
}

#[test]
fn candle_rejects_untrusted_files_and_invalid_shapes_or_payloads() -> Result<()> {
    let fixture = Fixture::new()?;
    let mut wrong = fixture.candle(b"not a model; pin must be verified first")?;
    wrong.pin = Some("0".repeat(64));
    let mut wrong = candle::Session::new(wrong);
    assert_eq!(
        wrong.shape().unwrap_err().to_string(),
        "Candle model pin mismatch"
    );
    assert_eq!(
        wrong.shape().unwrap_err().to_string(),
        "Candle session is unavailable"
    );
    let invalid = candle::Config {
        path: Some(fixture.0.join("does-not-exist")),
        pin: Some("not-a-pin".into()),
    };
    assert_eq!(
        candle::Session::new(invalid)
            .shape()
            .unwrap_err()
            .to_string(),
        "Candle requires a valid SHA-256 pin"
    );
    let config = fixture.candle(&[])?;
    fs::OpenOptions::new()
        .write(true)
        .open(config.path.as_ref().unwrap())?
        .set_len(8 * 1024 * 1024 + 1)?;
    assert_eq!(
        candle::Session::new(config)
            .shape()
            .unwrap_err()
            .to_string(),
        "Candle model exceeds 8 MiB"
    );
    #[cfg(unix)]
    {
        let mut config = fixture.candle(&candle_fixture::dense_relu())?;
        let alias = fixture.0.join("alias.safetensors");
        std::os::unix::fs::symlink(config.path.unwrap(), &alias)?;
        config.path = Some(alias);
        assert_eq!(
            candle::Session::new(config).shape().unwrap_err().kind(),
            ErrorKind::PermissionDenied
        );
    }
    let wrong_shape = |shape: &str, bias: &str, dtype: &str, offsets: &str| {
        candle_fixture::file(
            &format!(
                r#"{{"weight":{{"dtype":"{dtype}","shape":{shape},"data_offsets":{offsets}}},"bias":{{"dtype":"F32","shape":{bias},"data_offsets":[24,36]}}}}"#
            ),
            &[1.0; 9],
        )
    };
    let data_nan = candle_fixture::file(
        r#"{"weight":{"dtype":"F32","shape":[1,1],"data_offsets":[0,4]},"bias":{"dtype":"F32","shape":[1],"data_offsets":[4,8]}}"#,
        &[1.0, f32::NAN],
    );
    let model = candle_fixture::dense_relu();
    for bytes in [
        b"not safetensors".to_vec(),
        u64::MAX.to_le_bytes().to_vec(),
        model[..model.len() - 1].to_vec(),
        wrong_shape("[0,2]", "[3]", "F32", "[0,24]"),
        wrong_shape("[3,16385]", "[3]", "F32", "[0,24]"),
        wrong_shape("[1025,1024]", "[1025]", "F32", "[0,24]"),
        wrong_shape("[3,2,1]", "[3]", "F32", "[0,24]"),
        wrong_shape("[3,2]", "[1,3]", "F32", "[0,24]"),
        wrong_shape("[3,2]", "[2]", "F32", "[0,24]"),
        wrong_shape("[3,2]", "[3]", "I32", "[0,24]"),
        wrong_shape("[3,2]", "[3]", "F32", "[1,25]"),
        candle_fixture::file(
            r#"{"weight":{"dtype":"F32","shape":[1,1],"data_offsets":[0,4]},"weight":{"dtype":"F32","shape":[1,1],"data_offsets":[0,4]},"bias":{"dtype":"F32","shape":[1],"data_offsets":[4,8]}}"#,
            &[1.0; 2],
        ),
        candle_fixture::file(
            r#"{"weight":{"dtype":"F32","shape":[1,1],"data_offsets":[0,4]},"bias":{"dtype":"F32","shape":[1],"data_offsets":[4,8]},"extra":{"dtype":"F32","shape":[1],"data_offsets":[8,12]}}"#,
            &[1.0; 3],
        ),
        data_nan,
    ] {
        assert_eq!(
            candle::Session::new(fixture.candle(&bytes)?)
                .shape()
                .unwrap_err()
                .kind(),
            ErrorKind::InvalidData
        );
    }
    Ok(())
}

#[test]
fn candle_rejects_nonfinite_preactivation_before_relu_can_discard_it() -> Result<()> {
    let fixture = Fixture::new()?;
    let model = candle_fixture::file(
        r#"{"weight":{"dtype":"F32","shape":[1,1],"data_offsets":[0,4]},"bias":{"dtype":"F32","shape":[1],"data_offsets":[4,8]}}"#,
        &[-f32::MAX, 0.0],
    );
    let mut candle = candle::Session::new(fixture.candle(&model)?);
    assert_eq!(
        candle.predict(vec![2.0]).unwrap_err().kind(),
        ErrorKind::InvalidData
    );
    assert_eq!(
        candle.predict(vec![-2.0]).unwrap_err().kind(),
        ErrorKind::InvalidData
    );
    assert_eq!(candle.predict(vec![0.0])?, [0.0]);
    Ok(())
}

#[test]
fn tokenizer_verifies_file_pin_and_rejects_invalid_json_padding_and_truncation() -> Result<()> {
    let fixture = Fixture::new()?;
    let mut config = fixture.tokenizer(b"not valid JSON: private file contents")?;
    config.pin = Some("0".repeat(64));
    let mut session = tokenizer::Session::new(config);
    assert_eq!(
        session.encode("café").unwrap_err().to_string(),
        "Tokenizer pin mismatch"
    );
    assert!(matches!(
        session,
        tokenizer::Session::Failed(ErrorKind::PermissionDenied)
    ));
    let config = fixture.tokenizer(b"not valid JSON: private file contents")?;
    let mut session = tokenizer::Session::new(config);
    assert_eq!(
        session.encode("café").unwrap_err().to_string(),
        "Invalid tokenizer JSON"
    );
    for (field, setting) in [
        (
            "padding",
            prebind::json!({"strategy":{"Fixed":99999999},"direction":"Right","pad_to_multiple_of":null,"pad_id":0,"pad_type_id":0,"pad_token":"[UNK]"}),
        ),
        (
            "truncation",
            prebind::json!({"max_length":99999999,"strategy":"LongestFirst","stride":0,"direction":"Right"}),
        ),
    ] {
        let mut value = tokenizer_fixture::wordlevel();
        value[field] = setting;
        let config = fixture.tokenizer(&prebind::serde_json::to_vec(&value)?)?;
        let error = tokenizer::Session::new(config).encode("café").unwrap_err();
        assert_eq!(
            error.to_string(),
            "Tokenizer truncation and padding are not supported"
        );
    }
    let bytes = prebind::serde_json::to_vec(&tokenizer_fixture::wordlevel())?;
    let mut config = fixture.tokenizer(&bytes)?;
    config.path = Some("relative.json".into());
    assert_eq!(
        tokenizer::Session::new(config)
            .encode("café")
            .unwrap_err()
            .kind(),
        ErrorKind::PermissionDenied
    );
    #[cfg(unix)]
    {
        let path = fixture.0.join("tokenizer.json");
        let alias = fixture.0.join("alias");
        let dir = fixture.0.join("dir");
        fs::create_dir(&dir)?;
        let dir_alias = fixture.0.join("dir-alias");
        std::os::unix::fs::symlink(&dir, &dir_alias)?;
        fs::write(dir.join("tokenizer.json"), &bytes)?;
        std::os::unix::fs::symlink(&path, &alias)?;
        for path in [alias, dir_alias.join("tokenizer.json")] {
            let config = tokenizer::Config {
                path: Some(path),
                pin: Some(hash(&bytes)),
            };
            assert_eq!(
                tokenizer::Session::new(config)
                    .encode("café")
                    .unwrap_err()
                    .kind(),
                ErrorKind::PermissionDenied
            );
        }
    }
    let config = fixture.tokenizer(&bytes)?;
    fs::OpenOptions::new()
        .write(true)
        .open(config.path.as_ref().unwrap())?
        .set_len(16 * 1024 * 1024 + 1)?;
    assert_eq!(
        tokenizer::Session::new(config)
            .encode("café")
            .unwrap_err()
            .to_string(),
        "Tokenizer JSON exceeds 16 MiB"
    );
    Ok(())
}

#[test]
fn verifies_both_pins_and_model_limits_before_loading_runtime() -> Result<()> {
    let fixture = Fixture::new()?;
    let runtime = fixture.0.join("not-a-runtime");
    fs::write(&runtime, b"not a library")?;
    let bytes = model("Relu", &[Some(4)], 1, 1);
    let pin = prebind::digest(&runtime)?;
    let mut config = fixture.config(&runtime, pin.clone(), &bytes)?;
    config.model_pin = Some("0".repeat(64));
    let error = ModelProvider::Pending(config).model_shape().unwrap_err();
    assert_eq!(error.kind(), ErrorKind::PermissionDenied);
    assert!(error.to_string().contains("model pin mismatch"));
    let config = fixture.config(&runtime, "0".repeat(64), &bytes)?;
    let error = ModelProvider::Pending(config).model_shape().unwrap_err();
    assert_eq!(error.kind(), ErrorKind::PermissionDenied);
    assert!(error.to_string().contains("Runtime pin mismatch"));

    let mut config = fixture.config(&runtime, pin.clone(), &bytes)?;
    config.override_set = true;
    assert!(config
        .verify()
        .unwrap_err()
        .to_string()
        .contains("overrides"));
    config.override_set = false;
    config.runtime = Some("relative".into());
    assert!(config
        .verify()
        .unwrap_err()
        .to_string()
        .contains("absolute"));
    config.runtime = Some(runtime.clone());
    #[cfg(unix)]
    {
        let link = fixture.0.join("alias");
        std::os::unix::fs::symlink(&fixture.0, &link)?;
        config.runtime = Some(link.join("not-a-runtime"));
        assert!(config
            .verify()
            .unwrap_err()
            .to_string()
            .contains("symlinks"));
        config.runtime = Some(runtime);
    }
    fs::OpenOptions::new()
        .write(true)
        .open(config.model.as_ref().unwrap())?
        .set_len(64 * 1024 * 1024 + 1)?;
    assert!(config
        .verify()
        .unwrap_err()
        .to_string()
        .contains("exceeds 64 MiB"));
    Ok(())
}

#[test]
fn rejects_malformed_and_external_tensor_data_in_nested_messages() -> Result<()> {
    onnx::self_contained(&model("Relu", &[Some(4)], 1, 1))?;
    for corrupt in [&[][..], &[8, 8, 58, 128], &[8, 8, 58, 1, 0]] {
        assert_eq!(
            onnx::self_contained(corrupt).unwrap_err().kind(),
            ErrorKind::InvalidData
        );
    }
    let nested = |field, body: &[u8]| {
        let mut bytes = Vec::new();
        message(&mut bytes, field, body);
        bytes
    };
    for external in [&[112, 1][..], &[106, 0]] {
        let graph = nested(5, external);
        let sparse = nested(15, &nested(2, external));
        let attribute = nested(1, &nested(5, &nested(6, &graph)));
        let mut function = wrap_graph(&[]);
        message(
            &mut function,
            25,
            &nested(11, &nested(23, &nested(1, external))),
        );
        for bytes in [
            wrap_graph(&graph),
            wrap_graph(&sparse),
            wrap_graph(&attribute),
            function,
        ] {
            assert!(onnx::self_contained(&bytes)
                .unwrap_err()
                .to_string()
                .contains("external"));
        }
    }
    Ok(())
}

#[test]
fn only_bounded_static_float32_tensor_shapes_are_accepted() -> Result<()> {
    let ty = |dims: &[i64], ty| ValueType::Tensor {
        ty,
        shape: Shape::new(dims.iter().copied()),
        dimension_symbols: SymbolicDimensions::empty(dims.len()),
    };
    let float = TensorElementType::Float32;
    let dims = Dimensions::new(&ty(&[1, 2, 64, 128], float))?;
    assert_eq!(dims.extents, [1, 2, 64, 128]);
    assert_eq!(dims.count, MAX_ELEMENTS);
    for dims in [
        &[][..],
        &[0],
        &[-1],
        &[1, 1, 1, 1, 1],
        &[129, 128],
        &[i64::MAX, i64::MAX],
    ] {
        assert!(Dimensions::new(&ty(dims, float)).is_err());
    }
    assert!(Dimensions::new(&ty(&[4], TensorElementType::Int32)).is_err());
    Ok(())
}

#[test]
#[ignore = "requires an independently pinned local ONNX Runtime shared library"]
fn pinned_onnx_runtime_runs_relu_and_validates_real_model_shapes() -> Result<()> {
    let env = Config::from_env();
    let library = env.runtime.expect("set PREBIND_INFERENCE_RUNTIME");
    let pin = env.runtime_pin.expect("set PREBIND_INFERENCE_RUNTIME_SHA256");
    assert!(!env.override_set);
    let fixture = Fixture::new()?;
    let test_model = model("Relu", &[Some(1), Some(4)], 1, 1);
    let config = fixture.config(&library, pin, &test_model)?;
    let (verified, bytes) = config.verify()?;
    let environment = engine::environment(verified)?;
    let mut provider = ModelProvider::Ready(Box::new(Model::load(&environment, &bytes)?));
    assert_eq!(provider.model_shape()?, (vec![1, 4], vec![1, 4]));
    for input in [vec![-1.0, 2.0, -3.0, 4.0], vec![0.0, -0.5, 1.5, 100.0]] {
        let expected: Vec<_> = input.iter().map(|&n: &f32| n.max(0.0)).collect();
        assert_eq!(provider.model_predict(input)?, expected);
        assert_eq!(
            provider.model_predict(vec![0.0; 3]).unwrap_err().kind(),
            ErrorKind::InvalidInput
        );
        assert_eq!(
            provider
                .model_predict(vec![f32::NAN; 4])
                .unwrap_err()
                .kind(),
            ErrorKind::InvalidInput
        );
    }
    for invalid in [
        model("Relu", &[None, Some(4)], 1, 1),
        model("Relu", &[Some(4)], 2, 1),
        model("Relu", &[Some(4)], 1, 2),
        model("Relu", &[Some(16_385)], 1, 1),
    ] {
        assert!(Model::load(&environment, &invalid).is_err());
    }
    assert!(Model::load(&environment, &wrap_graph(&[])).is_err());
    let bad_output = Model::load(&environment, &model("Exp", &[Some(4)], 1, 1))?;
    let mut fault = ModelProvider::Ready(Box::new(bad_output));
    assert_eq!(
        fault.model_predict(vec![100.0; 4]).unwrap_err().kind(),
        ErrorKind::InvalidData
    );
    assert!(matches!(fault, ModelProvider::Failed(_)));
    assert!(fault.model_predict(vec![0.0; 4]).is_err());
    println!("Pinned ONNX Runtime API {}: CPU ReLU passed; malformed, dynamic, extra I/O, and non-finite output rejected", ort::MINOR_VERSION);
    Ok(())
}
