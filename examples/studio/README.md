# Link Studio

Link Studio is a Rust image workbench with the same pipeline in two builds:
the default uses generated bindings and pinned resource/catalog processes;
`--features direct` links the same engines into the app. Both use a pinned
WebView process for the window. The terminal smoke mode needs no display or
live module.

## Build and run

From the repository root, with Cargo dependencies cached:

```sh
export CARGO_NET_OFFLINE=true
mkdir -p target
cargo link recipe recipes/studio.toml client > target/studio-bindings.rs
export LINK_STUDIO_BINDINGS="$PWD/target/studio-bindings.rs"
cargo link build --manifest-path examples/recipes/provider/Cargo.toml --bin link-studio-provider
cargo link build --manifest-path crates/link-provider/Cargo.toml --bin link-provider
```

Use each reviewed `artifact=` and independently authorized `sha256=` pair.
Set `LINK_STUDIO_PROVIDER` and `LINK_STUDIO_PIN` for the recipe provider,
and `LINK_CATALOG_PROVIDER` and `LINK_CATALOG_PIN` for `link-provider`.
No executable or pin is discovered automatically.

```sh
cargo run --locked --offline -j2 --manifest-path examples/studio/Cargo.toml -- --smoke
cargo run --locked --offline -j2 --manifest-path examples/studio/Cargo.toml --features direct -- --smoke
```

The second command needs none of the first build's provider variables or
generated bindings. With the bundled image and a fresh in-memory database
both commands print the same JSON report. The report includes input/output
sizes, output dimensions, and the number of committed history rows.

Both builds accept `--db PATH` for persistent local SQLite history,
`--input PATH` for a local PNG, and `--export PATH` to save the initial
preview as `.gz` without overwriting an existing file. For example:

```sh
cargo run --locked --offline -j2 --manifest-path examples/studio/Cargo.toml -- \
  --smoke --db "$PWD/target/studio.sqlite" --input examples/resources/fixtures/sample.png \
  --export "$PWD/target/preview.png.gz"
```

Each completed processing run inserts a row. Export happens afterward; an
export failure does not roll back SQLite. PNG input is limited to 512 KiB,
1,024 pixels per axis and 262,144 total pixels. The app sends metadata only
to a temporary loopback fixture, validates its JSON, uses the catalog to parse
the filename request, resizes a provider-side PNG handle, verifies gzip
against the re-encoded PNG, and reads and writes typed SQLite rows.

### Single Workbench provider

The optional `composed` feature uses one explicitly selected Workbench
provider for the resource, JSON, and compression stages. It runs the resize,
PNG encode, and verified gzip round trip as a single typed preview call.
The smoke report is unchanged.

Follow the [Workbench build and pin instructions](../../docs/recipes.md#compose-a-media-or-workbench-provider).
Set `LINK_STUDIO_BINDINGS` to the generated Workbench client and
`LINK_STUDIO_PROVIDER`/`LINK_STUDIO_PIN` to the Workbench executable and pin.
Run with `--features composed` for IPC or `--features direct,composed` for
in-process engines. Neither needs the Catalog environment variables. The
default features and `--features direct` still select the legacy path.

## Window and live reload

Build the WebView and live providers the same way:

```sh
cargo link build --manifest-path examples/webview/provider/Cargo.toml --bin webview-provider
cargo link build --manifest-path examples/live/Cargo.toml --bin live-v1
cargo link build --manifest-path examples/live/Cargo.toml --bin live-v2
```

Set `LINK_WEBVIEW_PROVIDER`/`LINK_WEBVIEW_PIN` for the window and
`LINK_LIVE_V1_PROVIDER`/`LINK_LIVE_V1_PIN` and
`LINK_LIVE_V2_PROVIDER`/`LINK_LIVE_V2_PIN` for live mode.

```sh
cargo run --locked --offline -j2 --manifest-path examples/studio/Cargo.toml -- --window
cargo run --locked --offline -j2 --manifest-path examples/studio/Cargo.toml -- --window-smoke
cargo run --locked --offline -j2 --manifest-path examples/studio/Cargo.toml -- --live
cargo run --locked --offline -j2 --manifest-path examples/studio/Cargo.toml -- --live-smoke
```

Click **Run alternate size** to toggle between two aspect-preserving preview
presets and add a history row. Studio reuses the existing WebView ping bridge;
it does not add a script bundle. Rapid clicks may be coalesced. In `--live`,
type `reload` in the terminal to migrate the v1 module to the pinned v2
binary while retaining the open database and window. `quit`, terminal EOF,
or closing the window ends the session. `--live-smoke` migrates automatically
and verifies the retained history and same WebView process. On headless Linux
run window commands under `xvfb-run -a` with
`GDK_BACKEND=x11 LIBGL_ALWAYS_SOFTWARE=1`. WebView system requirements are
listed in the [WebView guide](../webview/README.md).

This is a local demo, not a sandbox or an HTTP client for arbitrary URLs.
Only run trusted executables and use local database paths you control.
See the [recipe](../../docs/recipes.md) and [reload](../../docs/modules.md)
guides for the underlying APIs.
