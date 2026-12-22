# Archive: V1 native ABI vs. linked Rust vs. N-API + JavaScript

Historical only. Commands below refer to commit `a9fc164`. For the current
process transport, see [the typed measurements](typed.md).

The v1 consumer passed the local performance gate: its median was lower
than Bun calling the napi-rs binding in each of six matched runs for every
case. This is a comparison of these APIs and workloads, **not** evidence
that every native binding beats Node-API or that dynamic calls are free.

## Linux release capture

Median of six run medians, nanoseconds per operation or full batch. The
last column is the JS time divided by the precompiled Rust time.

| Operation | Direct Rust | Precompiled Rust | Bun + napi-rs | Ratio |
|---|---:|---:|---:|---:|
| Single owned basename | 46.09 | 63.32 | 392.94 | 6.21x |
| 1 owned name in a vector | 56.21 | 73.42 | 622.26 | 8.47x |
| 16 owned names | 728.38 | 1008.95 | 4105.80 | 4.07x |
| 256 owned names | 16603.70 | 20776.19 | 66411.65 | 3.20x |
| Read 64 B | 360.46 | 365.20 | 1706.28 | 4.67x |
| Read 4 KiB | 406.95 | 410.85 | 1854.81 | 4.51x |
| Read 64 KiB | 2256.16 | 2065.82 | 3837.89 | 1.86x |

Prefer linked Rust when it is available for intensive path loops. The
precompiled consumer calls the native symbol once per item and allocates
caller-owned output, while napi-rs receives a whole array in one batch.
The 16-path dynamic batch took about 39% longer than linked Rust. File
reads use a borrowed, already-open file and reusable buffer. Linux uses
`rustix::io::pread` in the provider versus `FileExt::read_at` directly;
noise and this implementation difference make the 64 KiB result unsuitable
for claiming that dynamic dispatch itself speeds up reads.

The comparison excludes startup, hashing, symbol lookup, file opening,
cold storage, JSON and build time. It does not time every catalog method.
Each run uses fresh executables and warm loops. The six runs rotate through
all six orders. Rust uses 30 timed loop averages after warmup, Bun 24.
Inputs are repeated ASCII `work/data/{i}/file-{i}.txt` paths and synthetic
files at offset zero. Returned values or bytes are checked outside timing.
See `precompiled/*.csv` for raw counts and durations and
`precompiled/sha256.txt` for the tested artifact pin.

Machine: AMD BC-250, Linux x86_64 glibc 2.44, Rust 1.100.1, Bun 1.4.4,
napi 3.16.3. One machine, no CPU pinning or statistical equivalence claim.

## Reproduce

Only use a trusted local build in a private directory. Supply its explicit
path and independently authorized digest. The output directory must be new.

```sh
cargo run --locked -j2 -p prebind-builder -- build
cargo build --locked --release -j2 --example direct
cargo build --locked --release -j2 -p prebind-demo --bin benchmark
bun tooling/napi/build.ts
bun tooling/bench/precompiled.ts results/new-capture PATH SHA256
```

The script expects the default `target/` tree. To recompute from the frozen
CSV files without compiling, loading a library, or starting a benchmark:

```sh
bun tooling/bench/precompiled.ts
```

## Compatibility evidence

| Target | Evidence |
|---|---|
| x86_64-unknown-linux-gnu | Built and ran the consumer, all 24 ordinary operations and the separate borrowed-file read. Also ran a Rust 1.99.1 provider against the Rust 1.100.1 consumer. |
| x86_64-pc-windows-gnu | Cross-built the DLL and consumer, exercised conformance under Wine. Not native Windows evidence. |
| x86_64-pc-windows-msvc | Compile check, not linked or run locally. |
| x86_64-unknown-linux-musl | Dynamic-CRT compile check, not run. |

An isolated, empty-target, offline Linux build of `prebind-demo` with only
`link-abi`, `prebind-macros`, and `link-consumer` as local dependencies passed
conformance against the separately staged provider. This establishes that
the client can omit the implementation sources; it does not measure hosted
CI savings. Other CPU/OS combinations have not been validated for v1.
The native GitHub Actions matrix has not been run in this local session.
