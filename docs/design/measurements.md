# Measurement index

[SDK CI budgets](../../results/sdk/README.md) cover opt-in mux compilation,
matched Standard/Lite clients and regression checks. [Bulk IPC](../guides/bulk.md#local-control)
compares a chunked round trip with sealed Linux input.

[Rust optimization results](../../results/optimization/README.md) cover
Standard versus Lite builds, allocation counts, batch latency, image
pipelines, Studio and module replacement. `cargo prebind bench --help` lists
the Rust capture and regression commands. These **run** local workloads,
unlike the older no-argument report command.

[Prebind Studio](../../results/studio.md) compares matched consumer builds,
compiler logs, edits and release-mode previews for the Rust workbench.

Use [protocol 2](../../results/protocol.md) for current reports, raw samples,
host, workloads, counts and commands. `cargo prebind bench` **reads** stored
samples; use the capture commands for new timings. For experiments use a
fresh destination, serial jobs and a trusted, separately pinned build.

## Primary measures for the Rust-first roadmap

- **Consumer build time:** compare matched source-linked and generated-client
  builds with cold and warm caches. Show the dependency graph and build logs
  proving that the process consumer neither depends on nor builds the engines.
  Record the provider build, staging, and verification separately.
- **Time-to-edit:** measure from an application edit to visible behavior,
  separating consumer-only edits from provider rebuild and reload.
- **Runtime latency:** report p50 and p95 for representative calls and batches,
  separating startup and first call from steady state. Record workloads, cache
  state, toolchain, and test resources so the comparison is reproducible.

See the [roadmap measurement gate](../design/roadmap.md#p1-rust-integration-and-iteration).

## Historical controls

The original boundary experiment hypothesized under 5 ns for a direct control,
under 50 ns for an in-process native call, and under 5 us median / 15 us p95
for IPC. These are historical targets, not current product gates or service
guarantees. At 60 frames/s, a 16.7 ms frame budget means
1,000 sequential calls at 13.4 us each would consume about 80% of a frame
before useful work. Prefer one batched command. The 1 MiB limit is for wire
frames, not an executable size budget. No production call frequency, release
cadence or binary-size budget has been established.

[Protocol 1 WebView builds and reloads](../../results/typed.md) are historical
controls. One cold pair is not evidence for a repeatable CI speedup. Reuse of
the provider removes the engines from the app's dependency graph, but does
not make building, authorizing, distributing and verifying the provider free.
Do not infer hosted runner or queue time, Windows latency or total CI cost
from these Linux captures. Provider downloads were not performed.
