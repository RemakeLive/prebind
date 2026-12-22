# Cargo, Forge and the desktop consumer

Linux x86-64, rustc 1.100.1, [0xtlt/forge](https://github.com/0xtlt/forge)
v0.2.3. These are local wall-clock observations, not CI thresholds. Other builds
ran on this machine during sampling. Fresh means a new target directory, not
an empty OS page cache or registry. The Rust compiler wrapper was disabled.

## Does Forge speed up an edit?

For the Micro Math client, yes in this capture. For the desktop workload,
**no measurable edit advantage**. Keep Cargo as the default. Compare your own
project before adopting `cargo prebind dev --forge`. The strict Forge flag
disallows automatic fallback; release builds here use normal Cargo.

| Math client, median ms | Fresh target | No change | Source edit |
|---|---:|---:|---:|
| Cargo | 3419 | 83 | 377 |
| Forge without store | 1703 | 27 | 247 |
| Forge with store enabled | 1723 | 30 | 255 |

[Raw samples](iteration.json): three rounds, rotated order, three edits per
round, default debug information, incremental compilation, two build jobs.
Every fresh build and edit ran a pinned provider and checked the changed
answer. The store was already populated; enabling it does not imply a hit.
One no-store no-change build took 1270 ms. Generation, provider compilation,
CLI checks and execution are outside the timed build.

### Linker and compiler-cache comparison

The [five-mode capture](linkers.json) is a separate run on Linux x86-64
using the same Math fixture. Compare rows within this table, not to the
earlier capture under different machine load. Five rotated rounds per mode,
three verified edits per round; units are median milliseconds.

| Mode | New target | No change | Edit |
|---|---:|---:|---:|
| Cargo (bundled LLD 23.1.5) | 1869 | 62 | 246 |
| Cargo + Kache 2.5.0 | 291 | 87 | 304 |
| Cargo + Clang / LLD 23.1.7 | 1913 | 62 | 248 |
| Cargo + Clang / Mold 3.0.0 | 1967 | 59 | 280 |
| Forge 0.2.3, no store or LLVM fallback | 1183 | 30 | 191 |

Kache's first new-target build took 4557 ms; the other four took 278–293 ms.
The wrapper cache was **not** cleared between target directories. This
measures repeated builds of the same source, not a cold-cache first install.
The harness calls the toolchain's Cargo directly to avoid a global Cargo
shim, sets `RUSTC_WRAPPER` only for Kache, and uses `--ld-path` with the
system Clang for the two explicit linkers. ELF `.comment` sections on the
first round confirmed the three linker versions. Neither alternate linker
improved median edits here. These timings exclude application startup;
see the [watcher measurements](turbo.md) for end-to-end latency.

```sh
bun tooling/bench/iteration.ts "$CLI" "$MATH_EXE" "$PIN" --linkers
```

The optional matrix requires `/usr/bin/clang`, `/usr/bin/ld.lld`,
`/usr/bin/mold`, Kache and Forge. The separate Cranelift run below uses a
different toolchain and should not be ranked against those results.

## LLVM versus Cranelift

Linux x86-64, `rustc 1.101.0-nightly (080cc2714 2026-10-11)` for both
backends. Each round starts with two empty target directories and
alternates which compiler backend goes first. The same pinned Math
provider checks the initial result and each edited result. Medians cover
six fresh builds, six unchanged builds and eighteen edits per backend.
Only Cargo build time is measured, not watcher latency or execution.

| Backend | Fresh (ms) | Unchanged (ms) | Edit (ms) |
|---|---:|---:|---:|
| LLVM | 2512.9 | 65.3 | 270.7 |
| Cranelift | 1681.3 | 64.8 | 244.1 |

Cranelift saved about 33% on the fresh build and 10% on edits here.
The experiment does not change the stable toolchain or `auto` policy.
With the nightly Cranelift preview component installed, run:

```sh
bun tooling/bench/iteration.ts target/release/prebind-builder "$MATH_EXE" "$MATH_PIN" --codegen
```

[Raw samples and compiler identity](codegen-nightly.json).

The strict Forge Micro unit-test run also passed all 11 tests:
`forge test --offline --locked --no-llvm-fallback -p prebind-lite --no-default-features --features micro -j2`.

### End-to-end development loop

The interactive `--backend cranelift` flag targets just the application
binary, unlike the all-crate experiment above. Using the same nightly
`080cc2714` on Linux x86-64 and a Micro SQLite consumer, I ran four
independent watchers per backend with five verified edits each. Both used
Turbo, optimized `hmac-sha256`, and no persistent provider. Order was
ABBA BAAB. Medians exclude each initial build.

| Backend | Build stage (ms) | Edit to verified query (ms) |
| --- | ---: | ---: |
| Cargo (LLVM) | 264.6 | 487.1 |
| Cargo rustc (Cranelift) | 247.0 | 462.6 |

The median end-to-end improvement was about 5% on this workload. The
fastest edit was still 442 ms, above the 200 ms goal. This comparison
includes the difference between `cargo build` and `cargo rustc`, not
just code generation. [Raw launches and edit samples](watch-cranelift.json).

```sh
bun tooling/bench/watch.ts "$SDK/bin/cargo-link" "$CATALOG" "$INDEX_SHA256" --cranelift-matrix
```

See the [Turbo comparison](turbo.md) for a later instrumented run that
separates debounce, metadata, verification, compilation and startup costs.

The [installed CLI test](watch-final.json) times a write to `src/main.rs`
until the restarted Micro application verifies a different SQLite query and
prints the new value. This includes native file notifications, debounce,
installation checks, build, staging, startup and actual IPC. Two independent
sessions per mode ran in Cargo / Forge / Forge / Cargo order, with five edits
each and no debug information. The first launch is excluded.

| Watch mode | Median ms | Range ms |
|---|---:|---:|
| Cargo | 918 | 772–1490 |
| Forge | 865 | 718–1223 |

The median difference was about 53 ms; ranges overlap. The [earlier run](watch.json)
had more background compilation and a particularly slow final Cargo session.
It also used a different catalog and a watcher that queried metadata twice.
Do not attribute the difference between captures to a single change. The
current watcher reuses one metadata result within a candidate, never across
edits. Both modes still verify the installation.

## Desktop smoke workload

| Consumer | Fresh, s | No change, ms | Edit median, ms | Distinct Cargo packages |
|---|---:|---:|---:|---:|
| Direct Rust | 125.94 | 546 | 1314 | 163 |
| Standard | 23.49 | 368 | 619 | 30 |
| Lite | 6.74 | 121 | 354 | 17 |
| Micro | 2.14 | 66 | 275 | 3 |
| Micro with Forge store enabled | 1.98 | 36 | 275 | 3 |

[Raw samples](desktop.jsonl): **one** fresh and no-change build per mode,
three edits and launches, two jobs, dev debug info disabled. Distinct package
IDs are taken from Cargo artifact messages, not dependency estimates. All
variants query SQLite, resize and encode a PNG and wait for a native Tao/Wry
WebView acknowledgement under Xvfb. The direct variant uses the source UI
and direct engine APIs, not identical window geometry or application code.
Launch-to-exit includes cleanup, not just provider startup. The small client
executables exclude provider binaries and system libraries. Preparing the
providers is a real cost paid separately; these are **consumer** build times.

A [separate Linux run](footprint.jsonl) sampled the summed process-tree RSS
every 40 ms, including build and web subprocesses. Build peaks in KiB were
203188 (Micro), 447636 (Lite), 583832 (Standard) and 1465828 (direct).
Launch peaks were much closer: 346676 to 393524 KiB. These are single-run
estimates: shared pages count more than once and short peaks may be missed.
The Micro release bundle contained a 931336-byte application and 11901224
bytes of providers, 12898695 bytes in all including indexes and metadata.
This excludes system libraries. The bundle index was
`305ad4be4087352d00c74c24851d7ed12945d840b217d3bedcdfebe0a68e77b8`.

## Startup and direct rustc experiment

For the same 1,117,344-byte Math executable as in `iteration.json`, median
verified spawn including hello took 2.14 ms on [Lite](startup-lite.csv) vs
5.50 ms on [Micro](startup-micro.csv). An independent digest probe before
each spawn took 0.98 vs 4.37 ms; binding took 45 vs 42 microseconds.
This is consistent with hashing accounting for most of the difference.
The probe warms the file and **is not** an extra component to add to verified
spawn. Both variants verify again on every spawn. Three warmups, 21 samples.
With [Micro plus `fast-pin`](startup-fast.csv), the same probe took 1.05 ms
and verified spawn took 2.28 ms. This opts into `sha2` dependencies instead
of preserving Micro's single normal dependency. No verification is skipped.

[Local rlib experiment](rlib.json): compile the same application with direct
`rustc --extern` and the exact two rlibs from Cargo's own build, alternating
order and checking every answer. Excluding the first pair to populate the
separate incremental directory gives medians of 213 ms (rustc) and 311 ms
(Cargo). This skips Cargo's resolution and freshness checks. It still uses
IPC for Math; it demonstrates reuse of SDK rlibs, not a stable Rust ABI or
safe interchange between toolchains. Do not distribute these intermediate files.

The separate [native experiment](native-rlib.json) uses **no IPC**. A new
Cargo build prepared `image` and bundled `rusqlite` in 20.40 s. It copied 30
local compiler artifacts (65,900,368 bytes) into a separate lookup directory.
Both Cargo and `rustc --extern` then built an edited program that resized a
PNG and checked the pixel length with a parameterized SQLite query. After one
warmup pair, six alternating pairs gave median edit times of 330 ms (Cargo)
and 227 ms (rustc). Both reuse work. The direct route still requires the
exact compiler, flags, dependency closure and native linker environment; it
is a local experiment, not an alternative distribution format.

## Reproduce from the checkout

```sh
cargo build --offline --locked -p prebind-builder
cli="$PWD/target/debug/prebind-builder"
"$cli" build --manifest-path examples/portable/Cargo.toml --bin prebind-exported-math
# Set MATH_EXE and PIN from your own reviewed build output.
bun tooling/bench/iteration.ts "$cli" "$MATH_EXE" "$PIN"
# Use the newly generated target/iteration-XXXXXX project, not an external tree.
bun tooling/bench/rlib.ts "$ITERATION_PROJECT" "$MATH_EXE" "$PIN"
bun tooling/bench/native-rlib.ts
"$cli" bench startup "$MATH_EXE" "$PIN"
xvfb-run -a bun tooling/bench/desktop.ts "$cli"
# DESKTOP_PROJECT is the parent target/desktop-XXXXXX from the preceding run.
xvfb-run -a bun tooling/bench/footprint.ts "$DESKTOP_PROJECT"
# Use a trusted exported SDK and a catalog containing the sqlite alias.
bun tooling/bench/watch.ts "$SDK/bin/cargo-link" "$CATALOG" "$CATALOG_PIN"
```

Requires Rustup, Bun, Forge, the offline dependencies and Linux development
libraries for the direct build and provider preparation. Use the actual Cargo
target directory if overridden. Disposable builds stay under `target/`.
