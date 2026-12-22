//! Release-mode consumer: measure full batches, not single clock ticks.
#![forbid(unsafe_code)]

use std::hint::black_box;
use std::io::{self, Write};
#[cfg(target_os = "linux")]
use std::os::unix::fs::FileExt;
#[cfg(target_os = "windows")]
use std::os::windows::fs::FileExt;
use std::path::Path;
use std::time::Instant;

use prebind_util::{fs, path};

fn elapsed<T>(n: usize, mut call: impl FnMut() -> T) -> u128 {
    let start = Instant::now();
    for _ in 0..n {
        black_box(call());
    }
    start.elapsed().as_nanos()
}

fn compare(case: &str, calls: usize, mut sample: impl FnMut(bool) -> u128) {
    sample(false);
    sample(true);
    let mut times = [[0_u128; 2]; 30];
    for (round, row) in times.iter_mut().enumerate() {
        for linked in [round % 2 == 0, round % 2 != 0] {
            let ns = sample(linked);
            row[usize::from(linked)] = ns;
            let mode = if linked { "library" } else { "std" };
            println!("{case},{mode},{round},{calls},{ns}");
        }
    }
    let [direct, library] = [0, 1].map(|index| {
        let mut samples = times.map(|row| row[index]);
        samples.sort_unstable();
        (samples[14] + samples[15]) as f64 / (2.0 * calls as f64)
    });
    eprintln!(
        "{case}: std {direct:.2} ns, library {library:.2} ns, {:.3}x",
        library / direct
    );
}

fn main() -> io::Result<()> {
    println!("case,mode,round,calls,total_ns");
    let input = Path::new("work/data/0/file-0.txt");
    assert_eq!(path::basename(input), input.file_name());
    compare("borrowed-single", 150_000, |linked| {
        if linked {
            elapsed(150_000, || path::basename(black_box(input)))
        } else {
            elapsed(150_000, || black_box(input).file_name())
        }
    });
    compare("basename", 60_000, |linked| {
        if linked {
            elapsed(60_000, || {
                path::basename(black_box(input)).map(|s| s.to_str().unwrap().to_owned())
            })
        } else {
            elapsed(60_000, || {
                black_box(input)
                    .file_name()
                    .map(|s| s.to_str().unwrap().to_owned())
            })
        }
    });

    for size in [1, 16, 256] {
        let paths: Vec<_> = (0..size)
            .map(|i| format!("work/data/{i}/file-{i}.txt"))
            .collect();
        let direct = || black_box(&paths).iter().map(|p| Path::new(p).file_name());
        assert!(path::basename_iter(&paths).eq(direct()));
        let owned = || {
            direct()
                .map(|name| name.map(|s| s.to_str().unwrap().to_owned()))
                .collect::<Vec<_>>()
        };
        assert_eq!(path::basenames(&paths), owned());
        let owned_calls = 24000 / size;
        compare(&format!("owned-{size}"), owned_calls, |linked| {
            if linked {
                elapsed(owned_calls, || path::basenames(black_box(&paths)))
            } else {
                elapsed(owned_calls, owned)
            }
        });
        let calls = 120_000 / size;
        compare(&format!("borrowed-{size}"), calls, |linked| {
            if linked {
                elapsed(calls, || {
                    for name in path::basename_iter(black_box(&paths)) {
                        black_box(name);
                    }
                })
            } else {
                elapsed(calls, || {
                    for name in direct() {
                        black_box(name);
                    }
                })
            }
        });
    }

    let mut file = tempfile::tempfile()?;
    let data: Vec<_> = (0..65536).map(|i| (i % 251) as u8).collect();
    file.write_all(&data)?;
    for size in [64, 4096, 65536] {
        let mut buf = vec![0; size];
        let calls = if size == 65536 { 1500 } else { 8000 };
        compare(&format!("read-{size}"), calls, |linked| {
            buf.fill(255);
            let ns = if linked {
                elapsed(calls, || {
                    fs::read_at(&file, black_box(&mut buf), 0).unwrap()
                })
            } else {
                #[cfg(target_os = "linux")]
                let ns = elapsed(calls, || file.read_at(black_box(&mut buf), 0).unwrap());
                #[cfg(target_os = "windows")]
                let ns = elapsed(calls, || file.seek_read(black_box(&mut buf), 0).unwrap());
                ns
            };
            assert_eq!(buf, data[..size]);
            ns
        });
    }
    Ok(())
}
