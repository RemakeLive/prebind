# Rust client and workbench measurements

On this Linux host, Lite roughly halved the time to build the generated
Math consumer from a fresh target. This is **not** the full desktop app.
The image pipeline reduced IPC round trips and isolated processing time;
it did not improve steady preview latency in the full Studio workload.

## Consumer compilation

Local AMD BC-250, x86_64-unknown-linux-gnu, rustc 1.100.1, Cargo 1.100.1.
Three sequential dev-profile pairs per configuration, first Lite, then
standard, then Lite first. Two jobs, cached registry, offline, locked,
distinct empty target directories. The generated source is prepared
before timing. Warm is an unchanged Cargo invocation; edit adds a public
constant to a temporary binding file and requires Cargo to compile the
consumer again. No prebind-builder or provider compilation in these numbers.
The harness includes `stats_alloc`. Medians, standard / Lite:

| Configuration | Fresh target (s) | Warm (ms) | Edit (ms) |
|---|---:|---:|---:|
| [Default, no wrapper](default.json) | 13.08 / 6.33 | 222 / 123 | 384 / 304 |
| [No debug info](lean.json) | 12.00 / 5.83 | 210 / 163 | 387 / 302 |
| [Request mold](mold.json) | 13.19 / 7.05 | 367 / 135 | 388 / 332 |
| [Request LLD](lld.json) | 12.61 / 5.88 | 242 / 127 | 436 / 300 |
| [Kache enabled](kache.json) | 1.49 / 2.08 | 292 / 641 | 1385 / 1223 |

Default builds logged 31 vs 21 Cargo compilation entries. The Lite
build rejects macro/codegen dependencies in the compile log. Removing
debug info reduced the Lite dev executable from 11,164,784 to 1,809,056
bytes. Linker flags request `-fuse-ld=`; LLD may already be the compiler
default. Local tools: mold 3.0.0, system LLD 23.1.7 and Kache 2.5.0.
Profile blocks were sequential, not randomized across configurations.
Kache's shared cache was not cleared: its **first** fresh-target pair
took 15.62 / 6.46 s. Don't interpret its medians as cold-cache speeds.
No wrapper or linker is enabled by default for these captures.

`sccache`, `cargo-chef` and Cranelift were not available for this run.
The first and third have opt-in driver modes; Cranelift requires a compatible
nightly and installed backend. `cargo-chef` is a container-layer tool, not
a compiler wrapper; no image builds or hosted CI costs are represented here.

## Runtime

[Math raw data](runtime.json): three release launches per client, same
authorized Math executable as the [allocation baseline](../client/README.md).
Each steady case uses 20 warmups then 301 samples per launch, nearest-rank
percentiles on 903 values. Times include client-side instrumentation and
child IPC. Both clients recorded zero allocator calls on the no-op,
scalar and reusable string paths after warmup. Linux `/proc/self/status`
VmHWM medians were 3,567,616 / 3,555,328 bytes for the clients alone.

| Case | Standard p50 / p95 (us) | Lite p50 / p95 (us) |
|---|---:|---:|
| No-op | 16.83 / 37.14 | 14.67 / 31.95 |
| Add | 17.70 / 29.68 | 14.14 / 26.84 |
| Batch of 16 additions | 21.12 / 39.31 | 15.26 / 25.29 |
| Batch of 256 additions | 57.27 / 117.08 | 39.89 / 58.42 |
| Borrowed 64 KiB echo into existing string | 166.62 / 594.75 | 150.60 / 296.67 |

[Isolated image comparison](image.json): 300 interleaved matched pairs,
three Lite sessions against the same release Workbench provider, five warmup
pairs per session. Every pair checks the same PNG and gzip bytes. The
six-call path loads, resizes, encodes, closes, compresses and decompresses;
the single-call path performs the same work and integrity check inside the
provider. p50 / p95: **0.943 / 1.443 ms** separately vs **0.843 / 1.316 ms**
in the pipeline. No HTTP, SQLite or window in this control.

Full [Studio](studio.json) and [composed Studio](pipeline.json) ran in
separate blocks. Three direct/IPC release pairs per block, same fixture
and smoke output, five warmups then 100 previews per launch. As in the
[original measurement](../studio.md), includes the loopback fixture's 2 ms
accept retry and in-memory SQLite. Both IPC paths used the Workbench
executable. The split path also used the original Catalog executable.

| Configuration | Open p50 (ms) | Preview p50 / p95 (ms) |
|---|---:|---:|
| Split direct | 0.57 | 3.50 / 3.95 |
| Split IPC | 14.04 | 3.86 / 4.26 |
| Composed direct | 0.61 | 3.57 / 4.13 |
| Composed IPC | 11.03 | 3.93 / 5.02 |

[Reload](reload.json): one v1 to v2 counter migration in 25.56 ms and
20 more v2 replacements at 24.33 / 27.39 ms p50 / p95. Includes verifying
the replacement and querying the restored view. Excludes compilation,
watcher debounce, and GUI rendering.

## Reproduce and compare

From a trusted checkout, prepare the [Math](../../docs/guides/portable.md),
[Workbench](../../docs/guides/recipes.md), [Catalog](../../examples/studio/README.md)
and [counter](../../docs/concepts/modules-and-live-dev.md) binaries and independently review their
paths and pins. Cache the standalone Cargo dependencies first, including
`stats_alloc` for the benchmark consumer. The Rust drivers create temporary
builds in `target/` and use no network. Run serially:

```sh
mkdir -p target
cargo prebind bench --help
cargo prebind bench compile > target/compile.json
cargo prebind bench compile lean > target/lean.json
# Other compile choices: mold, lld, kache, sccache, cranelift.
cargo prebind bench runtime "$MATH_EXE" "$MATH_PIN" > target/runtime.json
# memory and transport are filtered runs of the same Math benchmark.
cargo prebind bench memory "$MATH_EXE" "$MATH_PIN" > target/memory.json
cargo prebind bench transport "$MATH_EXE" "$MATH_PIN" > target/transport.json
cargo prebind bench image "$PREBIND_STUDIO_PROVIDER" "$PREBIND_STUDIO_PIN" > target/image.json
cargo prebind bench pipeline "$PREBIND_STUDIO_PROVIDER" "$PREBIND_STUDIO_PIN" > target/pipeline.json
# Export PREBIND_STUDIO_{PROVIDER,PIN} and PREBIND_CATALOG_{PROVIDER,PIN} for split Studio.
cargo prebind bench studio > target/studio.json
cargo prebind bench reload "$V1" "$PIN1" "$V2" "$PIN2" > target/reload.json
cargo prebind bench compare results/optimization/default.json target/compile.json 15
```

`compare` fails on missing metrics, incompatible suite/target/profile,
or a reported p50 or p95 more than the supplied whole percent above its
baseline. Values are lower-is-better; zero baselines permit no increase.
Use trusted reports from equivalent hardware, tools, providers and workloads;
the driver cannot infer those conditions. Three build samples make p95
the maximum, not a robust tail estimate. The 15% example is not a CI policy.
`*_ns` and `.ns` are nanoseconds. Raw arrays are per metric in capture order.

Linux provider identities for reproduction, **not authorization**:

```text
Math       e8a3cac47d12dba6171714527fb017556fd8777b50b91dac0e900dd2cc8ce4ed
Workbench  fe09cd3428b283b92cd39d48d6bc017a3251d5f8561a9979c51883528a093e9b
Catalog    c9e67e6036b86f48badf732624ff0c75fb4f17065939621dc19be253ea2c50bf
live-v1    256b0a59be7a99d53d08b9d8a370d5162a89b66444185501173104016f2e9536
live-v2    01553c147244837434769f5b0a05f917d956e96da20251752c7521b4e8473e2a
```
