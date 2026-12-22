# Protocol 2 measurements

Linux x86_64 GNU, AMD BC-250, Rust 1.100.1 release and Bun 1.4.4. All measurements
are local and serial. Numbers are not Windows results. Standalone consumers
do not have to compile the provider; the measurement harnesses intentionally
include the implementations they compare.

## What a call costs

Same `Probe` trait on all four paths. Median / p95 in microseconds per call:

| Case | Direct | Local dispatch | Native library | IPC |
|---|---:|---:|---:|---:|
| No-op | 0.0005 / 0.0008 | 0.201 / 0.211 | 0.608 / 0.640 | 13.416 / 23.122 |
| Increment u64 | 0.0018 / 0.0023 | 0.252 / 0.361 | 0.673 / 0.883 | 13.948 / 17.614 |
| Echo 64 B | 0.013 / 0.014 | 0.520 / 0.601 | 1.007 / 1.401 | 14.044 / 19.425 |
| Echo 4 KiB | 0.057 / 0.072 | 0.770 / 0.783 | 1.326 / 1.372 | 15.529 / 21.798 |
| Echo 64 KiB | 1.247 / 1.533 | 60.876 / 77.004 | 66.443 / 81.145 | 96.392 / 148.098 |
| 256 increments in one batch | 0.501 / 0.636 | 24.317 / 32.433 | 25.047 / 32.615 | 39.326 / 60.567 |

The 50 ns native and 5/15 us IPC no-op targets were **not met**. Native here
is the full stateless dispatch adapter, not a raw C function pointer timing.
IPC sustained 59,026 empty calls/s and 22,478 batches/s. A 256-item IPC
batch costs about 154 ns per increment at the median, but the caller waits
for the whole batch. Verified startup and resolution medians were 0.813 ms
native and 1.893 ms IPC, first calls 6.684 us and 28.352 us respectively.
Probe executable 941,304 bytes, shared library 735,344 bytes.
These sizes refer to the archived timing pins, not later rebuilds.

The separate [component conformance run](../docs/concepts/component.md) used a
21,601-byte import-free component. It is not part of the four-way latency
table. A Rust 1.100.1 host also exercised a Rust 1.99.1 native library
using the same protocol 2 SDK. A deliberate native abort killed its
disposable test host. The Windows GNU catalog ran under Wine and the
workspace was checked for MSVC; neither is native Windows runtime evidence.

### Component diagnostic (unoptimized host)

The [separate capture](component/) uses a release guest but **dev-profile
Wasmtime host**; do not rank it against the release table. The median of
three fresh hash/compile/instantiate/resolve runs was 628.28 ms; first no-op
73.81 us. The host's Bun-reported maxRSS values were 30,613,504, 30,224,384
and 30,162,944 bytes. Using the same 20 warmups and 501 samples per run,
no-op p50/p95 was 4.90/5.26 us and 256 increments took 1.57/2.14 ms per
batch. This adapter calls into the guest once per item. RSS was not captured
for the other engine runs.

```sh
# First build the import-free component as in docs/concepts/component.md.
cargo build --locked -j1 --manifest-path examples/component/host/Cargo.toml --target-dir target/components/host --example timing
bun tooling/bench/component.ts results/new-component target/components/host/debug/examples/timing COMPONENT PIN
bun tooling/bench/probe.ts results/new-component
```

Three fresh processes per mode, rotating order; 20 warmups then 501 timed
samples per case per process. Percentiles use pooled nearest ranks. Direct
calls are loop averages of 256 iterations for scalar/no-op, 16 otherwise;
other paths time individual calls. `black_box` prevents some optimizer
shortcuts but the direct no-op is an inlining control, not a useful operation.
Echo includes cloning the input, not allocation-free throughput. The timer
includes the checks and copies in each API. [Raw samples and pins](probe/).

## Common operations

Using the [same paired methodology](common.md), [binary results](common-binary/)
show a lower median than Node-compatible APIs **in Bun** in 16/21 cases for
direct Rust and 3/21 for the precompiled process. All four pairs agreed in
15 and 3 cases respectively. This is not a Node.js or N-API run.

| Workload at 64 KiB total | Bun (us) | Direct (us) | IPC (us) |
|---|---:|---:|---:|
| One SHA-256 | 44.06 | 47.87 | 99.33 |
| Base64 encoding | 23.40 | 25.76 | 187.69 |
| gzip level 6 | 256.38 | 318.89 | 372.32 |
| 1,024 independent hashes, packed | 473.05 | 121.50 | 189.89 |
| 4,096 independent hashes, packed | 1,770.57 | 323.36 | 515.88 |

The 64 KiB single-hash IPC time was 317 us in the earlier Base64 capture,
now 99 us. This is an across-run observation, not a simultaneous A/B test.
Batching independent messages changes the amount of useful work per crossing;
it cannot replace hashing a whole buffer. The binary path still validates
and copies data; it is not shared memory.

## Codec control

Median ns for encoding one byte vector and decoding to owned bytes, including
allocation. Twelve rotating loop averages, deterministic input, correctness
checked outside timing. `rkyv` uses validated access plus an owned copy.
Numbers exclude the runtime, schema and OS. [Raw sizes and times](probe/codecs.csv).

| Codec | 64 B | 4 KiB | 64 KiB | Encoded bytes at 64 KiB |
|---|---:|---:|---:|---:|
| bincode 1 | 30 | 129 | 2,597 | 65,544 |
| postcard | 122 | 191 | 2,714 | 65,539 |
| MessagePack | 122 | 191 | 2,822 | 65,541 |
| rkyv | 114 | 215 | 3,118 | 65,544 |
| bitcode | 227 | 550 | 5,267 | 65,543 |
| JSON decimal array | 1,342 | 68,570 | 1,052,770 | 233,985 |

MessagePack was chosen for its explicit binary markers, named fields and
interoperability, not because it won this microbenchmark. The JSON control is
a decimal array, not protocol 1's later Base64 string.

## Persistent resources

Four alternating paired runs, median of 48 loop averages per operation
after warmup. [Samples](resources/). With an existing in-memory database
and a fresh prepared statement per request, a one-row text query took
21.27 us via IPC and 3.86 us in `bun:sqlite`. A compiled regex on a constant
9-byte string took 16.50 us via IPC versus 4.6 ns in Bun; JS may specialize
the constant input. Prefer direct execution for either tiny operation.
Encoding an already resized and blurred resident PNG took 19.23 us; loading
the 32x24 fixture, resizing, blurring, encoding and closing took 105.08 us.
Those are different workloads, **not** a speedup against an image library.
The resource executable measured 9,250,816 bytes.

## Reproduce

Run from the repository root. Without arguments the reports read saved CSVs.
For new runs choose fresh directories. Use only trusted artifacts and independent
pins. The optional native command is specifically for the ABI-compatible
example built from this source, not arbitrary shared libraries.

```sh
bun tooling/bench/probe.ts
bun tooling/bench/resources.ts
bun tooling/bench/common.ts results/common-binary

cargo build --release --locked -j2 -p link-typed-example --bin link-probe
cargo build --release --locked -j2 -p prebind-native-example
cargo build --release --locked -j2 --manifest-path tooling/bench/probe/Cargo.toml --target-dir tooling/bench/probe/target --features prebind-native
bun tooling/bench/probe.ts results/new-probe EXE PIN --trust-native-probe LIBRARY LIBRARY_PIN
# Omit the last three arguments for a run without native loading.
cargo run --release --locked -j2 --manifest-path tooling/bench/codecs/Cargo.toml

cargo prebind-build
cargo build --release --locked -j2 --manifest-path tooling/bench/common/Cargo.toml --target-dir tooling/bench/common/target
bun tooling/bench/common.ts results/new-common CATALOG_PATH CATALOG_PIN
cargo prebind-build --manifest-path examples/resources/provider/Cargo.toml
cargo build --release --locked -j2 --manifest-path tooling/bench/resources/Cargo.toml --target-dir tooling/bench/resources/target
bun tooling/bench/resources.ts results/new-resources RESOURCE_PATH RESOURCE_PIN
```
