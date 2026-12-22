#![forbid(unsafe_code)]

use std::io::Write;

use prebind_live::bulk::{self, Engine, Output, Policy, MAX_INLINE_INPUT};

struct Identity;

impl Engine for Identity {
    fn inline_limit(&self) -> usize {
        MAX_INLINE_INPUT
    }

    fn transform(&mut self, input: &[u8], output: &mut Output) -> prebind::Result<()> {
        output.write_all(input)
    }
}

fn main() -> prebind::Result<()> {
    let policy = if cfg!(target_os = "linux") {
        Policy::Shared
    } else {
        Policy::Portable
    };
    bulk::serve(Identity, policy)
}
