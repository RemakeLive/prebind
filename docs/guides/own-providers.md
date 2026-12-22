# Own providers: build, pin, cache and consume your own

Prebind releases distribute **only the toolchain** — the `cargo-prebind` CLI
and the SDK crates. The example providers in `examples/` are demonstrative
and are never shipped. Every consuming repo therefore authors, builds, pins
and caches **its own providers**. This guide is that lifecycle.

## Define

A provider is an ordinary Rust binary crate in your repo. Write the service
as plain functions and mark the contract with `#[prebind::exports]`:

```rust
#[prebind::exports(name = "math", version = 1, api = Math)]
pub mod math {
    #[prebind::export]
    pub fn add(a: u64, b: u64) -> u64 { a + b }
}
```

The binary's `main` serves it:

```rust
fn main() -> prebind::Result<()> {
    prebind::serve(math::MathService(math::MathProvider))
}
```

The crate depends on the `prebind` crate shipped in the SDK
(`path = "<sdk>/crates/prebind"` or a vendored copy). See
[examples/fixture](../../examples/fixture) for the smallest complete copy.

## Build

Build the provider with plain Cargo:

```sh
cargo build --release --manifest-path providers/math/Cargo.toml
```

`cargo prebind wrap` can instead generate a provider crate from an existing
library crate; see [wrap](wrap.md).

## Pin and add

Export the contract and pin the exact binary into the consumer project:

```sh
cargo prebind export providers/math/src/lib.rs Math 1.0.0 > math-contract.json
pin=$(sha256sum target/release/math-provider | cut -d' ' -f1)
cargo prebind add math --contract math-contract.json \
  --provider target/release/math-provider --sha256 "$pin"
```

`add` records the contract and provider pins in the project's `Prebind.toml`
and copies the binary into `PREBIND_CACHE_DIR` keyed by content. Commit
`Prebind.toml` — it is the pin lockfile. Rebuilds that change the binary
change the pin and must be deliberate, exactly like a lockfile update.

## Consume

```sh
cargo prebind install   # refresh .prebind/modules.rs bindings
cargo prebind run       # build and run the consumer
```

The consumer compiles only `prebind-lite` and the generated bindings —
never the provider's dependency tree.

## Cache layout

Provider binaries live in `PREBIND_CACHE_DIR` keyed by sha256; nothing is
ever fetched from the network at runtime. In CI, cache the directory keyed
by a hash of the provider sources plus `Cargo.lock`:

```yaml
- uses: actions/cache@v4
  with:
    path: ${{ env.PREBIND_CACHE_DIR }}
    key: providers-${{ hashFiles('providers/**', 'Cargo.lock') }}
```

Rebuild providers only when that key misses; verification is cheap because
`add`/`install` reuse pinned binaries already in the cache.

## Never publish provider binaries to Prebind

Providers are project artifacts: they implement your contracts, embed your
dependencies, and are pinned by your lockfiles. Do not publish them back to
the Prebind repository or its releases — there is nothing to publish to;
the release assets are the toolchain alone.

## Catalogs for larger setups

Repos with several providers or several consuming projects can export the
pinned set once with `cargo prebind catalog export` and distribute it
inside their own infrastructure; see [distribution](distribution.md) and
[catalog](catalog.md). The exported catalog is verified by index pin on
import, so consumers can check integrity offline.
