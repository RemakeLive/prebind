# Prebind documentation

## Getting started

- [quickstart](getting-started/quickstart.md) — create, run and package your first project in five minutes.
- [profiles](getting-started/profiles.md) — choosing between the standard, lite and micro SDK profiles.
- [ci](getting-started/ci.md) — using the setup-prebind action and caching in consumer-repo CI.

## Concepts

- [providers and contracts](concepts/providers-and-contracts.md) — what a provider is, how contracts bind.
- [pins and trust](concepts/pins-and-trust.md) — threat model, trust boundaries and verification.
- [runtime and isolation](concepts/runtime-and-isolation.md) — processes, deadlines and OS isolation.
- [resources](concepts/resources.md) — bounded resources, streaming and size limits.
- [streams](concepts/streams.md) — streaming values across the boundary.
- [versioning](concepts/versioning.md) — contract versions, compatibility and history.
- [modules and live dev](concepts/modules-and-live-dev.md) — generated modules and live Rust providers.
- [mux](concepts/mux.md) — multiplexing several providers over one session.
- [component](concepts/component.md) — the WebAssembly component probe.

## Guides

- [own providers](guides/own-providers.md) — how a repo defines, builds, pins, caches and consumes its own providers.
- [wrap](guides/wrap.md) — wrapping an existing crate as a provider.
- [packaging](guides/packaging.md) — relocatable verified application bundles.
- [native libraries](guides/native-libraries.md) — shipping native dependencies with providers.
- [distribution](guides/distribution.md) — offline SDK export/install and user-built catalogs.
- [recipes](guides/recipes.md) — composing standalone providers from recipe files.
- [bulk](guides/bulk.md) — bulk operations over many providers.
- [catalog](guides/catalog.md) — the exported catalog format and import/preview flows.
- [portable](guides/portable.md) — portable contracts and export-free functions.

## Reference

- [cli](reference/cli.md) — cargo prebind commands (generated).
- [env vars](reference/env-vars.md) — every PREBIND_* variable.
- [errors](reference/errors.md) — PREBIND-E### codes.

## Examples

- [examples](examples/README.md) — the demonstrative example providers (never distributed).

## Design

- [decision](design/decision.md) — the core design decision and rationale.
- [prior art](design/prior-art.md) — how this compares to alternatives.
- [roadmap](design/roadmap.md) — status and future work.
- [measurements](design/measurements.md) — benchmark methodology and results.
- [plugin experiment v1](design/plugin-experiment-v1.md) — the TikTools plugins feasibility study.
- [plugin experiment v2](design/plugin-experiment-v2.md) — project-owned providers: textintel migrated end-to-end.
