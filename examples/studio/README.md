# Prebind Studio

Prebind Studio is a local Rust desktop workbench with the same smoke pipeline in two builds:
the default uses generated bindings and pinned resource/catalog processes;
`--features direct` links the same engines into the app. Both use a pinned
WebView process for the window. The terminal smoke mode needs no display or
live module.

![Prebind Studio image editor with workspace tools, preview and settings](../../results/studio/workbench.png)

## Build and run

From the repository root, with Cargo dependencies cached:

```sh
export CARGO_NET_OFFLINE=true
mkdir -p target
cargo prebind recipe recipes/studio.toml client > target/studio-bindings.rs
export PREBIND_STUDIO_BINDINGS="$PWD/target/studio-bindings.rs"
cargo prebind build --manifest-path examples/recipes/provider/Cargo.toml --bin prebind-studio-provider
cargo prebind build --manifest-path crates/prebind-provider/Cargo.toml --bin prebind-provider
```

Use each reviewed `artifact=` and independently authorized `sha256=` pair.
Set `PREBIND_STUDIO_PROVIDER` and `PREBIND_STUDIO_PIN` for the recipe provider,
and `PREBIND_CATALOG_PROVIDER` and `PREBIND_CATALOG_PIN` for `prebind-provider`.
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

Follow the [Workbench build and pin instructions](../../docs/guides/recipes.md#compose-a-media-or-workbench-provider).
Set `PREBIND_STUDIO_BINDINGS` to the generated Workbench client and
`PREBIND_STUDIO_PROVIDER`/`PREBIND_STUDIO_PIN` to the Workbench executable and pin.
Run with `--features composed` for IPC or `--features direct,composed` for
in-process engines. Neither needs the Catalog environment variables. The
default features and `--features direct` still select the legacy path.

## Window and live reload

Build the WebView and live providers the same way:

```sh
cargo prebind build --manifest-path examples/webview/provider/Cargo.toml --bin webview-provider
cargo prebind build --manifest-path examples/live/Cargo.toml --bin live-v1
cargo prebind build --manifest-path examples/live/Cargo.toml --bin live-v2
```

Set `PREBIND_WEBVIEW_PROVIDER`/`PREBIND_WEBVIEW_PIN` for the window and
`PREBIND_LIVE_V1_PROVIDER`/`PREBIND_LIVE_V1_PIN` and
`PREBIND_LIVE_V2_PROVIDER`/`PREBIND_LIVE_V2_PIN` for live mode.

```sh
cargo run --locked --offline -j2 --manifest-path examples/studio/Cargo.toml -- \
  --window --files examples/resources/fixtures --export target/edited.png.gz
cargo run --locked --offline -j2 --manifest-path examples/studio/Cargo.toml -- --window-smoke
cargo run --locked --offline -j2 --manifest-path examples/studio/Cargo.toml -- --action-smoke
cargo run --locked --offline -j2 --manifest-path examples/studio/Cargo.toml -- --live
cargo run --locked --offline -j2 --manifest-path examples/studio/Cargo.toml -- --live-smoke
```

Click **Run alternate size** to toggle between two aspect-preserving preview
presets and add a history row. Studio reuses the existing WebView ping bridge;
it adds a bounded revisioned form transport, not a script bundle. Rebuild the
WebView provider for the additive action method. Rapid clicks may be coalesced.
The image editor also accepts explicit dimension and blur settings, and writes
`--export` only when the user clicks Export (never overwrites).

The sidebar opens read-only SQLite history and details (no SQL editor),
loopback HTTP request/response inspection (no URL input), a local JSON
formatter, and text/PNG previews of regular immediate children selected only
from `--files DIR`. The media panel uses native WAV play/pause with the built-in
short tone or an explicit `--audio PATH` (PCM, 16-bit, mono or stereo,
96 KiB maximum). Media support depends on the platform WebView codecs.

The provider and contract views use the actual negotiated methods. Reconnect
is only offered for the stateless Catalog provider or an IPC Studio session
using persistent `--db`. In-memory SQLite, the WebView itself, and direct
providers are not restarted. Runtime counters are enabled only in desktop
modes and count actual framed pipe traffic (including prefixes, excluding
handshake). They are per session, reset after reconnect, and show rolling
mean latency for up to 32 dispatched calls. Direct mode and unsupported OS
readings show N/A. Refresh counters explicitly; the desktop serializes its
actions, so snapshots usually see zero calls in flight.

In `--live`, use **Reload pinned module** or type `reload` to migrate the v1
module to the pinned v2 binary while retaining the open database and window.
The inspector shows the real generation, migration count, and preserved rows.
The active live provider also appears in Provider Manager, Contract Explorer,
and Runtime Monitor; its counters follow the current activation.
`quit` or closing the window ends the session. `--live-smoke` clicks the reload
control and verifies the retained history and same WebView process.
`--action-smoke` drives a fixed sequence of real page controls and verifies
native action delivery, engine output, IPC counters and contract discovery.
On headless Linux
run window commands under `xvfb-run -a` with
`GDK_BACKEND=x11 LIBGL_ALWAYS_SOFTWARE=1`. WebView system requirements are
listed in the [WebView guide](../webview/README.md).

This is a local demo, not a sandbox or an HTTP client for arbitrary URLs.
Only run trusted executables and use local database paths you control.
See the [recipe](../../docs/guides/recipes.md) and [reload](../../docs/concepts/modules-and-live-dev.md)
guides for the underlying APIs.
