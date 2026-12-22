# SDK cost after the project and transport changes

## Link Micro follow-up

The optional `micro` backend landed in `6d1b5ac`. This is a **new matched
comparison** against the default Lite backend with the shared validator,
not a third hand-picked column from the earlier Standard/Lite runs. The
upstream provider executable, AOT source and allocator probe were unchanged.
Same machine and sampling procedure as below, alternating Micro first, Lite
first, then Micro first. No provider build or checkout setup in build timings.

| Median | Lite | Micro |
|---|---:|---:|
| Fresh dev build | 5.985 s | 2.226 s |
| No changes | 140 ms | 119 ms |
| Edit | 315 ms | 304 ms |
| Compiled entries including application and allocator probe | 18 | 4 |
| Release provider open and resolve | 2.13 ms | 7.87 ms |
| Scalar IPC | 13.57 us | 14.79 us |
| 256 additions | 35.55 us | 37.20 us |

Micro cut median fresh build time by 63% in this sample. It also took
longer to open the pinned provider. This benchmark does not isolate the
cost of the different hash and hello backends. Choose Micro for compile
cost, not as a promise of faster calls. The only normal dependency of the
Micro SDK itself was `hmac-sha256`; the benchmark adds `stats_alloc`.
See [raw builds](micro-build.json) and [runtime](micro-runtime.json).

```sh
cargo prebind bench compile micro > target/micro-build.json
cargo prebind bench runtime "$MATH_EXE" "$MATH_PIN" --micro > target/micro-runtime.json
cargo prebind bench gate target/micro-build.json target/micro-runtime.json
```

This gate checks the same allocation rules, a four-entry Micro build,
and the relative build median against Lite. `compile micro` also checks
the exact package names in the build log.

## Standard and Lite before Micro

Linux x86_64 GNU, AMD BC-250, Rust/Cargo 1.100.1. These are local
measurements, not hosted runner times. The [previous captures](../optimization/README.md)
use the same generated Math workload but predate the new SDK features.

The first pass at `fe2518f` compiled the multiplexed backend even in a
synchronous standard client ([build](compile-with-mux.json),
[runtime](runtime-with-mux.json)). After gating it behind `mux` at `f5e36ee`,
the standard dev binary went from 17,364,600 to 14,309,224 bytes.
The two passes were sequential, so timing differences between passes alone
are not evidence of causation. Neither client used the multiplexed transport.

| Final matched medians | Standard | Lite |
|---|---:|---:|
| Fresh build | 14.84 s | 6.90 s |
| Warm build | 214 ms | 159 ms |
| Edit | 415 ms | 341 ms |
| Cargo compilation entries | 31 | 18 |
| Dev executable | 14,309,224 B | 11,195,568 B |
| Release scalar IPC | 12.17 us | 14.69 us |
| Release batch of 256 | 45.74 us | 37.71 us |
| Release reusable 64 KiB string | 81.74 us | 104.33 us |

See [build samples](compile.json) and [runtime samples](runtime.json).
Three alternating pairs per capture, fresh Cargo targets, no wrapper, two
jobs, local cached dependencies. Consumer timings exclude generating the
bindings, building the CLI and preparing the release provider. Each steady
case has 20 warmups and 301 timed calls per launch. The same locally built
provider served both captures (SHA-256 for identification, not authorization:
`319d8cb139acc22cb0be4a3d63480557ce4ff6a336997d6924cc170b6faa9c47`).

```sh
cargo prebind bench compile > target/build-cost.json
cargo prebind bench runtime "$MATH_EXE" "$MATH_PIN" > target/runtime-cost.json
cargo prebind bench gate target/build-cost.json target/runtime-cost.json
```

The Linux CI gate checks counts and recomputes percentiles from raw
samples. It requires a lower fresh-build median for Lite on the same runner
and caps Cargo compilation entries at 18 Lite / 31 standard. It rejects
even one allocation on a warmed no-op, scalar or reusable string path, more
than two allocations on owned strings and batches, or any reallocation.
These are client-only counters. Inspect the workflow summary for latency
changes; use `bench compare` with an explicit budget and same-machine
baseline for absolute comparisons. No universal latency threshold is assumed.
