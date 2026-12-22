# Turbo: from writing Rust to checking a SQLite result

Linux x86-64, Rust 1.100.1, Forge 0.2.3, Bun 1.4.4, Link `57cbdaf`.
This measures the complete development loop, not just compiler time. The
consumer is a Micro application made with the exported SDK. It opens
SQLite through the pinned Studio provider, checks the edited query's result,
closes the database and prints a marker specific to that edit.

Each cell below is the median in milliseconds of ten edits across two
independent watcher sessions. The first launch is recorded but excluded.
The application was restarted for each edit; no session was shared across
processes. The two runs used the same catalog and no debug information.

| Backend | Watcher | Edit to result | With optimized digest dependency |
| --- | --- | ---: | ---: |
| Cargo | Default | 639.50 | 456.68 |
| Cargo | Turbo | 549.46 | 373.44 |
| Forge | Default | 579.95 | 423.70 |
| Forge | Turbo | 477.44 | 321.75 |

The fastest configuration in this sample still missed the 200 ms target.
The figures are not a direct comparison with the earlier [watch run](iteration.md):
machine load, catalog, and CLI version can vary. The two matrices were run
sequentially, not interleaved. Neither changes provider authorization.

## Where the time went

Default digest backend, median milliseconds per stage:

| Backend | Turbo | Debounce | Prepare | Verify | Build | Stage executable | Outside watcher |
| --- | --- | ---: | ---: | ---: | ---: | ---: | ---: |
| Cargo | Off | 89.87 | 42.72 | 31.41 | 250.44 | 10.87 | 215.10 |
| Cargo | On | 16.47 | 17.45 | 29.80 | 259.02 | 10.49 | 217.11 |
| Forge | Off | 88.13 | 41.80 | 29.79 | 188.73 | 9.39 | 213.42 |
| Forge | On | 17.70 | 17.31 | 30.37 | 186.08 | 9.52 | 214.66 |

`--timings` reports `total_us` from the start of candidate preparation
through process spawn. It excludes debounce and application execution.
For each edit, the outside interval is wall time minus `total_us` and
`debounce_us`; it includes event delivery, executable startup, provider
hashing and startup, SQL and IPC, and marker delivery. It is **not** a
direct measurement of hashing. Medians of individual phases do not add
up to the median wall time. Raw samples also include selection and restart.

Turbo saved time in debounce and Cargo metadata lookup, not compilation.
All Turbo sessions missed the metadata cache on launch and hit on every
source-only edit. All builds still ran installation verification. The
second run added only this Cargo override to the generated Micro project:

```toml
[profile.dev.package.hmac-sha256]
opt-level = 3
```

That keeps application code in debug mode, does not change the dependency
graph and recomputes every pin. The median outside interval with Forge and
Turbo fell to 50.10 ms. This experiment does not apply to `fast-pin`,
which uses a different digest implementation.

## Session compiler probe cache

Micro Lean `dev --backend auto --turbo` spawns `rustc -vV` once in
`prepare` and again in `select` on every edit. Caching that probe for the
watcher session, invalidated when the resolved `rustc` executable changes
path, size, or modification time, removed both spawns. Four fresh watchers
per CLI and five verified SQLite edits per watcher (ABBA BAAB order, stable
Rust 1.100.1, same Candle/Vision catalog):

| CLI | Prepare (ms) | Select (ms) | Build (ms) | Edit to result (ms) |
| --- | ---: | ---: | ---: | ---: |
| Before (`single-pass-stage-sdk`) | 13.0 | 15.6 | 191.7 | 327.0 |
| After (`toolchain-probe-sdk`) | 0.3 | 2.1 | 182.6 | 288.3 |

Median edit-to-result fell 12%, and the fastest edit was 264 ms. An
explicit `RUSTC` override still runs both probes per rebuild.
[Raw results](watch-toolchain-probe.json).

```sh
bun tooling/bench/watch.ts "$OLD_SDK/bin/cargo-link" "$CATALOG" "$PIN" --lean-compare "$NEW_SDK/bin/cargo-link"
```

## Single-pass buffered staging

Replacing the separate source-hash pass and 8 KiB `std::io::copy` in
`crates/prebind-builder/src/build.rs` with a 64 KiB `copy_and_hash` loop
(while retaining the post-flush on-disk verification pass) cut staging
dramatically across four fresh Cargo Turbo watchers per CLI and five
verified SQLite edits per watcher (ABBA BAAB order, nightly `080cc2714`,
same Candle/Vision catalog):

| CLI | Stage median (ms) | Stage range (ms) | Verify (ms) | Build (ms) | Edit to result (ms) |
| --- | ---: | ---: | ---: | ---: | ---: |
| Before (`reviewed-plans-sdk`) | 120.8 | 111.4–213.4 | 31.3 | 298.9 | 533.4 |
| After (`single-pass-stage-sdk`) | 24.5 | 23.1–26.5 | 31.5 | 291.9 | 428.5 |

Every session dropped from 113.5–132.0 ms to 23.6–25.0 ms in staging
with zero range overlap. The same helper also backs durable `copy_pinned`
writes without changing pin, permission, or non-clobber guarantees.
[Raw results](watch-single-pass.json).

```sh
bun tooling/bench/watch.ts "$OLD_SDK/bin/cargo-link" "$CATALOG" "$PIN" --compare-cli "$NEW_SDK/bin/cargo-link"
```

## Lean Micro preset

With the `3b66438` SDK, Linux x86-64 and stable Rust 1.100.1, I compared
the default Micro scaffold against `new --profile micro --lean`. Both
used `dev --backend auto --turbo`, a fresh target per watcher and the same
pinned Studio catalog. Cargo built the first launch and direct rustc
handled every edit. No persistent provider or compiler wrapper was used.

| Preset | Initial build | Edit build | Stage | Outside watcher | Edit to result |
| --- | ---: | ---: | ---: | ---: | ---: |
| Default | 2500.5 | 209.3 | 106.1 | 343.2 | 732.2 |
| Lean | 1795.3 | 160.4 | 24.4 | 43.2 | 306.1 |

Milliseconds, medians across four sessions per preset, five verified edits
per session, in ABBA BAAB order. Initial builds are excluded from edits.
The combined preset reduced median edit-to-result time by 58% in this
run. It trades away dev debug information and optimizes `hmac-sha256`;
the matrix does not isolate the effect of each change. Even the fastest
lean edit (270.3 ms) missed the 200 ms goal.

Use a clean Cargo home with cached dependencies and no Cargo config
overrides, and put the active toolchain's `bin` directory first on `PATH`.
The benchmark rejects any edit that falls back to Cargo. [Raw samples](watch-lean.json).

```sh
bun tooling/bench/watch.ts "$SDK/bin/cargo-link" "$CATALOG" "$PIN" --lean-matrix
```

## Temporary staging

On Linux x86-64 with Btrfs, nightly `080cc2714`, Cargo Turbo, full
debug information and the digest override above, skipping the disk sync
for the disposable app copy alone made little difference. Across four
fresh watchers per CLI and five verified SQLite edits per watcher (ABBA
BAAB order), median staging fell from 117.9 to 113.3 ms, and median edit
to result from 501.8 to 498.2 ms. The ranges overlapped. This does not
explain most of the staging cost. Both CLIs hash the original and copy.

[Raw results](watch-staging.json) compare the SDK before `f067518` with
that change. Both use the same catalog. Initial builds are excluded.

```sh
bun tooling/bench/watch.ts "$OLD_SDK/bin/cargo-link" "$CATALOG" "$PIN" --compare-cli "$NEW_SDK/bin/cargo-link"
```

## Reproduce

Use an independently trusted SDK and an unpacked catalog containing the
`sqlite` alias. Run from the checkout with Forge on `PATH`:

```sh
bun tooling/bench/watch.ts "$SDK/bin/cargo-link" "$CATALOG" "$PIN" --turbo-matrix
bun tooling/bench/watch.ts "$SDK/bin/cargo-link" "$CATALOG" "$PIN" --digest-matrix
```

The order is Cargo, Forge Turbo, Forge, Cargo Turbo, then the reverse.
Each session uses a fresh application target, but existing OS, Cargo and
Forge caches may be warm. The script checks the expected marker and timing
phase totals and rejects missing or extra launch records. The 80 edits
and 16 initial launches are split across the [default](turbo-watch.json)
and [optimized](turbo-digest.json) captures.
