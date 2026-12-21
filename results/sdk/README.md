# SDK cost after the project and transport changes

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
cargo link bench compile > target/build-cost.json
cargo link bench runtime "$MATH_EXE" "$MATH_PIN" > target/runtime-cost.json
cargo link bench gate target/build-cost.json target/runtime-cost.json
```

The Linux CI gate checks counts and recomputes percentiles from raw
samples. It requires a lower fresh-build median for Lite on the same runner
and caps Cargo compilation entries at 18 Lite / 31 standard. It rejects
even one allocation on a warmed no-op, scalar or reusable string path, more
than two allocations on owned strings and batches, or any reallocation.
These are client-only counters. Inspect the workflow summary for latency
changes; use `bench compare` with an explicit budget and same-machine
baseline for absolute comparisons. No universal latency threshold is assumed.
