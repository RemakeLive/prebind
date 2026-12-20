# Rust consumer vs. Node-API + JavaScript

The product is a Cargo library. The reference is a JS caller on Bun invoking
the same Rust operations through napi-rs. The gate requires a lower Rust
median in **every pair** for each of seven equivalent-output cases. `std`
is a second, independent control, not part of the pass criterion.

## Release results

Linux x86_64 glibc 2.44, AMD BC-250, Rust 1.100.1, Bun 1.4.4, napi 3.16.3.
Median of four run medians, nanoseconds per complete operation or batch.
Each row passed 4/4 pairs. Ratios are Node-API + JS time / Rust time.

| Operation | Direct std | Rust library | Node-API + JS | Ratio |
|---|---:|---:|---:|---:|
| One basename, owned | 52.88 | 63.22 | 452.97 | 7.16x |
| Array of 1 owned name | 77.63 | 70.54 | 711.86 | 10.09x |
| 16 owned names | 731.46 | 731.97 | 5239.18 | 7.16x |
| 256 owned names | 21474.54 | 20065.62 | 74088.35 | 3.69x |
| Read 64 B | 382.46 | 372.92 | 2078.55 | 5.57x |
| Read 4 KiB | 456.89 | 445.35 | 2515.32 | 5.65x |
| Read 64 KiB | 2637.69 | 2726.62 | 5350.07 | 1.96x |

Rust's preferred borrowed `basename` measured 24.40 ns vs. 23.74 ns using
`Path::file_name`. Visiting 16 borrowed names took 373.28 ns vs. 374.00 ns.
These do not compete against JS in the gate because they have different
ownership semantics. The owned single-name case explicitly copies to a Rust
String in both Rust implementations and was 19.6% slower than std in this
capture. There is no blanket claim of zero overhead.

`direct/` preserves the first capture without `#[inline]` on `basenames`;
`inline/` is the final build. The owned 16/256 ratios to std changed from
1.156/1.138 to 1.001/0.934. Host timing varied substantially between captures
(including the controls); do not attribute the entire change to inlining.
Both builds beat the JS reference in all pairs.

## Method and scope

Each pair starts fresh executables, alternating Rust-first and JS-first.
Both use matching ASCII paths and output checks, or warm offset-zero reads
on synthetic temporary files with preallocated buffers. Rust uses one warmup
per mode then 30 rounds alternating std and library. Bun warms once and
rotates modes over 24 rounds. Each sample is elapsed loop time / call count.
The CSVs include the loop counts. Excludes compilation, runtime and file
startup, JSON, disk-cold reads and queueing. JS results include JS call and
conversion costs, the wrapper's buffer checks, and runtime effects; this
does not isolate the cost of the ABI or imply superiority to every napi-rs
program. No performance measurement on non-x86 targets.

Rust-only use needs no Bun. `#![forbid(unsafe_code)]` applies to this crate,
not `std`, optional dependencies or the comparison binding. Borrow checking
rules out dangling names and overlapping active mutable buffers in safe
callers; compile-fail doctests exercise both. That removes a class of
cross-runtime lifetime obligations, not proof of general superiority or
isolation. A compiled application links the Rust code normally; no stable
independent binary ABI is promised.

```sh
# Recompute the table without running native code.
bun tooling/bench/baseline.ts results/inline
# Build both endpoints and capture a fresh comparison in an unused directory.
CARGO_TARGET_DIR="$PWD/target" cargo build --locked --release --example direct -j2
bun tooling/napi/build.ts
bun tooling/bench/baseline.ts results/new-run --run
```
