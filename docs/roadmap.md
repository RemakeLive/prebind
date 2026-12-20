# Rust-first bindings roadmap

**One Rust implementation, one portable contract, multiple generated bindings.**

Proposed path:
`Rust trait + DTOs -> versioned, language-neutral contract artifact -> Rust generator + conformance fixtures -> future Node-API (napi-rs) / Python (PyO3 + maturin) generators or independent IPC clients`.
The next milestone is Rust-only. No cross-language generators, supported
addons, or wheels are shipped today.

## What exists today

- The [Rust schema](../crates/link/src/contract.rs) is a `Contract` (library
  name, major version, methods), with `Method` (name, parameters, output),
  `Field` (name and type), and `Type` (owned wire shapes). Records and unit
  enums encode structure, not nominal type identity. Offline import deduplicates
  equal shapes and emits synthetic names such as `LinkRecord0` and `LinkEnum2`.
- Trait-generated Rust clients preserve the declaration order in their API.
  The normalized schema sorts arguments by name; an offline import therefore
  exposes that order instead. The typed runtime uses numeric method IDs from
  the negotiated contract only for that resolved session.
- Protocol 2 uses [JSON for the handshake and dynamic calls and MessagePack for
  typed calls](contracts.md). Ordinary provider failures carry a message that
  becomes `io::Error`, not a portable error type. `link-live` worker streams,
  cancellation, and events are consumer-side mechanisms, not wire streams.
- Today's `cargo link inspect PATH SHA256` runs the trusted provider. Its
  output can be passed to `cargo link import SCHEMA_PATH ApiName` for offline
  Rust generation. See the [contract guide](contracts.md#import-without-an-interface-crate)
  for a runnable example; the milestones below do not describe new commands
  available now.

## P0: Rust-only contract and generation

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
   or crates. Build on the [resources example](resources.md): SQLite rows
   with typed values, PNG processing, and resource cleanup. **Accept when**
   direct and process adapters expose the same declared API with an explicit
   deployment choice, tests cover drop and stale handles after restart, and
   the generated process consumer's dependency graph and build logs show
   neither SQLite nor PNG engines. This avoids leaking implementation types
   or dependencies into the public API.

## P1: Rust integration and iteration

Build a Rust integration app on the P0 contract and generator. Exercise async
calls, incremental results, cancellation, bounded backpressure, and events,
extending the [existing worker and hot reload](live.md). Specify what cancels
queued work versus work already running. Reconnection must refresh method-ID
caches and invalidate old handles and other session-scoped state; failed
reloads must leave the last working generation active.

**Accept when** end-to-end tests cover slow consumers, cancellation, events,
and provider replacement or restart. Before adding a language target, publish
matched cold/warm Rust consumer builds, time-to-edit, and p50/p95 runtime
latency for representative calls and batches, with proof that the generated
process consumer does not compile the engines. Use the
[measurement plan](measurements.md) rather than the original native microbench
targets as the gate.

## P2: First additional language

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
See the [deployment decision](decision.md).
