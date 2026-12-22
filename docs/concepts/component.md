# Import-free Wasm Component Model probe

This optional example is outside the default workspace. The guest implements
[`prebind:probe@1.0.0`](../../examples/component/wit/probe.wit) on
`wasm32-unknown-unknown`; the packer converts its core Wasm into a component
without a WASI adapter. The host compiles the original component bytes with
Wasmtime, exposes no host imports, and uses the same `ProbeClient` as the
in-process, IPC, and native examples.

From the repository root:

```sh
rustup target add wasm32-unknown-unknown
cargo build --locked -j2 --release --target wasm32-unknown-unknown \
  --manifest-path examples/component/guest/Cargo.toml --target-dir target/component-guest
cargo run --locked -j2 --manifest-path examples/component/pack/Cargo.toml -- \
  target/component-guest/wasm32-unknown-unknown/release/prebind_probe_guest.wasm \
  target/probe.component.wasm
cargo run --locked -j1 --manifest-path examples/component/host/Cargo.toml -- \
  target/probe.component.wasm SHA256
```

`SHA256` is the authorized digest of the locally built component (for example,
`sha256sum target/probe.component.wasm` on Linux). The packer won't overwrite
an existing output. On success the host prints `component probe conformance
passed`. For embedding, use
`ProbeClient::resolve(prebind_component::open(path, pin)?)`. This adapter is
opt-in; the catalog installer still installs only executable IPC providers.

## Boundaries and limitations

- A file is limited to 8 MiB and its exact bytes are hashed **before** Wasmtime
  validates or compiles them. No precompiled Wasmtime artifacts are loaded.
- The host rejects component imports and links against an empty linker.
  There is no WASI, guest filesystem, network, environment, inherited stdio,
  or other granted host capability.
- The store permits one linear memory (up to 16 MiB), bounded instances and
  tables, and 10 million fuel units for startup and for each guest call.
  Canonical ABI post-return runs as part of Wasmtime's typed call. Traps
  disable the instance. Ordinary WIT result errors, such as increment overflow,
  do not. Fuel is an execution budget, not a wall-clock deadline; neither fuel
  nor the store limits bound the compiler or the host process's total memory.
- `*_many` is one Prebind batch but executes individual guest calls in order.
  Wasmtime compilation and canonical ABI copies are part of this path.
  This is not an OS sandbox and depends on Wasmtime's implementation and the
  deliberately restricted linker configuration.

The host's ignored integration tests accept `PREBIND_COMPONENT_TEST_PATH` and
`PREBIND_COMPONENT_TEST_SHA256`. To exercise traps, build the guest separately with
`--features trap-fixture`, pack to a distinct filename, and set
`PREBIND_COMPONENT_TRAP_PATH` and `PREBIND_COMPONENT_TRAP_SHA256`. Then run:

```sh
cargo test --locked -j1 --manifest-path examples/component/host/Cargo.toml -- --ignored
```
