# linux-link

Build a Rust provider once and use it from a separately compiled Rust app on
Linux or Windows. The app starts an explicitly trusted, pinned executable and
calls it through typed bindings over stdin/stdout. It doesn't compile the
provider implementation. No native library loading or compatibility with the
retired native ABI is provided.

## Build and call a provider

```sh
cargo link-build
cargo link-verify PATH SHA256
cargo link-demo PATH SHA256
```

Replace `PATH` and `SHA256` with the artifact and digest of your authorized
local build. `cargo link-build [TARGET] [--manifest-path PATH] [--bin NAME]`
stages an executable under `dist/<target>/<sha256>/` without launching it.

A shared Rust trait can generate both sides of the binding. If you have no
interface crate, inspect a trusted executable once and generate a typed client
offline from the exported contract:

```sh
cargo link-inspect PATH SHA256 > target/catalog.json
cargo link-import target/catalog.json Imported > examples/imported/src/imported.rs
cargo run --locked --offline -j2 --manifest-path examples/imported/Cargo.toml -- PATH SHA256
```

See the [contract guide](docs/contracts.md) for typed and dynamic calls, direct
Rust use, and explicit name-based resolution with `Registry`. A pin identifies
the executable; the provider still runs with your OS permissions.

## Run and edit the WebView

```sh
bun run webview:prepare
bun run webview
bun run dev
```

Prepare builds the Tao + Wry executable once. The lightweight app and its
development loop reuse that provider. HTML, Rust view, and renderer logic
edits reload the page without restarting the provider. See the
[WebView guide](examples/webview/README.md) for prerequisites, smoke testing,
and the standalone SDK example. [Measurements and reproduction](results/typed.md)
cover WebView build and reload as well as catalog calls.

## Repository map

| Path | Purpose |
| --- | --- |
| [`crates/`](crates/) | Typed runtime, macros, SDKs, builder, catalog, and demo |
| [`examples/typed/`](examples/typed/) and [`examples/imported/`](examples/imported/) | Shared-contract and generated-contract clients |
| [`examples/webview/`](examples/webview/) | Independent app, provider, and source-linked comparison |
| [`tooling/`](tooling/) | Bun commands, measurement tools, and the isolated [Node-API baseline](tooling/napi/README.md) |
| [`results/`](results/) | Current and historical measurements |
| `dist/`, `target/` | Generated artifacts, build output, and local receipts |

Run `cargo test --workspace --locked -j2` (or `bun run check`) for the fast
workspace tests. The root crate also exposes dependency-free path and
positional-read helpers: `cargo run --locked --example consumer -- Cargo.toml`.
