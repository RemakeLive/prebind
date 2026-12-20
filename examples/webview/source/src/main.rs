#![forbid(unsafe_code)]

use std::io;

#[path = "../../app/src/logic.rs"]
mod logic;
#[path = "../../ui.rs"]
pub mod ui;
#[path = "../../app/src/view.rs"]
mod view;

fn main() -> io::Result<()> {
    let args: Vec<_> = std::env::args_os().skip(1).collect();
    let smoke = match args.as_slice() {
        [] => false,
        [flag] if flag == "--smoke" => true,
        _ => {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "usage: webview-source [--smoke]",
            ))
        }
    };
    let page = view::render(include_str!("../../app/index.html"));
    let status = ui::run_source(page, smoke)?;
    if status.revision == 0 && smoke {
        return Err(io::Error::other(
            "WebView closed before the page acknowledged",
        ));
    }
    println!(
        "webview: {}",
        if status.revision == 0 {
            "closed"
        } else {
            "ready"
        }
    );
    Ok(())
}
