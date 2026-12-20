# Local distribution with `cargo link`

Run these commands from the `linux-link` checkout. This is a local installer;
it does not download providers, publish anything, or search for a matching
binary. Building the Rust tools requires their normal Cargo dependencies.

## Add a portable contract

Export the named artifact and stage the executable separately:

```sh
mkdir -p target
cargo link export examples/portable/src/lib.rs Users 1.0.0 > target/users.json
cargo link build --manifest-path examples/portable/Cargo.toml --bin link-portable-example
cargo link add users --manifest-path APP/Cargo.toml --contract target/users.json \
  --provider EXE --sha256 PIN
cargo link install --manifest-path APP/Cargo.toml
cargo link doctor --manifest-path APP/Cargo.toml
```

Use a package manifest with an existing `Cargo.lock`, and the reviewed
`artifact=` and `sha256=` from the local provider build for `EXE` and `PIN`.
`add` verifies the executable pin and validates the portable artifact before
editing only `package.metadata.link.users`. It computes the contract digest
from the local file and records `contract` and `contract_sha256` separately
from the executable path and pin. Review the contract independently; this
digest identifies its bytes and does not authenticate it. Paths passed to
`add` are relative to the command's working directory; stored relative paths
are relative to the consumer manifest. `add` does not launch anything,
change dependencies, or overwrite an existing target.

Use the [build script](../examples/installed/build.rs) and depend on `link`
as described below. `link::import!(users)` exposes `users::UsersClient`;
`users::installed(root)` requires the same generation that was compiled into
the app. Installation preserves original nominal types, aliases, docs and
argument order, verifying all required wire signatures while allowing extra
provider methods. The consumer does not compile the generator or engine.

To remove the provider:

```sh
cargo link remove users --manifest-path APP/Cargo.toml
cargo link install --manifest-path APP/Cargo.toml
```

`remove` edits only the selected metadata entry. `install` activates the
change, including an empty registry when the last entry is removed. It does
not delete old artifacts and cannot revoke a provider already opened by a
running process. A previously compiled `users::installed` call rejects the
new generation; remove the corresponding `import!` from the app before
rebuilding.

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

`link` defaults to `macros` and `distribution`. An installed application's
normal dependency needs both to use `link::import!`; its build dependency
can enable only `distribution` to run `installed_bindings`. For code
generated with `cargo link generate` and an explicitly selected executable,
use `default-features = false, features = ["macros"]`. For the runtime
without generation or installation helpers, use `default-features = false`.

## What gets published locally

Installation reads Cargo metadata offline with the existing Cargo lockfile.
It allows up to 32 distinct lowercase Rust module names (up to 64 characters)
and requires an exact entry for the Rust host triple. It checks all configured
source pins before launching any provider. Each executable is copied without
clobbering into the package's `.link/artifacts/<target>/<pin>/`; the verified
copy is launched with a five-second handshake deadline to check the name,
major version, and normalized schema.

Generated Rust, wire schemas, and any named contract artifacts are stored under
`.link/bindings/<generation>/`. The single atomically replaced
`.link/link.lock` selects the complete generation and records the target,
artifact pins, and schema, source and named contract hashes. A failed install leaves the old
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
