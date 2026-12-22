> **Note (superseded context):** this study evaluated consuming the
> demonstrative example catalog providers. Prebind has since changed
> distribution: releases ship only the toolchain and every repo owns its
> providers. The compile-cost findings and API-gap analysis remain valid;
> the migration target is now project-owned providers, not a shipped
> catalog.

# Prebind provider experiment — TikTools example plugins

Question: can Prebind precompiled providers replace heavy dependency
compilation in these plugins, keeping behavior, manifests and tests
identical? Verdicts are per-plugin; "not feasible" is a valid outcome.

## Environment

- Machine: 2-core Linux x86_64 (this workstation), **heavily loaded during
  measurements** — load averages 7-15 (1-min) throughout from unrelated
  concurrent builds; timings below are upper bounds under contention.
- Toolchain: stable rustc/cargo, kache-free: `CARGO_BUILD_RUSTC_WRAPPER=`
  (empty) — verified by inspecting rustc command lines of the baseline
  builds (direct toolchain binary, no kache wrapper). Note: an empty
  `CARGO_BUILD_RUSTC_WRAPPER` does disable the `rustc-wrapper` set in
  `~/.cargo/config.toml`; verified experimentally.
- Method: per plugin, fresh `--target-dir` cold release build, then a
  no-change warm rebuild, then `cargo test --release` in the same dir.
  Registry pre-fetched; network available (ort-sys downloads the ONNX
  Runtime at build time — part of the honest cost).
- Prebind: `v0.1.0-rc.1` SDK + catalog from the draft release (draft only,
  never published). Verified locally: all 57 checksummed assets match
  `SHA256SUMS.txt` (0 failures, Linux+Windows files alike), the Linux SDK
  passes `cargo-prebind prebind sdk verify` against its index pin, and the
  catalog imports into a fresh project (`imported=8`). Pins in the
  appendix.

## Summary table

| plugin | deps | heavy deps | cold build | warm rebuild | test time | tests | verdict |
|---|---|---|---|---|---|---|---|
| moderation | 260 | ort, tokenizers, ndarray, reqwest, textintel | 209s | **112s** | 123s | 23 passed | not feasible |
| tts | 332 | ort, symphonia, ndarray, reqwest, textintel, hound | 255s | **144s** | 84s | 78 passed | not feasible |
| vad | 93 | rodio (cpal/alsa) | 44s | 0s | 13s | 9 passed | not feasible |
| audio-process | 93 | rodio via tiktools-audio-rodio | 57s | 1s | 11s | 0 (none) | not feasible |
| sonicboom backend | 145 | reqwest, tokio | 68s | 1s | 46s | 62 passed | partially expressible, regressions — rejected |
| event-gateway | 125 | tokio, http, futures-util, regex | 61s | 0s | 28s | 36 passed | not feasible |
| textintel | 57 | textintel engine crate | 129s | 1s | 37s | 29 passed | not feasible |
| sonora | 38 | none | 30s | 1s | 12s | 18 passed | N/A — nothing heavy |
| remote-control | 38 | none | 29s | — | 8s | 2 passed | N/A — nothing heavy |
| hotkeys | n/a | rdev-node native addon | — | — | — | — | N/A — TS runtime, prebuilt native addon |
| minecraft-server, peak-game, repo-game | n/a | none | — | — | — | — | N/A — pure declarative plugin.json, no compiled code |

Loads at cold-build start (1/5/15-min): moderation 15.6/16.4/13.7,
textintel 15.3/14.8/14.1, audio-process 9.8/13.8/13.9, tts 13.2/14.1/14.0,
vad 12.1/12.3/13.5, sonora 12.2/12.6/13.6, sonicboom 9.2/11.8/13.2,
event-gateway 7.8/10.7/12.7, remote-control 7.2/10.3/12.4.

## Marginal heavy-dependency cost attribution

The lightest plugins (sonora, remote-control: serde_json + SDK only, 38
deps) cold-build in ~29-30s — that is the baseline cost of the plugin SDK
+ serde_json + the plugin shell itself. Subtracting it gives the marginal
cost of each plugin's heavy dependencies on this machine:

| plugin | marginal heavy-dep compile cost |
|---|---|
| vad (rodio) | ~14s |
| audio-process (rodio+wrapper) | ~27s |
| event-gateway (tokio/http/futures/regex) | ~31s |
| sonicboom (reqwest/tokio) | ~38s |
| textintel (engine crate) | ~99s |
| moderation (ort/tokenizers/ndarray/reqwest/textintel) | ~179s |
| tts (ort/symphonia/ndarray/reqwest/textintel/hound) | ~225s |

For comparison, a micro-profile Prebind consumer (`prebind` crate, 19
crates) cold-compiles in **6s** on the same machine — the consumer-side
compile cost is negligible next to any of these, so wherever a faithful
port exists the compile-cost win is real and large.

## The key measured finding: ort-sys makes every build a mini cold build

The warm rebuild row is the surprise. For non-ort plugins a no-change
rebuild is 0-1s, as expected. For **both** ort plugins (moderation, tts)
the no-change rebuild costs **112-144s**: `ort-sys` is fingerprint-unstable
(cargo recompiles ort-sys + ort + relinks the plugin with LTO on every
build). Verified in the warm-build logs: exactly `ort-sys`, `ort`,
`<plugin>` recompile. So CI/dev loops on ort plugins pay ~2 minutes per
build even when nothing changed — that is the recurring pain, more than
the one-time cold cost.

## Per-plugin evidence

### moderation — not feasible
Needs: 405MB ONNX model **with an external data file**, int64
`input_ids`+`attention_mask` multi-input tensors, dynamic sequence length,
a real 4.7MB LFM2 tokenizer, ndarray. The inference provider API is a
fixture: single flat `Vec<f32>` in/out (`model_shape/model_predict`),
JSON-vocab toy tokenizer, and the ONNX loader rejects external-data models
by design (self-contained scanner, 64MB cap, 16k element cap). Missing for
a faithful port: named multi-tensor I/O with dtypes, dynamic shapes,
large/external-data models, consumer-pinned model selection, real HF
tokenizers.

### tts — not feasible
Same inference gaps as moderation, plus: WebGPU execution-provider control
(`gpu.rs`), symphonia reference-audio decode, ASR, reverb — deeply stateful
native engine. Nothing in the catalog approaches it.

### vad — not feasible
Continuous streaming microphone capture in 30ms RMS windows. The services
provider offers only one-shot `audio_capture_wav(1–1000ms)`; each call
opens/starts/stops the device, so back-to-back calls lose most of the
stream. Missing: streaming/continuous capture API.

### audio-process — not feasible
Plays arbitrary user audio files (mp3/ogg/flac/wav decoded through
rodio+symphonia) with volume and overlap (allow/restart/drop) semantics.
Provider: PCM16-stereo-48k WAV only, in-memory over size-bounded IPC
frames, no volume/overlap control, operator-policy-gated output. Missing:
compressed-format decode, streaming/file playback, volume/overlap.

### sonicboom backend — partially expressible, rejected
Posts speech jobs to the **user-configured** SonicBoom server with
reqwest+tokio. The gateway provider's `http_request` could carry the
POSTs, but: (1) provider destinations are operator-policy-selected, while
the plugin's endpoint comes from user settings — trust-model mismatch;
(2) the plugin's user-facing failure classes come from reqwest error
classification (dns/connect/timeout/tls) which disappears behind a generic
provider error — a behavior regression; (3) bounded parallel playback
tracking conflicts with the synchronous per-call session. A port would
weaken behavior — rejected per experiment rules.

### event-gateway — not feasible
The plugin **hosts** an HTTP/WebSocket server for widgets (inbound).
The gateway provider is strictly outbound (policy-gated egress). Missing:
inbound HTTP/WS hosting capability.

### textintel — not feasible
The plugin is a thin shell over the `textintel` text-analysis engine crate
(language detection, repetition, emote decoding). No text/NLP provider
exists in the catalog at all. Compile cost is moderate (129s cold — the
engine crate itself dominates; it compiles serially). Missing: any
text-analysis provider capability.

### sonora, remote-control — N/A
serde_json + SDK only (~38 deps, 30s cold). Nothing to replace.

### hotkeys — N/A (but note)
TypeScript runtime with a **prebuilt** rdev-node native addon pinned in
`native-libs.lock.json`. Not a cargo consumer — but this plugin already
uses the exact distribution model Prebind tests: download a pinned,
hash-locked prebuilt native artifact instead of compiling. Evidence the
model fits this ecosystem where the artifact exists.

### minecraft-server, peak-game, repo-game — N/A
Pure declarative `plugin.json` (`"runtime": "declarative"`), no compiled
code at all.

## What Prebind would need (ordered by impact)

1. **Streaming audio capture** provider API (continuous mic, chunked
   frames) — unblocks vad.
2. **Audio playback with real-world semantics**: compressed formats
   (symphonia-class decode), volume, overlap control, large streams —
   unblocks audio-process.
3. **Real inference API**: named multi-tensor inputs/outputs with dtype
   and shape metadata, dynamic shapes, int64 token inputs, large models
   with external data, consumer-supplied model+tokenizer pins, execution-
   provider selection. Plus a real tokenizer API (HF tokenizers.json) —
   unblocks moderation, large parts of tts.
4. **Inbound HTTP/WebSocket hosting** provider — unblocks event-gateway.
5. **Text-analysis provider** (or accept textintel stays compiled) —
   unblocks textintel.
6. **Error-classified outbound HTTP** with user-controlled endpoints
   (policy model that delegates endpoint choice to the consumer within
   operator-approved schemes) — would make sonicboom a candidate.

## Security/trust notes

- The TikTools host already treats process plugins as isolated,
  capability-gated processes; Prebind providers are also isolated pinned
  processes. The trust models overlap cleanly: a plugin embedding a
  prebind consumer adds a second isolation layer rather than weakening the
  first.
- The pin model matches what these plugins already do internally:
  moderation/tts download models pinned by sha256+size; hotkeys pins its
  native addon in `native-libs.lock.json`. Prebind's catalog/index pins
  are the same idea one level up.
- Audio capture/playback providers are operator-policy-gated in Prebind —
  stricter than the plugins' current direct access, which is a security
  improvement but an integration cost (policy must be configured).

## CI implications (proposal only — not enabled)

The plugins repo CI rust job has a 15-minute budget and currently builds
the whole workspace with cargo/forge caches. If providers existed for the
heavy deps, `RemakeLive/prebind/.github/actions/setup-prebind@<sha>` would
replace the heavy compile: install the SDK+catalog (pinned by
`index-sha256`), scaffold consumers with `prebind-lite` and generated
bindings. Measured consumer-side compile cost against the rc SDK:
a fresh micro consumer scaffold with the rc catalog imported and the
`sqlite` provider added compiles and runs in **2-6 seconds** cold
(prebind-lite + generated bindings; the provider itself is never
compiled). Note the measured ort-sys warm-rebuild cost
(112-144s per build) disappears entirely in a consumer model since the
provider binary is prebuilt.

## Go/no-go recommendation

**No-go for migration today** — zero plugins can be ported faithfully
against the v0.1.0-rc.1 catalog; the provider APIs are demonstration
fixtures, not general-purpose capabilities. The two lightest-weight
consumers (sonora, remote-control) have nothing to gain. The measured
prize is real but moderate on this class of machine: cold builds are
29-255s per plugin, and the worst recurring cost (ort-sys warm rebuilds,
~2min/build) is arguably fixable more cheaply by fixing ort-sys build
fingerprints or caching than by migration. **Revisit if/when Prebind adds
the capabilities in the list above**, in the order: vad (smallest gap,
cheapest plugin), audio-process, moderation/tts, event-gateway.

## Appendix: rc pins and asset verification

Release: `v0.1.0-rc.1` (**draft, unpublished**), produced by run
[51139009888](https://github.com/RemakeLive/prebind/actions/runs/51139009888)
— assemble ubuntu-24.04 ✅, assemble windows-latest ✅, draft ✅.
58 assets per target set: `prebind-sdk-<target>.tar.gz`,
`prebind-catalog-<target>.tar.gz`, per-provider binaries, contracts,
CycloneDX SBOMs (`*.cdx.json`), `SHA256SUMS.txt`, `prebind-release.json`.

Index pins (`prebind-release.json`):

| target | sdk_index_sha256 | catalog_index_sha256 |
|---|---|---|
| x86_64-unknown-linux-gnu | `7fdcf68c6c66bc305d9eaec64a9442278c9b75fd2f1f47dd477bd994697aedb7` | `02f32053065ac47ab40d4e8c7783a617277a8b3049a9822d03bc9e122c4164d3` |
| x86_64-pc-windows-msvc | `d2dc2110334278279791167885c2084bd784cf310c50235830f39ebee882ced8` | `57ad4af60f77bd435edf20ca2f176cf31595c66afe4197039dfd6496fc013eae` |

Local verification (Linux, this machine):

- `sha256sum -c SHA256SUMS.txt` — 57/57 files OK, 0 failures (Linux and
  Windows assets alike).
- `cargo-prebind prebind sdk verify sdk 7fdcf68c…` (the verifying CLI is
  the downloaded one — provenance therefore relies on the pin being
  pinned independently, as documented in prebind `docs/ci-action.md`) —
  `sdk=verified`.
- Catalog import into a fresh micro scaffold: `imported=8` providers,
  `add sqlite` configured, `cargo prebind run` compiled and ran the app
  in ~2s cold.
- Windows assets were exercised end-to-end by the green action-smoke
  workflow on windows-latest in earlier prebind CI.

Getting here required three release-round fixes in prebind itself, all on
main now: `connect_with_timeout` in the installed-session macro (20s for
cold WebView startup), the `data:text/html` navigation-policy fix
(pre-existing), and the headless WebKitGTK environment for the Linux
smoke — `WEBKIT_DISABLE_DMABUF_RENDERER` + `WEBKIT_DISABLE_COMPOSITING_MODE`
+ `WEBKIT_FORCE_SANDBOX=0` and, decisively, `dbus-run-session` (runner
services have no session bus; the same smoke passes locally even without
it because WebKitGTK 2.54 is newer than ubuntu-24.04's).

