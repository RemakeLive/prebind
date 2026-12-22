# Boundaries and prior art

These are design references, not results from the Prebind timing harness.

## Choosing a boundary

The concrete comparison is a desktop application that opens a database,
keeps its handle across many calls, and resizes a PNG. Which parts of that
job does a tool handle? A binding generator, an RPC library and a codec are
not interchangeable. The versions below identify technical references, not
dependencies shipped by Prebind or head-to-head runtime measurements.

| Tool | What it supplies | Decision for this application |
|---|---|---|
| [UniFFI 0.29.4](https://docs.rs/crate/uniffi/0.29.4/source/) | Rust interface metadata, language bindings and object wrappers | Prefer for supported foreign clients calling a native library. Prebind needs a Rust client that can launch a separately pinned executable without linking its engines. |
| [Diplomat 0.16.1](https://docs.rs/crate/diplomat-tool/0.16.1/source/README.md) | An explicit Rust FFI surface with generated high-level wrappers | Good model for restricting the public API. A process handle must also become invalid when its session ends. |
| [wit-bindgen 0.57.1](https://docs.rs/wit-bindgen/0.57.1/wit_bindgen/) | WIT interfaces, imports, exports and component resources | Consider for a constrained Wasm transform. A native WebView still needs host services; generating a binding does not grant those rights. |
| [napi-rs 3.16.3](https://docs.rs/napi/3.16.3/napi/) | Typed Node-API integration | Suitable when an existing Node host owns deployment. Prebind's Rust consumer does not require a JS runtime. |
| [PyO3 0.29.3](https://docs.rs/pyo3/0.29.3/pyo3/) | Python classes, exceptions and Rust/Python conversion | Appropriate for a Python extension. Python object lifetimes are not a wire contract for provider restarts. |
| [CXX 1.0.206](https://docs.rs/cxx/1.0.206/cxx/) | Checked Rust/C++ declarations and ownership across an in-process bridge | Choose for native C++ integration rather than reimplementing its glue. It does not isolate an engine crash from the caller. |
| [tarpc 0.37.0](https://docs.rs/tarpc/0.37.0/tarpc/) | Generated asynchronous Rust RPC services over pluggable transports | Prefer for Rust service-to-service RPC without a provider distribution requirement. Prebind additionally checks executable pins, negotiates the selected subset and orders stateful calls. |
| [tonic 0.14.9](https://docs.rs/tonic/0.14.9/tonic/) | gRPC transport, streaming and service integration | Prefer for network interoperability. Prebind only starts local trusted children and does not implement remote authentication or routing. |
| [Cap'n Proto](https://capnproto.org/encoding.html) | Segmented messages with direct traversal | Useful when consumers can operate on a borrowed message. Owning a resized PNG and writing it through a pipe still costs memory and I/O. |
| [FlatBuffers 25.12.19](https://docs.rs/flatbuffers/25.12.19/flatbuffers/) | Schema-generated random access to buffers | Useful when inspecting a few fields repeatedly. Not a substitute for resource leases or authorization. |
| [rkyv 0.8.18](https://docs.rs/rkyv/0.8.18/rkyv/) | Checked access to archived Rust values | Benchmark archived access separately from converting back to owned values. Do not infer zero-copy across the transport from a local read. |
| [postcard 1.1.3](https://docs.rs/postcard/1.1.3/postcard/) | Compact Serde encoding without self-describing field names | A plausible compact closed-schema alternative. Changing the deployed wire codec also requires compatibility negotiation and new conformance fixtures. |

Only the [codec control](../../results/protocol.md#codec-control) measures
these alternatives directly: encoding 64 KiB and decoding to owned bytes
took 2,714 ns with postcard, 2,822 ns with MessagePack and 3,118 ns with
validated rkyv plus a copy. The differences do not establish a win for a
new RPC protocol. The [image experiment](../../results/optimization/README.md)
instead removed five crossings with a typed pipeline while preserving
the existing format. The [Micro comparison](../../results/sdk/README.md)
shows why consumer build cost and session startup should be judged separately.

## ABI and isolation references

- [Node-API v26.15.1](https://nodejs.org/download/release/v26.15.1/docs/api/n-api.html#implications-of-abi-stability)
  provides a stable C API for supported versions, not for arbitrary V8, libuv,
  C++ or external library interfaces. The [napi-rs template](https://github.com/napi-rs/package-template/tree/8ba66cecddc12fb390260e1be17cca7500195b37)
  demonstrates `#[napi]` exports and per-platform packaging. Our historical
  [addon](../../tooling/napi/binding/Cargo.toml) uses napi 3.16.3, napi6,
  napi-derive 3.7.2 and napi-build 2.7.0. The newer Bun comparisons call
  JS APIs, not that addon.
- Rust 1.100.1 documents [layout](https://doc.rust-lang.org/1.100.1/reference/type-layout.html)
  and [unwinding](https://doc.rust-lang.org/1.100.1/reference/items/functions.html#unwinding).
  The platform C calling convention does not stabilize Rust-owned `Vec`
  or trait objects. [abi_stable 0.11.3](https://docs.rs/abi_stable/0.11.3/abi_stable/)
  provides checked layouts and extensible prefix types. We instead pass
  caller-owned bytes through one entry point to reuse process dispatch;
  neither design isolates native faults. See [native](../guides/native-libraries.md).
- [WIT](https://github.com/WebAssembly/component-model/blob/6dc9ecfe6ff795c9a14a167d441ac3559c8c3d72/design/mvp/WIT.md)
  describes imports and exports, not authorization. Wasmtime's [resource
  limiter](https://docs.rs/wasmtime/50.0.1/wasmtime/struct.Store.html#method.limiter)
  and [fuel](https://docs.rs/wasmtime/50.0.1/wasmtime/struct.Store.html#method.set_fuel)
  bound different things. A host must also bound host work and choose imports.
- The [TikTools guide at 480baffa](https://github.com/RemakeLive/TikTools-app/blob/480baffa3f2902c14a35a76873c4f9ee4586d29a/docs/content/en/developer/plugins/runtimes.md),
  [SDK at 88363b3e](https://github.com/RemakeLive/tiktools-plugin-sdk/tree/88363b3eaad85ac45036e93b1074e9748df134b7)
  and [runtime at 0e86bb1e](https://github.com/RemakeLive/tiktools-plugin-runtime/tree/0e86bb1ecaadd4bc0b10b8c55860bee570ed79d5)
  are reference points for native tables, framed processes and selected
  QuickJS addons. No upstream code has been changed, built or certified
  as part of these Prebind results.
