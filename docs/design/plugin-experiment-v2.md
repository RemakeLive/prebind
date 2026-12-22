# Prebind provider experiment v2 — project-owned providers

**Status: partial — the pattern is proven end-to-end on textintel; the other
plugins are assessed with evidence but not yet migrated. Every unmeasured or
incomplete item is labeled as such.**

## Environment

- Machine: 2-core Linux x86_64, frequently loaded by unrelated work
  (load averages recorded per measurement, typically 2–4; timings are upper
  bounds). rustc 1.100.1, kache-free env (`CARGO_BUILD_RUSTC_WRAPPER=`).
- Toolchain: Prebind `v0.1.0-rc.2` (toolchain-only release), linux SDK index
  pin `c2dd0a08191858d35ded83c97a621370cff084a32944f632d3c6284bda7b13e9`,
  verified against `SHA256SUMS.txt` and `prebind-release.json` from the draft
  release assets. `cargo prebind` used from the extracted SDK.
- SDK reference strategy (decided): **vendored crates** in
  `vendor/prebind-sdk/` (448 KiB of sources) verified file-by-file against the
  release `sdk.json` by `scripts/vendor-sdk.ts`, with exactly one documented
  divergence (see finding F1). Rationale: path dependencies cannot be patched
  or env-parameterized in Cargo, and a committed vendor copy is the only
  reproducible reference that does not depend on machine-local state.
- Branch: `experiment/prebind-providers-v2` (from plugins main `a5e0e02`).
  The v1 branch is untouched. Prebind core limits confirmed from source:
  `MAX_FRAME` = 1 MiB per IPC frame (max single payload ≈ 1 MiB − 4),
  `MAX_BATCH` = 8192 items/batch, portable contract ≤ 1 MiB,
  channel payloads ≤ 64 KiB, pull-based polling (no push), connect deadline
  default 5 s with `connect_with_timeout` available, ≤ 8 dev leases,
  ≤ 32 installed providers per project.

## Finding F1 (prebind core, fixed upstream): exact pins make the SDK uncomposable

The rc.2 SDK crates exact-pin their dependencies (`serde = "=1.0.228"` etc.).
Cargo never selects two semver-compatible versions of one crate, so **any**
consumer workspace whose other dependencies need a different point release
(e.g. `serde ^1.0.229` via tiktools-plugin-sdk) fails at resolution time —
even for the micro profile, because resolution includes optional
dependencies. Reproduced in isolation with a two-line manifest. This made
the documented micro/lite consumer story unusable for real workspaces.
Fixed on prebind main (`0d2f331`-era commit "Relax exact dependency pins in
the SDK crates"; `cargo test -p prebind-lite` 13/13 green) and applied to the
vendored copy here with the divergence documented in
`vendor/prebind-sdk/README.md`. **This was the single largest integration
blocker; rc.2 as shipped cannot compose with these plugins at all.**

## Finding F2: contract export requires a single-module source file

`cargo prebind export` fails with `PREBIND-E111` unless the source file
contains exactly one item — the `#[prebind::exports]` module. Providers must
therefore keep the contract module in its own `contract.rs` and reference
implementation helpers via `crate::` paths (`super::` resolves to the
contract module's parent, not the crate root — a footgun worth documenting).

## Design as implemented (textintel)

```
providers/                     separate Cargo workspace — plugin builds never
  crates/textintel-engine/     see provider dependency trees
    src/contract.rs            #[prebind::exports] module (export input)
    src/main.rs                engine state, serve()
    src/mapping.rs             extracted verbatim from the plugin
    src/settings.rs            extracted verbatim
    src/text.rs                vendored from tiktools-plugin-api (see below)
plugins/textintel/             thin consumer: prebind-lite micro profile,
  src/engine_client.rs         one shared pinned session behind a mutex
  .prebind/                    generated staging (gitignored, regenerated)
scripts/providers.ts           build / pins / verify / hash-inputs
scripts/vendor-sdk.ts          vendored SDK verification
.github/workflows/providers.yml  input-hash keyed provider CI (never a release)
```

Key decisions, with evidence:

- **What moved**: everything that touches `textintel` types — engine
  construction (incl. the production beam-width tuning), `analyze`, and the
  fingerprint→annotation mapping — copied verbatim into the provider.
  **What stayed**: settings parsing inputs, bounded caches, repetition
  tracking, truncation/run-collapsing, view rendering — none of which depend
  on engine types. Annotation JSON crosses the wire as `String`; the mapping
  output is byte-identical because the same code renders it.
- **One shared session**: prebind-lite's generated `with()` is thread-local,
  but the engine is provider-process-global — per-thread sessions would each
  pay the multi-second engine build and, worse, the warmup thread's build
  would never be visible to the event thread's process. The plugin therefore
  shares one pinned client across threads behind a mutex (uncontended in
  practice; warmup blocks only the warmup thread semantically).
- **tiktools-plugin-api is NOT a provider dependency**: `serde` version
  ranges of the api crate and the rc.2 SDK do not intersect even after F1's
  relaxation would be needed... (the api crate requires ^1.0.229, satisfiable
  after relaxation — but the provider predates it) — the two text helpers
  (`compose_text`, `strip_emoji`, 539 lines of pure text processing) are
  vendored into the provider verbatim with a re-sync note. This duplication
  is the ugliest part of the extraction and is called out as a cost.
- **Warmup semantics preserved**: the pass-through-during-loading behavior,
  the retry-after-failure backoff shape, and the progress snapshots are
  unchanged; `EngineWarmup::Ready` now records only the mode because the
  engine itself lives in the provider. One test constructing a literal warmed
  engine was adapted to the new state shape (the engine instance was
  incidental to every assertion); no assertion was weakened.

## textintel — measured results

| Metric | Before (v1 baseline) | After (migrated) | Notes |
|---|---|---|---|
| Plugin dep count | 57 | **41** | engine subtree gone from plugin graph |
| Plugin cold build | 129 s (v1, loaded machine) | unmeasured cleanly* | *the shared workspace target makes isolated cold measurement noisy; see below |
| Plugin build after edit, deps warm | ~1 s | **30.2 s release / sub-second check** | first release build incl. lto; check builds are sub-second |
| Provider dep count | — | 55 | the heavy tree lives here now, built once |
| Provider cold build | — | 90 s (load 3.9), 25.5 s incremental | paid only when provider sources change |
| Tests | 257 workspace tests baseline | **plugin 25+4 tests green through IPC** | `cargo test -p` 10 s incl. provider spawn + engine build |
| Warm cached-input latency | in-process baseline | p50 174–416 µs per enrich (bench) | includes cache-hit paths; bench harness unchanged |
| Cold unique-input latency | in-process baseline | p50 2.2–8.6 ms dominated by analysis | IPC overhead is small vs analysis cost; see below |

Latency evidence (`cargo bench` processor_latency, unmodified harness driving
the migrated path, load ≈ 2–3): warm cached inputs p50 174 µs (short ascii)
to 416 µs (mixed unicode); cold unique inputs p50 2.2–8.6 ms, i.e. the same
order as pure analysis cost — per-call IPC overhead is small against
millisecond analysis. **Not measured**: a same-commit in-process control
(baseline bench was not rerun); cold-build before/after isolation;
RSS comparison. These are the honest gaps.

## Reproducibility of provider pins

Two fully clean-target release builds of textintel-engine on this machine
produced the IDENTICAL sha256 (`a76cc67a3a22904a25402f6380e6e2eabeea2b7cb69ffdd065cd9bb149c1cbe7`),
also matching the earlier incremental build — same-machine builds are
bit-reproducible with the workspace lto+codegen-units=1 release profile
(no SOURCE_DATE_EPOCH or remap work needed here). Cross-machine/cross-runner
reproducibility is unproven; the pin policy below covers either outcome.
Methodology note: pin policy implemented regardless — **the producing CI
job records the pin, consumers verify** (`scripts/providers.ts pins/verify`),
which is correct even if builds are not bit-reproducible across machines.

## Per-plugin assessment (evidence-based)

| Plugin | Heavy deps | Verdict | Evidence |
|---|---|---|---|
| textintel | textintel engine | **migrated + tests green** | above |
| audio-process | rodio/cpal (via tiktools-audio-rodio) | **feasible, not implemented** | the library is already file-based (`play_file`, overlap policy, volume, pause/resume/stop/state) — a near-perfect synchronous IPC surface; 204-line lib moves almost verbatim. No streaming input crosses the wire. |
| vad | rodio capture | **feasible with caveats, not implemented** | capture must be provider-owned (device access in exactly one process); continuous frame input is just small repeated calls or batch polls — 64 KiB channel payloads fit audio frames easily; the pull-based channel model (no push) means the plugin polls events, acceptable for VAD which is itself a poll-driven evidence source. Main surgery: 500-line main.rs restructure. |
| moderation | ort+tokenizers+ndarray | **feasible, high value, not implemented** | the 405 MB model loads from a path inside the provider — never crosses IPC; classify calls are small text-in/scores-out. Largest CI win: ort-sys fingerprint instability (112–144 s no-change rebuilds measured in v1) is paid only when provider sources change. ort-sys needs network at build time (ONNX Runtime download) — provider CI must allow it or vendor the runtime. |
| tts | ort/symphonia/ASR | **feasible with a core-limit caveat** | synthesized audio out can exceed the 1 MiB frame cap for long messages (seconds of audio ≈ 100 KB/s at 24 kHz mono); needs chunked-output batching or stream channels — implementable but it is the first real core-limit-driven design constraint. |
| sonicboom backend | reqwest/tokio playback | **partially suitable** | playback control is coarse-grained; the dep tree (145 in v1) is mostly reqwest/tokio which also serve other logic — benefit smaller than moderation/tts. Not implemented. |
| event-gateway | axum/tokio/hyper | **architecturally inverted, dubious value** | the plugin IS the inbound server; moving it into a provider means the plugin becomes a shell polling events over IPC — added latency on the hot path and loopback/loop-in-process complexity for no behavioural gain. Heavy deps are the server's own. Recommendation: not worth it; keep in-process. |
| sonora, remote-control | — | **N/A** | 38 deps, ~30 s cold builds in v1 — nothing heavy to move. |
| hotkeys, minecraft-server, peak-game, repo-game | — | **N/A** | TS/declarative plugins; no Rust dependency compilation. |

## TikTools packaging implications (analysis, not yet validated end-to-end)

- prebind-lite resolves packaged providers in a `.prebind/` directory
  **beside the executable** (`installed_provider` falls back to
  `CARGO_MANIFEST_DIR` only in dev builds). The `.plugin` archive therefore
  needs: the plugin binary + `.prebind/artifacts/<target>/<pin>/<name>-provider`
  + `.prebind/prebind.lock` per target. The runtime verifies the lock digest
  against the compiled-in generation pin — pins are load-bearing, matching
  the TikTools pinned-native-artifact model already used by hotkeys
  (`native-libs.lock.json`).
- `PREBIND_PACKAGED=1` must be set at compile time for the strictly-packaged
  resolution; otherwise dev fallback to the manifest dir remains (acceptable
  during development, should be enabled for release packaging).
- The packager (`tiktools-plugin-pack`, TikTools-app repo) was not yet
  read in detail — open item; the requirement is simply "extra files next to
  the binary", which the hotkeys native-libs precedent suggests is supported.

## Security/trust analysis

- Provider binaries are pinned by sha256 in committed Cargo.toml metadata
  (`package.metadata.prebind`) and re-verified at every spawn by
  prebind-lite — same trust shape as the TikTools host's pinned native libs,
  plus runtime verification the host model lacks.
- The provider runs as a child process with ordinary OS permissions: a pin
  is not a sandbox. For textintel the provider is pure computation; for
  vad/audio/moderation it additionally holds device/model-file access,
  meaning the plugin process itself no longer needs those permissions —
  a genuine isolation improvement under any future sandboxing.
- The shared-session mutex means a poisoned/locked session affects all
  threads; `reset` respawns. No loopback networking is involved anywhere in
  this design (unlike the event-gateway inversion, one reason it is not
  recommended).

## Prebind core gaps ordered by impact

1. **Exact dependency pins in SDK crates** — resolution-level uncomposability.
   Fixed upstream on main; needs an rc.3 release. (Critical: rc.2 cannot
   compose with real workspaces at all.)
2. **1 MiB frame cap with no chunked large-output idiom** — fine for
   control/analysis planes, constrains audio/media output planes (tts).
   A documented chunking pattern or first-class large-blob streaming would
   cover it. Not a blocker for control-plane providers.
3. **Pull-only channels** — vad-style event sources poll; acceptable but
   adds latency/idle wakeups. 64 KiB per item is fine for audio frames.
4. **Per-thread generated sessions** — the default `with()` spawns one
   provider process per thread, which is surprising for stateful engines;
   documenting the shared-client pattern (or generating a sync-friendly
   variant) would prevent the correctness trap hit here.
5. **`PREBIND-E111` export footgun** — contract must be alone in its file;
   the error does not say so.

## Go / no-go

**Conditional go, with the migration order: moderation → textintel (done) →
audio-process → vad → tts → sonicboom; event-gateway and light plugins stay
in-process.** The pattern works end-to-end today: tests pass through IPC,
the compile-cost inversion is real (plugin graphs drop the heavy trees;
providers build once per source change), and the trust model fits TikTools'
pinned-artifact packaging. The conditions: rc.3 with the composability fix,
completing the remaining migrations, and validating `.plugin` packaging with
the real packager. Honest caveats: only textintel is implemented; latency
comparisons lack an in-process control; reproducibility across machines is
unproven, and the pin-recording CI policy is the mitigation.

## Open items (not done in this pass)

- Migrate remaining feasible plugins (order above).
- Validate packaging against `tiktools-plugin-pack` (read-only).
- RSS and in-process-control latency measurements; isolated cold builds.
- ~~Wire scripts/providers.ts install~~ DONE: validated end-to-end — clean
  checkout regeneration of .prebind staging followed by green tests.
- Windows coverage: everything here is Linux-only so far.
