# Prebind Console: a separately built Rust WebView

Prebind Console runs a local page in a Tao window and Wry WebView owned by a
separate Rust executable. The lightweight app uses `prebind-webview`, not Tao or
Wry. A render succeeds only when the page acknowledges its revision over IPC.

![Prebind Console after two native round trips](../../results/process-reload/console.png)

## Run it

Run from the repo root with Rust and Bun. On Linux, install GTK 3, WebKitGTK
4.1 development files and `pkg-config` to build the provider (for example,
`libgtk-3-dev` and `libwebkit2gtk-4.1-dev` on Ubuntu). Running needs the
corresponding runtime libraries and a desktop session. On Windows, build
with a matching Rust toolchain and run with Microsoft Edge WebView2 Runtime.

```sh
bun run webview:prepare
bun run webview
bun run webview:smoke
```

Preparing builds and stages the provider, recording the local path and pin in
ignored `target/webview-process.json`. If it is already prepared, just run
`bun run webview`. Run, smoke, and dev accept the receipt or an explicit
`PREBIND_WEBVIEW_PATH` and `PREBIND_WEBVIEW_SHA256` pair. They never discover or
build a provider. `bun run webview:prepare TARGET` stages a cross-build
without replacing the host receipt.

Smoke opens a window, waits for a real acknowledgment, prints `webview: ready`,
and closes it. With Xvfb and `xauth`, run it headless on Linux:

```sh
timeout 40s xvfb-run -a env GDK_BACKEND=x11 LIBGL_ALWAYS_SOFTWARE=1 bun run webview:smoke
```

## Live development

After preparing, run `bun run dev` (also `bun run webview:dev`):

| Edit | What the watcher does |
| --- | --- |
| `app/index.html` | Runs the existing small renderer and replaces the page. |
| `app/src/view.rs`, `app/src/logic.rs`, `app/render.rs` | Uses `rustc` to compile only the renderer, then replaces the page. |
| Other Rust files under `app/src/` | Rebuilds the lightweight host and restarts it and the provider only after compilation succeeds. |
| `ui.rs` or the provider | Prints a reminder to prepare again and restart dev; no native executable is swapped. |

Page edits keep the provider PID, window, and native ping counter; they do
not preserve DOM state or patch running machine code. Compile failures keep
the prior preview and leave the watcher running. The log line
`prebind-dev: ready rev=N pid=PID replies=COUNT` follows the page acknowledgment
and reports the **provider's** PID. Closing the window or interrupting dev
ends the session. `bun run webview:bench` reads the captured
[build and reload measurements](../../results/typed.md).

## Use the SDK without Bun

```sh
cargo prebind-build --manifest-path examples/webview/provider/Cargo.toml
cargo prebind-verify PATH SHA256
cargo run --locked -j2 --manifest-path examples/webview/app/Cargo.toml -- PATH SHA256
```

Use an explicit trusted path and pin. An app depends only on `prebind-webview`
from `crates/prebind-webview`; copy the [standalone app manifest](app/Cargo.toml)
as a starting point and adjust its SDK path:

```rust
use prebind_webview::WebView;
use std::{io, path::Path};

fn show(path: &Path, pin: &str) -> io::Result<()> {
    let mut window = WebView::builder().title("Local preview").size(820, 540).build(path, pin)?;
    window.render("<h1>Hello from Rust</h1>".into())?;
    while !window.status()?.closed {
        std::thread::sleep(std::time::Duration::from_millis(150));
    }
    Ok(())
}
```

The SDK supports one window per process, local HTML up to 256 KiB, and a
12-second IPC deadline. The provider owns the native UI thread and has no
arbitrary JavaScript-evaluation endpoint. The bundled page uses no external
resources, and the WebView restricts navigation. Only use trusted HTML and
providers; the provider runs with your OS permissions. See the
[contract trust model](../../docs/concepts/providers-and-contracts.md).

`source/` is the separate comparison that builds Tao and Wry directly from
source against the same UI and page. It is not needed to build the app.
