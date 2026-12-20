#![deny(unsafe_op_in_unsafe_fn)]

use link::{Bytes, Result};
use link_typed_example::{Probe, ProbeService};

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

link_native::export!(ProbeService(AbortOnCall));
