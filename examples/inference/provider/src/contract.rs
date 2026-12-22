use prebind::Result;

#[prebind::library(name = "inference", version = 1)]
pub trait Inference {
    fn model_shape(&mut self) -> Result<(Vec<u32>, Vec<u32>)>;
    fn model_predict(&mut self, input: Vec<f32>) -> Result<Vec<f32>>;
    fn tokenize(&mut self, text: String) -> Result<Vec<u32>>;
    fn detokenize(&mut self, ids: Vec<u32>) -> Result<String>;
    fn candle_shape(&mut self) -> Result<(u32, u32)>;
    fn candle_predict(&mut self, input: Vec<f32>) -> Result<Vec<f32>>;
}
