# Local distribution with `cargo link`

Begin in the `linux-link` checkout or use the exported SDK below. Link
installation is local and offline: it never downloads, publishes, or
searches for a matching binary. `cargo link fetch` is a separate network
opt-in for released providers. Building Rust also requires its normal
Cargo dependencies.

## Export an independent SDK

From the trusted checkout, export the current native CLI and SDK sources.
Record the printed `index_sha256` and send it through a trusted channel
separate from the SDK itself:

```sh
cargo link sdk export /path/to/new-link-sdk
```

Before using the exported executable, review the source and provenance
and verify the SDK with an **independently trusted Link CLI**. For example,
use `cargo link` from a trusted checkout, not the `cargo-link` executable
inside the SDK you're verifying:

```sh
cargo link sdk verify /path/to/new-link-sdk INDEX_SHA256
```

Verification hashes `sdk.json` first, checks the target, and compares the
indexed SDK source and CLI files without launching the exported CLI.
It proves the files match the reviewed index, not that they are safe to
execute.

To verify and install in one step on Linux or Windows, use that same
trusted CLI and a new versioned directory under an existing parent:

```sh
cargo link sdk install /path/to/extracted-sdk INDEX_SHA256 /path/to/link-sdk-v1
```

Installation stages only the authenticated SDK files, checks them again,
and publishes the directory without replacing any existing installation.
It is offline, does not launch the input executable, and does not change
`PATH`. Keep the independent index pin for later verification.

The export contains no compiler, providers, or Cargo registry cache.
If the recipient machine already has the required dependencies cached,
`cargo link new` and `cargo link run` work offline. For initial setup on a
networked machine, use Cargo from outside the checkout and outside the
exported SDK to populate the registry cache for both SDK manifests once:

```sh
cd /path/outside/the/checkout
cargo fetch --manifest-path /path/to/new-link-sdk/crates/link-lite/Cargo.toml
cargo fetch --manifest-path /path/to/new-link-sdk/crates/link/Cargo.toml
```

Use that cache for subsequent offline commands, or provision it separately
on the offline recipient machine. Once the SDK is trusted and the cache is
ready, add the SDK's `bin` directory to `PATH` (using the chosen install
directory instead of `new-link-sdk`, if installed):

```sh
export PATH="/path/to/new-link-sdk/bin:$PATH"
cd /path/outside/the/checkout
cargo link new app --profile micro
cd app
cargo link run
```

The destination must not exist. Keep the SDK directory together: the
CLI uses its sibling `crates/` and verifies the files against `sdk.json`.
It does not use the original checkout or generate a Cargo alias. Copy the
entire SDK to another machine with the same target, then create or initialize
projects there. Existing apps refer to the SDK directory by absolute path.
Use the original checkout to build providers with `prepare`, then transfer
their pins and payloads with the offline catalog commands below.

## Transfer a pinned provider catalog offline

Export authorized entries from a project's `Link.toml` for the current
host. The providers must already be in that host's cache. Export refuses
an empty destination argument, an existing directory, or a catalog with
no current-host entries.

```sh
cargo link catalog export /path/to/new-catalog
# On the recipient machine, from the recipient's Link project:
cargo link catalog preview /path/to/copied-catalog INDEX_SHA256
cargo link catalog import /path/to/copied-catalog INDEX_SHA256 --expect-plan PLAN_SHA256
cargo link add NAME
cargo link install
```

Obtain the printed index hash through a trusted channel independent of the
catalog. Import checks the index, host, portable contracts, and executable
pins without launching any provider; it stages them in the local cache and
merges the authorized targets and aliases into the recipient's `Link.toml`.
It does not change installed project pins. Different existing target
mappings require explicit `--replace`; review the incoming pins before
using it. These commands accept `--manifest-path PATH`.

`catalog preview` verifies the same pinned catalog and payloads as import
and prints a deterministic JSON report for the current target. It lists
providers and aliases by name, with `add`, `unchanged`, or `replace`
actions and the previous and incoming values. `requires_replace` is true
if any action is `replace`; add `--replace` to the import in that case.
Preview does not accept `--replace` or `--expect-plan`.
An invalid catalog produces no report. Preview works offline, does not
start providers, and writes neither the cache nor project files. It
does not acquire a project lock, so its report is an advisory snapshot:
a later import rechecks the inputs and may see intervening changes.

To guard an import, pass the preview's `plan_sha256` as `--expect-plan`.
The digest covers the target, pinned index, exact original `Link.toml`
bytes (a missing file differs from an empty one), and merged `Link.toml`
bytes. It does not cover `Cargo.toml`. A mismatch fails before caching
payloads or writing `Link.toml`, though import may create the project
write-lock file. The digest detects changes, not authorization, and never
substitutes for `--replace`. Import without `--expect-plan` still works.

### Fetch a catalog from a GitHub release

```sh
cargo link catalog fetch OWNER/REPO TAG INDEX_SHA256 [--manifest-path PATH]
```

This explicit online step uses an installed, trusted `gh` CLI to download
`catalog-TARGET.json` and the exact contract and executable assets named
for this host, without unpacking an archive. Use a repository and release
tag you trust and obtain the index SHA-256 through an independent channel.
Link verifies that pin, each payload pin, and GitHub attestations against
the requested repository before publishing any entry. It does not launch
providers, change installed pins, or replace conflicting catalog mappings.
After fetching, `add`, `install`, and `check` work offline. Use local
`catalog import` for a fully offline transfer or to explicitly replace a
reviewed conflicting mapping.

Use `cargo link add NAME NAME... [--manifest-path PATH]` for one manifest
edit covering up to 32 distinct names from the authorized local catalog.
All selected entries must already be cached. Use single-name commands for
custom pins, cached digests, or method selections.

### Apply a reviewed update or rollback

Run `cargo link update NAME` or `cargo link rollback NAME` to preview a
change. Review the current and next contract and provider pins, then use
the printed `plan_sha256` to guard the apply:

```sh
cargo link update NAME --apply --expect-plan PLAN_SHA256
cargo link rollback NAME --apply --expect-plan PLAN_SHA256
```

Both commands accept `--manifest-path PATH`. Run the printed command from
the reviewed project's directory, or pass the same explicit manifest path.
The plan digest detects changes to the exact `Cargo.toml` bytes and the
selected current and next pins for this command, provider, and target.
Unrelated catalog changes do not invalidate it. A mismatch requires
previewing again. The digest is not authorization and does not replace
pin, compatibility, or provider checks. Plain `--apply` still works
without the optional guard.

To intentionally install an older cached version, first authorize its pins
in `Link.toml`, for example by importing a previously trusted catalog with
`--replace`. The prior version must have
strictly lower SemVer precedence, preserve the wire identity, and remain
compatible in both directions: rollback cannot remove methods used by the
current bindings. Rejected rollbacks do not change installed pins.

The manual [native distribution workflow](../.github/workflows/provider-release.yml)
assembles and smoke-tests assets on Linux under Xvfb and on Windows. The
exported SDK scaffolds a Micro consumer with `--lean`, builds it offline,
and verifies its relocated package. The smoke exercises WebView, SQLite,
image handling, a generated Toolbox → Services → Toolbox pipeline, a
Unicode tokenizer round trip, and Candle CPU inference. It uses separately
pinned synthetic fixtures for the tokenizer and Candle model. It also
checks default denial for GStreamer, OpenCV, PDFium, audio playback and
capture, and Redis cache reads and subscriptions. It needs no external
media engine, ONNX model, audio device, or Redis service. The package and
release contain neither the synthetic fixtures nor the OpenCV helper.
The consumer lockfile is checked for provider dependencies such as Candle,
SafeTensors, Tokenizers, OpenCV, PDFium, CPAL, and Tokio.

The workflow attests the assets and creates a **draft only** when dispatched for a
reviewed, existing `v*` tag with `draft=true`. For local Linux assembly,
run `xvfb-run -a env GDK_BACKEND=x11 LIBGL_ALWAYS_SOFTWARE=1 bun tooling/release.ts target/release/link-builder NEW_OUTPUT_DIR`
from the checkout. The [release assembler](../tooling/release.ts) packages
the SDK, catalog archive and standalone index, per-provider assets, release metadata, and CycloneDX
SBOMs based on resolved Cargo dependencies. The separate provider
dependency graphs do not prove which code is linked into each binary.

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

### Install only the methods an app uses

Add `--methods lookup,product` to either the local-path or cached `add`
command. It writes a package-wide `methods = ["lookup", "product"]` in
`[package.metadata.link.users]` and validates the list against the named
portable contract. The selector is optional; omit it to expose all methods.
Legacy entries without a portable contract do not support selection.

`install` keeps the full contract pin and provider pin, but writes the
selected wire schema and generated source to the project’s lock generation.
The full pinned provider may have additional methods. Resource operations
keep their constructors and close methods. After editing a selection,
rerun `install` and rebuild; `doctor` rejects an installed wire schema or
generated source that differs from the current selection. To generate a
subset without installing it, see [Lite and standard client generation](lite.md#generate-only-the-methods-you-need).

## Reuse a pinned provider offline

If `cargo link check` reports a stale installation or mismatched AOT
modules after an interrupted install, run `cargo link install` from the
project, then `cargo link check` again. `check` does not rewrite the
installation. When the configuration and lock agree but the AOT modules
do not, `run` also refuses to proceed. The explicit install regenerates
the modules from the configured, pinned providers; do not edit the lock
or modules by hand. If a cache write was interrupted before publication,
repeat `cargo link cache put` with the original trusted contract,
executable, and pin. Incomplete staging directories are not cache entries.

Opt in to the per-user cache by putting an independently authorized provider
and the named contract into it. No credentials or provider launch are needed
for `put` or `add`. From the checkout, using the artifact and pin from the
previous section:

```sh
# Optional: use an isolated cache rather than your normal per-user cache.
export LINK_CACHE_DIR="$PWD/target/link-cache-demo"
cargo link cache put target/users.json EXE PIN

# Use the two SHA-256 values printed by put, in the indicated order.
cargo link add users --cached CONTRACT_SHA256 PROVIDER_SHA256 --manifest-path APP/Cargo.toml
cargo link install --manifest-path APP/Cargo.toml
cargo link doctor --manifest-path APP/Cargo.toml
```

Repeat `add` and `install` for another package to reuse the same entry. The
package manifest records the contract hash and the exact host target's
provider hash, not an absolute path to another user's files. `install` copies
the verified executable into the project and generates bindings from the
verified contract, not from the cache's copies of the generated source.
`doctor` rechecks the cache and installed generation offline. Either command
fails on missing or altered assets instead of falling back to another source.
Run `cargo link install` from a package directory to use its `Cargo.toml`.
The CLI uses a stable `.link-project.lock` file beside that manifest to
serialize concurrent commands. Leave it in place and exclude it from source
control along with `.link/`.

On Linux the default cache is `$XDG_CACHE_HOME/link` or `$HOME/.cache/link`;
on Windows it is `%LOCALAPPDATA%\link`. Set `LINK_CACHE_DIR` to an absolute
private directory to override either. The cache checks executable format and
architecture for x86-64 and AArch64 Linux ELF and Windows PE. The target is
the builder's exact Rust host triple; executable headers cannot establish
the libc, dependencies, or portable service identity. `install` still
verifies the pinned child's handshake and wire signatures. Windows uses
the current user's inherited directory ACLs; configure a private ACL on
override directories. Cache paths must not use symlinks or junctions.

`cargo link cache list` shows verified entries for the current host.
`cargo link cache remove CONTRACT_SHA256 PROVIDER_SHA256` is a dry run.
Add `--apply` to remove that exact entry if no registered package uses it.
Use `cargo link remove NAME` from each referring package before cleaning.
Installed generations contain their own copies and do not reference the
cache. Moves, hand-edited manifests, and interrupted commands can leave
conservative reference records; remove an entry from its original package
before moving it. Copied manifests register their reference on installation.
There is no automatic pruning. The cache is for one trusted local account;
it does not isolate programs running as that user.

## Use an explicit project catalog and optional GitHub fetch

For `cargo link add users` without hashes on the command line, put a trusted
`Link.toml` beside the package manifest. It resolves only the exact selected
name and host target. The two pins are sufficient for offline use:

```toml
[providers.users.targets.x86_64-unknown-linux-gnu]
contract_sha256 = "CONTRACT_SHA256"
provider_sha256 = "PROVIDER_SHA256"
```

To opt into fetching an attested GitHub Release instead of a local `put`,
add all four fields to the **same** target table:

```toml
repo = "OWNER/REPOSITORY"
tag = "v1.0.0"
contract_asset = "users.json"
provider_asset = "users-linux-x86_64"
```

Run `cargo link fetch users` explicitly (from the project, or with
`--manifest-path APP/Cargo.toml`). It uses the `gh` executable on `PATH`
with prompting disabled. It downloads only the two exact named assets,
checks the independently authorized hashes, and requires successful
`gh attestation verify --repo` for both before publishing the entry locally.
The contract must name the selected provider. Downloads are bounded to
1 MiB for the contract and 128 MiB for the executable, with a 60-second
deadline per command. `fetch` does not edit the project or expose
authentication details. No `gh` login or GitHub access is needed for offline
`put`, `add`, `install`, `doctor`, or cache maintenance.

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
