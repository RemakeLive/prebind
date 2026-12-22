# Ahead-of-time Rust bindings and the Lite SDK

`prebind-lite` runs **typed, pinned process clients** for existing Prebind protocol 2
providers. A separate, offline generation step emits final Rust structs,
enums, codecs, clients and resource wrappers. The application compiles that
source with no Prebind macros, Serde derives, code generator or provider engines.
The Lite runtime writes the supported MessagePack shapes directly. It does
not depend on `rmp` or `rmp-serde`; the latter is only a test reference.
Use `prebind = { package = "prebind-lite", path = "path/to/crates/prebind-lite" }` so the
generated `::prebind` references resolve.

## Optional Prebind Micro configuration

For a generated Rust consumer that needs only typed, pinned process calls:

```toml
[dependencies]
prebind = { package = "prebind-lite", path = "path/to/crates/prebind-lite", default-features = false, features = ["micro"] }
```

Micro is an opt-in configuration of `prebind-lite`, not a new binding format
or wire protocol. Its sole normal dependency is `hmac-sha256` 1.1.15, used
only for streaming SHA-256 executable pins, not HMAC. No Serde, serde_json,
or rmp code is compiled into this configuration. It checks the same protocol
2 hello and structural signatures, including valid escaped ASCII names, and
uses the same typed MessagePack calls as Lite. Its JSON reader is limited to
the hello schema: it rejects duplicate keys, non-ASCII text, invalid
integers, and trailing data within the existing 1 MiB frame limit.

To opt into the `sha2` file-digest backend while keeping the Micro handshake,
set `features = ["micro", "fast-pin"]` on that dependency. This adds `sha2`
to the normal graph but does not change which digest is checked, or when
the executable pin is checked. Plain Micro and default Lite are unchanged.

Default Lite uses `standard-hello` and keeps its existing dependencies. If
features are unified and both are enabled, the standard backend takes
precedence; use a standalone consumer graph to guarantee Micro's dependency
count. With neither feature enabled, only the value types and codecs are
available; choose one backend for `Runtime` and `digest`.

## Run the example

From the repository root:

```sh
mkdir -p target
cargo prebind export examples/portable/src/math.rs Math 1.0.0 > target/lite-math.json
cargo prebind generate target/lite-math.json --lite > target/lite-math.rs
cargo prebind generate examples/portable/users.golden.json --lite > target/lite-users.rs
cargo prebind recipe recipes/studio.toml client --lite > target/lite-studio.rs

cargo prebind build --manifest-path examples/portable/Cargo.toml --bin prebind-exported-math
cargo prebind build --manifest-path examples/portable/Cargo.toml --bin prebind-portable-example
cargo prebind build --manifest-path examples/recipes/provider/Cargo.toml --bin prebind-studio-provider

export PREBIND_LITE_MATH="$PWD/target/lite-math.rs"
export PREBIND_LITE_USERS="$PWD/target/lite-users.rs"
export PREBIND_LITE_STUDIO="$PWD/target/lite-studio.rs"
cargo tree --locked --offline --manifest-path examples/lite/Cargo.toml -e normal,build
cargo run --locked --offline -j2 --manifest-path examples/lite/Cargo.toml -- \
"$MATH_EXE" "$MATH_PIN" "$USERS_EXE" "$USERS_PIN" "$STUDIO_EXE" "$STUDIO_PIN"
```

Add `--no-default-features --features micro` before `--` to use the same
generated bindings and providers with Micro. Pass the same flags to
`cargo tree` to inspect the Micro graph.

For each executable and pin, review the build report and independently
authorize the matching executable. A SHA-256 match is an identity check, not
proof of provenance or a sandbox. Keep the provider and its dependencies in
private, unchanging locations between verification and launch.

The [standalone example](../../examples/lite/src/main.rs) uses only the Lite SDK
and the generated sources. It exercises the Math domain-error and batch
paths, named Users DTOs and semantic scalars, and the Studio recipe's typed
SQLite rows, PNG resizing, and resource closing.

To exercise the image pipeline with Lite, generate `PREBIND_LITE_STUDIO` with
`cargo prebind recipe recipes/workbench.toml client --lite`, pass the pinned
[composed provider](../guides/recipes.md#compose-a-media-or-workbench-provider) instead
of the default Studio executable, and add `--features composed` to `cargo run`.

## Generate only the methods you need

```sh
cargo prebind generate target/lite-math.json --lite --methods add,lookup > target/math-small.rs
cargo prebind recipe recipes/workbench.toml client --lite --methods db_query,image_pipeline > target/workbench-small.rs
```

Selection removes unused methods and types from the generated client before
compilation. It retains types needed indirectly (including named aliases and
domain errors), and selects open and close alongside a resource operation.
Selecting `image_pipeline` retains its typed builder. The result preserves
declaration order regardless of the order on the command line. The method
names must be unique and known; an empty list is rejected.

These bindings resolve against the **same full provider and executable pin**.
The command does not change the provider executable or the wire protocol.
Omit `--lite` for standard Rust bindings with the same selection.

## Client API and limits

- Resolve an AOT client with `ApiClient::resolve(prebind::Runtime::spawn(path,
  pin, timeout)?)?`. The runtime verifies the whole hello and matches all
  required structural signatures, allowing additional provider methods.
  Method IDs are cached for that process session.
- Normal methods accept owned values. Where an argument is a top-level
  `String` or `Bytes` (including aliases), `method_ref` accepts `&str` or
  `&[u8]` instead. A top-level `String` or `Bytes` result makes
  `method_into(..., &mut output)` available. It accepts borrowed string/byte
  inputs and updates the caller's buffer only after a complete valid reply.
  Nested values still decode to owned values. Resource wrappers retain
  their owned API; client methods provide the borrowed and reusable variants.
- One request at a time; the runtime reuses request and reply body storage.
  The maximum frame is 1 MiB including its prefix, batches allow up to 8,192
  calls, and owned decoding uses a 16 MiB allocation budget estimate.
  Codes and container sizes are checked before decoding into Rust values.
  A malformed reply or I/O timeout closes the session and reaps the child;
  a normal call error or typed domain error does not.
- Lite has no dynamic JSON calls, local service, installation macro,
  provider generation, native fallback, or async API. JSON is confined to
  handshake schema validation; typed messages use bounded MessagePack
  directly. Existing providers and standard Rust clients need no change.

Also see [portable contracts](../guides/portable.md) and [protocol details](../concepts/providers-and-contracts.md).
