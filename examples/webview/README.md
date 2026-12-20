# Link Console: a precompiled Rust WebView

Link Console is a local page in a real Tao window and Wry WebView. The bundle
contains no remote resources. When the DOM is ready, JavaScript signals Rust over
IPC. Rust updates the page, which replies with an ACK. **Ping Rust** repeats a
round trip and redraws the signal trace with the new native count.

![Link Console after two native round trips](../../results/webview/console.png)

## Run it

Run commands from the repository root. Install Rust and Bun. For a Linux
provider build, you need GTK 3 and WebKitGTK 4.1 development files and
`pkg-config`, for example `libgtk-3-dev` and `libwebkit2gtk-4.1-dev` on Debian
or Ubuntu. Running needs the matching native runtime libraries and a graphical
session. Windows requires a matching Rust target/linker for the build and
Microsoft Edge WebView2 Runtime on the machine running the app.

```sh
bun run webview:prepare
bun run webview
```

`prepare` builds and stages a provider, then records the trusted local path
and SHA-256 in ignored `target/webview-local.json`. `run` and `smoke` use that
receipt or an explicit `LINK_WEBVIEW_PATH` and `LINK_WEBVIEW_SHA256` pair.
Neither command builds or discovers a provider. `bun run webview:prepare TARGET`
can stage a cross-build without replacing the host receipt.
If this checkout is already prepared, just run `bun run webview`.

For a headless Linux smoke test, install Xvfb and `xauth`, then run:

```sh
timeout 40s xvfb-run -a env GDK_BACKEND=x11 LIBGL_ALWAYS_SOFTWARE=1 bun run webview:smoke
```

The app exits with `webview: ready` only after Rust updates the local page and
receives the IPC ACK. Smoke fails if the window closes before the ACK or the
event loop deadline expires. The outer timeout also covers app startup.

## Live development

Prepare the provider once with `bun run webview:prepare`, then start
`bun run dev` (or `bun run webview:dev`) in a desktop session. Dev uses the same
explicit local receipt or environment path and pin as `run`. If your provider
lacks the dev export, prepare again or supply a trusted dev-capable artifact.

| Edit | What happens |
| --- | --- |
| `app/index.html` | Runs the existing renderer and reloads the page in the same WebView. |
| `app/src/view.rs` or `app/render.rs` | Uses `rustc` to compile just the small renderer, then reloads the page. |
| Other Rust code under `app/src/` | Builds the lightweight dev host and restarts it only if the build succeeds. |
| `ui.rs` or `provider/` sources | Prints a reminder to prepare again and restart dev; nothing native is swapped automatically. |

Compiler and renderer errors stay visible in the terminal, and a failed edit
does not stop the watcher or replace the last working preview. During a page
reload the native ping counter survives, but DOM state does not. When the
new page acknowledges the handshake, the host logs
`link-dev: ready rev=N pid=PID replies=COUNT`. A host restart has a new PID and
starts the counter over. Closing the window or interrupting the command ends the
session and removes its private preview directory. There is no HTTP server,
native unloading, or Rust binary hotpatching.

The normal `run` and `smoke` commands still ship a page and accept the original
provider API. See the [reload results](../../results/reload.md) for measured
feedback times.

## Build without Bun

```sh
cargo link-build --manifest-path examples/webview/provider/Cargo.toml
cargo link-verify PATH SHA256
cargo run --locked -j2 --manifest-path examples/webview/app/Cargo.toml -- PATH SHA256
```

Supply a trusted `PATH` and `SHA256`; append `--smoke` after the pin to close
automatically after the ACK. There is no JavaScript host runtime dependency:
the bundled page executes inside the native WebView.

| Directory | Build contents |
| --- | --- |
| `provider/` | Tao, Wry, and the `webview_run` export. |
| `app/` | Page and entry point; only `link-consumer` as a direct dependency. |
| `source/` | Same `ui.rs` and page, linking Tao and Wry directly, as a build comparison. |

Edit `app/index.html` or the app entry point and run again without preparing
the provider. Edit `ui.rs` or the provider and run `prepare` to create a new
artifact and receipt. Check the consumer graph with
`cargo tree --offline --locked --manifest-path examples/webview/app/Cargo.toml -e normal`:
it contains no Tao, Wry, GTK, WebKitGTK, or provider. See the
[build comparison](../../results/webview.md) for measurements.

## Limits and trust

Call on the process's main thread on either platform. On Linux the provider
checks the thread via procfs; callers must honor the main-thread requirement
on Windows. The native event loop is one-shot. Close the app and start a new
process rather than attempting to reopen or hot-reload the provider.

Only load a trusted provider in a private, immutable directory. A pin proves
identity, not provenance or safety. Only pass trusted local HTML: the example
rejects navigation and popups, uses a restrictive CSP for the bundled page,
and accepts only four fixed IPC messages. It does not use sandbox-bypass
flags or sandbox the native artifact. See the [ABI trust model](../../docs/abi.md).
