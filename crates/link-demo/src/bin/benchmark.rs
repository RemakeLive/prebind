//! Release measurement client. No dependency on the implementation crate.
use std::env;
use std::fs::File;
use std::hint::black_box;
use std::io::{self, Write};
use std::path::Path;
use std::time::Instant;

use link_consumer::Bindings;

fn measure<T>(case: &str, calls: usize, mut call: impl FnMut() -> T) {
    for _ in 0..calls {
        black_box(call());
    }
    for round in 0..30 {
        let start = Instant::now();
        for _ in 0..calls {
            black_box(call());
        }
        let ns = start.elapsed().as_nanos();
        println!("{case},dynamic,{round},{calls},{ns}");
    }
}

fn main() -> io::Result<()> {
    let args: Vec<_> = env::args_os().skip(1).collect();
    let [artifact, pin] = args.as_slice() else {
        return Err(io::Error::other("usage: benchmark ARTIFACT TRUSTED_SHA256"));
    };
    // SAFETY: operator must supply a trusted local v1 artifact and pin,
    // protected against replacement from verification through loading.
    let api = unsafe { Bindings::load(Path::new(artifact), pin.to_str().unwrap_or(""))? };
    println!("case,mode,round,calls,total_ns");
    let name = |s: &str| {
        api.basename(Path::new(s))
            .unwrap()
            .map(|s| s.into_string().unwrap())
    };
    let path = "work/data/0/file-0.txt";
    assert_eq!(name(path).as_deref(), Some("file-0.txt"));
    measure("basename", 60_000, || name(black_box(path)));
    for size in [1, 16, 256] {
        let input: Vec<_> = (0..size)
            .map(|i| format!("work/data/{i}/file-{i}.txt"))
            .collect();
        let batch = || {
            black_box(&input)
                .iter()
                .map(|s| name(s))
                .collect::<Vec<_>>()
        };
        for (i, entry) in batch().into_iter().enumerate() {
            assert_eq!(entry.unwrap(), format!("file-{i}.txt"));
        }
        measure(&format!("owned-{size}"), 24_000 / size, batch);
    }

    // An exclusive local file keeps this binary's dependency tree identical
    // to the demo. Cleanup is limited to the file created by this invocation.
    let path = env::temp_dir().join(format!("link-benchmark-{}", std::process::id()));
    let mut file = File::options()
        .create_new(true)
        .write(true)
        .read(true)
        .open(&path)?;
    let mut run = || -> io::Result<()> {
        let data = vec![37; 65536];
        file.write_all(&data)?;
        for size in [64, 4096, 65536] {
            let mut buf = vec![0; size];
            assert_eq!(api.read_at(&file, &mut buf, 0)?, size);
            assert_eq!(buf, data[..size]);
            let calls = if size == 65536 { 1500 } else { 8000 };
            measure(&format!("read-{size}"), calls, || {
                api.read_at(&file, black_box(&mut buf), 0).unwrap()
            });
        }
        Ok(())
    };
    let result = run();
    drop(file);
    std::fs::remove_file(path)?;
    result
}
