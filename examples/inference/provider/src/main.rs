#![forbid(unsafe_code)]

mod candle;
mod contract;
mod engine;
mod onnx;
#[cfg(test)]
mod tests;
mod tokenizer;

use std::io::{self, ErrorKind};

use prebind::Result;

use contract::{Inference, InferenceService};
use engine::{Config, Model, MAX_ELEMENTS};

enum ModelProvider {
    Pending(Config),
    Ready(Box<Model>),
    Failed(ErrorKind),
}

impl ModelProvider {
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

struct Provider {
    model: ModelProvider,
    tokenizer: tokenizer::Session,
    candle: candle::Session,
}

impl Inference for Provider {
    fn model_shape(&mut self) -> Result<(Vec<u32>, Vec<u32>)> {
        self.model.model_shape()
    }

    fn model_predict(&mut self, input: Vec<f32>) -> Result<Vec<f32>> {
        self.model.model_predict(input)
    }

    fn tokenize(&mut self, text: String) -> Result<Vec<u32>> {
        self.tokenizer.encode(&text)
    }

    fn detokenize(&mut self, ids: Vec<u32>) -> Result<String> {
        self.tokenizer.decode(&ids)
    }

    fn candle_shape(&mut self) -> Result<(u32, u32)> {
        self.candle.shape()
    }

    fn candle_predict(&mut self, input: Vec<f32>) -> Result<Vec<f32>> {
        self.candle.predict(input)
    }
}

fn main() -> Result<()> {
    prebind::serve(InferenceService(Provider {
        model: ModelProvider::Pending(Config::from_env()),
        tokenizer: tokenizer::Session::new(tokenizer::Config::from_env()),
        candle: candle::Session::new(candle::Config::from_env()),
    }))
}
