# Environment variables

## Toolchain and consumer SDK

| Variable | Meaning |
|---|---|
| `PREBIND_CACHE_DIR` | Shared provider/binary cache directory used by the CLI and runtime. |
| `PREBIND_PACKAGED` | Set inside packaged bundles; selects the verified bundled `.prebind` installation. |
| `PREBIND_SDK_TARGET` | Target triple override for SDK export/install. |
| `PREBIND_SESSION` | Internal session handoff used by dev/module hosts. |
| `PREBIND_DEV_CAPTURE` | Record dev-session traffic for module tests. |
| `PREBIND_DEV_PERSIST` | Persist a named dev-module session across runs. |
| `PREBIND_PARALLEL_METHODS` | Bound on concurrent method dispatch in mux hosts. |
| `PREBIND_CATALOG_PIN` / `PREBIND_CATALOG_PROVIDER` | Test/dev fixtures for catalog reuse. |

## Compile-time binding generation (set by the SDK build, not by users)

`PREBIND_BINDING_GENERATION`, `PREBIND_BINDING_PACKAGED`,
`PREBIND_BINDING_DEV_ROOT`, `PREBIND_BINDING_MODULES`.

## Example provider policy/configuration

These configure the demonstrative example providers only; they are not part
of the toolchain. Every pin is a sha256 the operator computes over the exact
file or binary being authorized.

| Variable | Meaning |
|---|---|
| `PREBIND_INFERENCE_RUNTIME` + `_SHA256` | Operator-pinned ONNX Runtime shared library. |
| `PREBIND_INFERENCE_MODEL` + `_SHA256` | Operator-pinned ONNX model. |
| `PREBIND_INFERENCE_TOKENIZER` + `_SHA256` | Operator-pinned tokenizer.json. |
| `PREBIND_INFERENCE_CANDLE_MODEL` + `_SHA256` | Operator-pinned Candle safetensors fixture. |
| `PREBIND_MEDIA_FFMPEG` / `GST_LAUNCH` / `OPENCV` / `PDFIUM` + `_SHA256` | Operator-pinned media tools/libraries; unset means denied. |
| `PREBIND_SERVICES_AUDIO_PLAYBACK` / `PREBIND_SERVICES_AUDIO_CAPTURE` | Opt-in audio device access for the services demo. |
| `PREBIND_SERVICES_WATCH_*` | Directory-watch aliases for the services demo. |
| `PREBIND_GATEWAY_POLICY` | Egress policy file for the gateway demo. |
| `PREBIND_GATEWAY_DB_*` | Database fixture endpoints for the gateway demo. |
| `PREBIND_COMPUTE_GPU` | Opt-in GPU access for the compute demo. |
| `PREBIND_WEBVIEW_PATH` / `PREBIND_WEBVIEW_SHA256` | WebView fixture overrides for the webview demo. |
