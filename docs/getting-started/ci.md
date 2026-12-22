# Using Prebind in CI with `setup-prebind`

The composite action at `.github/actions/setup-prebind` installs a released,
attested Prebind **toolchain SDK** on `windows-latest` and
`ubuntu-24.04`-class runners. macOS is unsupported: the action exits early on
non-Windows, non-Linux runners. Prebind publishes native assets only, so the
runner target is fixed per operating system (`x86_64-pc-windows-msvc` on
Windows, `x86_64-unknown-linux-gnu` on Linux).

Releases ship the toolchain alone — no providers, no catalog. Your repo
builds, pins and caches its own providers; see
[own providers](../guides/own-providers.md).

## Usage

```yaml
steps:
  - uses: actions/checkout@11bd71901bbe5b1630ceea73d27597364c9af683
  - uses: RemakeLive/prebind/.github/actions/setup-prebind@<full-commit-sha>
    id: prebind
    with:
      version: v1.2.3
      index-sha256: <expected-sdk-index-sha256>   # recommended; see below
  - run: cargo prebind new app --profile micro --lean
```

With a repo-exported catalog (optional — most repos pin providers directly
with `cargo prebind add` instead):

```yaml
  - uses: RemakeLive/prebind/.github/actions/setup-prebind@<full-commit-sha>
    with:
      version: v1.2.3
      index-sha256: <expected-sdk-index-sha256>
      catalog-dir: path/to/your/exported/catalog
      catalog-index-sha256: <your-catalog-index-pin>
```

The action:

1. Downloads `prebind-sdk-<target>.tar.gz`, `SHA256SUMS.txt` and the release
   index with `gh release download` (or uses `assets-dir` unchanged when
   given, for tests and offline use).
2. Verifies the release attestation with `gh attestation verify` when it is
   available (`verify-attestation: "false"` skips this, for example for
   locally assembled assets that were never attested).
3. Verifies every downloaded file against `SHA256SUMS.txt`.
4. Verifies the SDK with `cargo-prebind prebind sdk verify <sdk> <index>`
   and installs it under the runner tool cache, restored across runs with
   `actions/cache` keyed on the version, target and index pin.
5. Runs `cargo fetch` for the two SDK crate manifests once, so later offline
   scaffolds and builds can resolve their Cargo dependencies from the shared
   registry cache, then adds the SDK `bin` directory to `PATH` and exports
   `PREBIND_CACHE_DIR`.
6. If `catalog-dir` is given, imports that user-supplied catalog into the
   shared cache, verified against `catalog-index-sha256`.

Outputs: `sdk-dir`, `sdk-index-sha256`, and `catalog-dir` when a catalog was
imported.

## Recommended consumer-repo CI recipe

```yaml
steps:
  - uses: actions/checkout@<sha>
  - uses: RemakeLive/prebind/.github/actions/setup-prebind@<full-commit-sha>
    with:
      version: v1.2.3
      index-sha256: <pinned>
  - name: Cache pinned providers
    uses: actions/cache@<sha>
    with:
      path: ${{ env.PREBIND_CACHE_DIR }}
      key: providers-${{ hashFiles('providers/**', 'Cargo.lock', 'Prebind.toml') }}
  - name: Build providers only when their sources changed
    run: cargo build --release --manifest-path providers/Cargo.toml
  - name: Pin and consume
    run: |
      cargo prebind add math --contract contracts/math.json \
        --provider target/release/math-provider --sha256 "$(sha256sum target/release/math-provider | cut -d' ' -f1)"
      cargo prebind install
      cargo test
```

Key rules: commit your pins (`Prebind.toml`, contract JSON); rebuild
providers only when their sources or lockfile change; cache by content hash;
never publish provider binaries back to Prebind.

## Security caveat

The SDK is verified **by the CLI inside the downloaded archive itself**, so
verification is only as strong as the provenance chain: release attestation,
`SHA256SUMS.txt`, and your own pins. For real deployments:

- pin the action by commit SHA,
- pin `version` to an exact tag,
- set `index-sha256` to the SDK index pin you reviewed out-of-band — the
  action fails the setup if it does not match the release value.
