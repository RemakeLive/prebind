# Local distribution with `cargo link`

Run these commands from the `linux-link` checkout. This is a local installer;
it does not download providers, publish anything, or search for a matching
binary. Building the Rust tools requires their normal Cargo dependencies.

## Install and run the catalog template

1. Run `cargo link build`. It stages a provider without launching it.
2. Edit [`examples/installed/Cargo.toml`](../examples/installed/Cargo.toml):
   replace `REPLACE_WITH_HOST_TRIPLE` with the report's `target=`,
   `REPLACE_WITH_ARTIFACT_PATH` with `artifact=`, and
   `REPLACE_WITH_SHA256` with `sha256=`. Review the artifact and explicitly
   authorize its pin. Use a TOML literal Windows path, or a relative path from
   the consumer manifest. The structure is:

   ```toml
   [package.metadata.link.catalog]
   version = 2
   api = "Catalog"

   [package.metadata.link.catalog.targets.x86_64-unknown-linux-gnu]
   path = 'PATH_FROM_BUILD_REPORT'
   sha256 = "PIN_FROM_BUILD_REPORT"
   ```

3. Install, check, and run:

   ```sh
   cargo link install --manifest-path examples/installed/Cargo.toml
   cargo link doctor --manifest-path examples/installed/Cargo.toml
   cargo run --manifest-path examples/installed/Cargo.toml --locked --offline -j2
   ```

The app prints `installed catalog: STRASSE`. To adopt the pattern in another
package, add `link` to both Cargo dependencies and build dependencies and
reuse the [build script](../examples/installed/build.rs):

```rust
link::import!(catalog);

fn main() -> link::Result<()> {
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR"));
    let providers = catalog::installed(root)?;
    let mut api = providers.resolve::<catalog::CatalogClient>(
        std::time::Duration::from_secs(5),
    )?;
    assert_eq!(api.text_upper("Straße".into())?, "STRASSE");
    Ok(())
}
```

`catalog::installed(root)` requires the generation used by the compiled
bindings. For applications using separately shared traits or dynamic
contracts, `link::Registry::installed(root)` opens the current generation.
Both register only explicit IPC entries; there is no fallback to native.

## What gets published locally

Installation reads Cargo metadata offline with the existing Cargo lockfile.
It allows 1–32 distinct lowercase Rust module names (up to 64 characters)
and requires an exact entry for the Rust host triple. It checks all configured
source pins before launching any provider. Each executable is copied without
clobbering into the package's `.link/artifacts/<target>/<pin>/`; the verified
copy is launched with a five-second handshake deadline to check the name,
major version, and normalized schema.

Generated Rust and JSON schemas are stored under
`.link/bindings/<generation>/`. The single atomically replaced
`.link/link.lock` selects the complete generation and records the target,
artifact pins, and schema and source hashes. A failed install leaves the old
lock and generation active; it may leave unused immutable artifacts.
Rebuild consumers after a successful update. Separate checkouts are
recommended for different host triples. An unrelated or malformed lock
is never silently overwritten.

`cargo link doctor` reports the host, SDK protocol, and Bun availability
and verifies configured source pins, installed files, and generated bindings
without launching a provider. It fails for incomplete, stale, or mismatched
installs. `cargo link dev [webview|live]` starts the fixed local watcher;
`cargo link bench [probe|resources|common]` invokes the corresponding fixed
measurement script.

Treat `Cargo.toml`, `.link/`, and the rest of the consumer's build inputs as
trusted. Keep these files and provider dependencies private and immutable
while building or launching; use a private workspace on Windows as well.
Do not install a pin supplied only by an untrusted artifact's distributor.
Pins verify file identity at launch, not provenance or safety. Providers
inherit your OS permissions, and this installer is not a sandbox.
