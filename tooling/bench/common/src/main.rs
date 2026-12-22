#![forbid(unsafe_code)]

use std::hint::black_box;
use std::io;
use std::path::Path;
use std::time::{Duration, Instant};

use prebind::{Bytes, Result, Runtime};
use prebind_catalog::CatalogClient;

#[prebind::library(name = "catalog", version = 1)]
pub trait Decimal {
    fn sha256(&mut self, bytes: Vec<u8>) -> Result<Vec<u8>>;
    fn base64_encode(&mut self, bytes: Vec<u8>) -> Result<String>;
    fn base64_decode(&mut self, text: String) -> Result<Vec<u8>>;
    fn gzip(&mut self, bytes: Vec<u8>) -> Result<Vec<u8>>;
    fn gunzip(&mut self, bytes: Vec<u8>, limit: u32) -> Result<Vec<u8>>;
}

fn time<T>(
    name: &str,
    size: usize,
    count: usize,
    mut call: impl FnMut() -> Result<T>,
) -> Result<()> {
    for round in 0..=9 {
        let start = Instant::now();
        for _ in 0..count {
            black_box(call()?);
        }
        let elapsed = start.elapsed().as_nanos();
        if round != 0 {
            println!("{name},{size},{round},{count},{elapsed}");
        }
    }
    Ok(())
}

// Use the same driver for the generated static and subprocess clients.
macro_rules! measure {
    ($dir:expr, $api:expr, $direct:expr) => {{
        let mut api = $api;
        for size in [64, 4096, 65536] {
            let read = |ext| std::fs::read(Path::new($dir).join(format!("{size}.{ext}")));
            let raw = Bytes(read("bin")?);
            let encoded = String::from_utf8(read("b64")?).unwrap();
            let compressed = Bytes(read("gz")?);
            assert_eq!(raw.len(), size);
            assert_eq!(api.sha256(raw.clone())?.0, read("sha")?);
            assert_eq!(api.base64_encode(raw.clone())?, encoded);
            assert_eq!(api.base64_decode(encoded.clone())?, raw);
            assert_eq!(api.gunzip(compressed.clone(), size as u32)?, raw);
            std::fs::write(
                Path::new($dir).join(format!("{size}.out")),
                api.gzip(raw.clone())?.0,
            )?;
            let calls = if $direct {
                (2097152 / size).min(5000)
            } else {
                (65536 / size).clamp(8, 64)
            };
            time("sha256", size, calls, || {
                api.sha256(black_box(&raw).clone())
            })?;
            time("base64", size, calls, || {
                api.base64_encode(black_box(&raw).clone())
            })?;
            time("decode", size, calls, || {
                api.base64_decode(black_box(&encoded).clone())
            })?;
            let zip_calls = if $direct { 48 } else { calls };
            time("gzip", size, zip_calls, || {
                api.gzip(black_box(&raw).clone())
            })?;
            time("gunzip", size, zip_calls, || {
                api.gunzip(black_box(&compressed).clone(), size as u32)
            })?;
            if size >= 4096 {
                let records: Vec<_> = raw.chunks_exact(64).map(|v| Bytes(v.to_vec())).collect();
                let expected = read("hashes")?;
                let list = api.sha256_batch(records.clone())?;
                assert_eq!(list.len(), size / 64);
                for (digest, reference) in list.iter().zip(expected.chunks_exact(32)) {
                    assert_eq!(digest.0, reference);
                }
                assert_eq!(api.sha256_packed(raw.clone(), 64)?.0, expected);
                time("list64", size, zip_calls, || {
                    api.sha256_batch(black_box(&records).clone())
                })?;
                time("packed64", size, zip_calls, || {
                    api.sha256_packed(black_box(&raw).clone(), 64)
                })?;
                assert_eq!(api.sha256_packed(raw.clone(), 16)?.0, read("hashes16")?);
                time("packed16", size, zip_calls, || {
                    api.sha256_packed(black_box(&raw).clone(), 16)
                })?;
            }
        }
        Ok(())
    }};
}

fn main() -> Result<()> {
    let args: Vec<_> = std::env::args().skip(1).collect();
    let [mode, dir, path, pin] = args.as_slice() else {
        return Err(io::Error::other("expected MODE FIXTURES EXE PIN"));
    };
    println!("operation,bytes,round,calls,ns");
    let runtime = || Runtime::spawn(Path::new(path), pin, Duration::from_secs(5));
    match mode.as_str() {
        "legacy" => measure_decimal(dir, DecimalClient::resolve(runtime()?)?),
        "ipc" => measure!(dir, CatalogClient::resolve(runtime()?)?, false),
        "direct" => measure!(dir, prebind_common::direct(), true),
        _ => Err(io::Error::other("invalid mode")),
    }
}

fn measure_decimal(dir: &str, mut api: DecimalClient) -> Result<()> {
    for size in [64, 4096, 65536] {
        let read = |ext| std::fs::read(Path::new(dir).join(format!("{size}.{ext}")));
        let raw = read("bin")?;
        let encoded = String::from_utf8(read("b64")?).unwrap();
        let compressed = read("gz")?;
        assert_eq!(raw.len(), size);
        assert_eq!(api.sha256(raw.clone())?, read("sha")?);
        assert_eq!(api.base64_encode(raw.clone())?, encoded);
        assert_eq!(api.base64_decode(encoded.clone())?, raw);
        assert_eq!(api.gunzip(compressed.clone(), size as u32)?, raw);
        std::fs::write(
            Path::new(dir).join(format!("{size}.out")),
            api.gzip(raw.clone())?,
        )?;
        let calls = (65536 / size).clamp(8, 64);
        time("sha256", size, calls, || {
            api.sha256(black_box(&raw).clone())
        })?;
        time("base64", size, calls, || {
            api.base64_encode(black_box(&raw).clone())
        })?;
        time("decode", size, calls, || {
            api.base64_decode(black_box(&encoded).clone())
        })?;
        time("gzip", size, calls, || api.gzip(black_box(&raw).clone()))?;
        time("gunzip", size, calls, || {
            api.gunzip(black_box(&compressed).clone(), size as u32)
        })?;
    }
    Ok(())
}
