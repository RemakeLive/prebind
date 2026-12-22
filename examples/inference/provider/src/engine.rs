use std::env;
use std::fs::{self, File, Metadata};
use std::io::{self, ErrorKind, Read};
use std::path::{Component, Path, PathBuf};
use std::sync::Arc;

use prebind::distribution::{hash, valid_pin};
use prebind::Result;
use ort::environment::Environment;
use ort::session::Session;
use ort::value::{Shape, Tensor, TensorElementType, ValueType};

use crate::onnx;

pub(super) const MAX_ELEMENTS: usize = 16_384;
const MAX_MODEL: u64 = 64 * 1024 * 1024;

#[derive(Default)]
pub(super) struct Config {
    pub(super) runtime: Option<PathBuf>,
    pub(super) runtime_pin: Option<String>,
    pub(super) model: Option<PathBuf>,
    pub(super) model_pin: Option<String>,
    pub(super) override_set: bool,
}

impl Config {
    pub(super) fn from_env() -> Self {
        Self {
            runtime: env::var_os("PREBIND_INFERENCE_RUNTIME").map(PathBuf::from),
            runtime_pin: env::var("PREBIND_INFERENCE_RUNTIME_SHA256").ok(),
            model: env::var_os("PREBIND_INFERENCE_MODEL").map(PathBuf::from),
            model_pin: env::var("PREBIND_INFERENCE_MODEL_SHA256").ok(),
            override_set: [
                "ORT_DYLIB_PATH",
                "ORT_LOAD_CONFIG_FROM_MODEL",
                "ORT_INTRA_OP_NUM_THREADS",
                "ORT_INTER_OP_NUM_THREADS",
            ]
            .iter()
            .any(|name| env::var_os(name).is_some()),
        }
    }

    pub(super) fn verify(&self) -> Result<(&Path, Vec<u8>)> {
        let (Some(runtime), Some(runtime_pin), Some(model), Some(model_pin)) = (
            &self.runtime,
            &self.runtime_pin,
            &self.model,
            &self.model_pin,
        ) else {
            return Err(denied(
                "Inference access denied; runtime and model paths and SHA-256 pins are required",
            ));
        };
        if self.override_set {
            return Err(denied(
                "Inference does not permit ONNX Runtime environment overrides",
            ));
        }
        if !valid_pin(runtime_pin) || !valid_pin(model_pin) {
            return Err(denied("Inference requires valid SHA-256 pins"));
        }
        regular(runtime)?;
        regular(model)?;
        let file = File::open(model).map_err(|_| denied("could not open the pinned ONNX model"))?;
        if file
            .metadata()
            .map_err(|_| denied("could not inspect the ONNX model"))?
            .len()
            > MAX_MODEL
        {
            return Err(invalid("ONNX model exceeds 64 MiB"));
        }
        let mut bytes = Vec::new();
        file.take(MAX_MODEL + 1)
            .read_to_end(&mut bytes)
            .map_err(|_| denied("could not read the ONNX model"))?;
        if bytes.len() as u64 > MAX_MODEL {
            return Err(invalid("ONNX model exceeds 64 MiB"));
        }
        if !hash(&bytes).eq_ignore_ascii_case(model_pin) {
            return Err(denied("ONNX model pin mismatch"));
        }
        let digest = prebind::digest(runtime)
            .map_err(|_| denied("could not read the pinned ONNX Runtime library"))?;
        if !digest.eq_ignore_ascii_case(runtime_pin) {
            return Err(denied("ONNX Runtime pin mismatch"));
        }
        onnx::self_contained(&bytes)?;
        Ok((runtime, bytes))
    }
}

pub(super) fn regular(path: &Path) -> Result<()> {
    if !path.is_absolute()
        || path
            .components()
            .any(|part| matches!(part, Component::ParentDir | Component::CurDir))
    {
        return Err(denied(
            "Inference requires absolute local runtime and model paths",
        ));
    }
    #[cfg(windows)]
    for component in path.components() {
        use std::path::Prefix;
        let valid = match component {
            Component::Prefix(prefix) => {
                matches!(prefix.kind(), Prefix::Disk(_) | Prefix::VerbatimDisk(_))
            }
            Component::Normal(part) => !part.to_string_lossy().contains(':'),
            _ => true,
        };
        if !valid {
            return Err(denied(
                "Inference requires absolute local runtime and model paths",
            ));
        }
    }
    for (i, ancestor) in path.ancestors().enumerate() {
        let metadata = fs::symlink_metadata(ancestor)
            .map_err(|_| denied("Inference runtime or model path is unavailable"))?;
        let kind = if i == 0 {
            metadata.is_file()
        } else {
            metadata.is_dir()
        };
        if !kind || symlink_or_reparse(&metadata) {
            return Err(denied(
                "Inference runtime and model paths must be regular files without symlinks",
            ));
        }
    }
    Ok(())
}

fn symlink_or_reparse(metadata: &Metadata) -> bool {
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        if metadata.file_attributes() & 0x400 != 0 {
            return true;
        }
    }
    metadata.file_type().is_symlink()
}

pub(super) struct Model {
    pub(super) input: Dimensions,
    pub(super) output: Dimensions,
    session: Session,
}

impl Model {
    pub(super) fn open(config: &Config) -> Result<Self> {
        let (runtime, bytes) = config.verify()?;
        let environment = environment(runtime)?;
        Self::load(&environment, &bytes)
    }

    pub(super) fn load(environment: &Environment, bytes: &[u8]) -> Result<Self> {
        let setup = || failed("configure the CPU session");
        let builder = Session::builder(environment).map_err(|_| setup())?;
        let builder = builder
            .with_no_environment_execution_providers()
            .map_err(|_| setup())?;
        let builder = builder
            .with_execution_providers([ort::ep::CPU::default().build()])
            .map_err(|_| setup())?;
        let builder = builder.with_intra_threads(1).map_err(|_| setup())?;
        let builder = builder.with_inter_threads(1).map_err(|_| setup())?;
        let builder = builder
            .with_parallel_execution(false)
            .map_err(|_| setup())?;
        let session = builder
            .with_config_entry("session.load_model_format", "ONNX")
            .map_err(|_| setup())?
            .commit_from_memory(bytes)
            .map_err(|_| invalid("ONNX Runtime refused the model"))?;
        let ([input], [output]) = (session.inputs(), session.outputs()) else {
            return Err(invalid("expected exactly one ONNX input and output"));
        };
        let input = Dimensions::new(input.dtype())?;
        let output = Dimensions::new(output.dtype())?;
        Ok(Self {
            input,
            output,
            session,
        })
    }

    pub(super) fn run(&mut self, input: Vec<f32>) -> Result<Vec<f32>> {
        let shape = Shape::new(self.input.extents.iter().copied().map(i64::from));
        let tensor =
            Tensor::from_array((shape, input)).map_err(|_| failed("create the input tensor"))?;
        let output = self
            .session
            .run(ort::inputs![tensor])
            .map_err(|_| failed("run the model"))?;
        if output.len() != 1 {
            return Err(invalid("unexpected ONNX model output"));
        }
        let value = output
            .values()
            .next()
            .ok_or_else(|| invalid("missing ONNX model output"))?;
        if Dimensions::new(value.dtype())? != self.output {
            return Err(invalid("unexpected ONNX output shape"));
        }
        let (shape, data) = value
            .try_extract_tensor::<f32>()
            .map_err(|_| failed("read the output tensor"))?;
        if !shape
            .iter()
            .copied()
            .eq(self.output.extents.iter().map(|&n| i64::from(n)))
            || data.len() != self.output.count
            || !data.iter().all(|value| value.is_finite())
        {
            return Err(invalid("unexpected ONNX output shape or non-finite values"));
        }
        Ok(data.to_vec())
    }
}

pub(super) fn environment(runtime: &Path) -> Result<Environment> {
    ort::init_from(runtime)
        .map_err(|_| failed("load the pinned ONNX Runtime library"))?
        .with_telemetry(false)
        .with_logger(Arc::new(|_, _, _, _, _| {}))
        .build()
        .map_err(|_| failed("initialize ONNX Runtime"))
}

#[derive(PartialEq, Eq)]
pub(super) struct Dimensions {
    pub(super) extents: Vec<u32>,
    pub(super) count: usize,
}

impl Dimensions {
    pub(super) fn new(ty: &ValueType) -> Result<Self> {
        let ValueType::Tensor {
            ty: TensorElementType::Float32,
            shape,
            ..
        } = ty
        else {
            return Err(invalid("expected a float32 ONNX tensor"));
        };
        let malformed =
            || invalid("expected a static ONNX tensor of rank 1–4 with at most 16384 elements");
        if !(1..=4).contains(&shape.len()) {
            return Err(malformed());
        }
        let mut count = 1usize;
        let mut extents = Vec::with_capacity(shape.len());
        for &extent in shape.iter() {
            let n = usize::try_from(extent)
                .ok()
                .filter(|&n| n > 0)
                .ok_or_else(malformed)?;
            count = count
                .checked_mul(n)
                .filter(|&size| size <= MAX_ELEMENTS)
                .ok_or_else(malformed)?;
            extents.push(n as u32);
        }
        Ok(Self { extents, count })
    }
}

fn denied(message: &'static str) -> io::Error {
    io::Error::new(ErrorKind::PermissionDenied, message)
}

fn invalid(message: &'static str) -> io::Error {
    io::Error::new(ErrorKind::InvalidData, message)
}

fn failed(operation: &'static str) -> io::Error {
    io::Error::other(format!("Inference could not {operation}"))
}
