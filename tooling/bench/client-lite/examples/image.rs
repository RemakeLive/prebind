#![forbid(unsafe_code)]

use std::io;
use std::path::Path;
use std::time::{Duration, Instant};

use workbench::{Image, ImagePipeline, PreviewOutput, StudioClient};

pub mod workbench {
    include!(env!("PREBIND_WORKBENCH_RS"));
}

const PNG: &[u8] = include_bytes!("../../../../examples/resources/fixtures/sample.png");

fn preview(client: &mut StudioClient, single: bool) -> io::Result<PreviewOutput> {
    if single {
        return ImagePipeline::load(PNG.to_vec().into())
            .resize(192, 144)
            .execute(client);
    }
    let mut image = Image::load(client, PNG.to_vec().into())?;
    image.resize(192, 144)?;
    let png = image.encode()?;
    image.close()?;
    let gzip = client.gzip_ref(&png)?;
    let restored = client.gunzip_ref(&gzip, png.len() as u32)?;
    assert_eq!(png, restored);
    Ok(PreviewOutput { png, gzip })
}

fn main() -> io::Result<()> {
    let args: Vec<_> = std::env::args_os().skip(1).collect();
    let [exe, pin, run] = args.as_slice() else {
        return Err(io::Error::other(
            "expected Workbench executable, pin and run index",
        ));
    };
    let mut client = StudioClient::resolve(prebind::Runtime::spawn(
        Path::new(exe),
        pin.to_str().ok_or(io::ErrorKind::InvalidInput)?,
        Duration::from_secs(5),
    )?)?;
    let mut rows = Vec::with_capacity(200);
    let expected = preview(&mut client, false)?;
    for i in 0..105 {
        let first = (i % 2 == 0) ^ (run == "1");
        for single in [first, !first] {
            let start = Instant::now();
            let output = preview(&mut client, single)?;
            let ns = start.elapsed().as_nanos();
            assert_eq!(output, expected);
            if i >= 5 {
                rows.push((if single { "pipeline_ns" } else { "separate_ns" }, ns));
            }
        }
    }
    for (case, ns) in rows {
        println!("{case},{ns}");
    }
    Ok(())
}
