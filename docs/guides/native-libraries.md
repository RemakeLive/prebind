# Native transport research

This is a historical, research-only adapter for testing a narrow native
boundary. It is not the Prebind product, a loader for arbitrary shared libraries,
or the basis for the [planned language bindings](../design/roadmap.md#future-first-additional-language).

The default Prebind SDK uses a separately launched executable. `prebind-native`
is an optional, in-process transport for the same typed contract on Linux and
Windows. Prebind never discovers or selects it automatically. Native libraries
must match the host OS, architecture, and platform C ABI.

Build the example library and the independent IPC version of the same probe:

```sh
cargo build --release --locked -j2 -p prebind-native-example
cargo build --release --locked -j2 -p prebind-typed-example --bin prebind-probe
```

The library is `target/release/libprebind_native_example.so` on Linux and
`target/release/prebind_native_example.dll` on Windows (or under the configured
Cargo target directory). The provider source uses
`prebind_native::export!(prebind_typed_example::ProbeService(prebind_typed_example::Identity));`
and contains no authored unsafe code.

## Trust boundary

There is no safe loader for arbitrary user-chosen paths. An application that
opts in must review and authorize an explicit path and SHA-256 pin at one
bootstrap boundary. That boundary calls `unsafe { prebind_native::load(path, pin) }`
and gives the resulting `prebind::Runtime` to the ordinary generated client.
Method calls remain safe Rust. Keep the default subprocess transport if this
bootstrap cannot vouch for the library.

A matching digest identifies the file but does not prove that its code is safe.
The caller must trust the library's ABI, initialization and termination,
thread-safety, and all dependencies resolved by the platform loader. Keep the
library, dependencies, and loader search environment private and immutable
through loading. Native code has direct access to the host process and its OS
permissions. There is no sandbox, crash isolation, timeout, or hot unloading.
A successfully mapped library stays loaded even if the symbol or contract is
rejected.

## ABI v2

The only authored export is
`prebind_binary_v2(input: *const u8, len: usize, out: *mut u8, cap: usize) -> usize`
with the platform C ABI. No Rust object layouts, ownership, or allocator
cross the boundary. Buffers are caller-owned, disjoint, synchronous, and
bounded by `prebind::MAX_FRAME`. A zero-length request reads the normalized JSON
contract. Other requests and replies are the typed Prebind v2 bodies without
the stdio frame prefix. The native transport does not support dynamic JSON
calls.

An ABI failure returns zero and does not write a partial result. Ordinary
provider errors are valid typed replies. The bridge catches Rust panics that
unwind; it cannot contain an abort, a crash, or an untrusted foreign library.
A failed or short reply is not retried and does not roll back side effects.
The export expression constructs a fresh service for every invocation.
It is intended for stateless services, though all items of one batch share
that invocation's service.

## Compatibility and crash checks

The same generated probe checks can run across compiler builds. For example,
build the provider with `cargo +1.99.1 build --release --locked --offline -j2
-p prebind-native-example --target-dir target/native-rust-1.99.1`, then run
`cargo +1.100.1 test --locked -j2 -p prebind-native-example --test pinned_probe
-- --ignored` against that trusted library and the separately built IPC probe.
Set `PREBIND_NATIVE_TEST_PATH`, `PREBIND_NATIVE_TEST_SHA256`, `PREBIND_IPC_TEST_PATH`,
and `PREBIND_IPC_TEST_SHA256` to those artifacts and their independent pins.
This compares compiler versions using the **same** v2 SDK, not different
Prebind protocol versions or arbitrary Rust ABIs.

The [`abort` fixture](../../examples/native/abort/) intentionally aborts during
`noop`. Build that standalone package:

```sh
cargo build --release --locked -j2 --manifest-path examples/native/abort/Cargo.toml \
  --target-dir target/native-abort
```

Set `PREBIND_ABORT_HOST_PATH` to its `prebind-native-abort-host` executable and
`PREBIND_ABORT_TEST_PATH` and `PREBIND_ABORT_TEST_SHA256` to its library and approved
pin. On Linux, disable core dumps for this run:

```sh
(ulimit -c 0; cargo test --locked -j2 -p prebind-native-example --test native_abort \
  -- --ignored --exact trusted_native_abort_terminates_only_disposable_test_child)
```

The test runner survives because it loads the fixture only in a disposable host
child, which terminates on abort. Ordinary in-process native loading has no
such protection.
