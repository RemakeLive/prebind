#![cfg_attr(not(feature = "prebind-native"), forbid(unsafe_code))]

use std::hint::black_box;
use std::io;
use std::path::Path;
use std::time::{Duration, Instant};

use prebind::{Bytes, Result, Runtime};
use prebind_typed_example::{Identity, ProbeClient, ProbeDirect, ProbeService};

fn sample<T>(name: &str, calls: u32, mut f: impl FnMut() -> Result<T>) -> Result<()> {
    for _ in 0..20 {
        black_box(f()?);
    }
    let mut times = Vec::with_capacity(501);
    for _ in 0..501 {
        let start = Instant::now();
        for _ in 0..calls {
            black_box(f()?);
        }
        times.push(start.elapsed().as_nanos());
    }
    for (round, time) in times.into_iter().enumerate() {
        println!("{name},{round},{calls},{time}");
    }
    Ok(())
}

macro_rules! probe {
    ($api:expr, $count:expr) => {{
        let mut api = $api;
        let start = Instant::now();
        api.noop()?;
        println!("first,0,1,{}", start.elapsed().as_nanos());
        assert_eq!(api.increment(41)?, 42);
        sample("noop", $count, || black_box(&mut api).noop())?;
        sample("increment", $count, || api.increment(black_box(41)))?;
        for size in [64, 4096, 65536] {
            let bytes = Bytes((0..size).map(|i| i as u8).collect());
            assert_eq!(api.echo(bytes.clone())?, bytes);
            sample(&format!("echo-{size}"), $count.min(16), || {
                api.echo(black_box(&bytes).clone())
            })?;
        }
        let args: Vec<_> = (0..256).map(|n| (n,)).collect();
        assert_eq!(
            api.increment_many(args.clone())?,
            (1..=256).collect::<Vec<_>>()
        );
        sample("increment-256", $count.min(16), || {
            api.increment_many(black_box(&args).clone())
        })?;
    }};
}

fn main() -> io::Result<()> {
    let args: Vec<_> = std::env::args().skip(1).collect();
    println!("case,round,calls,total_ns");
    let start = Instant::now();
    match args.as_slice() {
        [mode] if mode == "direct" => probe!(ProbeDirect(Identity), 256u32),
        [mode] if mode == "local" => {
            probe!(
                ProbeClient::resolve(Runtime::local(ProbeService(Identity)))?,
                1u32
            );
        }
        [mode, path, pin] if mode == "ipc" => {
            let rt = Runtime::spawn(Path::new(path), pin, Duration::from_secs(5))?;
            let api = ProbeClient::resolve(rt)?;
            println!("startup,0,1,{}", start.elapsed().as_nanos());
            probe!(api, 1u32);
        }
        #[cfg(feature = "prebind-native")]
        [mode, path, pin] if mode == "--trust-native-probe" => {
            // SAFETY: Opt in only with the locally audited, immutable probe built
            // from examples/native, not a library discovered by the runner.
            let rt = unsafe { prebind_native::load(Path::new(path), pin)? };
            let api = ProbeClient::resolve(rt)?;
            println!("startup,0,1,{}", start.elapsed().as_nanos());
            probe!(api, 1u32);
        }
        _ => return Err(io::Error::other("expected direct, local or ipc PATH PIN")),
    }
    Ok(())
}
