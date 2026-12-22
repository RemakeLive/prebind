#![forbid(unsafe_code)]

use std::hint::black_box;
use std::io;
use std::path::Path;
use std::time::{Duration, Instant};

use prebind::Runtime;
use prebind_catalog::CatalogClient;
use prebind_util::path;

fn main() -> io::Result<()> {
    let args: Vec<_> = std::env::args_os().skip(1).collect();
    let [exe, pin] = args.as_slice() else {
        return Err(io::Error::other("expected PROVIDER PIN"));
    };
    let start = Instant::now();
    let runtime = Runtime::spawn(
        Path::new(exe),
        pin.to_str().ok_or(io::ErrorKind::InvalidInput)?,
        Duration::from_secs(5),
    )?;
    let mut client = CatalogClient::resolve(runtime)?;
    println!("mode,size,round,calls,ns");
    println!("startup,0,0,1,{}", start.elapsed().as_nanos());
    for size in [1, 16, 256] {
        let paths: Vec<_> = (0..size)
            .map(|i| format!("work/data/{i}/file-{i}.txt"))
            .collect();
        let expected = path::basenames(&paths);
        assert_eq!(client.path_basenames(paths.clone())?, expected);
        assert_eq!(
            client
                .runtime_mut()
                .call("path_basenames", prebind::json!({"paths":paths}))?,
            prebind::json!(expected)
        );
        let mut modes = ["direct", "typed", "dynamic"];
        for round in 0..=12 {
            modes.rotate_left(1);
            for mode in modes {
                let calls = if mode == "direct" { 24000 / size } else { 64 };
                let start = Instant::now();
                for _ in 0..calls {
                    match mode {
                        "direct" => {
                            black_box(path::basenames(black_box(&paths)));
                        }
                        "typed" => {
                            black_box(client.path_basenames(black_box(&paths).clone())?);
                        }
                        _ => {
                            black_box(client.runtime_mut().call(
                                "path_basenames",
                                prebind::json!({"paths":black_box(&paths)}),
                            )?);
                        }
                    }
                }
                let ns = start.elapsed().as_nanos();
                if round != 0 {
                    println!("{mode},{size},{round},{calls},{ns}");
                }
            }
        }
    }
    Ok(())
}
