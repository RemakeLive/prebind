# Archive: Link process measurements (protocol 1)

See [protocol 2](protocol.md) for the binary engine. These historical
artifacts are not loadable with the new protocol. The commands below
can read stored data or measure freshly built, matching executables.

## Persistent desktop development

The new provider is a **separate executable**. On Linux x86_64 under Xvfb
the window and its provider PID survived all 15 edits. The page was
replaced, not the running machine code. A separate interaction check
retained two native ping replies through edits and recovery from a failed
Rust compilation.

| Atomic save to matching page ACK | Min | Median | Max |
|---|---:|---:|---:|
| HTML | 40 ms | 59 ms | 60 ms |
| Rust view | 175 ms | 187 ms | 259 ms |
| Rust logic used by the renderer | 172 ms | 189 ms | 241 ms |

Five rounds, HTML then Rust view then Rust logic. The isolated client had
no provider sources. The timer starts at replacement of the edited file and
stops on the client's acknowledgment log. The runner checks the next revision,
the rendered text and the PID for each save. This includes file watching,
renderer execution, recompiling the small Rust renderer when needed, local
IPC and the document handshake. It excludes the first launch, full bootstrap
changes and actual pixel presentation. [Raw timings](process-reload/samples.json)
include an approximate file timestamp diagnostic (`publishedMs`), separate
from the monotonic end-to-end timings. [Interactive capture](process-reload/console.png).

## Building the application

| Cargo dev build | Tao + Wry linked from source | Consumer of existing executable | Ratio |
|---|---:|---:|---:|
| Initially empty target, one pair | 109.17 s | 13.81 s | 7.90x |
| No changes, median of three | 184 ms | 74 ms | 2.48x |
| HTML edit and Cargo rebuild, median of three | 795 ms | 309 ms | 2.57x |

Both [source](process-build/source-smoke.txt) and [consumer](process-build/app-smoke.txt)
acknowledged the page. The [source graph](process-build/source-packages.txt)
had 139 distinct active package/version entries; the
[consumer graph](process-build/app-packages.txt) had 24 including the app.
Neither dependencies nor build events for the consumer included Tao or Wry.
The full Cargo HTML rebuild is a control, not the development watcher.

The [build capture](process-build/builds.json) used cached package sources,
offline mode, separate empty target directories, two Cargo jobs, no compiler
wrappers and no dev debug info. Cold consumer first; warm and edit orders
alternate. The local copy of the 2,245,056-byte release provider took 0.95 ms
and a separate SHA-256 check took 8.06 ms. These are not download estimates.
The heavy provider had already been built using cached dependencies. Its
production cost is **not** included. This measures consumer feedback, not a
net CI saving. Compared with the [retired ABI](webview.md), the process SDK
has a more expensive clean build; the comparison is historical, not paired.

Both WebView captures used the same pinned executable
`1b815111356436c833a0c581066ffc7b33ab7a9b2e185924f7f600dc9749be07`
before the optional name registry was added. Rust 1.100.1, Bun 1.4.4,
Tao 0.37.3, Wry 0.57.4, WebKitGTK 2.54.4. Windows runtime latency not tested.

```sh
# Read recorded results
bun run webview:bench
bun tooling/bench/webview.ts

# Fresh Linux captures with Xvfb, cached dependencies and a trusted provider
bun run webview:prepare
cargo fetch --locked --manifest-path examples/webview/app/Cargo.toml
cargo fetch --locked --manifest-path examples/webview/source/Cargo.toml
xvfb-run -a bun tooling/bench/reload.ts results/new-reload PATH SHA256
bun tooling/bench/webview.ts results/new-build PATH SHA256
```

The capture commands require new result directories. They write only to
copies in `target/` and to the requested output. Use the WebView path and
pin for these commands, not the catalog executable below.

## Where IPC is worth the cost

Use `linux_link::path` directly in tight loops. The separate provider
avoids building its implementation in the consumer and owns its own
resources, but it does not beat in-process code for tiny requests.

Time per batch of owned file names, in microseconds. Four paired Linux
release runs, switching Rust/Bun order each time:

| Paths | Rust direct | Generated client, IPC | Dynamic call, IPC | Bun + napi-rs |
|---:|---:|---:|---:|---:|
| 1 | 0.074 | 23.403 | 19.376 | 0.669 |
| 16 | 0.915 | 36.088 | 34.086 | 4.309 |
| 256 | 20.637 | 205.632 | 176.004 | 73.605 |

Median verified process startup and contract resolution: **2.847 ms**.
Time starts before digest verification and stops after the generated client
matches the advertised contract. The process stays alive across calls.

These are full API costs, not isolated transport costs. Direct Rust borrows
the input slice; the generated client clones the vector of strings then
encodes owned arguments, validates both directions and decodes typed output.
Dynamic calls construct a JSON value and retain JSON output. Bun passes an
existing JS string array. All three Rust variants check the same outputs
before timing. The Rust harness rotates call order and drops the first loop.
The table uses the median of four per-run medians of loop averages (12
loops per Rust mode and 24 for Bun). Raw CSVs: [typed/](typed/).

Provider SHA-256 in this capture:
`64de0922c9e2351901982a3d2f4f0d713fc6359ae10f0880b11c5aac8b68aebf`.
Linux x86_64 GNU, AMD BC-250, Rust 1.100.1, Bun 1.4.4. Local observations,
not CI predictions. The [shared-library baseline](precompiled.md) is from
another implementation and date, not another arm of these paired runs.

```sh
# Read frozen results, no provider needed
bun tooling/bench/typed.ts

# Collect a new capture from the repo root using the default Cargo target directory
cargo prebind-build
bun run napi:build
cargo build --release --locked -j2 --manifest-path tooling/bench/typed/Cargo.toml --target-dir tooling/bench/typed/target
bun tooling/bench/typed.ts results/new-typed PATH TRUSTED_SHA256
```
