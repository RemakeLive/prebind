# Modular Rust reload

[`link_live::modules::Modules<R>`](../crates/link-live/src/modules.rs) owns a
named set of pinned `LiveHost`s and one application-owned `R`. Use `start`
to add a module, `command` and `view` to interact with it, and `snapshot`
to read its last confirmed state. `reload` validates a candidate and
restores the snapshot before swapping only that name. `recover` relaunches
the last approved build and restores the last confirmed snapshot.

Each activation has a session `{instance, generation}`. A successful
replacement or recovery changes its generation; failure leaves the old
session unchanged. The manager's typed event subscriptions and `R` survive
these replacements. A subscription that overflows drains its queued events
and reports `WouldBlock` before closing; other subscriptions keep working.
The resource provider belongs to the application, not to any reloadable
child. For example, the [integration test](../examples/live/tests/modules.rs)
uses a separately pinned typed ledger process whose balance is used in a
command after migration. The same arrangement works with an independent
[`StudioClient`](recipes.md); do not transfer handles from the old module
process to the new one.

## Rust-only development watcher

From the checkout root, with Cargo dependencies cached:

```sh
cargo link dev modules examples/live/modules.toml --once
cargo link dev modules examples/live/modules.toml
```

`--once` builds, stages, checks and starts every configured module, prints
their generations, then exits and reaps them. It exits nonzero if a module
does not activate. Without `--once`, type one command per line:

```text
status
command counter increment
view counter
view preview
retry
recover counter
quit
```

Try editing the render string in `examples/live/src/bin/live-v1.rs`. The
watcher reloads `counter`, then `preview` (which depends on `counter`);
`independent` keeps its session. A failed compile or migration leaves the
previous module serving and blocks its dependents from reloading until it
activates. This is not an all-or-nothing transaction across the graph.
Fix the source or type `retry` to reattempt an unchanged failed build.
Builds run one at a time on a background worker. `status`, `view`, and
`command` keep using the active generation while Cargo builds its replacement.
`quit` and stdin EOF close the live children and wait for any active Cargo
job to finish and be reaped; its result is discarded. They do not terminate
arbitrary build scripts. The existing `cargo link dev live` remains separate.

## What the watcher trusts and tracks

- The [spec](../examples/live/modules.toml) declares exactly one local
  Cargo package manifest and up to 32 named binaries, with explicit watched
  files and dependencies. Paths are relative to the startup working directory
  and cannot traverse outside it or through symlinks. Every binary's entry
  point must be listed. Dependencies refer to module names, not Cargo
  packages; missing names and cycles are rejected before starting.
- Native filesystem notifications cover declared file parents without
  recursive watches. Only relevant file changes, including rename and
  replacement, enter the dirty set; it waits for 80 ms of quiet before
  scanning. When notifications are unavailable or a watched directory is
  lost, the watcher falls back to 500 ms metadata polling. A 30-second
  reconciliation checks metadata and tool versions in either mode. It does
  not repeatedly hash unchanged files between builds. Missing or invalid
  inputs leave the last activated modules serving.
- Fingerprints include declared file contents, package/workspace manifests,
  `Cargo.lock`, the canonical workspace, the target, Cargo/rustc versions,
  and their build-related environment settings. Dependencies inherit upstream
  fingerprints. List shared project sources, project Cargo configuration,
  toolchain files, and other build inputs you intend to watch. The watcher
  does not infer build-script inputs, external file changes, wrapper or
  linker contents, or transitive Cargo config. It watches up to 256 files of
  at most 4 MiB each, with a 64 KiB spec limit. Editing the spec requires a
  restart.
- Builds use `cargo build --locked --offline -j2` with a session-private
  target directory. Cargo reuses incremental build work in that session.
  Binaries up to 128 MiB are copied under their content digests, and a
  bounded in-memory cache remembers the last three builds per module.
  A cache hit verifies the staged bytes again. By default no fingerprint
  cache is loaded across sessions. The actively serving build remains available for
  recovery even if evicted from the cache.
- A full fingerprint check, including tools, rejects candidates when declared inputs differ
  during a build. This is change detection, not an atomic filesystem
  snapshot; it cannot detect edits reverted between checks, or bound
  effectful build scripts. Only use trusted local code, Cargo configuration,
  workspaces, and tools. Pinned local builds are not a sandbox.

## Opt in to reuse local builds across sessions

```sh
export LINK_CACHE_DIR="$HOME/.cache/link"
cargo link dev modules examples/live/modules.toml --persistent --once
cargo link dev modules examples/live/modules.toml --persistent
```

The optional cache uses the [per-user cache location](distribution.md#reuse-a-pinned-provider-offline)
and must be outside the watched project. The first successful activation
can save its locally built executable; the next session prints
`cache=persistent` if the full fingerprint still matches. This does not
reuse a Cargo target directory or accept a repository-provided binary or
index. It validates the private index and the executable’s bounded content
under its digest before staging a new session copy. A corrupt entry stops
that candidate; it does not silently fall back to a new build. The
provider’s handshake and snapshot restoration still run on a cache hit.

The `modules-v1` cache namespace is separate from the distribution cache.
It holds at most 64 entries per workspace and target, with no automatic
pruning. To reset it, stop the watchers using that workspace before removing
its private namespace; or omit `--persistent` for a fresh ephemeral session.
Only opt in for a trusted project with declared build inputs and trusted
Cargo, compiler, wrappers, and build scripts. Remove or bypass persistent
entries if undeclared inputs or external tool settings change. The cache
does not sandbox or authenticate code from someone else.
