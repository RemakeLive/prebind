# Typed calls versus JSON

Local release capture, Linux x86_64 glibc 2.44, AMD BC-250, Rust 1.100.1,
Bun 1.4.4. `jzon-rs` Mode A (strict), commit
`af8269a0537406f690146b6c19ee08ad61ca60c2`, versus `serde_json` 1.0.157
with serde 1.0.228 derives. The latter two are development dependencies.
These measurements do not compare against every serde format.

## Path

Median nanoseconds per batch, lower is better. Compare columns within a
runtime, not across runtimes.

| Paths | Rust typed | Rust jzon | Rust serde_json | Bun single calls | Bun typed array | Bun jzon round trip |
| ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| 1 | 60.1 | 222.7 | 229.1 | 428.8 | 612.5 | 1144.4 |
| 16 | 809.6 | 2307.7 | 2326.7 | 6528.9 | 4201.9 | 5448.0 |
| 256 | 18307.1 | 39956.3 | 38179.1 | 106909.3 | 72026.2 | 78335.4 |

Rust typed calls start with an existing slice of strings. Both JSON paths
start with the same pre-encoded input, decode owned strings, run the same
`basenames` function, and encode the same output. Output equality is checked
before timing. Small differences between JSON implementations are not
evidence of a universal winner; jzon was slower at 256 paths.

Bun starts with an array of strings and ends with an array of names. Singles
use one call per item. Typed batches use one Node-API call and still convert
strings and arrays. JSON timing includes JavaScript stringify and parse plus
the native jzon call. Use one `basename` for a single item and `basenames` for
batches. Reserve JSON for callers that need a text interface. The workload
uses repeated ASCII paths `work/data/{i}/file-{i}.txt`, not arbitrary JSON.

## File reads

Warm synchronous reads at offset zero on an open synthetic temporary file,
with a reused buffer. Median ns per call; excludes open, close and cold I/O.

| Bytes | Bun readSync | Reader.readInto |
| ---: | ---: | ---: |
| 64 | 534.1 | 1814.6 |
| 4096 | 580.9 | 2062.8 |
| 65536 | 2325.1 | 4689.6 |

The addon is slower in all three cases. It crosses Node-API, checks the
backing store before mutable access, and handles a bigint offset. This test
does not isolate those costs. Prefer Bun's own read for a simple JS read.
If the next operation is Rust computation, measure a fused read and compute
call before adopting this boundary. Do not drop buffer checks to win a timing.

## Reproduction

From the repository root:

```sh
bun tooling/napi/build.ts
cargo build --locked --release --features json --example compare -j2
target/release/examples/compare > results/rust.csv
bun tooling/bench/bench.ts > results/bun.csv
bun tooling/bench/report.ts
```

`bun tooling/bench/report.ts` alone reads both captured CSVs. One untimed-for-reporting
warmup round, then 24 rounds with cyclic rotation. Each Rust loop performs
`floor(24000 / size)` batches; Bun uses `floor(12000 / size)`. Read loops
perform 4000 calls (1000 for 64 KiB). The report gives the median and
nearest-rank p95 of loop averages, not per-call tail latency. No CPU pinning,
confidence intervals, or cross-machine claims. Only x86_64 glibc was run;
AArch64 GNU, i686 GNU and x86_64 musl (dynamic CRT) passed compile checks
only. Runtime availability and native linking remain target specific.
