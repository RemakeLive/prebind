# Direct compiler replay and Micro binding scale

## Follow-up: automatic selection and persistent Studio

Linux x86-64, `fda1354`, [raw session timings](session-watch.json).
Run `bun tooling/bench/watch.ts "$SDK/bin/cargo-link" "$CATALOG" "$PIN" --session-matrix`
with the clean Cargo environment described below. Each row uses Turbo, two
sessions in mirrored order and five verified SQLite edits per session.

| Requested backend | Build phase (ms) | Restart phase (ms) | Edit to result (ms) |
|---|---:|---:|---:|
| Cargo | 360.5 | 0.4 | 615.1 |
| Forge | 262.1 | 0.4 | 488.5 |
| rustc | 237.0 | 0.4 | 505.4 |
| auto | 226.4 | 0.5 | 470.7 |
| auto with `--persist sqlite` | 260.5 | 9.6 | 567.0 |

Columns are separate medians. Both `auto` variants and strict `rustc`
actually used Cargo first and direct rustc for every edit. The difference
between `auto` and `rustc` is not evidence of a faster compiler. The
persistent variant kept the provider process, **not** the database:
each app still opened, queried and closed its own in-memory database.
For this short workload persistence cost more than it saved. Restart
measures through the launch of the replacement app, not its first call.

## Earlier experiments

Linux x86-64, Link `95eec7c`, offline SDK, previously built native providers.
These experiments do not count building the providers as consumer build time.

## Editing the SQLite app

Same query and output check as the [Turbo benchmark](turbo.md). Two fresh
watcher sessions per backend in forward/reverse order, five edits each.
The first launch is excluded. All modes used Turbo, Cargo's default dev
debug information and the `hmac-sha256` package optimization. Run an
exported CLI under a Cargo home with the registry already populated and
no compiler wrappers or build config overrides. Projects are created
under the system temp directory to avoid checkout-specific Cargo settings.

```sh
bun tooling/bench/watch.ts "$SDK/bin/cargo-link" "$CATALOG" "$PIN" --direct-matrix
```

| Backend | Median build phase (ms) | Median edit to result (ms) |
|---|---:|---:|
| Cargo | 339.7 | 557.8 |
| Strict Forge | 248.0 | 468.0 |
| Cargo then direct rustc | 222.0 | 481.3 |

The direct compiler reduced the build phase but did not beat Forge
end-to-end here. It also checks the toolchain and rehashes SDK sources and
compiled dependencies before each replay. `auto` is eligibility-based, not
a performance prediction. The initial capture and all ten direct replays
are distinguished by the actual backend in the [raw timings](direct-watch.json).

## Increasing the number of generated modules

```sh
bun tooling/bench/scaling.ts "$SDK" "$MATH_EXE" "$MATH_PIN"
```

Each row uses one fresh Cargo target, debug information disabled, and the
median of three source edits. Each generated module has its own copy of
the Math client. Every build is checked by running **each** module against
the pinned Math provider and verifying the sum. Execution is not timed.

| Modules | New target (ms) | Edit (ms) | Executable bytes |
|---:|---:|---:|---:|
| 1 | 1860 | 235.2 | 1313288 |
| 5 | 1803 | 358.3 | 1348568 |
| 10 | 2020 | 349.8 | 1392648 |
| 25 | 2978 | 494.9 | 1524976 |
| 50 | 5298 | 732.5 | 1745864 |
| 100 | 8643 | 1747.6 | 2186376 |

All six builds compiled only the app, `link-lite`, and `hmac-sha256`.
The dependency count stayed flat, but generated code did not. The edit
changes the argument at every call site. This tests generated Rust code
volume, **not** 100 distinct installed libraries; a single project still
accepts at most 32 canonical providers. [Raw measurements](scaling.json).

## Desk operation: native Rust, Node-API hosted by Bun, and Micro

```sh
bun tooling/bench/desk-reference.ts "$SDK" "$CATALOG" "$PIN"
```

All variants run an in-memory SQLite query, resize the same PNG with
Triangle filtering and write an output file. For the initial launch and nine
rotated edit rounds, the harness checks dimensions and requires identical
PNG bytes by SHA-256. This isolates a subset of Desk, not the WebView,
networking or watcher. The JS reference uses a real Rust Node-API addon
loaded by Bun; **no Node.js executable was used**.

| Variant | Initial build (ms) | Median edit build (ms) | Median launch to exit (ms) | Median combined (ms) |
|---|---:|---:|---:|---:|
| Direct Rust | 19163 | 268.7 | 10.3 | 278.5 |
| Bun + prebuilt Node-API | 95692 | 0 | 17.9 | 17.9 |
| Micro | 1739 | 228.5 | 230.7 | 458.2 |

Native and Micro use debug builds without debug information, including
the unoptimized Micro digest dependency. The addon is built once in
release mode; later changes are JS-only. The Studio provider was already
compiled. The initial build column therefore measures different work, not
the cost of preparing equivalent native engines. SDK setup and writing
the edited source are excluded. Launch includes process startup and for
Micro also provider verification, launch and IPC. Each combined median is
calculated from paired sums, not from column medians.

Micro cut first consumer build time but **did not** match JS-only iteration
latency, or beat direct Rust at build plus launch. These are single-machine
measurements, not a performance gate. [Raw results](desk-reference.json).
