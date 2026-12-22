# Deployment decision

**Build the Rust path first.** The contract, not a standalone native engine
or plugin loader, is what consumers should share. A contract can drive API
generation and compatibility checks without tying the API to Rust's ABI or
requiring every consumer to compile the provider.

1. **Direct Rust for frequent, small calls.** Compile the engine with the
   application and call the trait or generated direct wrapper without a
   transport. This favors call cost, not a lighter consumer build.
2. **A pinned, persistent process for independently built engines.** Compile
   only the client and interface in the consumer. Batch work and keep handles
   in the provider to reduce crossings. A separate address space is not an
   OS sandbox; only launch trusted providers.
3. **Generated runtime-specific bridges after Rust conformance.** A future
   Node-API addon or Python extension would package the same Rust core for a
   specific platform and runtime ABI and call it without IPC. A process proxy
   would instead depend only on the contract and wire protocol. Neither is
   arbitrary `.so` loading, a stable Rust ABI, or a universal binary.

The [standalone native bridge](../guides/native-libraries.md) remains compatibility research, not
a product path or fallback. For third-party code without OS trust, neither
native loading nor ordinary IPC is sufficient. The
[import-free Wasm component](../concepts/component.md) explores a narrower boundary for
pure workloads; it does not generalize to arbitrary providers.

For synchronous Rust process clients prefer [Lite](../getting-started/profiles.md) when consumer
compile time matters. For frequent clean builds and a long-lived provider,
try its opt-in Micro backend: [local pairs](../../results/sdk/README.md) showed
a faster clean build but slower startup. Both use the same generated source.
Use standard `prebind` for provider authoring, dynamic
calls and local dispatch; add `prebind-live` for async and reload. Choose
composition explicitly when engines can share privileges and failure
boundaries. [Local evidence](../../results/optimization/README.md) shows faster
isolated image operations but not faster end-to-end Studio previews.

The [Rust-first roadmap](../design/roadmap.md) now has a runnable comparison:
[Prebind Studio](../../examples/studio/README.md) uses the same workbench pipeline
with direct Rust or generated pinned process clients. Measure both before
choosing a deployment for any upstream app. No upstream migration or
hosted CI savings are assumed. See [prior art](../design/prior-art.md), the
[threat model](../concepts/pins-and-trust.md), and the [measurement plan](../design/measurements.md).
