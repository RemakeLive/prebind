use std::env;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU32, Ordering};

use link::distribution::hash;
use ort::value::{Shape, SymbolicDimensions, TensorElementType, ValueType};

use super::*;
use crate::engine::Dimensions;

struct Fixture(PathBuf);

impl Fixture {
    fn new() -> Result<Self> {
        static NEXT: AtomicU32 = AtomicU32::new(0);
        loop {
            let path = env::temp_dir().join(format!(
                "link-inference-{}-{}",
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
    let mut provider = Provider::Pending(Config::default());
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
        assert!(matches!(provider, Provider::Pending(_)));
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
fn verifies_both_pins_and_model_limits_before_loading_runtime() -> Result<()> {
    let fixture = Fixture::new()?;
    let runtime = fixture.0.join("not-a-runtime");
    fs::write(&runtime, b"not a library")?;
    let bytes = model("Relu", &[Some(4)], 1, 1);
    let pin = link::digest(&runtime)?;
    let mut config = fixture.config(&runtime, pin.clone(), &bytes)?;
    config.model_pin = Some("0".repeat(64));
    let error = Provider::Pending(config).model_shape().unwrap_err();
    assert_eq!(error.kind(), ErrorKind::PermissionDenied);
    assert!(error.to_string().contains("model pin mismatch"));
    let config = fixture.config(&runtime, "0".repeat(64), &bytes)?;
    let error = Provider::Pending(config).model_shape().unwrap_err();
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
    let library = env.runtime.expect("set LINK_INFERENCE_RUNTIME");
    let pin = env.runtime_pin.expect("set LINK_INFERENCE_RUNTIME_SHA256");
    assert!(!env.override_set);
    let fixture = Fixture::new()?;
    let test_model = model("Relu", &[Some(1), Some(4)], 1, 1);
    let config = fixture.config(&library, pin, &test_model)?;
    let (verified, bytes) = config.verify()?;
    let environment = engine::environment(verified)?;
    let mut provider = Provider::Ready(Box::new(Model::load(&environment, &bytes)?));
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
    let mut fault = Provider::Ready(Box::new(bad_output));
    assert_eq!(
        fault.model_predict(vec![100.0; 4]).unwrap_err().kind(),
        ErrorKind::InvalidData
    );
    assert!(matches!(fault, Provider::Failed(_)));
    assert!(fault.model_predict(vec![0.0; 4]).is_err());
    println!("Pinned ONNX Runtime API {}: CPU ReLU passed; malformed, dynamic, extra I/O, and non-finite output rejected", ort::MINOR_VERSION);
    Ok(())
}
