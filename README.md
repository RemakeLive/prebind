# prebind

**One Rust implementation, one portable contract, multiple generated bindings.**

Prebind is Rust-first: describe the API with a Rust trait and owned DTOs, then
use generated Rust bindings. On Linux and Windows, a separate Rust app can
call an explicitly trusted, SHA-256-pinned provider over bounded stdio frames
without compiling its implementation. The [portable contract artifact](docs/portable.md)
preserves named types and declaration order for offline Rust generation.
Bindings for other languages remain [roadmap goals](docs/roadmap.md).

Start with the [project quickstart](docs/quickstart.md), [versioning
policy](docs/versioning.md), [CI setup action](docs/ci-action.md), or
[standalone Micro configuration](docs/lite.md#optional-prebind-micro-configuration).
The [matched SDK measurements](results/sdk/README.md) separate consumer
build time from provider startup and steady calls.

```sh
cargo prebind build
cargo prebind verify PATH SHA256
cargo prebind-demo PATH SHA256
```

Use the printed `artifact=` and `sha256=` for `PATH` and `SHA256`. Build
only stages an executable; inspect and demo run the trusted provider.

## Consume a provider

- **Prepared catalog:** `cargo prebind prepare NAME` stages reviewed, pinned
  local providers. See the [Toolbox, Services, and Studio aliases](docs/catalog.md).
- **Relocatable application bundles:** [`cargo prebind package`](docs/package.md)
  builds offline and records the exact files, provider pins and dependency inventory.

- **Shared interface:** declare a trait with `#[prebind::library]` and generate a
  client, service dispatcher, and direct wrapper. Use a pinned `Runtime` or
  resolve a registered provider by exact name and major version. Alternatively,
  mark free functions with `#[prebind::export]` inside an inline `#[prebind::exports]`
  module, with [explicit concrete specializations](docs/portable.md#export-free-functions)
  for generic functions.
- **Process recovery and observation:** use a pinned
  [`Supervisor`](docs/runtime.md) to recover between calls without replaying
  requests, or opt into aggregate and per-method runtime metrics.
- **Local installation:** use `cargo prebind add` to record a portable contract
  and independently pinned executable, then `cargo prebind install` and
  `prebind::import!` to consume it. Hand-authored legacy metadata still works.
  The [distribution guide](docs/distribution.md) also covers a verified
  standalone SDK, offline catalog transfers, and pinned rollback.
- **Offline source generation:** `cargo prebind inspect PATH SHA256 > target/catalog.json`
  exports a normalized contract; `cargo prebind import target/catalog.json Imported`
  generates Rust source without running the provider.
- **Portable source export:** `cargo prebind export SOURCE.rs ApiName PACKAGE_VERSION`
  reads either frontend without building or launching a provider.
  `cargo prebind generate FILE.json` emits Rust bindings from the named artifact.
- **Ahead-of-time clients:** `cargo prebind generate FILE.json --lite` emits final
  Rust source for the [Prebind Lite SDK](docs/lite.md), without compiling proc
  macros or provider engines in the consumer.

Typed protocol 2 calls use MessagePack with raw `prebind::Bytes`, cached method
IDs, and generated `*_many` batches. The handshake and dynamic calls still use
JSON. See the [contract guide](docs/contracts.md) for wire types and error
semantics. A pin identifies the artifact; it does not sandbox it.

The `prebind` crate enables `macros` (typed bindings) and `distribution`
(installed provider support) by default. To use [multiplexed IPC](docs/mux.md),
enable the non-default `mux` feature in both the provider and client:

```toml
[dependencies]
prebind = { path = "path/to/prebind/crates/prebind", features = ["mux"] }
```

## Pick the deployment boundary

| Option | Status and use |
| --- | --- |
| **Direct Rust** | Available now. Compile the implementation into the app. The common catalog's [`prebind_common::direct()`](crates/prebind-common/) uses no serialization. |
| **Pinned process** | Available now. Keep engines out of the consumer build. The [catalog](docs/contracts.md#use-the-common-catalog-directly-or-over-ipc), [persistent resources](docs/resources.md), and [WebView](examples/webview/README.md) use this boundary. |
| **Generated bindings for other runtimes** | Proposed. Generate a platform-specific addon or wheel linking the same Rust core, or generate a process client that speaks the protocol. See the [roadmap](docs/roadmap.md#future-first-additional-language). |

The [standalone native loader](docs/native.md) is historical research, not a
product deployment option. The [Wasm component](docs/component.md) is a
separate, import-free probe, not a general provider loader.

## Run the examples

Start with the [Prebind Desk quickstart](examples/desk/README.md) to build a
standalone Micro desktop PNG inspector from an exported SDK and pinned catalog.

- **Wrap an existing Rust crate:** [generate and review an offline adapter](docs/wrap.md) with `cargo prebind wrap`.

- **Prebind Studio:** run the same [image workbench](examples/studio/README.md)
  with generated, pinned IPC clients or direct Rust engines. The headless
  smoke prints the same report in both builds; the WebView adds previews,
  typed SQLite history, and optional live module replacement.
- **Async and live state:** [`prebind-live`](docs/live.md) adds a worker for
  generated clients, [typed pull-based IPC streams](docs/streams.md),
  [bounded bulk transfers](docs/bulk.md), and
  [named modular reload](docs/modules.md) over pinned providers. Run
  `cargo prebind dev modules examples/live/modules.toml --once` for a Rust-only
  run. Without `--once` it watches edits and builds in the background;
  `--persistent` opts into a private, verified cache across sessions.
  `cargo prebind dev live` still runs the earlier counter demo.
- **Persistent resources:** build with
  `cargo prebind build --manifest-path examples/resources/provider/Cargo.toml`,
  then run the lightweight [demo](docs/resources.md) with its path and pin.
  [Recipes](docs/recipes.md) generate the typed Studio resource bindings.
- **WebView:** `bun run webview:prepare`, then `bun run webview` or
  `cargo prebind dev webview`. HTML and renderer edits reuse the provider.

Use the [offline provider cache](docs/distribution.md#reuse-a-pinned-provider-offline)
to reuse explicitly pinned artifacts across projects. The optional
[composed Workbench](docs/recipes.md) runs image and compression operations
in one child; [`cargo prebind compose`](docs/recipes.md#compose-standalone-providers)
generates separate provider crates for groups of adapters.
See `cargo prebind bench --help` for the Rust measurement commands,
[SDK iteration results](results/sdk/iteration.md) for build and watch
measurements, and [local results](results/optimization/README.md) for the trade-offs.

Run `cargo prebind doctor [--manifest-path PATH]` to check local prerequisites and
installed assets without launching providers. `cargo prebind bench probe`,
`cargo prebind bench resources`, and `cargo prebind bench common` invoke the fixed
comparison scripts; see [measurements and reproduction](results/protocol.md).
The existing `cargo prebind-build`, `cargo prebind-verify`, `cargo prebind-inspect`,
`cargo prebind-import`, and `cargo prebind-demo` aliases still work.

Run `cargo test --workspace --locked -j2` for the workspace tests.
For the trade-offs, see [deployment decisions](docs/decision.md),
[the threat model](docs/threat-model.md) and [prior art](docs/prior-art.md).
The original lightweight path and positional-read helpers remain available
from the root package: `cargo run --locked --example consumer -- Cargo.toml`.

## License

[MIT](LICENSE). Dependencies and external engines keep their own licenses.
