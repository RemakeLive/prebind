use std::io::{self, ErrorKind};
use std::path::Path;

#[cfg(not(feature = "dev-host"))]
mod view;

#[cfg(not(feature = "dev-host"))]
link_consumer::import_ops! { struct Webview { webview_run } }

#[cfg(feature = "dev-host")]
link_consumer::import_ops! { struct DevWebview { webview_dev } }

#[cfg(not(feature = "dev-host"))]
fn main() -> io::Result<()> {
    let args: Vec<_> = std::env::args_os().skip(1).collect();
    let (path, pin, smoke) = match args.as_slice() {
        [path, pin] => (path, pin, false),
        [path, pin, flag] if flag == "--smoke" => (path, pin, true),
        _ => {
            return Err(io::Error::new(
                ErrorKind::InvalidInput,
                "usage: webview-app PATH PIN [--smoke]",
            ))
        }
    };
    let pin = pin
        .to_str()
        .ok_or_else(|| io::Error::new(ErrorKind::InvalidInput, "invalid pin"))?;
    // SAFETY: The operator authorizes this v1 artifact and its native
    // dependencies, keeps them immutable during loading, and trusts the
    // webview_run ABI. This call stays on the process main thread.
    let ui = unsafe { Webview::load(Path::new(path), pin)? };
    let mut output = [0; 6];
    let page = view::render(include_str!("../index.html"));
    let count = ui.webview_run(page.as_bytes(), &mut output, u64::from(smoke))?;
    match &output[..count] {
        b"ready" => println!("webview: ready"),
        b"closed" if !smoke => println!("webview: closed"),
        _ => {
            return Err(io::Error::new(
                ErrorKind::InvalidData,
                "unexpected WebView result",
            ))
        }
    }
    Ok(())
}

#[cfg(feature = "dev-host")]
fn main() -> io::Result<()> {
    let args: Vec<_> = std::env::args_os().skip(1).collect();
    let [path, pin, mode, preview] = args.as_slice() else {
        return Err(dev_usage());
    };
    if mode != "--dev" {
        return Err(dev_usage());
    }
    let pin = pin.to_str().ok_or_else(dev_usage)?;
    let preview = preview.to_str().ok_or_else(dev_usage)?;
    // SAFETY: The operator authorizes this v1 artifact and its dependencies;
    // this main-thread call uses only the private session's preview path.
    let ui = unsafe { DevWebview::load(Path::new(path), pin) }.map_err(|err| {
        if err.kind() == ErrorKind::InvalidData {
            io::Error::new(
                err.kind(),
                format!("could not load the dev API ({err}); run `bun run webview:prepare` or supply an authorized dev-capable provider"),
            )
        } else {
            err
        }
    })?;
    let mut output = [0; 6];
    let count = ui.webview_dev(preview.as_bytes(), &mut output, 0)?;
    match &output[..count] {
        b"ready" | b"closed" => Ok(()),
        _ => Err(io::Error::new(
            ErrorKind::InvalidData,
            "unexpected dev WebView result",
        )),
    }
}

#[cfg(feature = "dev-host")]
fn dev_usage() -> io::Error {
    io::Error::new(
        ErrorKind::InvalidInput,
        "usage: webview-app PATH PIN --dev PREVIEW",
    )
}
