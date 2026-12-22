# Link Studio: what moves out of the Rust app build?

With two already prepared providers, the IPC app finished a clean local dev
build in 20.02 s vs 60.75 s for direct Rust (medians of three pairs).
It won all three cold pairs but only two of three edit and warm pairs.
In release builds the direct app opened faster and delivered lower steady
latency. This is a trade-off, not a universal speedup.

## Consumer builds

AMD BC-250, x86_64-unknown-linux-gnu, rustc 1.100.1 (20ddd0171), Cargo
1.100.1, offline, locked, `-j2`, dev profile. Serial pairs: process first,
direct first, process first. Each build starts in a fresh target directory,
with Rust compiler wrappers disabled but cached crate sources and no attempt
to evict the OS file cache. Each warm build and CLI edit reuses its own
target. Both apps ran the same [smoke check](studio/smoke.json) after
each build. [Samples](studio/samples.csv) use nanoseconds.

| Local step | Direct | Process |
| --- | ---: | ---: |
| Clean build, seconds | 60.75 / 58.33 / 70.51 | 20.02 / 19.26 / 26.80 |
| Unchanged build, ms | 998 / 1003 / 924 | 505 / 748 / 4826 |
| Edit build + changed help output, ms | 895 / 889 / 894 | 684 / 667 / 1830 |
| Cargo `Compiling` lines per cold build | 139 | 46 |

The last IPC pair was noisy; no samples were discarded. Edit times sum
build and `--help` invocation, excluding a separate smoke check; this is
not frame latency. [Process](studio/1-process-cold.txt) and
[direct](studio/1-direct-cold.txt) compiler logs retain package names, not
unique dependency counts. All three process logs omit `prebind-codegen`,
`prebind-resources-provider`, `rusqlite`, `ureq`, `image` and `zlib-rs`.
Warm logs contain no compilations and edit logs only `link-studio`.

## Optimized runtime

The debug consumer uses optimized IPC providers, so **do not** rank engines
using the debug previews in `samples.csv`. The separate `*-release.csv`
captures use release apps in both modes. Each pair used the same order as
above and a smoke check before timing each new process. `open` includes the
worker, connection, schema and in-memory database setup, including digest
checks and child startup for IPC, not OS launch of the app. `first` is one
preview. After five warmups, 100 sequential previews per launch fetched
loopback JSON, resized the bundled 122-byte PNG to 192 x 144, compressed
and checked the bytes, and updated and queried SQLite. No GUI, external
network, live modules or disk database. A loopback accept retry can add
2 ms. Neither a microbenchmark nor a prediction for large images.

| Release measurement | Direct | Process |
| --- | ---: | ---: |
| Open, median of 3 | 0.77 ms | 14.00 ms |
| First preview, median of 3 | 4.63 ms | 4.80 ms |
| Preview p50 / p95 | 3.93 / 5.02 ms | 4.81 / 7.02 ms |
| Previews/s | 257 | 198 |
| App executable, bytes | 7,627,200 | 2,329,104 |

Percentiles use nearest ranks 150 and 285 of 300 pooled durations per
mode; throughput is 300 divided by their sum in seconds. Raw columns:
`metric,index,ns`. The app is smaller but the additional Studio and catalog
executables are 9,425,088 and 1,557,944 bytes. The Studio provider's
separate release build reported 2m40s once. No matched producer timings,
downloads, total CI savings, peak RSS, or Windows timings are inferred.
Build the provider once per trusted release, not on every consumer edit.

## Reproduce

Prepare `PREBIND_STUDIO_BINDINGS` and both provider path/pin pairs as in the
[app guide](../examples/studio/README.md). Captured Linux pins (identities,
not authorization):

```text
studio   0bc483da6e9bdddcb280b995b088ea07db93136aff40898dacdc22ec19b76c62
catalog  c9e67e6036b86f48badf732624ff0c75fb4f17065939621dc19be253ea2c50bf
bindings 77f746c5b674e1e0a2d78930c6e8f3d69e88ac1cad1b67265fd380ffc7cb146b
```

From the root, use a new capture directory. The [Rust driver](../tooling/bench/studio.rs)
uses scratch copies under `target/` and leaves build outputs there.

```sh
rustc --edition 2021 tooling/bench/studio.rs -o target/bench-studio
target/bench-studio target/new-studio
cargo build --locked --offline --release -j2 --manifest-path examples/studio/Cargo.toml --target-dir target/studio-optimized-process
cargo build --locked --offline --release -j2 --manifest-path examples/studio/Cargo.toml --features direct --target-dir target/studio-optimized-direct
for i in 1 2 3; do
  order="process direct"
  if [ "$i" = 2 ]; then order="direct process"; fi
  for mode in $order; do
    exe="target/studio-optimized-$mode/release/link-studio"
    "$exe" --smoke | cmp - target/new-studio/smoke.json || exit 1
    "$exe" --timing > "target/new-studio/$i-$mode-release.csv" || exit 1
  done
done
```
