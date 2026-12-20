# Typed contracts and resolution

On Linux and Windows, `link` can call a Rust implementation in-process or
exchange owned JSON values with a separately built executable. The consumer
does not need the provider source or a native Rust ABI. For strictly direct
calls, invoke the provider trait instead of going through the dispatcher.
There is no compatibility with the retired native ABI.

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

`#[link::library]` generates `SampleClient` and `SampleService<T>`. A provider
implements `Sample` and calls `link::serve(SampleService(implementation))`.
Keep provider diagnostics on stderr; stdout carries protocol frames.

A typed client connects with
`SampleClient::resolve(link::Runtime::spawn(path, pin, timeout)?)`.
For in-process dispatch and the same validation, pass
`link::Runtime::local(SampleService(implementation))` to `resolve`.
See [`examples/typed`](../examples/typed/) for both approaches.

Supported wire types are `()`, `bool`, `String`, signed and unsigned integers
through 64 bits, finite `f32`/`f64`, `Vec<T>`, `Option<T>`,
`BTreeMap<String, T>`, named records, and unit enums. `#[link::data]` generates
Serde implementations with the structural schema; `#[derive(LinkType)]`
supports a matching default Serde layout. Borrowed values, raw handles, custom
Serde shapes, recursive schemas, and ambiguous options such as `Option<()>`
or `Option<Option<T>>` are not supported.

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
as `LinkRecord0` and `LinkEnum2`, not the author's original type names.
Invalid or duplicate names, reserved identifiers, and unsupported types are
rejected. The standalone example depends only on `link`; generate its ignored
`src/imported.rs` before building it.

## Trust and failures

The runtime requires an explicit path and SHA-256 pin checked before each
spawn. Authorize the pin independently, and keep the executable and its
dependencies in private, immutable locations. A digest is not provenance
or a sandbox. The child has a separate address space but inherits your OS
permissions and can access resources available to your account.

Protocol 1 uses bounded frames of at most 1 MiB, with one request in flight.
Ordinary provider errors return `io::Result` without closing the transport.
Malformed replies and handshake or call deadlines close the transport and
terminate the direct child. Dropping the runtime first allows a short graceful
exit; it does not manage a process tree or guarantee recovery of external
provider side effects.
