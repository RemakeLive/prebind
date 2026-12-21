# Cargo, Forge and the desktop consumer

Linux x86-64, rustc 1.100.1, [0xtlt/forge](https://github.com/0xtlt/forge)
v0.2.3. These are local wall-clock observations, not CI thresholds. Other builds
ran on this machine during sampling. Fresh means a new target directory, not
an empty OS page cache or registry. The Rust compiler wrapper was disabled.

## Does Forge speed up an edit?

For the Micro Math client, yes in this capture. For the desktop workload,
**no measurable edit advantage**. Keep Cargo as the default. Compare your own
project before adopting `cargo link dev --forge`. The strict Forge flag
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
The strict Forge Micro unit-test run also passed all 11 tests:
`forge test --offline --locked --no-llvm-fallback -p link-lite --no-default-features --features micro -j2`.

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

## Reproduce from the checkout

```sh
cargo build --offline --locked -p link-builder
cli="$PWD/target/debug/link-builder"
"$cli" build --manifest-path examples/portable/Cargo.toml --bin link-exported-math
# Set MATH_EXE and PIN from your own reviewed build output.
bun tooling/bench/iteration.ts "$cli" "$MATH_EXE" "$PIN"
# Use the newly generated target/iteration-XXXXXX project, not an external tree.
bun tooling/bench/rlib.ts "$ITERATION_PROJECT" "$MATH_EXE" "$PIN"
"$cli" bench startup "$MATH_EXE" "$PIN"
xvfb-run -a bun tooling/bench/desktop.ts "$cli"
# DESKTOP_PROJECT is the parent target/desktop-XXXXXX from the preceding run.
xvfb-run -a bun tooling/bench/footprint.ts "$DESKTOP_PROJECT"
```

Requires Rustup, Bun, Forge, the offline dependencies and Linux development
libraries for the direct build and provider preparation. Use the actual Cargo
target directory if overridden. Disposable builds stay under `target/`.
