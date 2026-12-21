# Start a Rust Link project

From a trusted `linux-link` checkout with the Cargo dependencies already
available offline:

```sh
cargo link new /absolute/path/my-app
cd /absolute/path/my-app
cargo link run
cargo link check
```

The project is standalone. Its local `link` dependencies and Cargo alias
point to the checkout that created it; keep that checkout available. Use
`cargo link init [--manifest-path Cargo.toml]` to initialize the current
directory or an existing standalone package. It preserves existing source and `build.rs`, adds compatible
dependencies, and refuses conflicting settings or a Cargo alias it does not
own. If you already have a build script, call
`link::installed_bindings(Path::new(env!("CARGO_MANIFEST_DIR")))` in it.
The SDK uses an offline Cargo lockfile. Reinitialize paths manually if you
move the checkout.

## Prepare and add providers

`prepare` explicitly builds allowlisted providers from the trusted checkout
and records their pins in the application's `Link.toml`. It does not access
the network. The WebView needs its documented platform build dependencies and
an available graphical session to open a window.

```sh
cargo link prepare webview
cargo link prepare sqlite
cargo link prepare image
cargo link add webview
cargo link add sqlite
cargo link add image
cargo link dev --once
cargo link tree
cargo link info sqlite
```

The Studio recipe also supports `prepare http`, `prepare regex` and
`prepare wav`. These are aliases of one `studio` provider, not distinct
executables or contracts. Adding aliases unions their methods under the
same pin. `cargo link remove studio` removes that installed provider and all
its aliases. Use `prepare studio` / `add studio` for the full Studio recipe
instead. For independently authorized contracts, use the
[explicit local or cache workflows](distribution.md).

Scaffolding uses `link::import!()` to import installed modules and alias
re-exports. For example, replace `src/main.rs` with:

```rust
use link::prelude::*;

link::import!();

fn main() -> Result<()> {
    sqlite::with(|studio| {
        let mut db = sqlite::Database::open(studio, ":memory:".into())?;
        let rows = db.query("select 42".into(), vec![], 1)?;
        assert_eq!(rows, vec![vec![sqlite::Cell::Integer(42)]]);
        db.close()
    })?;
    let window = webview::WindowOptions {
        title: "Hello from Link".into(),
        width: 640,
        height: 360,
    };
    let mut view = webview::connect()?;
    let id = view.open(window)?;
    view.render(id.clone(), "<h1>Hello from Link</h1>".into(), 1)?;
    view.close(id)
}
```

`connect()` launches a fresh session. `with` lazily reuses one session per
thread per provider; these prepared aliases share the same session. A
nested use of the same session returns `WouldBlock`, and errors never replay
a call. Use `reset()` to explicitly close a cached session. To import just one
canonical provider, use `link::import!(webview)`.

`run [--release] [-- args]` repairs missing or stale installations before
running Cargo offline. It refuses corrupted installations. `dev --once`
runs the app once and waits for it to exit; interactive `dev` watches source
and project configuration, rebuilding after changes and keeping the old app
on a failed build. Type `quit` or close stdin to stop the direct application
child. This is an application restart, not live state migration or a process
sandbox. Shutdown waits for any synchronous Cargo build already in progress.
It does not track undeclared external inputs. Existing
`dev webview`, `dev live`, and `dev modules` remain separate.

## Inspect and update

`check` and `doctor` verify the installed bindings and pins without launching
providers. `outdated` compares configured cached providers with locally
trusted `Link.toml` entries; it does not look online.

```sh
# After explicitly preparing or authorizing a new candidate in Link.toml:
cargo link update studio
cargo link update studio --apply
cargo link explain LINK-E104
```

The preview rejects breaking changes and package downgrades. Apply pins the
compatible current-host candidate, preserves other targets and selected
methods, and installs it. A failed installation restores the old manifest
and keeps the old generation.

An app uses `.link` next to its executable when present. Development builds
otherwise use the project root recorded at build time. Set `LINK_PACKAGED=1`
when compiling an app to disable the development fallback. If a colocated
installation is invalid, neither build falls back to another installation.
