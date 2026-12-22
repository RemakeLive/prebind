#![forbid(unsafe_code)]

use std::hint::black_box;
use std::io;
use std::path::Path;
use std::time::Instant;

use prebind::Bytes;
use prebind_typed_example::ProbeClient;

fn sample<T>(name: &str, mut call: impl FnMut() -> io::Result<T>) -> io::Result<()> {
    for _ in 0..20 {
        black_box(call()?);
    }
    let mut samples = Vec::with_capacity(501);
    for _ in 0..501 {
        let start = Instant::now();
        black_box(call()?);
        samples.push(start.elapsed().as_nanos());
    }
    for (i, ns) in samples.into_iter().enumerate() {
        println!("{name},{i},1,{ns}");
    }
    Ok(())
}

fn main() -> io::Result<()> {
    let args: Vec<_> = std::env::args().skip(1).collect();
    let [path, pin] = args.as_slice() else {
        return Err(io::Error::other("expected COMPONENT PIN"));
    };
    println!("case,round,calls,total_ns");
    let start = Instant::now();
    let mut api = ProbeClient::resolve(prebind_component::open(Path::new(path), pin)?)?;
    println!("startup,0,1,{}", start.elapsed().as_nanos());
    let start = Instant::now();
    api.noop()?;
    println!("first,0,1,{}", start.elapsed().as_nanos());
    assert_eq!(api.increment(41)?, 42);
    sample("noop", || black_box(&mut api).noop())?;
    sample("increment", || api.increment(black_box(41)))?;
    for size in [64, 4096, 65536] {
        let data = Bytes((0..size).map(|i| i as u8).collect());
        assert_eq!(api.echo(data.clone())?, data);
        sample(&format!("echo-{size}"), || {
            api.echo(black_box(&data).clone())
        })?;
    }
    let batch: Vec<_> = (0..256).map(|n| (n,)).collect();
    assert!(api.increment_many(batch.clone())?.into_iter().eq(1..=256));
    sample("increment-256", || {
        api.increment_many(black_box(&batch).clone())
    })
}
