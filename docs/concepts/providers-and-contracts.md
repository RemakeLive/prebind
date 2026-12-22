# Typed contracts and resolution

On Linux and Windows, `prebind` can call a Rust implementation in-process or
exchange owned values with a separately built executable. The consumer
does not need the provider source or a native Rust ABI. For strictly direct
calls, use the generated direct wrapper or invoke the provider trait instead
of going through the dispatcher.
The [native research transport](../guides/native-libraries.md) uses protocol 2 typed bodies,
not the retired native ABI, and does not support dynamic JSON calls. The
[portable contract](../guides/portable.md) preserves names and declaration order that
the structural wire handshake omits; the [roadmap](../design/roadmap.md) tracks
remaining work. [Prebind Studio](../../examples/studio/README.md) exercises the same
generated resource API over direct Rust and pinned IPC.

## Declare the contract

Put the contract in a small crate that depends on `prebind`. Both the provider
and the consumer can compile against it without depending on each other:

```rust
use prebind::{data, library, Result};

#[data]
pub struct Info {
    pub title: String,
    pub active: bool,
}

#[library(name = "sample", version = 1)]
pub trait Sample {
    fn double(&mut self, n: u64) -> Result<u64>;
    fn info(&mut self) -> Result<Info>;
}
```

`#[prebind::library]` generates `SampleClient`, `SampleDirect<T>`, and
`SampleService<T>`. A provider
implements `Sample` and calls `prebind::serve(SampleService(implementation))`.
Keep provider diagnostics on stderr; stdout carries protocol frames.

A typed client connects with
`SampleClient::resolve(prebind::Runtime::spawn(path, pin, timeout)?)`.
For in-process dispatch and the same validation, pass
`prebind::Runtime::local(SampleService(implementation))` to `resolve`.
`SampleDirect(implementation)` instead calls the trait directly: no
serialization, transport validation, or process isolation. See
[`examples/typed`](../../examples/typed/) for examples.

Generated clients also expose `method_ref` for top-level `String` and
`prebind::Bytes` arguments (`&str` and `&[u8]`, respectively) and `method_into`
for top-level string and byte results. For example, `client.echo_into(data,
&mut output)` borrows a byte slice and reuses a caller-owned `prebind::Bytes`
buffer. The destination is unchanged on error, including malformed or
trailing reply bytes. These are client-only helpers: interfaces and wire
shapes still use owned values. Helpers are not generated when the authored
API already uses the name, and are inferred from the type spelling rather
than through aliases.

The standard process client and provider retain bounded frame buffers for
both JSON and MessagePack, clearing them between frames. Borrowed binary
calls encode directly from the slices; `*_into` copies from the validated
reply without allocating a temporary owned result. Custom local services
that only support JSON still work with the same client API, but JSON
conversion can allocate intermediate values.

Supported wire types are `()`, `bool`, `String`, signed and unsigned integers
through 64 bits, finite `f32`/`f64`, `Vec<T>`, `Option<T>`,
`BTreeMap<String, T>`, `prebind::Bytes`, named records, tuples with 1–12
elements, fixed arrays with 0–32 elements, and externally tagged enums.
`#[prebind::data]` generates Serde implementations with the structural schema;
`#[derive(LinkType)]` supports a matching default Serde layout. Borrowed
values, raw handles, custom Serde shapes, recursive schemas, and ambiguous
options such as `Option<()>` or `Option<Option<T>>` are not supported.

Protocol 2 sends typed calls as MessagePack, using named record fields and
argument tuples sorted by wire name. A generated client checks structural
signatures at resolution and caches numeric method IDs from the normalized
contract. IDs belong to that resolved session; do not persist them or reuse
them across reconnects. `prebind::Bytes(pub Vec<u8>)` is raw binary on the typed
wire. The JSON handshake and dynamic calls are retained; dynamic `Bytes` are
canonical padded standard Base64 strings. Whitespace, missing required
padding, and nonzero unused bits are invalid. `Vec<u8>` remains a sequence, not
a blob.

Generated `*_many` methods take up to 8,192 argument tuples in declaration
order and return results in call order. For example, `double_many(vec![(7,),
(9,)])` returns `[14, 18]`. Typed IPC uses one request, subject to the same
frame limit; the entire batch is validated before dispatch. The first
ordinary provider error stops later calls but does not roll back earlier
effects. Direct wrappers also expose `*_many`; conflicting user-declared
names take precedence over generated batch helpers.

### Tagged values and typed errors

Tuples and fixed arrays use sequences of exact length; a one-element tuple
`(7,)` is `[7]`, while `()` is `null` in JSON and `nil` in MessagePack. A
zero-length array is `[]`, not unit. An enum with only plain unit cases keeps
the original string wire shape. For a mixed enum, a unit case is still a
bare tag, while a payload case is a one-entry object or map:
`"Missing"`, `{"One":7}`, `{"Pair":[7,8]}`, or `{"Bad":{"id":7}}`.
`Tagged(())` is `{"Tagged":null}`, not `"Tagged"`. Tags, tuple lengths,
and named payload fields must match the schema exactly. Use a plain unit
case rather than an empty tuple variant `Empty()`.

A typed domain error is a value inside a successful Prebind call. Define its
enum with `#[prebind::error]` (or `#[prebind::data]`), then return
`prebind::Result<prebind::Outcome<User, LookupError>>`. `Outcome<T, E>` is an alias
for `std::result::Result<T, E>`, encoded as an `Ok` or `Err` payload case.
A domain `Err` neither stops a batch nor breaks the connection; outer
`io::Error` remains the call/transport error boundary. See the
[portable provider example](../../examples/typed/src/bin/prebind-portable.rs).

Existing protocol 2 value shapes are unchanged. For a contract using these
new schema kinds, update the provider, SDK, and generator together: older
SDKs reject unknown kinds in a handshake, even if the caller does not use
the newly described methods. Offline import preserves wire shapes, not the
original Rust spelling or nominal distinctions between structurally
identical cases.

### UUIDs and millisecond times

Added 2026-12-20. These owned SDK types are available without default
features. All values of their underlying integer or byte-array types are
valid wire values.

| Rust type | Meaning | Structural shape in JSON and MessagePack |
| --- | --- | --- |
| `prebind::Uuid` | 16 UUID octets in network order | An array of exactly 16 `u8` values, not a string or `Bytes` |
| `prebind::Date` | Signed days since 1970-01-01; no timezone or time of day | `i32` |
| `prebind::Timestamp` | Signed Unix milliseconds; `-1` is one millisecond before the epoch | `i64` |
| `prebind::Duration` | Nonnegative elapsed time in whole milliseconds | `u64` |

UUID display is lowercase `8-4-4-4-12` hexadecimal. Parsing accepts either
case with those exact hyphen positions; it does not require a particular
UUID version or variant. Timestamp conversions use `TryFrom` in both
directions and check the platform's `SystemTime` range. A `std::time::Duration`
can be converted to `prebind::Duration` only if it fits in `u64` milliseconds
exactly; the reverse conversion is infallible. Conversions from either
`SystemTime` or `std::time::Duration` reject sub-millisecond precision rather
than rounding. There are no calendar-text or timezone conversions.

These types add no structural protocol 2 kinds. A structural handshake
cannot distinguish their meanings from the corresponding raw values.
[Portable artifacts](../guides/portable.md) preserve those distinctions.

## Use the common catalog directly or over IPC

Catalog version 2 uses `prebind::Bytes` for binary inputs and outputs, including
file reads. To use the same implementation in-process, depend on
[`prebind-common`](../../crates/prebind-common/) and call `prebind_common::direct()`:

```rust
let mut common = prebind_common::direct();
let count = common.bytes_len(b"hello".to_vec().into())?;
assert_eq!(count, 5);
```

For a separately built executable, use the lightweight `prebind-catalog`
contract and register `"catalog"` at major version `2`, or import its schema
offline. `sha256_batch` returns one digest per input; `sha256_packed` takes
contiguous records of a nonzero width and returns contiguous 32-byte digests.
Both allow empty batches and cap input at 8192 records and 512 KiB in total.

## Resolve by name or call dynamically

`Registry` is optional. It chooses an exact, explicitly registered name and
major version, rather than searching the filesystem or falling back:

```rust
use std::{path::Path, time::Duration};

fn run(path: &Path, pin: &str) -> prebind::Result<()> {
    let mut providers = prebind::Registry::default();
    providers.register("sample", 1, path, pin)?;
    let timeout = Duration::from_secs(5);

    let mut typed = providers.resolve::<SampleClient>(timeout)?;
    assert_eq!(typed.double(21)?, 42);

    let mut dynamic = providers.dynamic("sample", 1, timeout)?;
    assert_eq!(dynamic.call("double", prebind::json!({"n": 7}))?, prebind::json!(14));
    Ok(())
}
```

Registration checks the path and pin format, does not launch anything, and
refuses duplicate keys. Each resolution starts its own process, rechecks the
pin, and verifies the provider's advertised identity. Typed resolution also
checks all required structural signatures; additional remote methods are
accepted. Dynamic calls use exact named argument objects, including `null`
for absent optional values. Unknown methods, missing or extra arguments, and
out-of-range values fail before the request is sent.

## Import without an interface crate

Once you have a trusted local catalog `PATH` and `SHA256` from `cargo prebind-build`,
run from the repository root:

```sh
cargo prebind-inspect PATH SHA256 > target/catalog.json
cargo prebind-import target/catalog.json Imported > examples/imported/src/imported.rs
cargo run --locked --offline -j2 --manifest-path examples/imported/Cargo.toml -- PATH SHA256
```

Inspection **runs** the pinned provider and exports its normalized contract.
Import does not launch the provider or access the network. It validates a
bounded schema and produces ordinary Rust source. Imported parameters are
ordered by **argument name**, not the original trait's declaration order.
The generator deduplicates structural DTOs and assigns synthetic names such
as `LinkRecord0` and `LinkEnum2`, not the author's original type names. These
names are not stable nominal IDs.
Invalid or duplicate names, reserved identifiers, and unsupported types are
rejected. The standalone example depends only on `prebind`; generate its ignored
`src/imported.rs` before building it.

For an atomic local installation with `prebind::import!`, see the
[distribution guide](../guides/distribution.md).

## Trust and failures

The runtime requires an explicit path and SHA-256 pin checked before each
spawn. Authorize the pin independently, and keep the executable and its
dependencies in private, immutable locations. A digest is not provenance
or a sandbox. The child has a separate address space but inherits your OS
permissions and can access resources available to your account.

Protocol 2 uses bounded frames of at most 1 MiB, including the prefix, with
one request in flight. Typed and JSON frames share the same pipes.
Outer provider errors cross the wire as messages and surface as `io::Error`
without closing the transport; typed application errors travel as outcomes
instead. The [async worker](../concepts/modules-and-live-dev.md) can stream locally produced results.
[Typed IPC channels](../concepts/streams.md) add bounded application-level polling,
events, controls, and cancellation over ordinary calls, not wire-level
multiplexing or unsolicited push.
Malformed replies and handshake or call deadlines close the transport and
terminate the direct child. Dropping the runtime first allows a short graceful
exit; it does not manage a process tree or guarantee recovery of external
provider side effects.
