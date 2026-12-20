use link_abi::{write, Reply};
use std::path::Path;

#[path = "../../ui.rs"]
mod ui;

fn webview_run(html: &[u8], out: &mut [u8], mode: u64) -> Reply {
    let smoke = match mode {
        0 => false,
        1 => true,
        _ => return Reply::invalid(),
    };
    let Ok(html) = std::str::from_utf8(html) else {
        return Reply::invalid();
    };
    let needed = if smoke { "ready".len() } else { "closed".len() };
    if out.len() < needed {
        return Reply::small(needed);
    }
    reply(out, ui::run(html, smoke))
}

fn webview_dev(input: &[u8], out: &mut [u8], arg: u64) -> Reply {
    let Ok(path) = std::str::from_utf8(input) else {
        return Reply::invalid();
    };
    let path = Path::new(path);
    if arg != 0 || !path.is_absolute() {
        return Reply::invalid();
    }
    if out.len() < "closed".len() {
        return Reply::small("closed".len());
    }
    reply(out, ui::run_dev(path))
}

fn reply(out: &mut [u8], result: Result<&'static str, String>) -> Reply {
    match result {
        Ok(status) => write(out, status.as_bytes()),
        Err(err) => {
            eprintln!("webview-provider: {err}");
            Reply::io(std::io::Error::other(err))
        }
    }
}

link_macros::export_target!();
link_macros::export_ops! { webview_run, webview_dev }
