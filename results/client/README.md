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
cargo link export examples/portable/src/math.rs Math 1.0.0 > target/math.json
cargo link generate target/math.json > target/math.rs
export LINK_MATH_RS="$PWD/target/math.rs"
export RUSTC_WRAPPER='' CARGO_TARGET_DIR="$PWD/target/profile-before"
cargo build --offline --locked --timings -j2 --release --manifest-path tooling/bench/client/Cargo.toml
# Use the reviewed executable and pin from the Math example.
for i in 1 2 3; do
  "$CARGO_TARGET_DIR/release/link-client-profile" "$EXE" "$PIN" > "target/before-$i.csv"
done
```
