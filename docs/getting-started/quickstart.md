# Start a Rust Prebind project

From a trusted `prebind` checkout with the Cargo dependencies already
available offline:

```sh
cargo prebind new /absolute/path/my-app
cd /absolute/path/my-app
cargo prebind run
cargo prebind check
```

The project is standalone. Its local `prebind` dependencies and Cargo alias
point to the checkout that created it; keep that checkout available. Use
`cargo prebind init [--manifest-path Cargo.toml]` to initialize the current
directory or an existing standalone package. It preserves existing source and `build.rs`, adds compatible
dependencies, and refuses conflicting settings or a Cargo alias it does not
own. If you already have a build script, call
`prebind::installed_bindings(Path::new(env!("CARGO_MANIFEST_DIR")))` in it.
The SDK uses an offline Cargo lockfile. Reinitialize paths manually if you
move the checkout.

You can also run `cargo prebind new desktop-app` from the checkout root.
The new app is a standalone Cargo workspace. Run `cargo prebind` commands
from the app's root: if the checkout path contains whitespace, the
generated nested alias uses a relative path back to the checkout.

To start without a source checkout, add an [exported Prebind SDK](../guides/distribution.md#export-an-independent-sdk)
to `PATH` and use `cargo prebind` from a standalone project. Import an
[offline provider catalog](../guides/distribution.md#transfer-a-pinned-provider-catalog-offline)
instead of running checkout-only `prepare`.

## Choose an SDK profile

`standard` is the default. It uses `prebind::import!()` and a build script.
For an ahead-of-time Rust client, choose `lite` or `micro`:

```sh
cargo prebind new tiny-app --profile micro
cd tiny-app
cargo prebind install
cargo prebind run
```

Use `cargo prebind init --profile lite` (optionally with `--manifest-path`)
for an existing standalone package. The selected profile is recorded in
`[package.metadata.prebind-sdk]`; `init` preserves existing source and build
scripts and refuses to change a recorded profile.

Both AOT profiles depend on `prebind-lite`, available as `prebind` in application
code. `micro` disables default features and enables `micro`; `lite` uses
the default handshake backend. See [Prebind Lite and Micro](../getting-started/profiles.md).

For a new Micro project, `cargo prebind new tiny-app --profile micro --lean`
opts into a dev-profile preset: it omits debug info and sets
`hmac-sha256` to optimization level 3. Debug assertions and overflow
checks remain enabled. The preset changes neither release builds nor
dependencies, and it makes no timing guarantee. `--lean` is only
available with `new` and an explicit `--profile micro`.

New AOT apps have no build script and include `../.prebind/modules.rs` from
`src/main.rs`. To adapt an existing app, add that include and remove any
use of `prebind::import!()` or the standard SDK build hook. AOT profiles
require named portable contracts. After adding or removing providers, run
`cargo prebind install` to refresh bindings before invoking Cargo directly;
`cargo prebind run` and `cargo prebind dev` do this when needed. The module
exposes `connect`, `with`, and `reset` for each installed provider and
its aliases. Release bundles still use the verified `.prebind` beside the
executable and do not fall back to the development project.

## Prepare and add providers

`prepare` explicitly builds allowlisted providers from the trusted checkout
and records their pins in the application's `Prebind.toml`. It does not access
the network. The WebView needs its documented platform build dependencies and
an available graphical session to open a window.

The Studio recipe also supports `prepare http`, `prepare regex` and
`prepare wav`. These are aliases of one `studio` provider, not distinct
executables or contracts. Adding aliases unions their methods under the
same pin. `cargo prebind remove studio` removes that installed provider and all
its aliases. Use `prepare studio` / `add studio` for the full Studio recipe
instead. For independently authorized contracts, use the
[explicit local or cache workflows](../guides/distribution.md).

Scaffolding uses `prebind::import!()` to import installed modules and alias
re-exports. The [desktop example](../examples/desktop-example.rs) calls SQLite, resizes a
PNG, and renders a WebView in one app. From the Prebind checkout root, create a
new project and copy both the example and the PNG it embeds at build time:

```sh
export CARGO_NET_OFFLINE=true
cargo prebind new desktop-app
cp docs/examples/desktop-example.rs desktop-app/src/main.rs
cp examples/resources/fixtures/sample.png desktop-app/src/sample.png
cd desktop-app
export PREBIND_CACHE_DIR="$PWD/target/provider-cache"
cargo prebind prepare webview
cargo prebind prepare sqlite
cargo prebind prepare image
cargo prebind add webview
cargo prebind add sqlite
cargo prebind add image
cargo prebind dev --once
```

On Linux without a desktop session, use
`GDK_BACKEND=x11 LIBGL_ALWAYS_SOFTWARE=1 xvfb-run -a cargo prebind dev --once`
in place of the last command. The app prints
`WebView, SQLite, image and shared Studio session passed`. To build and
[verify a relocatable bundle](../guides/packaging.md), run:

```sh
cargo prebind package --release
cargo prebind package verify dist/desktop-app INDEX_SHA256
```

Use the `index_sha256` printed by `package`. The bundle does not need the
development project, cache, or a separate copy of the embedded PNG.
Run `cargo prebind tree` or `cargo prebind info sqlite` to inspect the installation.

### Chain installed providers with a pipeline

From the project root, with `toolbox` and `services` already added and
installed:

```sh
cargo prebind pipeline check toolbox.hex_decode services.http_local_echo toolbox.base64_encode
printf '%s\n' '"6869"' | cargo prebind pipeline run toolbox.hex_decode services.http_local_echo toolbox.base64_encode
# "aGk="
```

List 1 to 16 `NAME.METHOD` steps in order. Installed aliases resolve to
their canonical providers. Each method must be selected in the installed
portable contract and take exactly one parameter. Adjacent portable
shapes must match exactly: nominal IDs and semantic types are preserved,
even when their JSON representations are identical. Resource operations
and handles are not supported. `check` prints the verified generation,
canonical steps, and their input and output shapes without launching any
provider. Pipeline commands do not install or update anything.

`run` reads a single dynamic JSON value from stdin (a JSON string includes
quotes). The builder validates it before startup, binds all selected
signatures and uses one pinned session per provider with a two-second
deadline per call. Input, intermediate, and output JSON are capped at
256 KiB each; the intermediates are kept in the builder and only the
final value is printed. Provider policies and side effects still apply.
Calls are not retried; the pipeline is not atomic, and earlier operations
are not rolled back after a failure.

Use `generate` to call the same pipeline from Rust with typed inputs and
outputs instead of JSON. Like `check`, it verifies the installation
without starting providers. It reads no stdin and prints only Rust source:

```sh
cargo prebind pipeline generate toolbox.hex_decode services.http_local_echo toolbox.base64_encode > src/proof.rs
```

Keep the installed bindings at the crate root (`prebind::import!()` for
Standard, or `include!("../.prebind/modules.rs")` for Lite and Micro), then
include the output in a separate module:

```rust,ignore
pub mod proof {
    include!("proof.rs");
}

fn main() -> prebind::Result<()> {
    assert_eq!(proof::run("6869".into())?, "aGk=");
    Ok(())
}
```

The generated code uses the normal installed sessions, borrowing each
canonical provider once before the first method call. It preserves typed
outcomes without unwrapping them and does not retry calls. Regenerate the
source after the installed generation changes; a stale generated pipeline
fails to compile.

### Run the application

`connect()` launches a fresh session. `with` lazily reuses one session per
thread per provider; these prepared aliases share the same session. A
nested use of the same session returns `WouldBlock`, and errors never replay
a call. Use `reset()` to explicitly close a cached session. To import just one
canonical provider, use `prebind::import!(webview)`.

`run [--release] [-- args]` repairs missing or stale installations before
running Cargo offline. It refuses corrupted installations. `dev --once`
runs the app once and waits for it to exit; interactive `dev` watches source
and project configuration, rebuilding after changes and keeping the old app
on a failed build. Type `quit` or close stdin to stop the direct application
child. This is an application restart, not live state migration or a process
sandbox. Shutdown waits for any synchronous Cargo build already in progress.
The watcher runs a verified, private executable copy that is not reused
after the process exits. Only this temporary copy skips the disk sync;
packages and other durable artifacts retain it.
It does not track undeclared external inputs. Existing
`dev webview`, `dev live`, and `dev modules` remain separate.

Use `--backend cargo` to explicitly select the default backend. If you have
Forge installed, `cargo prebind run --backend forge` and `cargo prebind dev
--backend forge` (including `--once`) select Forge for a debug build.
`--forge` is shorthand for `--backend forge`; don't combine them. Forge
fails if unavailable or compilation requires LLVM fallback; neither command
silently switches back to Cargo. Forge cannot be combined with `--release`.

To try Cranelift, use an installed nightly toolchain with the
`rustc-codegen-cranelift` component:

```sh
cargo +nightly prebind dev --backend cranelift --turbo --timings
```

This backend is for interactive debug builds only (`run`, `--once`, and
`--release` are unsupported). Prebind uses locked, offline `cargo rustc` to
apply `-Zcodegen-backend=cranelift` only to the selected executable.
Dependencies keep their normal Cargo build settings. Prebind does not select
a toolchain, install components, change Cargo configuration, or fall back
to another backend. Failed builds keep the last working application.
This is distinct from the [all-crate Cranelift benchmark](../../results/sdk/iteration.md#llvm-versus-cranelift).

```sh
cargo prebind dev --turbo --timings
```

Interactive `dev --turbo` uses a shorter debounce and reuses one Cargo metadata
snapshot per session for eligible single-package projects. Use the scaffold's
empty `[workspace]` and conventional `src/main.rs`; projects with additional
binaries, unsupported layouts, or nonregular inputs query Cargo every time.
Changes to the manifest, lockfile, Cargo config, toolchain files, build
script, or conventional source layout invalidate the snapshot. Every
candidate still checks the installed pins and builds with the chosen backend.
Turbo supports the interactive debug backends, but not `--release`.

`--timings` works with or without Turbo. It adds one `prebind-dev-timing={...}`
JSON line on stderr for each successful launch, with the backend, metadata
cache hit, and phase durations in microseconds. It emits no paths or
application data, and failed or superseded builds do not emit timings.
Neither `--turbo` nor `--timings` is supported by `run` or `dev --once`.

```sh
cargo prebind dev --backend rustc --timings   # reject unsupported layouts
cargo prebind dev --backend auto --timings    # use Cargo for unsupported layouts
```

These experimental backends are for interactive debug builds only. They
support a standalone scaffold Micro bin with just the path SDK and its
pinned `hmac-sha256` dependency. Build scripts, extra targets or dependencies,
compiler overrides, and nonstandard Cargo configurations use Cargo in
`auto` mode or are rejected in `rustc` mode. Existing Cargo and Forge commands
are unchanged.

The first build uses Cargo in a private session target; eligible follow-up
edits replay that bin's compiler flags with the trusted `rustc` on `PATH`.
The watcher still checks Prebind installation pins on every candidate. It
recaptures if the manifest, lockfile, toolchain, SDK sources, or dependency
artifacts change. Replay has a separate executable and incremental directory
and never writes Cargo output. Timing reports the backend that actually built
the launched binary (`cargo` or `rustc`). `auto` does not retry a failed
`rustc` build with Cargo.

Use this only with trusted local source and toolchains, and treat cached Cargo
registry sources as immutable. This does not sandbox rustc or track arbitrary
external inputs. Captures are not shared across watcher sessions.

On Linux or Windows, a Micro or Lite project can keep up to **eight**
installed providers alive across successful interactive debug rebuilds:

```sh
cargo prebind dev --turbo --persist sqlite --persist services
```

Use the canonical name or an installed alias once per provider. Calls
through the generated `with` reuse the selected provider; explicit `connect`
stays a fresh pinned session. Other providers and normal runs/packages are
unchanged. A changed verified installation replaces all selected providers;
with no change, a later edit replaces only an unhealthy provider.
`quit` stops them all. See the
[persistent dev session limits](../concepts/runtime-and-isolation.md#watcher-owned-dev-sessions).

## Inspect and update

For providers already authorized in the project's local catalog and
present in its cache, `cargo prebind add webview sqlite image` records all
three names in one manifest edit. A failed request records none of them.
Use separate `add` commands for explicit executable pins or `--methods`.

`check` and `doctor` verify the installed bindings and pins without launching
providers. `outdated` compares configured cached providers with locally
trusted `Prebind.toml` entries; it does not look online.

```sh
# After explicitly preparing or authorizing a new candidate in Prebind.toml:
cargo prebind update studio
cargo prebind update studio --apply
cargo prebind explain PREBIND-E104
```

The preview rejects breaking changes and package downgrades. Apply pins the
compatible current-host candidate, preserves other targets and selected
methods, and installs it. A failed installation restores the old manifest
and keeps the old generation.

An app uses `.prebind` next to its executable when present. Development builds
otherwise use the project root recorded at build time. Set `PREBIND_PACKAGED=1`
when compiling an app to disable the development fallback. If a colocated
installation is invalid, neither build falls back to another installation.
