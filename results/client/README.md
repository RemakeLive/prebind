# Math client baseline

`cef889a`, AMD BC-250 Linux x86_64 GNU, Rust 1.100.1, pinned Math
`e8a3cac47d12dba6171714527fb017556fd8777b50b91dac0e900dd2cc8ce4ed`.
Release, serial launches, two build jobs, compiler wrapper disabled.
One empty target build took 17.23 s with a cached registry. Cargo timings
reported 3.9 s for link, 3.2 s for syn, 2.8 s for serde_derive and 2.8 s
for serde_json (overlapping, not additive).

`before-*.csv` are three fresh client launches. Each case warms up for 20
calls, then captures 301 calls including input ownership and dropping the
result. `stats_alloc` counts Rust system allocator activity in the whole
client, including the I/O thread, **not** the child. Instrumentation has
overhead. Requested bytes are the allocator's `bytes_allocated` counter,
not RSS. Batch sizes are records per call. No-op and scalar each used two
allocations and one reallocation, the 64 KiB string used four and three.

```sh
mkdir -p target
cargo prebind export examples/portable/src/math.rs Math 1.0.0 > target/math.json
cargo prebind generate target/math.json > target/math.rs
export PREBIND_MATH_RS="$PWD/target/math.rs"
export RUSTC_WRAPPER='' CARGO_TARGET_DIR="$PWD/target/profile-before"
cargo build --offline --locked --timings -j2 --release --manifest-path tooling/bench/client/Cargo.toml
# Use the reviewed executable and pin from the Math example.
for i in 1 2 3; do
  "$CARGO_TARGET_DIR/release/prebind-client-profile" "$EXE" "$PIN" > "target/before-$i.csv"
done
```

## Reuse and AOT

`standard-*` and `lite-*` used the same pinned server and original input,
alternating the first client across three pairs after `d7a5b72`. Each mode
has 903 steady calls per case. `into64k` uses a borrowed string and reserved
output. It and both scalar controls recorded **zero client allocations
and reallocations** with either SDK. Owned `text64k` retains two allocations
(input clone and output), without reallocations. This is not zero-copy IPC.

The standard and Lite release builds took 17.34 and 8.62 s respectively
on one fresh target each. This one pair is diagnostic, not a general ratio.
The initial Lite decoder reallocated twice for 16 results and six times for
256. `reserved-*` is a follow-up using exact reservation after validating
array length and allocation budget. None of its 1,806 batches reallocated.
Each still allocates the input and output vectors.

Use the commands above for standard, or substitute `generate target/math.json
--lite`, `tooling/bench/client-lite/Cargo.toml`, a fresh target directory,
and `prebind-client-profile-lite` for the optimized client. Use the benchmark
from `e511733` for the original baseline (no `*_into`).
