#![forbid(unsafe_code)]

use std::io::{self, ErrorKind};
use std::path::Path;
use std::thread;
use std::time::Duration;

use prebind_webview::WebView;

#[cfg(not(feature = "dev-host"))]
mod logic;
#[cfg(not(feature = "dev-host"))]
mod view;

fn usage() -> io::Error {
    let args = if cfg!(feature = "dev-host") {
        "--dev PREVIEW"
    } else {
        "[--smoke]"
    };
    io::Error::new(
        ErrorKind::InvalidInput,
        format!("usage: webview-app PATH PIN {args}"),
    )
}

fn open(path: &Path, pin: &std::ffi::OsStr) -> io::Result<WebView> {
    let pin = pin.to_str().ok_or_else(usage)?;
    WebView::builder()
        .title("Prebind Console")
        .size(820, 540)
        .build(path, pin)
}

#[cfg(not(feature = "dev-host"))]
fn main() -> io::Result<()> {
    let args: Vec<_> = std::env::args_os().skip(1).collect();
    let (path, pin, smoke) = match args.as_slice() {
        [path, pin] => (path, pin, false),
        [path, pin, flag] if flag == "--smoke" => (path, pin, true),
        _ => return Err(usage()),
    };
    let mut ui = open(Path::new(path), pin)?;
    ui.render(view::render(include_str!("../index.html")))?;
    println!("webview: ready");
    if smoke {
        return ui.close();
    }
    while !ui.status()?.closed {
        thread::sleep(Duration::from_millis(150));
    }
    Ok(())
}

#[cfg(feature = "dev-host")]
fn main() -> io::Result<()> {
    use std::fs::File;
    use std::io::Read;
    use std::time::Instant;

    let args: Vec<_> = std::env::args_os().skip(1).collect();
    let [path, pin, mode, preview] = args.as_slice() else {
        return Err(usage());
    };
    if mode != "--dev" {
        return Err(usage());
    }
    let mut ui = open(Path::new(path), pin)?;
    let preview = Path::new(preview);
    let stop = preview.with_extension("stop");
    let mut last = String::new();
    let mut read_failed = false;
    let mut next_status = Instant::now();
    loop {
        if stop.exists() {
            return ui.close();
        }
        if Instant::now() >= next_status {
            if ui.status()?.closed {
                return Ok(());
            }
            next_status = Instant::now() + Duration::from_millis(150);
        }
        let mut html = String::new();
        match File::open(preview).and_then(|file| {
            file.take((prebind_webview::MAX_HTML_BYTES + 1) as u64)
                .read_to_string(&mut html)
        }) {
            Ok(_) => {
                read_failed = false;
                if html != last {
                    last = html;
                    match ui.render(last.clone()) {
                        Ok(state) => println!(
                            "prebind-dev: ready rev={} pid={} replies={}",
                            state.revision, state.pid, state.replies
                        ),
                        Err(error) => eprintln!("prebind-dev: render rejected: {error}"),
                    }
                }
            }
            Err(error) if !read_failed => {
                read_failed = true;
                eprintln!("prebind-dev: could not read preview: {error}");
            }
            Err(_) => {}
        }
        thread::sleep(Duration::from_millis(18));
    }
}
