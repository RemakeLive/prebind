#![forbid(unsafe_code)]

use std::alloc::System;
use std::hint::black_box;
use std::io;
use std::path::Path;
use std::time::{Duration, Instant};

use stats_alloc::{Region, StatsAlloc, INSTRUMENTED_SYSTEM};

#[global_allocator]
static ALLOC: &StatsAlloc<System> = &INSTRUMENTED_SYSTEM;

pub mod math {
    include!(env!("PREBIND_MATH_RS"));
}

fn sample<T>(name: &str, mut call: impl FnMut() -> io::Result<T>) -> io::Result<()> {
    for _ in 0..20 {
        black_box(call()?);
    }
    let mut samples = Vec::with_capacity(301);
    for _ in 0..301 {
        let region = Region::new(ALLOC);
        let start = Instant::now();
        black_box(call()?);
        samples.push((start.elapsed().as_nanos(), region.change()));
    }
    for (ns, stats) in samples {
        println!(
            "{name},{ns},{},{},{}",
            stats.allocations, stats.reallocations, stats.bytes_allocated
        );
    }
    Ok(())
}

fn main() -> io::Result<()> {
    let args: Vec<_> = std::env::args().skip(1).collect();
    let [exe, pin] = args.as_slice() else {
        return Err(io::Error::other(
            "expected trusted Math provider path and pin",
        ));
    };
    let start = Instant::now();
    let mut api = math::MathClient::resolve(prebind::Runtime::spawn(
        Path::new(exe),
        pin,
        Duration::from_secs(5),
    )?)?;
    let open = start.elapsed().as_nanos();
    let start = Instant::now();
    assert_eq!(api.add(10, 11)?, 21);
    let first = start.elapsed().as_nanos();
    println!("case,ns,allocs,reallocs,requested_bytes");
    println!("open,{open},,,\nfirst,{first},,,");
    sample("noop", || api.noop())?;
    sample("scalar", || api.add(black_box(10), 11))?;
    let text = "x".repeat(65536);
    assert_eq!(api.echo_string(text.clone())?, text);
    sample("text64k", || api.echo_string(black_box(&text).clone()))?;
    let mut dest = String::with_capacity(text.len());
    api.echo_string_into(&text, &mut dest)?;
    assert_eq!(dest, text);
    sample("into64k", || {
        api.echo_string_into(black_box(&text), &mut dest)
    })?;
    assert_eq!(dest, text);
    for size in [16, 256] {
        let args: Vec<_> = (0..size).map(|n| (n, 1)).collect();
        assert!(api.add_many(args.clone())?.into_iter().eq(1..=size));
        sample(&format!("batch{size}"), || {
            api.add_many(black_box(&args).clone())
        })?;
    }
    #[cfg(target_os = "linux")]
    if let Ok(status) = std::fs::read_to_string("/proc/self/status") {
        if let Some(kib) = status.lines().find_map(|line| {
            line.strip_prefix("VmHWM:")?
                .split_whitespace()
                .next()?
                .parse::<u64>()
                .ok()
        }) {
            println!("client_peak_bytes,,,,{}", kib * 1024);
        }
    }
    Ok(())
}
