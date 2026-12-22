#![deny(unsafe_op_in_unsafe_fn)]

use prebind::{Bytes, Result};
use prebind_typed_example::{Probe, ProbeService};

struct AbortOnCall;

impl Probe for AbortOnCall {
    fn noop(&mut self) -> Result<()> {
        std::process::abort()
    }

    fn increment(&mut self, n: u64) -> Result<u64> {
        Ok(n)
    }

    fn echo(&mut self, bytes: Bytes) -> Result<Bytes> {
        Ok(bytes)
    }
}

prebind_native::export!(ProbeService(AbortOnCall));
