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

## Bundled providers: pinning companion files

Some providers cannot run as a single bare binary: they need companion
files — shared libraries such as `libwebgpu_dawn.so` or `onnxruntime.dll` —
present beside the executable and verified with it. A **provider bundle**
pins that inventory explicitly.

The bundle manifest is a small canonical text file named `provider.bundle`
placed next to the provider executable in the source tree:

```text
prebind-provider-bundle-v1
<target triple>
<lowercase sha256 of the provider executable>
<lowercase sha256><one space><companion file name>   (1–32 lines, sorted)
```

Companion names are single ASCII file names (no directories), sorted
strictly ascending after ASCII case folding (for example, `a.dll` precedes
`Z.dll`); each companion may be at most 256 MiB. The manifest is
pinned by its own sha256, so byte-identical input is the only valid encoding
of a given inventory — write it with a small script or careful heredoc,
never by hand-editing after hashing.

Trust setup is explicit and additive to the executable pin:

```sh
bundle_pin=$(sha256sum target/release/provider.bundle | cut -d' ' -f1)
cargo prebind add math --contract math-contract.json \
  --provider target/release/math-provider --sha256 "$pin" \
  --bundle-sha256 "$bundle_pin"
```

`install` then stages the executable, the manifest and every declared
companion into one atomic, content-keyed artifact directory
(`.prebind/artifacts/<target>/<bundle pin>/`) and the runtime verifies the
exact inventory — no missing, extra, relinked or digest-drifting file —
before every spawn. Packaging with `cargo prebind package` carries the whole
directory with the pinned manifest and companion roles.

Present constraints, all fail-closed with explicit errors:

- Bundles require a **local** provider and the **Lite or Micro** SDK
  profile; the Standard registry cannot verify companions.
- `--persist` dev leases, cached/catalog providers and the portable
  non-installed flows do not support bundles yet.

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
