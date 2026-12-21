# Portable Rust contracts

Use a self-contained Rust interface file to produce a named artifact without
building or running a provider. `link-codegen` is a host-side library and a
dependency of `link-builder`; generated apps depend only on their Rust SDK
and the standard library. Use `--lite` for
[ahead-of-time clients without proc macros](lite.md).

## Run the users example

From the repository root, with cached dependencies for offline operation:

```sh
mkdir -p target
cargo link export examples/portable/src/lib.rs Users 1.0.0 > target/users.json
cargo link generate target/users.json > target/users.rs
cargo link diff examples/portable/users.golden.json target/users.json
cargo link test target/users.json
cargo link build --manifest-path examples/portable/Cargo.toml --bin link-portable-example
```

Use the printed `artifact=` and `sha256=` values as `EXE` and `PIN`. Check
the independently authorized pin before launching:

```sh
cargo link test target/users.json EXE PIN
LINK_PORTABLE_BINDINGS="$PWD/target/users.rs" \
  cargo run --locked --offline -j2 --manifest-path examples/portable/consumer/Cargo.toml -- EXE PIN
```

On Windows, set `LINK_PORTABLE_BINDINGS` to the absolute generated file path
in the current PowerShell session before `cargo run`. The app calls the
provider and prints `portable generated consumer: Zoë / Table`.
It also round-trips an appointment with a UUID, date, pre-epoch timestamp,
and duration over both typed MessagePack and dynamic JSON.

`test FILE.json` validates offline. `test FILE.json EXE PIN` launches only the
verified, explicitly selected provider; it requires the exact library name,
major, and normalized wire signatures, permitting additional remote methods.
It cannot check nominal names or API declaration order against a structural
handshake. A digest identifies bytes but does not establish trust.
`diff OLD NEW` reports sorted changes and exits nonzero for a breaking change.
Documentation and package version changes and ordinary method additions are
compatible. A new method that replaces a generated `*_many` helper is a break.
Unsupported artifact formats or wire protocol versions fail validation.

## Export free functions

Instead of writing a trait, author one inline public module in a self-contained
source file. Only explicitly marked public functions are exported:

```rust
#[link::exports(name = "math", version = 1, api = Math)]
pub mod math {
    #[link::export]
    pub fn add(a: u64, b: u64) -> u64 {
        a.saturating_add(b)
    }

    #[link::export(name = echo_u64, ty = u64)]
    #[link::export(name = echo_text, ty = Vec<String>)]
    pub fn echo<T>(value: T) -> T {
        value
    }
}
```

The macro retains the Rust functions and generates `math::Math`,
`MathProvider`, `MathDirect`, `MathService`, and `MathClient`. For direct
calls use `math::MathDirect(math::MathProvider)`; for a subprocess use
`link::serve(math::MathService(math::MathProvider))`. Plain return values
(including unit) become successful calls. `Result<T, E>` from the Rust
prelude, or `link::Outcome<T, E>`, remains a domain result inside the call.
Spell `link::Result<T>` explicitly for an outer call error.

The [complete Math fixture](../examples/portable/src/math.rs) also uses
local DTOs, an error enum, aliases, private function helpers, and substitution
inside owned containers. To generate and check its portable interface:

```sh
mkdir -p target
cargo link export examples/portable/src/math.rs Math 1.0.0 > target/math.json
cargo link generate target/math.json > target/math.rs
cargo link test target/math.json
cargo link build --manifest-path examples/portable/Cargo.toml --bin link-exported-math
cargo link test target/math.json EXE PIN
```

Use the staged executable and its independently authorized pin for `EXE PIN`.
The [portable integration tests](../examples/portable/tests/cli.rs) run
the same assertions directly, over pinned IPC, and from a standalone
offline consumer generated from `math.json`.

Specializations name one concrete owned type for one unconstrained type
parameter. Each becomes its own method in attribute order; the contract
does not expose a generic function or infer overloads. Bounds, where clauses,
lifetime and const generics, borrowed types, async or unsafe exports, and
external modules are unsupported. The provider compiles as ordinary Rust
with unsafe code forbidden in the module. Offline export parses signatures
and declarations without building or executing bodies, and does not include
implementation code in the artifact.

For an explicitly [multiplexed provider](mux.md), `#[link::export(concurrency = "parallel")]`
records a stateless scheduling guarantee. It can also annotate a concrete
specialization. Unmarked methods remain exclusive, and named resource
operations and lifecycle methods cannot be marked parallel in artifacts.

## Artifact and source rules

- The artifact has separate format, wire protocol, library major, and SemVer
  package version fields. A reference is a stable ID such as `users::User`,
  never a string of Rust syntax. Equal wire shapes do not merge `User` and
  `Product`. Aliases remain aliases; error enums remain marked as such.
- The `uuid`, `date`, `timestamp`, and `duration` primitives (2026-12-20)
  preserve semantic meaning while lowering to existing array/integer shapes.
  Use `link::Uuid`, `link::Date`, `link::Timestamp`, and `link::Duration`,
  qualified or explicitly imported. Changing one to its raw type is
  breaking in `cargo link diff` even though structural provider verification
  cannot detect the change. Older codegen versions cannot read artifacts
  using the new primitive tags; existing artifacts and wire shapes are
  unchanged. See [the wire mappings](contracts.md#uuids-and-millisecond-times).
- Methods, arguments, fields, enum cases, and their literal documentation keep
  declaration order. A single payload containing a tuple is distinct from a
  multi-field variant. Lowering to the existing wire contract strips names of
  DTO types and canonicalizes argument and field order. Nothing changes on
  the wire. For mappings and limits see [typed contracts](contracts.md).
- Source accepts the inline module above, or one public `#[link::library]`
  trait with synchronous `&mut self` methods. Both allow public
  `#[link::data]` records and enums,
  `#[link::error]` enums, and `pub type` aliases. A small allowlist of Link
  and standard-library type paths and imports is supported. Standard derives
  are not part of the portable artifact; generation supplies its own. Default
  method bodies are parsed but omitted, not evaluated or expanded.
- There is no Cargo build, macro expansion, external module/type resolution,
  custom Serde, conditional interface declarations, borrowed values, or
  trait-associated types in export. Unsupported declarations fail closed.
  File inputs are capped at 1 MiB, and unknown fields, unknown references,
  cycles, invalid identifiers, and excessive depth or expansion are rejected.

The older `cargo link inspect`/`import` flow still works for structural
contracts and legacy local installations. Named [local installations](distribution.md)
use the portable artifact to preserve declarations. [Recipes](recipes.md)
generate the named Studio contract, client, and typed provider adapter;
[Link Studio](../examples/studio/README.md) consumes them without adding
foreign-language bindings.
