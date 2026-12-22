#![forbid(unsafe_code)]

use std::io;
use std::path::Path;
use std::time::{Duration, Instant};

pub mod math {
    include!(env!("PREBIND_MATH_RS"));
}

fn main() -> io::Result<()> {
    let args: Vec<_> = std::env::args().skip(1).collect();
    let [exe, pin] = args.as_slice() else {
        return Err(io::Error::other("expected trusted Math executable and pin"));
    };
    let path = Path::new(exe);
    println!("path_ns,digest_probe_ns,verified_spawn_hello_ns,bind_ns,first_call_ns");
    for i in 0..24 {
        let start = Instant::now();
        let absolute = path.canonicalize()?;
        let resolved = start.elapsed().as_nanos();
        // Independent probe, not a subtraction from or replacement for verified spawn.
        let start = Instant::now();
        let hash = prebind::digest(&absolute)?;
        let digest = start.elapsed().as_nanos();
        if !hash.eq_ignore_ascii_case(pin) {
            return Err(io::Error::other("provider pin mismatch"));
        }
        let start = Instant::now();
        let runtime = prebind::Runtime::spawn(path, pin, Duration::from_secs(5))?;
        let spawned = start.elapsed().as_nanos();
        let start = Instant::now();
        let mut api = math::MathClient::resolve(runtime)?;
        let bound = start.elapsed().as_nanos();
        let start = Instant::now();
        assert_eq!(api.add(i, 11)?, i + 11);
        let first = start.elapsed().as_nanos();
        if i >= 3 {
            println!("{resolved},{digest},{spawned},{bound},{first}");
        }
    }
    Ok(())
}
