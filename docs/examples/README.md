# Example providers

The providers under `examples/` are **demonstrative only**. They exist to
exercise the machinery — contracts, pinning, isolation, packaging, live dev —
and to give the test suite realistic workloads. They are never distributed
in releases; consuming repos build their own providers (see
[own providers](../guides/own-providers.md)).

| Example | Demonstrates |
|---|---|
| `fixture` | The smallest self-contained provider; used by the release and action smokes. |
| `portable` | `#[prebind::exports]` contracts, export/test/diff flows, mux and supervisor fixtures. |
| `studio`/`recipes` | Recipe-composed providers (sqlite, image, http, regex, wav aliases). |
| `toolbox` | Byte-pipeline methods (hex, base64, hashing, compression). |
| `services` | Policy-gated local services: audio, filesystem watch, zip, photos. |
| `gateway` | Policy-gated outbound HTTP/WebSocket/database/redis egress. |
| `inference` | Operator-pinned ONNX Runtime + tokenizer + Candle fixtures. |
| `media` | Operator-pinned GStreamer/OpenCV/PDFium/ffmpeg integration, all default-denied. |
| `compute` | GPU compute with opt-in device access. |
| `webview`/`desk`/`desktop` | Native WebView GUI providers and packaging. |
| `typed` | Typed client generation. |
| `live` | Live Rust providers and module reloads. |

## Build and run manually

Each provider is a normal Cargo project, most with their own lockfile:

```sh
cargo build --release --manifest-path examples/toolbox/provider/Cargo.toml
```

The heavyweight end-to-end demo (37 providers, relocated desktop app,
WebView) is manual or CI-only: `bun tooling/demo.ts target/release/prebind-builder`
or the `Prebind example demos` workflow. It is never part of a release.
