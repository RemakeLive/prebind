# prebind

**One Rust implementation, one portable contract, generated bindings —
without compiling the implementation into every consumer.**

Prebind is Rust-first: describe an API with a Rust trait and owned DTOs,
build it once as a provider binary, then call it from separate Rust apps
over bounded stdio frames. Consumers compile only the tiny generated
client — never the provider's dependency tree — while every call stays
pinned to an exact SHA-256 artifact. Linux and Windows; no macOS.

## Install

Download `prebind-sdk-<target>.tar.gz` from a
[release](https://github.com/RemakeLive/prebind/releases), verify it against
`SHA256SUMS.txt` and the index pin in `prebind-release.json`, extract it and
put its `bin/` on `PATH`. In CI the composite action does all of this for
you — see [the CI guide](docs/getting-started/ci.md).

Releases ship **only the toolchain**: the `cargo-prebind` CLI and the SDK
crates. The example providers under `examples/` are demonstrative and never
distributed — every repo builds, pins and caches its own providers.

## Five-minute quickstart

```sh
cargo prebind new app --profile micro --lean   # scaffold a consumer
cd app
# pin a provider you built (see examples/fixture for a minimal one):
cargo prebind add math --contract math.json --provider ./math-provider --sha256 <pin>
cargo prebind install                          # generate bindings
cargo prebind run                              # build and run
```

Full walkthrough: [quickstart](docs/getting-started/quickstart.md).
The provider lifecycle: [own providers](docs/guides/own-providers.md).

## Documentation

- [docs index](docs/README.md) — all guides, concepts and reference.
- [pins and trust](docs/concepts/pins-and-trust.md) — what a pin does and does not guarantee.
- [packaging](docs/guides/packaging.md) — relocatable verified application bundles.
- [roadmap](docs/design/roadmap.md) — status, including other-language bindings.
- [measurements](results/sdk/README.md) — consumer build time vs provider startup vs steady calls.
