# Archive: V1 live WebView development

Historical only. Commands below refer to commit `a9fc164`. For the current
process transport, see [the typed measurements](typed.md).

Start with `bun run dev` after a trusted `bun run webview:prepare`.
Change the headline in `examples/webview/app/src/view.rs` and save.
The development renderer uses standalone `rustc` and the standard library,
not the application's Cargo dependency graph. Keep dependency-heavy native
logic in the precompiled provider. See the [guide](../examples/webview/README.md).

| Change | Minimum | Median | Maximum | Native process |
| --- | ---: | ---: | ---: | --- |
| HTML text | 43.60 ms | 54.55 ms | 66.46 ms | Same |
| Rust view text | 174.91 ms | 183.57 ms | 200.42 ms | Same |
| Rust dev host startup code | 754.67 ms | 784.41 ms | 838.81 ms | Restarted |

Five rounds on Linux x86_64 with Xvfb and software rendering. Each round
edits HTML, Rust view, then Rust host in an isolated copy. The clock starts
at atomic file replacement and stops when the supervisor's output reports
the matching page handshake. This includes change detection, rendering,
compilation when needed, and IPC, but does not measure physical display
paint. Initial builds and the first window launch are excluded. Windows
MSVC passed compile checks, not interactive or timing tests.

The [final samples](reload/samples.json) record the provider pin, elapsed
times and process changes. For same-process saves the harness checks a new
revision and the expected generated text. `publishedMs` is an approximate
file timestamp diagnostic, not the monotonic end-to-end timer.
The [first run](reload-initial/samples.json) and [diagnostic run](reload-trace/samples.json)
exposed multi-second stalls after publication while GTK was idle.
Development and smoke modes now send explicit timer events to Tao.
Normal interactive runs do not start the timer.

An independent interaction check preserved two native pings across HTML
and Rust view edits. Compilation errors kept the prior preview alive.
Reloading recreates the document; it is not DOM state preservation or
in-process replacement of arbitrary Rust code. A JavaScript error can
still break the new document until the next valid save.

```sh
# Report the saved data without opening a window.
bun tooling/bench/reload.ts

# Capture again on Linux with a trusted dev-capable provider and cached dependencies.
xvfb-run -a bun tooling/bench/reload.ts results/new-reload PATH SHA256
```
