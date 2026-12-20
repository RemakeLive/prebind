# linux-link

Build a Rust provider once and use it from a separately compiled Rust
application on Linux or Windows. The consumer loads an explicitly trusted
artifact through a versioned C ABI; it does not compile the implementation.

## Run the native WebView

```sh
bun run webview:prepare
bun run webview
```

Preparation builds the Tao + Wry provider and records the pin for that local
artifact. Running builds only the lightweight Rust application. See the
[WebView guide](examples/webview/README.md) for platform requirements, headless
smoke testing, standalone Cargo commands, and when to rebuild each side.

After preparing the provider, use `bun run dev` for live edits. Changes to
HTML or the small Rust view reload the page in the same native window.
Bootstrap Rust edits rebuild and restart only the lightweight app; native
provider edits require an explicit `bun run webview:prepare`. See the
[reload results](results/reload.md).

On a desktop, `bun run webview:smoke` opens the window and closes it after
the page acknowledges the native connection. `bun run webview:bench` reads
the captured [WebView measurements](results/webview.md) without running new
benchmarks. To collect a new run, use
`bun run webview:bench NEW_RESULTS_DIR PATH SHA256` with a trusted provider
and its authorized pin.

## Build and use a provider

```sh
cargo link-build
cargo link-verify PATH SHA256
cargo link-demo PATH SHA256
```

Use the path and SHA-256 from an authorized local build. The builder stages
under `dist/<target>/<sha256>/` and supports a separate provider via
`cargo link-build --manifest-path PATH`. The [ABI guide](docs/abi.md) explains
how to write and load custom operations, what the digest checks, and why this
boundary is trusted native code, not a sandbox.

## Work on the repo

- `bun run check` or `cargo test --workspace --locked -j2` runs the fast Rust workspace tests without Tao, Wry, or Node-API.
- `cargo run --locked --example consumer -- Cargo.toml` exercises the dependency-free direct Rust API. Optional `json` enables the jzon-backed helper.
- The [isolated Bun/Node-API tooling](tooling/napi/README.md) is a performance baseline, not a runtime dependency. See the [precompiled](results/precompiled.md) and [direct](results/direct.md) comparisons.

## Repository map

| Path | What lives there |
| --- | --- |
| [`crates/`](crates/) | ABI, macros, builder, built-in provider, consumer, and demo |
| [`examples/webview/app/`](examples/webview/app/) and [`provider/`](examples/webview/provider/) | Lightweight WebView app and independently built Tao + Wry provider |
| [`tooling/`](tooling/) | Bun commands, benchmark runners, and the isolated Node-API baseline |
| [`results/`](results/) | Captured comparisons and how to reproduce them |
| `dist/` | Staged native artifacts (generated) |
| `target/` | Build output and local authorization receipt (generated) |
