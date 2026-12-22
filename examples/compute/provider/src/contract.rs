use prebind::{Bytes, Result};

#[prebind::library(name = "compute", version = 1)]
pub trait Compute {
    fn gpu_adapter(&mut self) -> Result<String>;
    fn gpu_grayscale(&mut self, rgba: Bytes) -> Result<Bytes>;
    fn gpu_invert(&mut self, rgba: Bytes) -> Result<Bytes>;
}
