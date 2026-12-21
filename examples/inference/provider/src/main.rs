#![forbid(unsafe_code)]

mod contract;
mod engine;
mod onnx;
#[cfg(test)]
mod tests;

use std::io::{self, ErrorKind};

use link::Result;

use contract::{Inference, InferenceService};
use engine::{Config, Model, MAX_ELEMENTS};

enum Provider {
    Pending(Config),
    Ready(Box<Model>),
    Failed(ErrorKind),
}

impl Provider {
    fn model(&mut self) -> Result<&mut Model> {
        if matches!(self, Self::Pending(_)) {
            let Self::Pending(config) = std::mem::replace(self, Self::Failed(ErrorKind::Other))
            else {
                unreachable!()
            };
            match Model::open(&config) {
                Ok(model) => *self = Self::Ready(Box::new(model)),
                Err(error) => {
                    *self = Self::Failed(error.kind());
                    return Err(error);
                }
            }
        }
        match self {
            Self::Ready(model) => Ok(model),
            Self::Failed(kind) => Err(io::Error::new(*kind, "Inference session is unavailable")),
            Self::Pending(_) => unreachable!(),
        }
    }
}

impl Inference for Provider {
    fn model_shape(&mut self) -> Result<(Vec<u32>, Vec<u32>)> {
        let model = self.model()?;
        Ok((model.input.extents.clone(), model.output.extents.clone()))
    }

    fn model_predict(&mut self, input: Vec<f32>) -> Result<Vec<f32>> {
        if !(1..=MAX_ELEMENTS).contains(&input.len())
            || !input.iter().all(|value| value.is_finite())
        {
            return Err(io::Error::new(
                ErrorKind::InvalidInput,
                "Inference requires 1–16384 finite inputs",
            ));
        }
        let model = self.model()?;
        if input.len() != model.input.count {
            return Err(io::Error::new(
                ErrorKind::InvalidInput,
                "Inference input length does not match model shape",
            ));
        }
        let result = model.run(input);
        if result.is_err() {
            *self = Self::Failed(ErrorKind::Other);
        }
        result
    }
}

fn main() -> Result<()> {
    link::serve(InferenceService(Provider::Pending(Config::from_env())))
}
