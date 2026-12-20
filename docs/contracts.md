# Typed contracts and resolution

On Linux and Windows, `link` can call a Rust implementation in-process or
exchange owned values with a separately built executable. The consumer
does not need the provider source or a native Rust ABI. For strictly direct
calls, use the generated direct wrapper or invoke the provider trait instead
of going through the dispatcher.
The [native research transport](native.md) uses protocol 2 typed bodies,
not the retired native ABI, and does not support dynamic JSON calls. The
[Rust-first roadmap](roadmap.md) distinguishes today's structural schema from
the proposed portable contract.

## Declare the contract

Put the contract in a small crate that depends on `link`. Both the provider
and the consumer can compile against it without depending on each other:

```rust
use link::{data, library, Result};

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

`#[link::library]` generates `SampleClient`, `SampleDirect<T>`, and
`SampleService<T>`. A provider
implements `Sample` and calls `link::serve(SampleService(implementation))`.
Keep provider diagnostics on stderr; stdout carries protocol frames.

A typed client connects with
`SampleClient::resolve(link::Runtime::spawn(path, pin, timeout)?)`.
For in-process dispatch and the same validation, pass
`link::Runtime::local(SampleService(implementation))` to `resolve`.
`SampleDirect(implementation)` instead calls the trait directly: no
serialization, transport validation, or process isolation. See
[`examples/typed`](../examples/typed/) for examples.

Supported wire types are `()`, `bool`, `String`, signed and unsigned integers
through 64 bits, finite `f32`/`f64`, `Vec<T>`, `Option<T>`,
`BTreeMap<String, T>`, `link::Bytes`, named records, and unit enums. `#[link::data]` generates
Serde implementations with the structural schema; `#[derive(LinkType)]`
supports a matching default Serde layout. Borrowed values, raw handles, custom
Serde shapes, recursive schemas, and ambiguous options such as `Option<()>`
or `Option<Option<T>>` are not supported.

Protocol 2 sends typed calls as MessagePack, using named record fields and
argument tuples sorted by wire name. A generated client checks structural
signatures at resolution and caches numeric method IDs from the normalized
contract. IDs belong to that resolved session; do not persist them or reuse
them across reconnects. `link::Bytes(pub Vec<u8>)` is raw binary on the typed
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

## Use the common catalog directly or over IPC

Catalog version 2 uses `link::Bytes` for binary inputs and outputs, including
file reads. To use the same implementation in-process, depend on
[`link-common`](../crates/link-common/) and call `link_common::direct()`:

```rust
let mut common = link_common::direct();
let count = common.bytes_len(b"hello".to_vec().into())?;
assert_eq!(count, 5);
```

For a separately built executable, use the lightweight `link-catalog`
contract and register `"catalog"` at major version `2`, or import its schema
offline. `sha256_batch` returns one digest per input; `sha256_packed` takes
contiguous records of a nonzero width and returns contiguous 32-byte digests.
Both allow empty batches and cap input at 8192 records and 512 KiB in total.

## Resolve by name or call dynamically

`Registry` is optional. It chooses an exact, explicitly registered name and
major version, rather than searching the filesystem or falling back:

```rust
use std::{path::Path, time::Duration};

fn run(path: &Path, pin: &str) -> link::Result<()> {
    let mut providers = link::Registry::default();
    providers.register("sample", 1, path, pin)?;
    let timeout = Duration::from_secs(5);

    let mut typed = providers.resolve::<SampleClient>(timeout)?;
    assert_eq!(typed.double(21)?, 42);

    let mut dynamic = providers.dynamic("sample", 1, timeout)?;
    assert_eq!(dynamic.call("double", link::json!({"n": 7}))?, link::json!(14));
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

Once you have a trusted local catalog `PATH` and `SHA256` from `cargo link-build`,
run from the repository root:

```sh
cargo link-inspect PATH SHA256 > target/catalog.json
cargo link-import target/catalog.json Imported > examples/imported/src/imported.rs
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
rejected. The standalone example depends only on `link`; generate its ignored
`src/imported.rs` before building it.

For an atomic local installation with `link::import!`, see the
[distribution guide](distribution.md).

## Trust and failures

The runtime requires an explicit path and SHA-256 pin checked before each
spawn. Authorize the pin independently, and keep the executable and its
dependencies in private, immutable locations. A digest is not provenance
or a sandbox. The child has a separate address space but inherits your OS
permissions and can access resources available to your account.

Protocol 2 uses bounded frames of at most 1 MiB, including the prefix, with
one request in flight. Typed and JSON frames share the same pipes.
Ordinary provider errors cross the wire as messages and surface as
`io::Error` without closing the transport; there is no structured error
schema today. The [async worker](live.md) streams results on the consumer
side, not over a streaming wire protocol.
Malformed replies and handshake or call deadlines close the transport and
terminate the direct child. Dropping the runtime first allows a short graceful
exit; it does not manage a process tree or guarantee recovery of external
provider side effects.
