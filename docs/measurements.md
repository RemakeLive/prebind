# Measurement index

Use [protocol 2](../results/protocol.md) for current reports, raw samples,
host, workloads, counts and commands. `cargo link bench` **reads** stored
samples; use the capture commands for new timings. For experiments use a
fresh destination, serial jobs and a trusted, separately pinned build.

The hypotheses were under 5 ns for a direct control, under 50 ns for an
in-process native call and under 5 us median / 15 us p95 for IPC. These are
not service-level guarantees. At 60 frames/s, a 16.7 ms frame budget means
1,000 sequential calls at 13.4 us each would consume about 80% of a frame
before useful work. Prefer one batched command. The 1 MiB limit is for wire
frames, not an executable size budget. No production call frequency, release
cadence or binary-size budget has been established.

[Protocol 1 WebView builds and reloads](../results/typed.md) are historical
controls. One cold pair is not evidence for a repeatable CI speedup. Reuse of
the provider removes the engines from the app's dependency graph, but does
not make building, authorizing, distributing and verifying the provider free.
Do not infer hosted runner or queue time, Windows latency or total CI cost
from these Linux captures. Provider downloads were not performed.
