use std::env;
use std::fs::File;
use std::io::{self, ErrorKind, Read};
use std::path::PathBuf;

use candle_core::{Device, Tensor};
use prebind::distribution::{hash, valid_pin};
use prebind::serde::{de::IgnoredAny, Deserialize};
use prebind::Result;
use safetensors::{Dtype, SafeTensors};

use crate::engine::{self, MAX_ELEMENTS};

const MAX_MODEL: u64 = 8 * 1024 * 1024;
const MAX_WEIGHTS: usize = 1_048_576;

#[derive(Default)]
pub(super) struct Config {
    pub(super) path: Option<PathBuf>,
    pub(super) pin: Option<String>,
}

impl Config {
    pub(super) fn from_env() -> Self {
        Self {
            path: env::var_os("PREBIND_INFERENCE_CANDLE_MODEL").map(PathBuf::from),
            pin: env::var("PREBIND_INFERENCE_CANDLE_MODEL_SHA256").ok(),
        }
    }

    fn open(&self) -> Result<Model> {
        let (Some(path), Some(pin)) = (&self.path, &self.pin) else {
            return Err(denied(
                "Candle access denied; path and SHA-256 pin are required",
            ));
        };
        if !valid_pin(pin) {
            return Err(denied("Candle requires a valid SHA-256 pin"));
        }
        engine::regular(path).map_err(|_| {
            denied("Candle requires an absolute local regular file without symlinks")
        })?;
        let file =
            File::open(path).map_err(|_| denied("Could not open the pinned Candle model"))?;
        let metadata = file
            .metadata()
            .map_err(|_| denied("Could not inspect the pinned Candle model"))?;
        if !metadata.is_file() {
            return Err(denied("Candle requires a regular file"));
        }
        if metadata.len() > MAX_MODEL {
            return Err(invalid("Candle model exceeds 8 MiB"));
        }
        let mut bytes = Vec::new();
        file.take(MAX_MODEL + 1)
            .read_to_end(&mut bytes)
            .map_err(|_| denied("Could not read the pinned Candle model"))?;
        if bytes.len() as u64 > MAX_MODEL {
            return Err(invalid("Candle model exceeds 8 MiB"));
        }
        if !hash(&bytes).eq_ignore_ascii_case(pin) {
            return Err(denied("Candle model pin mismatch"));
        }
        Model::read(&bytes)
    }
}

pub(super) enum Session {
    Pending(Config),
    Ready(Model),
    Failed(ErrorKind),
}

impl Session {
    pub(super) fn new(config: Config) -> Self {
        Self::Pending(config)
    }

    fn model(&mut self) -> Result<&Model> {
        if let Self::Pending(config) = self {
            match config.open() {
                Ok(model) => *self = Self::Ready(model),
                Err(error) => {
                    *self = Self::Failed(error.kind());
                    return Err(error);
                }
            }
        }
        match self {
            Self::Ready(model) => Ok(model),
            Self::Failed(kind) => Err(io::Error::new(*kind, "Candle session is unavailable")),
            Self::Pending(_) => unreachable!(),
        }
    }

    pub(super) fn shape(&mut self) -> Result<(u32, u32)> {
        let model = self.model()?;
        Ok((model.input as u32, model.output as u32))
    }

    pub(super) fn predict(&mut self, input: Vec<f32>) -> Result<Vec<f32>> {
        if !(1..=MAX_ELEMENTS).contains(&input.len())
            || !input.iter().all(|value| value.is_finite())
        {
            return Err(bad_input("Candle requires 1–16384 finite inputs"));
        }
        let model = self.model()?;
        if input.len() != model.input {
            return Err(bad_input("Candle input length does not match model shape"));
        }
        model.predict(input)
    }
}

#[derive(Deserialize)]
#[serde(crate = "prebind::serde", deny_unknown_fields)]
struct Metadata {
    weight: TensorMetadata<[usize; 2]>,
    bias: TensorMetadata<[usize; 1]>,
    #[serde(rename = "__metadata__", default)]
    _extra: Option<IgnoredAny>,
}

#[derive(Deserialize)]
#[serde(crate = "prebind::serde", deny_unknown_fields)]
struct TensorMetadata<S> {
    dtype: Dtype,
    shape: S,
    data_offsets: [usize; 2],
}

pub(super) struct Model {
    input: usize,
    output: usize,
    transposed_weight: Tensor,
    bias: Tensor,
}

impl Model {
    fn read(bytes: &[u8]) -> Result<Self> {
        let bad_model = || invalid("Invalid Candle SafeTensors model");
        let header_length = u64::from_le_bytes(
            bytes
                .get(..8)
                .and_then(|bytes| bytes.try_into().ok())
                .ok_or_else(bad_model)?,
        );
        let header_end = usize::try_from(header_length)
            .ok()
            .and_then(|length| length.checked_add(8))
            .ok_or_else(bad_model)?;
        let metadata: Metadata =
            prebind::serde_json::from_slice(bytes.get(8..header_end).ok_or_else(bad_model)?)
                .map_err(|_| bad_model())?;
        let [output, input] = metadata.weight.shape;
        let weights = input
            .checked_mul(output)
            .filter(|&count| count <= MAX_WEIGHTS)
            .ok_or_else(bad_model)?;
        let payload = bytes.len() - header_end;
        if !(1..=MAX_ELEMENTS).contains(&input)
            || !(1..=MAX_ELEMENTS).contains(&output)
            || metadata.bias.shape != [output]
            || !metadata.weight.valid(weights, payload)
            || !metadata.bias.valid(output, payload)
        {
            return Err(bad_model());
        }

        let tensors = SafeTensors::deserialize(bytes).map_err(|_| bad_model())?;
        let weight = floats(tensors.tensor("weight").map_err(|_| bad_model())?.data())?;
        let bias = floats(tensors.tensor("bias").map_err(|_| bad_model())?.data())?;
        let transposed_weight = Tensor::from_vec(weight, (output, input), &Device::Cpu)
            .and_then(|weight| weight.t())
            .map_err(|_| bad_model())?;
        let bias = Tensor::from_vec(bias, output, &Device::Cpu).map_err(|_| bad_model())?;
        Ok(Self {
            input,
            output,
            transposed_weight,
            bias,
        })
    }

    fn predict(&self, input: Vec<f32>) -> Result<Vec<f32>> {
        let failed = || invalid("Candle prediction failed");
        let value = Tensor::from_vec(input, (1, self.input), &Device::Cpu)
            .and_then(|input| input.matmul(&self.transposed_weight))
            .and_then(|value| value.squeeze(0))
            .and_then(|value| value.add(&self.bias))
            .map_err(|_| failed())?;
        finite(value.to_vec1::<f32>().map_err(|_| failed())?)?;
        let output = value
            .relu()
            .and_then(|value| value.to_vec1::<f32>())
            .map_err(|_| failed())?;
        finite(output)
    }
}

impl<S> TensorMetadata<S> {
    fn valid(&self, count: usize, payload: usize) -> bool {
        let [start, end] = self.data_offsets;
        self.dtype == Dtype::F32 && end <= payload && end.checked_sub(start) == count.checked_mul(4)
    }
}

fn floats(bytes: &[u8]) -> Result<Vec<f32>> {
    let (words, remainder) = bytes.as_chunks::<4>();
    if !remainder.is_empty() {
        return Err(invalid("Invalid Candle SafeTensors model"));
    }
    finite(words.iter().copied().map(f32::from_le_bytes).collect())
}

fn finite(values: Vec<f32>) -> Result<Vec<f32>> {
    if !values.iter().all(|value| value.is_finite()) {
        return Err(invalid("Candle tensor contains a nonfinite value"));
    }
    Ok(values)
}

fn denied(message: &'static str) -> io::Error {
    io::Error::new(ErrorKind::PermissionDenied, message)
}

fn bad_input(message: &'static str) -> io::Error {
    io::Error::new(ErrorKind::InvalidInput, message)
}

fn invalid(message: &'static str) -> io::Error {
    io::Error::new(ErrorKind::InvalidData, message)
}
