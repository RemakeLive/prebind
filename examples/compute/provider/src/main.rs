#![forbid(unsafe_code)]

mod contract;
mod gpu;
#[cfg(test)]
mod tests;

use std::ffi::OsStr;
use std::io::{self, ErrorKind};

use prebind::{Bytes, Result};

use contract::{Compute, ComputeService};
use gpu::{Gpu, Operation, MAX_PIXELS};

struct Provider {
    enabled: bool,
    gpu: Option<Gpu>,
    failed: bool,
}

impl Provider {
    fn new(enabled: bool) -> Self {
        Self {
            enabled,
            gpu: None,
            failed: false,
        }
    }

    fn authorize(&self) -> Result<()> {
        if !self.enabled {
            return Err(io::Error::new(
                ErrorKind::PermissionDenied,
                "Compute GPU access denied; set PREBIND_COMPUTE_GPU=1 to opt in",
            ));
        }
        Ok(())
    }

    fn gpu(&mut self) -> Result<&Gpu> {
        self.authorize()?;
        if self.failed {
            return Err(io::Error::other("Compute GPU session is unavailable"));
        }
        if self.gpu.is_none() {
            self.failed = true;
            self.gpu = Some(Gpu::open()?);
            self.failed = false;
        }
        let gpu = self.gpu.as_ref().expect("opened GPU session");
        gpu.ready()?;
        Ok(gpu)
    }

    fn transform(&mut self, rgba: Bytes, operation: Operation) -> Result<Bytes> {
        self.authorize()?;
        let len = rgba.len();
        if len == 0 || len > MAX_PIXELS * 4 || !len.is_multiple_of(4) {
            return Err(io::Error::new(
                ErrorKind::InvalidInput,
                "Compute expects 1 to 65536 packed RGBA8 pixels",
            ));
        }
        let result = self.gpu()?.transform(&rgba, (len / 4) as u32, operation);
        self.failed = result.is_err();
        result
    }
}

impl Compute for Provider {
    fn gpu_adapter(&mut self) -> Result<String> {
        Ok(self.gpu()?.adapter.clone())
    }

    fn gpu_grayscale(&mut self, rgba: Bytes) -> Result<Bytes> {
        self.transform(rgba, Operation::Grayscale)
    }

    fn gpu_invert(&mut self, rgba: Bytes) -> Result<Bytes> {
        self.transform(rgba, Operation::Invert)
    }
}

fn gpu_enabled(value: Option<&OsStr>) -> bool {
    value == Some(OsStr::new("1"))
}

fn main() -> Result<()> {
    let enabled = std::env::var_os("PREBIND_COMPUTE_GPU");
    prebind::serve(ComputeService(Provider::new(gpu_enabled(
        enabled.as_deref(),
    ))))
}
