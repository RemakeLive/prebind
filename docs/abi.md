# Native Rust-to-Rust link v1

This is an experiment in independently building a native producer and a Rust
consumer. It uses a small C ABI, not the Rust ABI or a sandbox. Only load
native code you trust as much as the host. Library initializers can execute
before the host checks any symbols, and a panic configured to abort, a crash,
or a hang can still take down or stall the host.

## Identity and compatibility

The operator supplies a path to a regular file in a private, immutable
directory and an independently authorized SHA-256 pin. The caller must
protect the canonical file, its directory, and native dependencies against
replacement from verification through loading; a path-based check does not
close that race. A digest confirms identity, not provenance or correctness.
Do not authorize a download by computing its digest after the fact unless
its origin is already trusted. Nothing is discovered or loaded automatically.

`LibraryV1::load` and `Bindings::load` are unsafe: the caller trusts the artifact and all its
initializers and dependencies, and warrants that exported v1 symbols obey
this ABI and can be called safely from different threads. The loader pins
the library handle for the lifetime of the process, including on failed
symbol or target negotiation. There is no unload or hot reload. Clients
loading a different build should use a fresh path and process.

The version is part of every symbol (`link_v1_*`). The first call is to
`link_v1_target`, which returns the exact Cargo target triple checked by
the consumer before any ordinary call. Linux and Windows are supported;
CPU, pointer width, OS, and libc/runtime must match. Static-CRT musl is not
a shared-library target; the builder disables the static CRT for musl.
An exact target does not guarantee compatibility with every version of the
OS or dynamic libraries.

## Calling and ownership

Each symbol takes input and output byte pointers and native-width lengths,
then two `u64` scalars. The input and output are distinct, initialized,
non-null regions, even for zero lengths. They are borrowed only during
the synchronous call. The guest does not retain them or return pointers;
the host owns and frees its output, and each side frees its own allocations.
The second scalar is zero except for `link_v1_read_at`, where it transports
an already-open descriptor or handle borrowed from a host `File`. No
ordinary operation accepts a raw descriptor through a safe API. Linux uses
`pread` without moving the file cursor. Windows may change the cursor,
including when using a duplicated handle to the same file object.

The C-layout reply carries a status and a `u64` value. `OK` is the count of
bytes written, never greater than capacity. `SMALL` carries the exact
required capacity and maps to `WriteZero`; use `required_capacity(&err)`
to recover the count. Raw operations never retry. `IO` may carry a
positive OS error number, which the consumer preserves, or zero for
`Other`. `INVALID` maps to `InvalidInput`, `PANIC` to `Other`, and
`NOT_FOUND` to `NotFound`; all three must carry zero. Invalid replies,
including out-of-range counts, map to `InvalidData`. Output is unspecified
on error. Gunzip stops when decoded
bytes exceed the caller's capacity and rejects the request rather than
computing an unbounded required size. Catchable Rust panics become `PANIC`;
abort and foreign exceptions are not contained.

## Built-in operations

| Operations | Input and output |
| --- | --- |
| `path_basename`, `path_extension`, `path_parent`, `path_stem` | Native path bytes on Linux, UTF-8 on Windows; return the selected component or `NOT_FOUND`. An empty parent is a successful empty result. |
| `fs_read`, `fs_size` | UTF-8 path on either OS. `fs_read` uses the first scalar as an absolute offset (through `i64::MAX`) and reads raw bytes up to capacity. `fs_size` returns decimal text. |
| `read_at` | Borrowed Rust `File`, not a path. Short reads are valid, and zero at EOF is success. The Windows cursor may move; Linux preserves it. |
| `text_upper`, `text_lower`, `text_trim` | UTF-8 input and Unicode uppercase, lowercase, or trimmed UTF-8 output. |
| `bytes_reverse`, `bytes_len` | Raw bytes to reversed bytes or decimal length. |
| `hex_encode`, `hex_decode` | Raw bytes to lowercase ASCII hex, or case-insensitive ASCII hex to raw bytes. |
| `base64_encode`, `base64_decode` | Raw bytes to standard padded base64 text, or standard base64 text to bytes. |
| `sha256` | Raw bytes to a raw 32-byte digest. |
| `gzip`, `gunzip` | Raw bytes to gzip bytes and back; invalid streams or expansion beyond the caller's limit are rejected. |
| `json_basenames` | UTF-8 JSON `{"paths":[...]}` to `{"names":[...]}`, using `null` for absent names. |
| `time_unix_ms`, `os_name`, `arch_name` | No input needed. Decimal milliseconds since the Unix epoch, or UTF-8 OS or architecture name. |
| `url_encode`, `url_decode` | Percent-encode bytes except ASCII letters, digits, and `-._~`, or decode `%HH` escapes. `+` is literal. |

Pass zero for unused arguments. Malformed encodings and text return
`InvalidInput`. Typed `Bindings` helpers include `basename`,
`sha256_digest`, `uppercase`, `lowercase`, `trim`, `encode_hex`,
`decode_hex`, `encode_base64`, `decode_base64`, `percent_encode`,
`percent_decode`, `compress`, `decompress`, `file_size`, and `unix_ms`.
The owned helpers check allocations, UTF-8 and decimal output. Pure
transforms may retry once at an exact required capacity. Allocation failure
or size overflow returns `OutOfMemory`; `decompress(input, limit)` never
expands or retries its output buffer.

## Author a custom provider

An independent provider needs only `link-abi` and `link-macros` for the
boundary. In its `Cargo.toml`, set `edition = "2024"` in `[package]` and add:

```toml
[lib]
crate-type = ["cdylib"]

[dependencies]
link-abi = { path = "../linux-link/crates/link-abi" }
link-macros = { path = "../linux-link/crates/link-macros" }
```

In `build.rs`:

```rust
fn main() {
    println!("cargo:rustc-env=LINK_CARGO_TARGET={}", std::env::var("TARGET").unwrap());
}
```

In `src/lib.rs`:

```rust
use link_abi::{write, Reply};

fn echo(input: &[u8], output: &mut [u8], _: u64) -> Reply {
    write(output, input)
}

link_macros::export_target!();
link_macros::export_ops! { echo }
```

Build the custom package with `cargo link-build --manifest-path PATH`, pointing
to its locked package manifest. The builder selects that manifest's `cdylib`
via Cargo metadata. In the consumer crate
(depending only on `link-consumer` for the boundary):

```rust
link_consumer::import_ops! { pub struct EchoApi { echo } }

fn echo(artifact: &std::path::Path, pin: &str) -> std::io::Result<()> {
    // SAFETY: The artifact, target query and echo export are trusted v1 code;
    // the artifact and its dependencies are protected during verification/load.
    let api = unsafe { EchoApi::load(artifact, pin)? };
    let mut output = [0; 16];
    let n = api.echo(b"hello", &mut output, 0)?;
    assert_eq!(&output[..n], b"hello");
    Ok(())
}
```

`import_ops!` only requires the listed operations and caches each symbol
once per load. To select an ordinary name at runtime, explicitly and
unsafely `LibraryV1::bind` the name and then use the returned `Operation`'s
safe `call` method. `target` and `read_at` are reserved and cannot be exported
or bound as ordinary names. The built-in `Bindings` requires its full catalog
and borrowed-file read; an artifact missing any required symbol is rejected.

## Local build and conformance

```sh
cargo run --locked -p link-builder -- build
# Substitute the artifact path and authorized SHA-256 from your trusted build.
cargo run --locked -p link-builder -- verify PATH SHA256
cargo run --locked -p link-demo -- PATH SHA256
```

The builder takes the provider path from Cargo's artifact messages for that
invocation and stages it at `dist/<target>/<sha256>/link_provider.so` or
`dist/<target>/<sha256>/link_provider.dll` without overwriting a different
artifact. Keep the workspace and staging directories private and trusted.
`verify` checks the file digest only; the demo additionally checks the ABI
target and exercises the catalog. To cross-build, pass the target triple
after `build` and provision that target's Rust standard library and linker.
For a custom provider, Cargo builds under `target/providers/<library>/`; the
staged filename uses the library's name. The builder does not discover
providers: pass a manifest from a trusted workspace explicitly.
