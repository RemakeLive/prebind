# Rust-first bindings roadmap

**One Rust implementation, one portable contract, multiple generated bindings.**

Direction:
`Rust trait or exported free functions + DTOs -> versioned, language-neutral contract artifact -> Rust generator + conformance fixtures -> future Node-API (napi-rs) / Python (PyO3 + maturin) generators or independent IPC clients`.
The Rust SDK now includes the offline project workflow, opt-in transports,
a catalog, native packaging, a full Studio workbench, and release checks.
Measurements and additional-language bindings are separate milestones.
No cross-language generators, supported addons, or wheels are shipped today.

## Distribution status

Since v0.1.0-rc.2, releases ship only the toolchain: the `cargo-prebind` CLI
and the SDK crates. The example providers under `examples/` are demonstrative
and are built manually or by the examples workflow; consuming repos build,
pin and cache their own providers. The [plugin experiment](plugin-experiment-v1.md)
measured consumer compile costs against real plugins and documented the
provider API gaps a general capability would need to close. Its successor
[experiment v2](plugin-experiment-v2.md) validates the project-owned provider
model end-to-end on one plugin and found the SDK exact-pin composability
bug fixed after rc.2.

## What exists today

- The [Rust schema](../../crates/prebind/src/contract.rs) is a `Contract` (library
  name, major version, methods), with `Method` (name, parameters, output),
  `Field` (name and type), and `Type` (owned wire shapes). Records and unit
  enums encode structure, not nominal type identity. Legacy offline import deduplicates
  equal shapes and emits synthetic names such as `LinkRecord0` and `LinkEnum2`.
- Trait-generated Rust clients preserve the declaration order in their API.
  The normalized schema sorts arguments by name; an offline import therefore
  exposes that order instead. The [named portable artifact](../guides/portable.md)
  retains aliases, declaration order and documentation. The typed runtime
  uses numeric method IDs from the negotiated contract only for that session.
- [Inline module exports](../guides/portable.md#export-free-functions) lower plain
  Rust functions to the same contract as traits. An explicit concrete
  specialization is a separate method; no generic inference crosses the wire.
- Protocol 2 uses [JSON for the handshake and dynamic calls and MessagePack for
  typed calls](../concepts/providers-and-contracts.md). Ordinary provider failures carry a message that
  becomes `io::Error`; typed domain errors use `prebind::Outcome`.
  [Typed IPC channels](../concepts/streams.md) add polling, cancellation and events
  over ordinary calls, not a new streaming transport.
- Today's `cargo prebind inspect PATH SHA256` runs the trusted provider. Its
  output can be passed to `cargo prebind import SCHEMA_PATH ApiName` for offline
  Rust generation. See the [contract guide](../concepts/providers-and-contracts.md#import-without-an-interface-crate)
  for a runnable example, or export a portable artifact from source without
  launching the provider.

## P0: Rust-only contract and generation

Implemented in Rust: [named export, generation and diff](../guides/portable.md),
[pinned installation](../guides/distribution.md), and [allowlisted resource recipes](../guides/recipes.md).
The [future binding conversion rules](../guides/portable.md#future-binding-conversion-rules) specify boundary behavior; generators and their conformance tests remain future work.

1. **Define the portable artifact.** Preserve stable nominal type IDs,
   public names and aliases, docs, and declaration order independently of
   canonical wire order. Distinguish the schema format version, library major
   version, wire protocol, and distributed package versions. Specify how
   `u64` maps to JavaScript `bigint` and bounded Python `int`, bytes to
   `Buffer` and `bytes`, missing fields versus explicit `null`, and finite
   floats. Define stable structured errors and typed resource ownership,
   close/drop, and restart invalidation. **Accept when** distinct types with
   the same shape remain distinct, and each mapping has documented range,
   lifecycle, and compatibility rules. The main risk is silent semantic loss
   when a target widens, rounds, or conflates values.
2. **Separate generation from discovery and staging.** Make standalone Rust
   generation a pure, deterministic offline operation on the validated
   artifact. Add metadata-only export that does not launch the provider.
   Keep authorization separate: a hash verifies bytes, not trust or
   provenance. **Accept when** identical inputs generate identical output,
   an independent Rust consumer builds offline, and CI diffs old and new
   schemas for compatibility. Golden fixtures must cover floats, bytes,
   Unicode, overflow, trailing bytes, and batch errors after earlier effects.
   This catches schema and wire drift without relying on a particular runtime.
3. **Demonstrate adapters for existing Rust crates.** Use explicit allowlisted
   recipes for selected APIs, not automatic wrapping of arbitrary Rust types
   or crates. Build on the [resources example](../concepts/resources.md): SQLite rows
   with typed values, PNG processing, and resource cleanup. **Accept when**
   direct and process adapters expose the same declared API with an explicit
   deployment choice, tests cover drop and stale handles after restart, and
   the generated process consumer's dependency graph and build logs show
   neither SQLite nor PNG engines. This avoids leaking implementation types
   or dependencies into the public API.

## P1: Rust integration and iteration

The [worker](../concepts/modules-and-live-dev.md), [typed IPC streams](../concepts/streams.md), and
[modular reload](../concepts/modules-and-live-dev.md) implement the Rust iteration model. Tests
exercise slow consumers, cancellation and events, replacement, and stale
handles. Replacement re-resolves the contract and its method IDs; an
application-owned resource provider can keep its independent session.
[Lite and Micro hosts](../concepts/modules-and-live-dev.md#keep-a-lite-or-micro-host-running) can
also drive the watcher over pinned private stdio, keeping their own process
alive while modules rebuild and migrate.

Rust also ships explicit [multiplexing](../concepts/mux.md) for opted-in providers,
bounded [bulk transfers](../guides/bulk.md) with portable chunks and Linux sealed-input
sharing, and a restricted offline [Rust wrapper frontend](../guides/wrap.md).
The wrapper records explicit local Cargo features without executing source.
[Provider composition](../guides/recipes.md#compose-standalone-providers) generates
standalone grouped adapters with distinct wire identities. Projects can use
ahead-of-time [Lite or Micro bindings](../getting-started/profiles.md) and explicitly opt into
[Forge for local debug iteration](../getting-started/quickstart.md).

## P2: Rust catalog and desktop workflow

[Prepare and add](../getting-started/quickstart.md) reviewed provider aliases from the
[catalog](../guides/catalog.md), or [package](../guides/packaging.md) a relocatable native
application with an exact pinned inventory. The catalog includes the
[Toolbox byte pipeline and standalone Services provider](../guides/catalog.md):
loopback HTTP, in-memory SQL, thumbnails, stored ZIP, WAV peak analysis,
and [policy-scoped directory notifications](../guides/catalog.md#persistent-directory-notifications).
Services also offers separately authorized [short local audio playback and capture](../guides/catalog.md#opt-in-local-audio). The
[Prebind Studio workbench](../../examples/studio/README.md) runs the same
image pipeline over direct Rust or pinned IPC and adds nine more tools for
inspecting local data, contracts, live state and runtime counters.
[Supervised process sessions](../concepts/runtime-and-isolation.md) recover between calls with the
original pin and an explicit restart budget; per-method metrics measure
outcomes and latency without recording data.
Applications can request active probes, explicitly retry an idempotent closure once, limit Linux virtual address space, and export bounded slow-call traces and cumulative OTLP JSON metrics.

## P3: Rust SDK release checks

The [versioning policy](../concepts/versioning.md) distinguishes package releases,
wire compatibility, deprecation and stricter pinned upgrades. The
[build and allocation gates](../../results/sdk/README.md) compare Standard,
Lite and Micro in pairs. The [iteration results](../../results/sdk/iteration.md)
record local build, watch and startup measurements separately from these
release checks. The [distribution guide](../guides/distribution.md) describes
independent SDK export and verification, offline provider catalogs, and
explicit rollback to an authorized compatible version.
The [boundary comparison](../design/prior-art.md#choosing-a-boundary)
separates binding generators, RPC and local codecs. Existing
[measurement plans](../design/measurements.md) and [Studio captures](../../results/studio.md)
are independent of versioning acceptance.

## P4-P7: Development and adoption

The first implementation slice uses the existing process boundary and
pinned catalog. It does not make the experimental backends release defaults.

| Phase | Available to try | Remaining acceptance work |
| --- | --- | --- |
| P4: Turbo | [Instrumented watcher](../getting-started/quickstart.md), Cargo/Forge, opt-in nightly Cranelift for the selected binary, guarded direct `rustc`, session metadata reuse, and up to eight optional persistent providers per Lite/Micro watcher. The optional Micro `--lean` preset omits dev debug info while retaining assertions and overflow checks. See [direct replay and binding-scale measurements](../../results/sdk/direct-and-scale.md), [SQLite edit measurements](../../results/sdk/turbo.md), and [Kache, LLD, Mold and all-crate Cranelift comparisons](../../results/sdk/iteration.md). | Demonstrate sub-200 ms watcher edits without weakening checks. |
| P5: Wrap | [Source adapters](../guides/wrap.md) for bounded `all`/`any`/`not` Cargo feature gates on free functions, modules, types, inherent `impl` blocks, and resource methods with an explicit manifest, opt-in Tokio async, and streams and callbacks for booleans, fixed-width integers, bounded strings and byte vectors, tuples, options, bounded nested records, and closed enums of those types. Rerun wrapping when resolved features change. Rustdoc JSON is inventory-only. [Cross-provider pipelines](../getting-started/quickstart.md#chain-installed-providers-with-a-pipeline) preflight exact portable shapes and either run over dynamic JSON or generate typed Rust tied to the installed generation. | Broader cfg and adapter shapes. |
| P6: Distribution | [Pinned, attested GitHub catalog fetch, offline catalog preview and guarded import, and offline SDK install](../guides/distribution.md), multi-name edits, [provider update and rollback plan guards](../guides/distribution.md#apply-a-reviewed-update-or-rollback) (detect changes to the exact manifest and selected pins, not unrelated catalog edits; do not authorize providers), [policy-scoped Gateway with local Redis caching and exact-channel events](../guides/catalog.md#gateway-120), [opt-in WGPU pixel transforms](../guides/catalog.md#compute-100), [independently pinned FFmpeg, GStreamer PCM-to-FLAC, PDFium rendering, and OpenCV Canny](../guides/catalog.md#media-130), [independently pinned ONNX Runtime inference, local tokenization, and Candle CPU dense ReLU](../guides/catalog.md#inference-120), and opt-in Standard runtime isolation on [Linux](../concepts/runtime-and-isolation.md#linux-process-isolation) and [Windows](../concepts/runtime-and-isolation.md#windows-process-isolation). | Broader registry policy, storage, event streaming, media and inference workflows, isolation on other platforms. |
| P7: Prebind Desk | [Independent Micro Lean desktop template](../../examples/desk/README.md) with local or opt-in Gateway PNGs, saved size and byte-count history, opt-in [local PNG reload](../../examples/desk/README.md#optional-live-reload-for-local-pngs), and opt-in [GPU grayscale and invert or CPU OpenCV edges with pinned FFmpeg PNG encoding](../../examples/desk/README.md#optional-proof-effects). The [measured subset](../../results/sdk/direct-and-scale.md#follow-up-nodejs-v26150-and-micro-lean) compares native Rust, prebuilt Node-API addons under Bun and Node.js v26.15.0, Micro, and Micro Lean. | More workflows, full-app GUI baselines, and published releases. |

## Future: First additional language

After the Rust gates pass, target **Node-API with generated TypeScript
declarations first** (`napi-rs`), then use the same contract and fixtures for
**Python** (PyO3 and maturin). Choose one deployment mode for the first
target:

- A generated native addon or wheel links the same Rust core and calls it
  without IPC. Build and test it for each supported platform and runtime ABI.
- A generated or independent process client speaks the wire protocol and
  requires no linked engine. It must pass the same framing, error, and
  lifecycle fixtures against a pinned provider.

**Accept when** the first target passes the shared fixtures, documents its
type mappings and supported packaging matrix, and reproduces the declared
API without modifying the Rust implementation. Runtime ABI and packaging
compatibility are separate from schema compatibility. Neither mode relies on
a stable Rust ABI, arbitrary shared-library loading, or a universal binary.
See the [deployment decision](../design/decision.md).
