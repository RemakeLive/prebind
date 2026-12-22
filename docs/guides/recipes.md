# Curated resource recipes

[`recipes/studio.toml`](../../recipes/studio.toml) selects five versioned adapters:
`sqlite@1`, `png@1`, `regex@1`, `wav@1`, and `http@1`. A recipe may select
a nonempty subset; the catalog determines output order. Names and versions
are allowlisted, not resolved from Cargo. Recipes do not run user code,
interpolate Rust supplied by users, discover crates, or fetch dependencies.
The example provider uses the existing pinned resource engines; selecting a
subset removes endpoints but does not prune that shared engine crate.

## Compose standalone providers

Select up to sixteen distinct groups in a format-1 TOML file:

```toml
format = 1

[groups.media]
adapters = ["png@1", "compression@1", "image-pipeline@1"]

[groups.storage]
adapters = ["sqlite@1", "json@1"]
```

```sh
cargo prebind compose groups.toml --out target/composed
cd target/composed/media
cargo generate-lockfile --offline
cargo build --locked --offline -j2
```

Each group is a standalone package with local path dependencies on the
trusted checkout. It contains a provider, `contract.json`, `client.rs`, and
`client-lite.rs`. The group name is the wire library ID; the generated Rust
API is `Studio` in both groups. Names must be lowercase Rust module
identifiers. Adapter versions must be allowlisted, and duplicate adapters
within a group are rejected. Common-only groups omit the shared resource
engines, and engine-only groups omit `prebind-common` as a direct dependency.
Composition does not build or run the providers
and will not replace an existing output directory. Review and pin the
built executable before using `cargo prebind test contract.json EXE PIN`.

## Run the example

From the repository root, with dependencies already cached:

```sh
mkdir -p target
cargo prebind recipe recipes/studio.toml contract > target/studio.json
cargo prebind recipe recipes/studio.toml client > target/studio.rs
cargo prebind build --manifest-path examples/recipes/provider/Cargo.toml --bin prebind-studio-provider
```

Review the output and independently authorize the executable pin. Replace
`EXE` and `PIN` below with the reported `artifact=` and `sha256=`:

```sh
cargo prebind test target/studio.json EXE PIN
PREBIND_STUDIO_BINDINGS="$PWD/target/studio.rs" \
  cargo run --locked --offline -j2 --manifest-path examples/recipes/app/Cargo.toml -- EXE PIN
cargo tree --locked --offline --manifest-path examples/recipes/app/Cargo.toml -e normal,build --depth 1
```

On Windows, set `PREBIND_STUDIO_BINDINGS` to the absolute path in PowerShell
before running Cargo. The app prints `studio: five typed SQLite cells, 16×12 PNG, regex=42`.
The standalone app compiles only the `prebind` SDK with macros, not the
generator, resource SDK, or engine crates.

`cargo prebind recipe FILE` defaults to `contract`. The `provider` output is a
Rust module containing both the generated interface and its typed engine
adapter. The example provider builds those same two pieces using
`prebind_codegen::recipe`; a direct Rust app can depend on `prebind-studio-provider`
and call `prebind_studio_provider::direct()`, which intentionally links the
engines. A process app uses the same traits and resource wrappers with
`StudioClient`, resolved from a pinned `prebind::Runtime`. Either implements
`Studio`. For example:

```rust
fn read_number(api: &mut impl studio::Studio) -> prebind::Result<Vec<Vec<studio::Cell>>> {
    let mut db = studio::Database::open(api, ":memory:".into())?;
    db.query("SELECT ?1".into(), vec![studio::Cell::Integer(42)], 1)
}
```

Artifacts optionally describe resources by wrapper name, nominal ID,
constructor, operations, and close function. `cargo prebind generate` and
[`cargo prebind install`](../guides/distribution.md) preserve this metadata and generate
the same wrappers. Removing or changing an existing lifecycle spec is
breaking. Each wrapper exclusively borrows the API, has consuming
`close()` and attempts one best-effort close on drop. The underlying child
owns resources; closed, reused, foreign, and pre-restart IDs are rejected.
Handles are not persisted or transferred between providers.

## Compose a media or workbench provider

[`recipes/media.toml`](../../recipes/media.toml) combines PNG and compression.
[`recipes/workbench.toml`](../../recipes/workbench.toml) adds compression
(`gzip`, `gunzip`), encodings (base64, hex, URL), SHA-256, and JSON basename
processing to the five Studio adapters. These operations reuse `prebind-common`.
Both recipes also select `image-pipeline@1`, which requires explicit
`png@1` and `compression@1` entries. No adapters are added implicitly.

The pipeline submits the PNG and an ordered list of typed resize and blur
steps in one request. Both generated SDKs and installed Workbench contracts
provide the same builder:

```rust
let output = studio::ImagePipeline::load(input)
    .resize(192, 144)
    .blur(0.75)
    .execute(&mut client)?;
// output.png and output.gzip
```

The provider checks all steps before loading the image: at most eight,
dimensions at most 1,024 per axis and 262,144 total pixels, finite blur sigma
from 0 to 8, and a conservative aggregate work budget. It releases the
temporary image on success and error, enforces the 128 KiB compression input
limit and combined reply frame limit, and verifies the gzip round trip inside
the provider. The result contains bytes, not handles.

Generate and build the Workbench example from the repository root:

```sh
mkdir -p target
cargo prebind recipe recipes/workbench.toml contract > target/workbench.json
cargo prebind recipe recipes/workbench.toml client > target/workbench.rs
CARGO_TARGET_DIR="$PWD/target/workbench-provider" \
  cargo build --locked --offline --release -j2 \
  --manifest-path examples/recipes/provider/Cargo.toml --features composed
```

Select the executable at `target/workbench-provider/release/prebind-studio-provider`
(`.exe` on Windows), authorize its pin independently, and keep the chosen
binary in a private, immutable location. Then run:

```sh
cargo prebind test target/workbench.json EXE PIN
PREBIND_STUDIO_BINDINGS="$PWD/target/workbench.rs" \
PREBIND_STUDIO_PROVIDER=EXE PREBIND_STUDIO_PIN=PIN \
  cargo run --locked --offline -j2 --manifest-path examples/studio/Cargo.toml \
  --features composed -- --smoke
cargo run --locked --offline -j2 --manifest-path examples/studio/Cargo.toml \
  --features direct,composed -- --smoke
```

The composed IPC app needs no Catalog pin or executable. Composition shares
one trust decision and one child failure boundary for all selected adapters;
it does not combine independently pinned executables or fall back to legacy
providers. The unchanged `studio.toml` remains the default provider build.
Older code generators cannot read artifacts with the pipeline builder
metadata, but existing `studio` v1 clients can still use their required
subset against an explicitly pinned Workbench process.

## Limits and trust

- SQLite binds typed `Null`, `Integer(i64)`, finite `Real(f64)`, UTF-8
  `Text`, and raw `Blob` values. `query` requires a read-only statement;
  limits are 1,024 rows, 64 columns, 128 parameters, 64 KiB of SQL, and
  separately 512 KiB of parameter and result budgets, including per-cell
  overhead and result row overhead. Treat SQL as trusted local input.
  The legacy `resources` v1 contract remains unchanged.
- Image/PNG, regex, WAV, explicit HTTP(S) GET, pool quotas and timeouts use
  the [existing resource limits](../concepts/resources.md). HTTP tests only use a
  loopback fixture. Do not accept arbitrary remote URLs from untrusted callers.
- The provider has the caller's OS permissions. Pools are not process-wide
  memory limits, and neither the direct adapter nor IPC is a sandbox.
