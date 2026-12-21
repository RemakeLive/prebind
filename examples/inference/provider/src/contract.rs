use link::Result;

#[link::library(name = "inference", version = 1)]
pub trait Inference {
    fn model_shape(&mut self) -> Result<(Vec<u32>, Vec<u32>)>;
    fn model_predict(&mut self, input: Vec<f32>) -> Result<Vec<f32>>;
}
