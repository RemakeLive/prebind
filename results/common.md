# Archive: common libraries over JSON (protocol 1)

For [protocol 2](protocol.md), run `bun run bench:common`. The older measurements
below used the previous transport. Protocol 1 providers cannot be loaded by
the protocol 2 runtime. The stored CSVs can still be inspected offline.

The question here is whether a complete Rust binding call matches a familiar
JavaScript API. `path` and `fs` remain [separate controls](direct.md). These
results use Bun 1.4.4's implementations of `node:crypto`, `node:zlib` and
`Buffer`, **not** the Node.js executable or a napi-rs addon. Linux x86_64 GNU,
AMD BC-250, Rust 1.100.1 release, one machine, no CPU pinning.

## Results

The generated direct client has a lower median in 15/21 cases, winning all
four pairs in 13. The independently built provider wins 2/21 cases, both in
all four pairs. These counts include six batch workloads. They do not mean
that an arbitrary library is faster. Direct callers compile `prebind-common`;
IPC users need only the SDK and interface but pay transport costs.

Microseconds per complete operation or batch, lower is better. Input size
for decode and gunzip is the size of the original **unencoded** data.

| Operation | Bytes | Bun | Rust direct | Rust IPC |
|---|---:|---:|---:|---:|
| SHA-256 | 64 | 0.500 | 0.137 | 21.22 |
| Base64 encode | 64 | 0.154 | 0.055 | 19.50 |
| Base64 decode | 64 | 0.333 | 0.056 | 21.31 |
| gzip | 64 | 15.54 | 5.88 | 32.17 |
| gunzip | 64 | 6.52 | 1.76 | 24.20 |
| SHA-256 | 4,096 | 3.03 | 3.04 | 32.41 |
| Base64 encode | 4,096 | 1.56 | 0.92 | 33.94 |
| Base64 decode | 4,096 | 1.68 | 1.27 | 40.14 |
| gzip | 4,096 | 25.02 | 22.30 | 61.08 |
| gunzip | 4,096 | 8.61 | 7.84 | 38.74 |
| SHA-256 | 65,536 | 43.98 | 47.49 | 316.57 |
| Base64 encode | 65,536 | 23.25 | 26.52 | 468.40 |
| Base64 decode | 65,536 | 15.36 | 31.58 | 441.82 |
| gzip | 65,536 | 255.70 | 326.19 | 633.51 |
| gunzip | 65,536 | 60.08 | 88.08 | 387.20 |
| 64 hashes, list of 64-byte records | 4,096 | 19.85 | 10.92 | 78.01 |
| 64 hashes, packed 64-byte records | 4,096 | 23.74 | 7.36 | 38.75 |
| 256 hashes, packed 16-byte records | 4,096 | 99.87 | 19.55 | 62.48 |
| 1,024 hashes, list of 64-byte records | 65,536 | 404.39 | 168.05 | 1,150.72 |
| 1,024 hashes, packed 64-byte records | 65,536 | 452.90 | 119.49 | 518.54 |
| 4,096 hashes, packed 16-byte records | 65,536 | 1,815.09 | 317.06 | 1,301.25 |

Packing is appropriate when there are many independent records. A batch of
4,096 hashes is **not** a substitute for one hash over the whole input.
`sha256_batch` accepts a list and returns a list; `sha256_packed` accepts
contiguous fixed-width input and returns consecutive 32-byte outputs.
The JS packed case also starts from contiguous input and writes each digest
to a single output. All results are checked against the reference by value.

## Iterations

- [Original provider](common-decimal/) at `313e145`: 0/15 wins. The client
  and provider materialized each byte as a number in a JSON array. The old
  endpoint took 9.07 ms for one 64 KiB SHA-256 request.
- [Compact bytes](common/): Base64 strings with strict validation replace
  number arrays for `Bytes`. The catalog also switched Base64 and compression
  engines. The first compact implementation measured 303 us for that SHA-256
  request. Packed 64-byte records at 64 KiB won three pairs, but only one
  in the next capture. Treat this as inconclusive rather than a stable win.
- [Reused compressor](common-reuse/): each client resets a lazily allocated
  gzip compressor for a new independent stream. Direct 4 KiB gzip went from
  30.74 to 22.30 us between captures. We also added 16-byte packed records
  to probe the effect of record count at fixed input size. The 64 KiB
  single SHA-256 call measured 317 us, about 29x faster than the decimal
  transport but still 7.2x slower than Bun. These are sequential iterations,
  not randomized comparisons across commits. In particular, the direct 64 KiB
  Base64 and gunzip results varied substantially across captures.

## Reproduce

```sh
# From the repository root. Read captures without rebuilding.
bun tooling/bench/common.ts results/common-reuse
bun tooling/bench/common.ts results/common
bun tooling/bench/common.ts results/common-decimal

# Fresh run of today's implementation, not a reproduction of the old transport.
cargo prebind-build
cargo build --locked --release -j2 --manifest-path tooling/bench/common/Cargo.toml --target-dir tooling/bench/common/target
bun tooling/bench/common.ts results/common-new PATH SHA256
```

Each capture keeps the provider digest in `pin.txt`. The harness
links the local implementation for its direct arm; the IPC arm always calls
the separately launched executable. The standalone imported consumer is
the check for build isolation, not the timing harness.

Four serial pairs with alternating order (IPC, Bun, direct; then reverse).
Each engine runs a warmup loop then nine timed loops per case. The reported
number is the median of four run medians of elapsed time divided by calls.
CSV files retain loop counts. Input is deterministic truncated JSON-lines
text, not random binary. Both sides start with existing input. Rust clones
owned arguments inside timing; JS reuses its buffers. Both produce owned
outputs. SHA-256 uses `sha2` or `createHash`, gzip uses level 6 and each
stream is decoded by the other implementation before the run is accepted.
Compressed sizes need not match. Gunzip uses the same Bun-produced member
and output limit. The benchmark excludes startup, verification, disk I/O,
fixture generation and correctness checks. No result caching.
