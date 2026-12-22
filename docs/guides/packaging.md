# Package a Rust Prebind project

```sh
cargo prebind package --release
# Or select a binary and a new output location:
cargo prebind package --release --bin my_app --out /path/to/new-bundle \
  --manifest-path /path/to/project/Cargo.toml
```

The default destination is `dist/<bin>/` under the project manifest. The
destination must not exist; for `--out`, its parent must already exist.
Packaging uses the native Linux or Windows target, builds with the existing
offline Cargo lockfile, and does not launch the application. If the Prebind
installation is missing or stale, normal installation may start specifically
authorized providers to verify their contracts. The project lock protects the
generation during the build. A packaged binary uses the `.prebind` beside the
executable, never the development project as a fallback.

To ship individual project files, declare them in `Cargo.toml`:

```toml
[package.metadata.prebind_package]
resources = ["assets/icon.png", "LICENSE.txt"]
```

Resources must be regular files under the project, with portable relative
paths and no symlinks. They retain their relative paths. Directories, implicit
resource discovery, source-tree copies, and extra generations are not
included. Packages without providers do not need a `.prebind` directory.

## Verify and move the package

Record the printed `index_sha256` and convey it through a trusted channel
independent of the bundle. On an equivalent native target:

```sh
cargo prebind package verify /path/to/new-bundle INDEX_SHA256
mv /path/to/new-bundle /path/to/relocated-bundle
cargo prebind package verify /path/to/relocated-bundle INDEX_SHA256
/path/to/relocated-bundle/my_app
```

On Windows, run `my_app.exe` and use a move operation that preserves the
directory tree. On Linux preserve permissions, including the private `.prebind`
directories and executable bits. Verification checks the index pin first, then
the exact file tree, paths, executable format and modes, byte lengths, file
hashes, native target and Prebind generation. It does not execute bundle files.
Keep the bundle in a location that other users cannot change between verification
and launch. An untrusted digest from the same download does not authorize code.

## Inventory and licensing

- `bundle.json` sorts all bundled files by relative path. It records the
  application, selected assets, current Prebind lock/bindings, pinned providers,
  and metadata, with target, generation, sizes, SHA-256 hashes and Unix modes.
  Its own separately reported hash is not self-referential.
- `sbom.cdx.json` is CycloneDX 1.5. `inventory.json` records the selected
  application's offline Cargo metadata graph (normal and build dependencies
  resolved for the native host), declared license expressions, whether each
  license file was declared, provider pins and contract or schema digests.
  It does not copy dependency licenses automatically, verify their terms,
  reconstruct the linker graph, or guarantee license compliance.
- Provider dependency graphs are **opaque** unless independently proven.
  An installed or prepared executable pin proves its bytes, not which
  dependency graph built it. Its Prebind wire version is not a package version.
- The inventory reads ELF `DT_NEEDED` and PE import and delay-load DLL names
  without launching executables or system probes. It does not copy libraries or
  resolve transitive system dependencies, dynamic loads, loader paths, native
  ABI versions, graphics libraries, or OS-provided runtimes. Install the
  corresponding system runtimes on the destination. Matching the target triple
  is not a guarantee that every machine has a compatible libc or DLL set.

Metadata omits timestamps and absolute source paths. Repackaging identical
files and resolved dependencies produces the same index; a compiler, profile,
configuration or dependency change can still change binary bytes. Use
`cargo prebind explain PREBIND-E109` for packaging errors.
