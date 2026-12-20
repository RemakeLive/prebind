# linux-link

Build a Rust provider once and call it from a separately compiled Rust app on
Linux or Windows. The default transport launches an explicitly trusted,
SHA-256-pinned executable and exchanges bounded frames over stdio. The app
compiles its typed interface, not the provider implementation.

```sh
cargo link build
cargo link verify PATH SHA256
cargo link-demo PATH SHA256
```

Use the printed `artifact=` and `sha256=` for `PATH` and `SHA256`. Build
only stages an executable; inspect and demo run the trusted provider.

## Consume a provider

- **Shared interface:** declare a trait with `#[link::library]` and generate a
  client, service dispatcher, and direct wrapper. Use a pinned `Runtime` or
  resolve a registered provider by exact name and major version.
- **Local installation:** put the exact target, path, and pin in
  `package.metadata.link`, run `cargo link install --manifest-path PATH`, and
  use `link::import!(catalog)` in the app. [Distribution guide](docs/distribution.md).
- **Offline source generation:** `cargo link inspect PATH SHA256 > target/catalog.json`
  exports a normalized contract; `cargo link import target/catalog.json Imported`
  generates Rust source without running the provider.

Typed protocol 2 calls use MessagePack with raw `link::Bytes`, cached method
IDs, and generated `*_many` batches. The handshake and dynamic calls still use
JSON. See the [contract guide](docs/contracts.md) for wire types and error
semantics. A pin identifies the artifact; it does not sandbox it.

## Pick the deployment boundary

| Option | When to use it |
| --- | --- |
| **Direct Rust** | Compile the implementation into the app when appropriate. For the common catalog, use [`link_common::direct()`](crates/link-common/) with no serialization. |
| **Pinned process** | Keep engines out of the consumer build. The [catalog](docs/contracts.md#use-the-common-catalog-directly-or-over-ipc), [persistent resources](docs/resources.md), and [WebView](examples/webview/README.md) use this boundary. |
| **Optional native** | Only for independently trusted, synchronous, stateless providers. [`link-native`](docs/native.md) requires an explicit unsafe loading boundary; it is never selected automatically. Normal generated calls remain safe Rust. |
| **Optional Wasm component** | [Pure probe example](docs/component.md) with WIT, no imports, Wasmtime fuel and memory limits. It is not a general catalog loader. |

## Run the examples

- **Async and live state:** [`link-live`](docs/live.md) adds a worker for
  generated clients, incremental streams, and transactional replacement of
  pinned Rust providers. Run `cargo link dev live` to watch the counter module.
- **Persistent resources:** build with
  `cargo link build --manifest-path examples/resources/provider/Cargo.toml`,
  then run the lightweight [demo](docs/resources.md) with its path and pin.
- **WebView:** `bun run webview:prepare`, then `bun run webview` or
  `cargo link dev webview`. HTML and renderer edits reuse the provider.

Run `cargo link doctor [--manifest-path PATH]` to check local prerequisites and
installed assets without launching providers. `cargo link bench probe`,
`cargo link bench resources`, and `cargo link bench common` invoke the fixed
comparison scripts; see [measurements and reproduction](results/protocol.md).
The existing `cargo link-build`, `cargo link-verify`, `cargo link-inspect`,
`cargo link-import`, and `cargo link-demo` aliases still work.

Run `cargo test --workspace --locked -j2` for the workspace tests.
For the trade-offs, see [deployment decisions](docs/decision.md),
[the threat model](docs/threat-model.md) and [prior art](docs/prior-art.md).
The original lightweight path and positional-read helpers remain available
from the root package: `cargo run --locked --example consumer -- Cargo.toml`.
