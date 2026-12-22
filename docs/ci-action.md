# Using Prebind in CI with `setup-prebind`

The composite action at `.github/actions/setup-prebind` installs a released,
attested Prebind SDK and provider catalog on `windows-latest` and
`ubuntu-24.04`-class runners. macOS is unsupported: the action exits early on
non-Windows, non-Linux runners. Prebind publishes native assets only, so the
runner target is fixed per operating system (`x86_64-pc-windows-msvc` on
Windows, `x86_64-unknown-linux-gnu` on Linux).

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
  - run: |
      cargo prebind catalog import "${{ steps.prebind.outputs.catalog-dir }}" "${{ steps.prebind.outputs.catalog-index-sha256 }}"
      cargo prebind add sqlite
    working-directory: app
```

The per-project `catalog import` is required even though the action already
imports the catalog into the shared cache: `add` reads the project
`Prebind.toml` catalog, which only the import creates.

Pin the action itself by full commit SHA, exactly like the other third-party
actions in this repository's workflows. The action:

1. Downloads `prebind-sdk-<target>.tar.gz`, `prebind-catalog-<target>.tar.gz`,
   `SHA256SUMS.txt` and the release index with `gh release download`
   (or uses `assets-dir` unchanged when given, for tests and offline use).
2. Verifies the release attestation with `gh attestation verify` when it is
   available (`verify-attestation: "false"` skips this, for example for
   locally assembled assets that were never attested).
3. Verifies every downloaded file against `SHA256SUMS.txt`.
4. Verifies the SDK with `cargo-prebind prebind sdk verify <sdk> <index>`
   and installs it under the runner tool cache, restored across runs with
   `actions/cache` keyed on the version, target and index pin.
5. Runs `cargo fetch` for the two SDK crate manifests once, so later offline
   scaffolds and builds can resolve their Cargo dependencies from the shared
   registry cache, then adds the SDK `bin` directory to `PATH`, exports
   `PREBIND_CACHE_DIR`, and imports the catalog into the cache
   (`catalog: "false"` skips the import).

Outputs: `sdk-dir`, `sdk-index-sha256`, `catalog-dir`, `catalog-index-sha256`.

## Security caveat

The SDK is verified **by the CLI inside the downloaded archive itself**, so
verification is only as strong as the provenance chain: release attestation,
`SHA256SUMS.txt`, and your own pins. For real deployments:

- pin the action by commit SHA,
- pin `version` to an exact tag,
- set `index-sha256` to the SDK index pin you reviewed out-of-band — the
  action fails if the release disagrees.

Without `index-sha256` the action emits a notice and trusts the release
metadata and attestation alone.

## Release assets

`provider-release.yml` ("Prebind distribution", manual) assembles per-target
archives, per-provider contracts and CycloneDX SBOMs, `SHA256SUMS.txt`, and
`prebind-release.json` listing the SDK and catalog index pins per target.
Publication is draft-only and attested; the workflow never publishes on its
own.
