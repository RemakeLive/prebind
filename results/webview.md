# Archive: Tao + Wry shared-library build

Historical only. Commands below refer to commit `a9fc164`. For the current
executable provider, see [the typed measurements](typed.md).

The Rust application compiled offline **without the provider source** and
opened the same page as the source-linked control. Both launched a real
WebKitGTK view under Xvfb and returned `webview: ready` after a round trip
from JavaScript to Rust, back to the page, and back to Rust. The interactive
view below is a capture after clicking **Ping Rust** twice.

![Link Console, connected, with two native replies](webview/console.png)

## Build times

| Cargo dev build | Source-linked Tao + Wry | Precompiled consumer | Ratio |
| --- | ---: | ---: | ---: |
| Empty target directory, one pair | 105.91 s | 3.75 s | 28.25x |
| No changes, median of three | 229 ms | 82 ms | 2.80x |
| Edit embedded HTML, median of three | 741 ms | 278 ms | 2.66x |

The initial **release provider preparation took 137.613 s**. It produced a
1,721,576-byte `.so`. Local copying and a separate digest check took 1.39 ms
and 14.40 ms. Neither is a network download. The app also verifies the pin
before loading at runtime; startup time is not part of the Cargo timings.

Building the provider and one clean consumer locally took about **141.38 s**
including staging a copy and checking its pin, more than one source build.
If these times repeat, reusing the same binary for two independent cold
builds would cover the preparation cost. That is a projection, not an observed
CI saving. The 28.25x number applies only to the consumer's clean build once
the artifact exists. Never compare that figure to an ordinary incremental edit.

The application does not need GTK or WebKit development headers to compile.
The native runtime still needs compatible system libraries, a display, and
the correct provider for the OS, architecture, and runtime. The DLL and app
also cross-linked for x86_64 Windows GNU, and passed MSVC compile checks.
WebView2 was not executed on Windows; there are no Windows timings here.

## Evidence and scope

- [Consumer graph](webview/app-packages.txt) and [source graph](webview/source-packages.txt):
  14 versus 139 distinct package/version entries including the binary, for
  active normal and build dependencies. Tao, Wry, GTK and WebKitGTK occur
  only on the source side.
- [Cargo observations](webview/builds.json) include non-fresh target names,
  elapsed time, executable sizes, and the exact provider pin. On each HTML
  edit only the app binary was rebuilt in each arm.
- [Preparation timer](webview/prepare.time) uses a decimal comma.
  [Selected build log](webview/prepare.txt) shows the heavy dependencies.
  [Consumer smoke](webview/app-smoke.txt) and [control smoke](webview/source-smoke.txt)
  record the final binaries' acknowledgments.
- AMD BC-250, Linux x86_64 glibc, Rust 1.100.1, Bun 1.4.4, GTK 3.24.52,
  WebKitGTK 2.54.4, Tao 0.37.3, Wry 0.57.4. Two Cargo jobs, one build at a
  time. Dev profile with debug info off on both sides, compiler wrappers
  disabled, cached registry, separate initially empty build directories.
  The provider was optimized separately and its builder had cached dependencies.
- The consumer ran first for the cold pair; warm and edit pairs alternate.
  No disk-cache flush, CPU pinning, downloads or hosted CI runners. Edits
  append different HTML comments to isolated copies, not to the checkout.
  Unchanged builds and edits are not a statistical guarantee.

## Reproduce from the repository root

See [platform requirements](../examples/webview/README.md). To inspect
the recorded timings without building or running a provider:

```sh
bun tooling/bench/webview.ts
```

For a new local Linux measurement, cache the dependencies first. Use the
path and SHA-256 from your trusted local preparation, or an independently
authorized artifact. Choose a **new** results directory.

```sh
time bun run webview:prepare
cargo fetch --locked --manifest-path examples/webview/app/Cargo.toml
cargo fetch --locked --manifest-path examples/webview/source/Cargo.toml
bun tooling/bench/webview.ts results/my-webview-run PATH SHA256
```

The harness copies each side into its own directory under `target/`, invokes
Cargo offline, checks the dependency graphs and actual compiled targets, and
executes both apps under Xvfb. Keep the resulting files for diagnosis or
discard the scratch directories after inspecting them. It never writes to
your application sources. Provider preparation will be warm on an existing
machine with a populated `target/providers/webview_provider/` directory.
