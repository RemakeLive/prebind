# Boundaries and prior art

These are design references, not results from the Link timing harness.

- [Node-API v26.15.1](https://nodejs.org/download/release/v26.15.1/docs/api/n-api.html#implications-of-abi-stability)
  provides a stable C API for supported versions, not for arbitrary V8, libuv,
  C++ or external library interfaces. The [napi-rs template](https://github.com/napi-rs/package-template/tree/8ba66cecddc12fb390260e1be17cca7500195b37)
  demonstrates `#[napi]` exports and per-platform packaging. Our historical
  [addon](../tooling/napi/binding/Cargo.toml) uses napi 3.16.3, napi6,
  napi-derive 3.7.2 and napi-build 2.7.0. The newer Bun comparisons call
  JS APIs, not that addon.
- Rust 1.100.1 documents [layout](https://doc.rust-lang.org/1.100.1/reference/type-layout.html)
  and [unwinding](https://doc.rust-lang.org/1.100.1/reference/items/functions.html#unwinding).
  The platform C calling convention does not stabilize Rust-owned `Vec`
  or trait objects. [abi_stable 0.11.3](https://docs.rs/abi_stable/0.11.3/abi_stable/)
  provides checked layouts and extensible prefix types. We instead pass
  caller-owned bytes through one entry point to reuse process dispatch;
  neither design isolates native faults. See [native](native.md).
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
  as part of these Link results.
