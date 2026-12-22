# Wrap a Rust crate

`cargo prebind wrap` inspects Rust declarations and emits a reviewable provider,
standard client and Lite client. It does not compile or execute the source,
expand macros, or contact the network.

```sh
# From the Prebind checkout, use the reviewed regex 1.12.3 adapter.
cargo prebind wrap regex --out /absolute/path/regex-prebind

# Inspect a locked local package, including declared public modules.
cargo prebind wrap /absolute/path/source/Cargo.toml --out /absolute/path/source-prebind

# Resolve explicitly enabled features for a locked local package.
cargo prebind wrap /absolute/path/source/Cargo.toml --features codec,small

# Select one enabled direct dependency (package name or Cargo alias).
cargo prebind wrap library-name --manifest-path /absolute/path/project/Cargo.toml

# Specialize one unconstrained, owned type parameter on a free function.
cargo prebind wrap /absolute/path/source/Cargo.toml --specialize 'math::echo=Vec<u64>'
```

The output directory must not exist. Cargo metadata runs offline and with
`--locked`, so the source workspace needs an existing lockfile and any
relevant dependencies already available locally. Name selection uses the
manifest's direct, normal dependencies; the special `regex` command uses
the checkout's locked resources example when no manifest is specified.
Registry dependencies are restricted to crates.io.
With an explicit local `Cargo.toml`, use `--contract-name MODULE` to
give the generated contract a lowercase Rust module name. The flag works
with `wrap` and `wrap analyze`; it does not rename the Cargo package, its
wrapper executable, or the default output directory. Without the flag,
the original package name is used unchanged.
`--features` accepts up to sixteen unique simple Cargo feature names and only
works with an explicit local package manifest. Only in that mode, the
scanner evaluates `cfg` gates on public free functions, modules, structs,
enums, type aliases, inherent `impl` blocks, and inherent `impl` methods
(including resource constructors) against the feature set resolved by
locked Cargo metadata. It supports `feature = "name"`, `all(...)`,
`any(...)`, and `not(...)`, with up to 16 levels of nesting and 128
predicates total per item. All stacked gates must be true, and every
predicate must be supported even in a branch that cannot affect the
result. Target predicates, `cfg_attr`, conditional struct fields or enum
variants, and conditional `--stream`/`--events` functions remain
unsupported. Prebind does not expand macros or evaluate code. Rerun wrapping
if the resolved feature set changes.

For an explicit local manifest, opt into public async free functions by
name (repeat `--async` for each, up to 64):

```sh
cargo prebind wrap /absolute/path/source/Cargo.toml --async fetch --async math::add
```

The generated provider uses a new current-thread Tokio runtime per selected
call. Clients still make ordinary synchronous Prebind calls and acquire no
Tokio dependency from wrapping. The provider's two-second timeout is
cooperative: it can drop a yielding future, but it cannot interrupt
blocking work or undo effects already committed. The adapter introduces no
implicit concurrency, and a client deadline may expire independently.
Unselected async functions are skipped; a bad explicit selection fails
generation rather than silently dropping a requested call.

For an explicit local manifest, repeat `--stream PATH` or `--events PATH`
to select up to 64 functions of each kind:

```sh
cargo prebind wrap /absolute/path/source/Cargo.toml \
  --stream math::sequence --events progress::report
```

`--stream` accepts a safe synchronous public free function with supported
owned parameters returning `impl Iterator<Item = T>` (or the
`std::iter::Iterator` spelling). `name_open` creates a session-scoped ID
without pulling an item, `name_next` advances once and returns `None` at
EOF, and `name_close` releases the resource. Use explicit close; stale IDs
are call errors. The pool bounds the number of open streams, not the
iterator's own memory or execution time. A string, byte vector, or record
larger than 64 KiB returns a call error and is consumed; the next call can
continue.

`--events` accepts a unit-returning function with supported owned
parameters followed by `callback: impl FnMut(T)`. `name_events` collects
values in callback order and returns one `Vec<T>`. More than 1,024 events
or more than 64 KiB of string, binary, or record data across the batch
returns a call error, not a partial list. This synchronous adapter cannot
preempt a producer or roll back its effects.

For either adapter, `T` may be an unshadowed bare `bool`, `i8`, `i16`,
`i32`, `i64`, `u8`, `u16`, `u32`, `u64`, owned `String`, or `Vec<u8>`.
It may also be a tuple of 1–12 supported values, an unshadowed `Option<T>`,
or a directly named public struct or closed public enum. Structs have 1–16
public named fields; enums have 1–16 public variants, each with a unit,
single, tuple, or named payload of those supported types. Explicit enum
discriminants are rejected. Records and enums may nest up to four levels
including the root, with at most 32 field occurrences across the expanded
type. Nested fields count toward the limit, and each use of a repeated
record counts separately. Recursive types are not supported. Generated
bindings preserve each record's name, documentation, and field order, and
expose `Vec<u8>` as `prebind::Bytes`, not as a list of integers. The byte
budget sums UTF-8 string bytes, raw bytes, one byte per `Option` (plus its
present value), and each scalar's fixed byte width (one byte for `bool`)
across all leaf fields of the active value, not serialization overhead.
Aliases, imported names, borrowed values, other collections, floats, and
pointer-sized integers are not supported.
Neither option accepts conditional declarations,
shadowed traits, borrowed inputs, extra bounds, generic functions, or
conflicts with another adapter for the same path.

## Analyze without generating files

```sh
cargo prebind wrap analyze /absolute/path/source/Cargo.toml \
  --rustdoc-json /absolute/path/prebuilt.json --stream math::sequence
```

`analyze` accepts the same selection flags, but not `--out`. It writes a
deterministic JSON report to stdout with resolved features, method,
resource and type names, and the source compatibility report. Optional
pre-generated Rustdoc JSON (up to 16 MiB) adds a sorted inventory of
reachable public local modules, functions, structs, enums and traits,
plus the overlap and differences between its free functions and the
wrapper's. Prebind checks the library name and does not follow re-exports,
invoke Rustdoc, or use the JSON to generate adapters. The inventory is
diagnostic, not proof that the document matches the current source.

When `--contract-name` is supplied, the analysis report and the generated
`Prebind.toml` record `contract_name` separately from the original package name.

Public nongeneric aliases over supported owned types retain their names in
generated bindings. An explicit rename such as
`pub use crate::model::Record as Entry;` is supported when the target is a
supported public type in a scanned module. Unknown imports, glob reexports,
recursive aliases, and name collisions are not resolved.

Review `compatibility.json` and the original implementation, then inspect
`provider.rs` and `contract.json`. `Prebind.toml` identifies the selected source
and features; it is provenance, not a trusted provider catalog or a pin.
The wrapper builds separately and pins the selected dependency version
exactly. Review and create its own dependency lockfile offline before
building:

```sh
cd /absolute/path/regex-prebind
cargo generate-lockfile --offline
cargo build --locked --offline -j2
# After reviewing the built provider, authorize its exact executable SHA-256:
cargo prebind test contract.json target/debug/regex-prebind SHA256
```

Run the last command from the Prebind checkout with absolute wrapper paths if
`cargo-prebind` is not installed. Building the wrapper can execute the source
crate's build scripts and procedural macros. Running it gives the provider
the caller's OS permissions. Static inspection is not a safety audit or
sandbox.

The provider includes `client.rs` for its generated service definitions.
Use that file with the normal SDK or `client-lite.rs` with the
[Lite SDK](../getting-started/profiles.md). The reviewed Regex subset exposes `Regex::new`,
`is_match`, `find`, and `close`. `new` returns a typed compilation outcome
inside the Prebind call result; `find` copies the match text instead of
exporting Rust's borrowed match type.

## Install a local wrapper into Micro

Micro generates its own bindings when you install the contract. For
example, suppose a local Cargo package named `stream-source` exposes a
supported `records` iterator. Wrap and build it separately:

```sh
cargo prebind wrap /absolute/path/stream-source/Cargo.toml \
  --contract-name stream_source --stream records --out /absolute/path/stream-source-prebind
cargo generate-lockfile --offline --manifest-path /absolute/path/stream-source-prebind/Cargo.toml
cargo build --offline --locked -j2 --manifest-path /absolute/path/stream-source-prebind/Cargo.toml
```

Review the generated `contract.json` and authorize the exact built
executable's SHA-256 through a trusted channel or a reviewed local build.
Use the contract's `name` for `cargo prebind add`; it must be a lowercase
Rust module identifier such as `stream_source`, not `stream-source` or
the wrapper executable's name. A digest supplied with an untrusted download
does not authorize it.

```sh
cargo prebind new microapp --profile micro --lean
cd microapp
cargo prebind add stream_source \
  --contract /absolute/path/stream-source-prebind/contract.json \
  --provider /absolute/path/stream-source-prebind/target/debug/stream-source-prebind \
  --sha256 "$PROVIDER_SHA256"
cargo prebind install
cargo prebind check
```

Add `.exe` to the provider executable path on Windows. In the Micro app,
include the installed modules instead of copying `client-lite.rs` or
adding the original crate as a Cargo dependency:

```rust
include!("../.prebind/modules.rs");

fn main() -> prebind::Result<()> {
    stream_source::with(|api| {
        let mut records = stream_source::RecordsStream::open(api)?;
        while let Some(record) = records.next()? {
            println!("{record:?}");
        }
        records.close()
    })
}
```

Use `cargo prebind package --out /absolute/path/bundle`, then retain its
printed `index_sha256` to [verify the package after relocating it](../guides/packaging.md).
The package carries the verified provider and installed generation; it
does not need the wrapper's source, original build output, or install
cache at runtime.

## Supported subset

- Public safe free functions; scalars, `String`, owned lists, optional
  values, tuples, fixed arrays and qualified `BTreeMap<String, T>`.
  Top-level `&str` and `&[u8]` arguments borrow on the provider side;
  corresponding returned borrows are copied. `Vec<u8>` is a compact
  `prebind::Bytes` value, not an array of integers.
- Public named-field owned DTOs and closed public enums with supported
  payloads. Supported `Result<T, E>` errors are public enums and remain
  typed domain outcomes rather than transport failures.
- A public inherent `new` returning `Self` or a typed outcome, and public
  `&self`/`&mut self` operations, become a typed resource. The generated
  adapter has at most 32 handles per resource type. Closed or foreign IDs
  are rejected. This bounds the handle count, not memory allocated by the
  original implementation.

The generic analyzer follows only explicitly declared `pub mod` files
within the package, not arbitrary files or symlinks. Unsupported conditional items,
other reexports, unresolved imports, custom attributes, unknown macros,
private fields, recursive DTOs, unsafe functions, unselected async functions,
unselected opaque iterators, unsupported borrows and unspecialized generics need manual
adapters. Its compatibility report describes what was skipped or could
not be lowered. Known Regex projections are versioned exceptions, not a
general reexport or lifetime resolver. Name collisions fail the command
rather than silently dropping an operation. Use `cargo prebind explain PREBIND-E108`
for the wrapper diagnostic.
