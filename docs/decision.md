# Deployment decision

1. **Trusted, frequent tiny calls: use direct Rust.** The sample native
   bridge is useful for compatibility experiments but misses the 50 ns
   budget. Do not use it as an automatic performance fallback.
2. **Precompiled engines: use a pinned, persistent process** for trusted
   providers and coarse operations. Batching and keeping handles resident
   reduce crossings. The IPC no-op misses its latency budget, so avoid a
   separate request for every scalar, regex test or pixel.
3. **Third-party code without OS trust: no-go for native or ordinary IPC.**
   The [import-free component](component.md) is a candidate for pure workloads;
   do not generalize that to arbitrary provider binaries.

The decision is local to this experiment. No upstream migration or hosted
CI savings are assumed. The next performance experiment is to reuse
validated dispatch metadata for stateless native services and measure it
against the [same probe](../results/protocol.md), without removing checks.
See [prior art](prior-art.md), [trust assumptions](threat-model.md) and
[measurement limitations](measurements.md).
