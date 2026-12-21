#![forbid(unsafe_code)]

use std::io::Write;

use flate2::{write::GzEncoder, Compression};
use link_live::bulk::{self, Engine, Output, Policy, MAX_INLINE_INPUT};

struct Gzip;

impl Engine for Gzip {
    fn inline_limit(&self) -> usize {
        MAX_INLINE_INPUT
    }

    fn transform(&mut self, input: &[u8], output: &mut Output) -> link::Result<()> {
        let mut gzip = GzEncoder::new(output, Compression::default());
        gzip.write_all(input)?;
        gzip.try_finish()
    }
}

fn main() -> link::Result<()> {
    bulk::serve(Gzip, Policy::Portable)
}
