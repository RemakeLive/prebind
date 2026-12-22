# Prepared Rust providers

`cargo prebind prepare NAME` builds a reviewed provider from the trusted Prebind
checkout using its locked dependencies and the local Cargo cache. It records
host-specific contract and executable pins in your project's `Prebind.toml`.
`cargo prebind add NAME` selects that explicit mapping. Neither command fetches
from the network. A missing offline build dependency is an error, not a reason
to select another provider.

```sh
cargo prebind new /absolute/path/demo
cd /absolute/path/demo
cargo prebind prepare csv
cargo prebind add csv
cargo prebind prepare markdown
cargo prebind add markdown
cargo prebind info csv
```

Replace `src/main.rs` with:

```rust
use prebind::prelude::*;
prebind::import!();

fn main() -> Result<()> {
    let rows = csv::with(|api| api.csv_parse_ref("name,count\nAda,3\n"))?;
    let html = markdown::with(|api| api.markdown_render_ref("**ready**"))?;
    println!("{rows:?}\n{html}");
    Ok(())
}
```

Run `cargo prebind run`. Both aliases select methods in a single pinned `toolbox`
provider and share a thread-local session through `with`; `connect()` still
opens a separate session. Additional prepared aliases extend the selected
method union. Use `cargo prebind prepare toolbox` and `cargo prebind add toolbox`
instead to select every Toolbox method. `cargo prebind check` verifies the
installed selection without executing the provider.

| Prepared name | Selected operations |
| --- | --- |
| `csv`, `markdown` | Parse CSV into rows (no implicit header); render Markdown to an HTML string |
| `xml`, `html` | Summarize XML element and text counts; extract plain text, omitting script, style, template and noscript content |
| `toml`, `json` | Convert TOML to compact JSON (date/time values represented as strings); parse and normalize JSON |
| `url`, `mime` | Parse or resolve URL text without a network request; guess MIME from a file extension without opening a file |
| `date`, `uuid` | RFC3339 to signed Unix milliseconds and back to UTC; UUID bytes and canonical text |
| `zstd`, `brotli`, `gzip` | Compress bytes; decompress up to an explicit caller limit |
| `zip`, `tar` | List names only; no extraction, links, traversal, special files or extended TAR entries |
| `hex`, `base64`, `blake3`, `sha256` | Encode/decode bytes or return the binary digest |
| `websocket` | Exchange one text message with an explicitly named numeric loopback endpoint |
| `pipeline` | Apply up to sixteen compression, encoding, or digest steps to bytes in a single call |

Toolbox 1.1.0 adds `pipeline_bytes`. Use `cargo prebind prepare pipeline` and
`cargo prebind add pipeline`. If your project already trusts a prepared Toolbox
1.0.0 mapping, review `cargo prebind prepare pipeline --refresh` and then
`cargo prebind update toolbox --apply` before selecting the new alias.
Pass an ordered `Vec<pipeline::ByteStep>`; for example, `Gzip` then `Base64`,
or `Unbase64` then `Gunzip`. Empty pipelines and invalid text decodes are
rejected. Input and every returned step value are capped at 256 KiB;
decompression runs with that cap (128 KiB for gzip). Errors stop the
pipeline and return no partial output.

`studio` remains separate, with `sqlite`, `image`, `http`, `regex`, and `wav`
aliases. `webview` remains its own provider.

## Services 1.3.0

`cargo prebind prepare services` builds a separate provider; `cargo prebind add
services` selects every method. For a narrower client, prepare and add one
or more aliases, which share the same pinned process:

| Alias | Operation |
| --- | --- |
| `localnet` | Echo bytes through an Axum POST endpoint on ephemeral IPv4 loopback, using Reqwest with no proxy or redirects |
| `sqlx` | Group and sum up to 1,024 integers using bound parameters and a fresh in-memory SQLite transaction |
| `photo` | Fit PNG, JPEG, or WebP inside a box up to 256×256 and return PNG, or decode a static PNG up to 256×256 to packed RGBA8 |
| `zipfile` | Pack and read one stored, regular ZIP32 entry with a simple ASCII name, without extracting it |
| `audio` | Decode bounded WAV for its absolute peak, or opt into short playback and capture |
| `notify` | Observe a private fixture or open a nonrecursive watch on an operator-configured directory |

For example, from a Micro project:

```sh
cargo prebind prepare photo
cargo prebind add photo
cargo prebind run
```

In the application, `photo::with(|api| api.photo_thumbnail_ref(input, 128,
128))` returns PNG bytes. The generated bindings are the same protocol
for Micro, Lite, and Standard clients.

Services caps byte payloads at 256 KiB. Thumbnail decoding limits either
input dimension to 2,048 pixels and sets a 32 MiB decoder allocation budget;
how much ancillary memory the codec can account for varies by format.
The additive `photo_png_rgba_ref` method requires a complete static PNG
no larger than 256×256, sets an 8 MiB decoder allocation budget, and returns
row-major RGBA8 without padding.
ZIP requires a single stored entry without comments, data descriptors, or
ZIP64. Neither paths nor caller-controlled SQL or URLs cross these service
methods. HTTP and SQL have a two-second deadline; the HTTP listener accepts
one connection and is dropped on completion or timeout. The original
`notify_roundtrip` waits up to two seconds for a private fixture event
and returns `false` if it cannot observe one. On Windows use a user-private
TEMP directory for the fixture. These are local examples, not an Internet
echo service or a sandbox.

### Opt-in local audio

`audio_peak` still decodes audio without opening a device. Set
`PREBIND_SERVICES_AUDIO_PLAYBACK=1` in the provider environment to allow
`audio_play_wav`, or `PREBIND_SERVICES_AUDIO_CAPTURE=1` to allow
`audio_capture_wav`. Neither flag grants the other permission. Capture
returns data from the default input (potentially a microphone) to the
calling app; enable it only for trusted clients.

Playback accepts up to one second of stereo 48 kHz signed PCM16 WAV.
Capture accepts 1–1000 ms and returns a stereo 48 kHz PCM16 WAV in
memory, with no recording file. Both use the default device only and
require a native CPAL I16 or F32 stream with those dimensions. There is
no alternate device selection or resampling. Calls wait up to two
seconds for completion and fail rather than returning partial captures.
On Debian or Ubuntu, building the provider requires `libasound2-dev`;
the app and SDK do not depend on CPAL, ALSA, or Rodio. Linux tests use
only an isolated ALSA null device, not physical audio hardware.

### Persistent directory notifications

Add `notify` and configure an exact, trusted directory on the provider's
environment, for example `PREBIND_SERVICES_WATCH_INBOX=/absolute/path/inbox`.
Aliases use `[a-z][a-z0-9_]{0,31}` and are uppercased for the environment
key; absent aliases are denied. A root must be an absolute directory
with no symlink or reparse point in its path; Windows UNC and alternate
data stream paths are not supported. Prebind only observes the root.

Use the generated scoped resource to hold the same provider session
across polls:

```rust,ignore
notify::with(|api| {
    let mut watch = notify::DirectoryWatch::open(api, "inbox".into())?;
    if let Some(change) = watch.poll()? {
        println!("{}: {}", change.kind, change.name);
    }
    watch.close()
})?;
```

Each session supports up to eight watches. Polling does not wait for an
event: it returns `None` or one `create`, `modify`, or `remove` hint with
an immediate child's UTF-8 basename, never a path or file contents.
On rename, ambiguous names, or queue overflow, expect a `rescan` hint with
an empty name, not a complete event history. Each queue holds at most 64
events. Notifications can be coalesced or missed depending on the OS and
filesystem. A reported backend failure or invalidated root closes the
watch without reopening it. Use only stable, trusted roots; watching a
directory is not filesystem isolation. IDs are valid only in their live
provider session, and resource methods cannot be used in `cargo prebind pipeline`.

## Compute 1.0.0

`cargo prebind prepare compute` and `cargo prebind add compute` select the
canonical `compute` provider. Its handshake does not access a graphics
adapter. Set `PREBIND_COMPUTE_GPU=1` in the environment that launches the
provider to opt in; other values deny all three methods. The first allowed
call opens a local Vulkan or DX12 adapter and caches the device, queue and
fixed compute pipelines for that session. `gpu_adapter()` reports the
adapter, backend and device type, including software adapters if selected by
the driver. Missing adapters and driver failures return errors; the
provider does not switch to a Rust CPU implementation.

`gpu_grayscale(rgba)` and `gpu_invert(rgba)` accept 1 to 65,536 packed RGBA8
pixels (four bytes per pixel, no header) and preserve alpha. Grayscale uses
`(77*r + 150*g + 29*b + 128) >> 8`; invert flips only RGB. Readback has a
two-second GPU submission/readback budget. There are no caller-supplied
shaders, file paths, or window-system requirements.

## Media 1.3.0

`cargo prebind prepare media` and `cargo prebind add media` select the canonical
`media` provider. It does not bundle, install, or search `PATH` for FFmpeg.
Before launching the provider, the operator must set `PREBIND_MEDIA_FFMPEG`
to a trusted absolute executable path without symlinks and
`PREBIND_MEDIA_FFMPEG_SHA256` to its independently authorized SHA-256 pin.
The handshake never starts FFmpeg, and each conversion rechecks the pin.
Use a trusted directory and FFmpeg build, including its linked libraries;
pinning the executable is not a sandbox. Any FFmpeg licensing obligations
depend on the external build you obtain or distribute; the Prebind release
does not include that engine.

| Method | Fixed conversion |
| --- | --- |
| `media_pcm_to_flac(pcm, rate, channels)` | Complete interleaved s16le PCM samples, 8,000–96,000 Hz, mono or stereo → lossless FLAC |
| `media_gst_pcm_to_flac(pcm, rate, channels)` | The same bounded PCM-to-FLAC conversion through GStreamer, without FFmpeg |
| `media_rgba_to_png(rgba, width, height)` | Exactly one packed RGBA8 frame → PNG |
| `media_rgba_to_video(rgba, width, height, fps)` | 1–120 complete packed RGBA8 frames at 1–60 fps → lossless FFV1 (BGRA) in Matroska |
| `media_pdf_page_count(pdf)` | In-memory PDF → page count |
| `media_pdf_render_rgba(pdf, page, width, height)` | One zero-based PDF page → packed RGBA8 |
| `media_opencv_canny(rgba, width, height, low, high)` | One packed RGBA8 frame → one byte per pixel (`0` or `255`) |

Input is capped at 256 KiB. For the FFmpeg image and video methods, each
image dimension must be 1–512 pixels.
The image and video modes preserve alpha. The provider uses fixed raw-input
formats and pipe-only I/O, and takes no user paths, URLs, filters, or decoder
options. Each conversion uses a private temporary directory, a three-second
subprocess deadline, and a 512 KiB output cap; failures discard partial
output.

For the GStreamer method, independently set `PREBIND_MEDIA_GST_LAUNCH` to
the trusted absolute `gst-launch-1.0` executable path without symlinks
and `PREBIND_MEDIA_GST_LAUNCH_SHA256` to its authorized pin. The provider
verifies this pin on every call. It runs a fixed `fdsrc → rawaudioparse →
flacenc → fdsink` pipeline with a private plugin registry and no
user-specific plugin paths. The system installation must supply those
plugins; trust the installed plugins and linked libraries as well as the
executable. GStreamer is not bundled, is not a fallback for FFmpeg, and
does not expose general streaming or caller-controlled pipelines.

PDF methods require a separately authorized native library compatible
with PDFium 8179. Set `PREBIND_MEDIA_PDFIUM` to its trusted absolute local
regular-file path without symlinks (a `.dll` on Windows) and
`PREBIND_MEDIA_PDFIUM_SHA256` to its independently authorized pin. The
provider binds once, on the first valid PDF call. It neither bundles
nor downloads PDFium and does not search for a system fallback. Trust
the library's directory and native dependencies as well.

PDFs must contain 1–1,024 pages; renders have 1–256 pixels per side
and return exactly `width × height × 4` bytes. The provider does not
accept passwords, render annotations or forms, or invoke document
actions. Use only trusted PDFs: PDFium runs inside the provider,
outside the encoder subprocess deadline, and the input and output caps
are not a sandbox.

OpenCV Canny is a separate opt-in. Build the [standalone Rust helper](../../examples/media/opencv)
with locally installed OpenCV development libraries, `pkg-config`, and
a matching Clang/libclang. For an OpenCV 5 installation whose pkg-config
package is `opencv5`, run:

```sh
OPENCV_PACKAGE_NAME=opencv5 cargo build --release --locked \
  --manifest-path examples/media/opencv/Cargo.toml
```

Set `PREBIND_MEDIA_OPENCV` to the trusted absolute helper executable path
without symlinks and `PREBIND_MEDIA_OPENCV_SHA256` to its independently
authorized pin. The provider rechecks the pin each call and runs the
fixed CPU operation in a private directory under the same three-second
subprocess deadline. Frames have 1–256 pixels per side, and the
integer thresholds satisfy `0 ≤ low < high ≤ 255`. Alpha is ignored.
Neither the provider nor consumer links OpenCV; only the optional helper
does. The release does not include or download the helper or engine.
Trust the helper's native dependencies as well as the executable.

## Inference 1.2.0

`cargo prebind prepare inference` and `cargo prebind add inference` select the
canonical `inference` provider. It does not install or download a model or
ONNX Runtime, and the handshake opens neither file. Before launching the
provider, set `PREBIND_INFERENCE_RUNTIME` and `PREBIND_INFERENCE_MODEL` to
trusted absolute regular-file paths without symlinks. Supply their
independently authorized SHA-256 pins in `PREBIND_INFERENCE_RUNTIME_SHA256`
and `PREBIND_INFERENCE_MODEL_SHA256`.

The first valid call verifies both pins and loads only the specified
ONNX Runtime library (API 20 or newer). The provider rejects runtime
path, embedded session configuration, and thread-count environment
overrides. It reads the pinned ONNX format model once, up to 64 MiB;
external tensor data is not supported. Use trusted models and runtime
libraries, including their dependencies. This is not a sandbox, and the
Prebind release and SBOM describe the provider, not the operator's model or
external runtime.

`model_shape()` returns the static input and output dimensions.
`model_predict(input)` takes a flat row-major `float32` array and returns
the output in the same layout. Models must declare exactly one `float32`
input and one `float32` output, each with rank 1–4, positive extents, and
at most 16,384 elements. Inputs and outputs must be finite. Calls share a
single CPU session configured with one intra-op and one inter-op thread.
A runtime or output fault invalidates the session without retry.

Tokenization is an independent opt-in in the same provider. Set
`PREBIND_INFERENCE_TOKENIZER` to a trusted absolute path to a local,
nonsymlink Tokenizers JSON file and `PREBIND_INFERENCE_TOKENIZER_SHA256`
to its independently authorized pin. The first valid tokenization call
loads the pinned file, up to 16 MiB. The JSON must not configure padding
or truncation. No tokenizer, model, or ONNX Runtime library is bundled
or downloaded; neither Python nor ONNX assets are needed for tokenizing.

`tokenize(text)` returns token IDs without automatically inserting
special tokens. `detokenize(ids)` retains special tokens and rejects
unknown IDs. Calls accept or return at most 4,096 IDs and 16 KiB of UTF-8
text; detokenization also caps the combined text of the input tokens
before decoding. Round trips follow the configured tokenizer and need
not preserve whitespace or normalization.

For a fixed CPU dense layer with ReLU, set `PREBIND_INFERENCE_CANDLE_MODEL`
to a trusted absolute path to a local, nonsymlink SafeTensors file and
`PREBIND_INFERENCE_CANDLE_MODEL_SHA256` to its independently authorized pin.
The provider reads and verifies up to 8 MiB without memory mapping. It
accepts only finite F32 `weight[out, in]` and `bias[out]` tensors: each
dimension must be 1–16,384, with at most 1,048,576 weights. There is no
model code execution, GPU backend, download, or Python dependency.
`candle_shape()` returns `(input_length, output_length)`, and
`candle_predict(input)` computes `ReLU(weight × input + bias)`. Inputs,
preactivations, and outputs must be finite. Invalid input does not
invalidate the session.

ONNX, tokenization, and Candle use separate lazy sessions. Missing
permission or failed initialization in one does not disable the others.

## Gateway 1.2.0

`cargo prebind prepare gateway` and `cargo prebind add gateway` select the canonical
Gateway provider. Unlike the local Services fixtures, Gateway can contact
external systems **only** when the operator configures them. Without
`PREBIND_GATEWAY_POLICY`, all operations are denied. Set it to an absolute path
to a trusted local, non-symlink JSON file (up to 64 KiB). The provider reads
it once per process; a malformed policy prevents startup. The catalog and
package do not carry the policy or database credentials.

```json
{
  "http": {
    "widgets": { "url": "https://example.org/api/widgets", "methods": ["GET", "POST"] }
  },
  "websockets": {
    "feed": "wss://example.org/feed"
  },
  "databases": {
    "sales": {
      "engine": "postgres",
      "url_env": "PREBIND_GATEWAY_DB_SALES",
      "queries": { "lookup": "SELECT title FROM widget WHERE id::text = $1" }
    }
  },
  "redis": {
    "previews": { "address": "127.0.0.1:6379", "prefix": "desk", "max_ttl_seconds": 600 }
  },
  "redis_channels": {
    "preview_updates": { "address": "127.0.0.1:6379", "channel": "desk-updates", "publish": true, "subscribe": true }
  }
}
```

Callers supply aliases, not URLs or SQL. Each map allows 16 entries; names
start with a lowercase ASCII letter and contain only lowercase letters,
digits, and underscores. Missing maps grant no permissions.

- **HTTP:** exact configured URL and an allowed method (`GET`, `HEAD`,
  `POST`, `PUT`, `PATCH`, or `DELETE`). No proxies, redirects, URL
  credentials, or fragments. Only `Accept`, `Content-Type`, `If-None-Match`,
  and `Authorization` request headers are accepted, without control
  characters or case-insensitive duplicates. Request and streamed response
  bodies are capped at 256 KiB. Replies include status and content type.
- **WebSocket:** exact configured URL; only text messages are exposed, with
  a 64 KiB frame and message limit. The generated `gateway::WebSocket`
  handle (`WebSocket::open(api, alias)`, then `send`, `receive`, `close`)
  borrows the session and attempts to close on drop. Use explicit `close`
  to report close errors. Low-level `ws_*` methods use a session-scoped
  `SocketId`. Errors and timeouts invalidate the ID; nothing is replayed.
  The WebSocket resource methods are not allowed in cross-provider pipelines.
- **Database:** use a named PostgreSQL (`postgres`) or MySQL (`mysql`) query,
  one bound string (up to 16 KiB), and one non-null string column. Results
  have at most 128 rows and 128 KiB of text. A lazy pool allows two
  connections per configured database. Set the corresponding
  `PREBIND_GATEWAY_DB_…` environment variable using your secret manager.
  Supply a URI with a host, username, and database, and an optional
  password and port; arbitrary connection options and socket overrides
  are not supported. Remote connections always verify the certificate and
  hostname (`verify-full` / `verify_identity`).
- **Redis cache:** `redis_get(cache, key)` returns optional bytes.
  `redis_put_if_absent(cache, key, value, ttl_seconds)` sets an expiry
  and returns `false` if the key already exists; it never overwrites.
  Omit `max_ttl_seconds` or set it to zero for read-only access. Writes
  require a TTL from 1 through the configured maximum (at most 86,400
  seconds). Keys have 1–128 ASCII letters, digits, underscores, or hyphens.
  Each request uses `prefix:key`, with a 1–32 character prefix from the
  same alphabet. Values may be empty and are capped at 64 KiB.
  Use only a trusted, unauthenticated Redis service on numeric loopback
  (`127.0.0.1:PORT` or `[::1]:PORT`). Each call uses a fresh RESP2 connection
  with a two-second deadline and no retry. Redis TLS and arbitrary commands
  are not supported. The prefix scopes Gateway requests;
  it is not a server-side access control.
- **Redis events:** `redis_channels` separately authorizes exact channels
  on the same trusted, unauthenticated loopback endpoints. Channel names
  have 1–128 ASCII letters, digits, underscores, or hyphens. Publish and
  subscribe permissions default to false; each alias must grant at least
  one. `redis_publish(alias, value)` returns the server-reported recipient
  count. `gateway::RedisSubscription::open(api, alias)` opens one dedicated
  connection; `receive()` waits for one binary message, and `close()` drops
  that connection. A session supports at most eight live subscriptions.
  Publish and receive payloads are capped at 64 KiB. Open, receive, and
  publish each have a two-second deadline. A receive error, including a
  timeout or disconnect, invalidates the handle without reconnecting.
  There are no wildcard subscriptions, durable replay, or delivery guarantees.
  Subscription resource methods are not allowed in cross-provider pipelines.

HTTPS and WSS verify server certificates normally. Only explicit numeric
loopback addresses may use plaintext. Operations have a two-second deadline.
A timeout does not prove that a remote operation had no effect. Use
least-privilege database accounts and keep the policy and provider environment
private. Gateway does not log DSNs, headers, or underlying driver diagnostics.

Run `bun tooling/test-mysql.ts` from the checkout to smoke-test the MySQL
backend. It requires Bun, a local Docker daemon with the pinned `mysql:8.4`
image already cached, and cached Rust dependencies. The harness does not
pull images or use any existing database. It starts a disposable container
with a temporary data directory and a random loopback port, runs the ignored
Gateway test offline, then stops the container. The test checks exact bound
strings (including quotes and Unicode), rejected query shapes and row limits,
and continued use of the session after rejection.

The default Redis tests use synthetic loopback fixtures. To test with a
trusted local `redis-server`, supply its absolute, nonsymlink executable
path and an independently authorized SHA-256 pin:

```sh
PREBIND_TEST_REDIS_SERVER=/absolute/path/to/redis-server \
PREBIND_TEST_REDIS_SERVER_SHA256=AUTHORIZED_SHA256 \
cargo test --offline --locked --manifest-path examples/gateway/provider/Cargo.toml \
  pinned_local_redis_cache_and_events -- --ignored
```

The opt-in test starts and stops its own Redis child on an ephemeral
loopback port with persistence disabled. It checks expiry, writes that
do not overwrite existing keys, and delivery to two subscribers. It does
not download Redis or connect to a configured server.

## Limits and trust

- Toolbox engines build in `examples/toolbox/provider`, not in the SDK or
  application. An alias is a selection, not a security boundary: all selected
  aliases share the same trusted executable and process.
- Most parse and compression inputs are capped at 256 KiB. Parsed output has
  count and depth guards; HTML/JSON rendering and decompression are capped at
  384 KiB, with a lower 128 KiB gzip output cap. ZIP/TAR lists cap entries at
  256, require portable relative names, and do not read or extract entry bodies.
  Zstandard decompression caps its window at 1 MiB. Brotli uses the standard
  window format (up to 16 MiB), not the large-window extension.
- XML does not resolve entities and rejects DTDs, processing instructions,
  and entity references (including `&amp;`). Markdown raw HTML is escaped,
  but **the returned HTML is not sanitized**. Treat Markdown and any rendered
  links as untrusted. Do not insert the output into a privileged WebView or
  use it as executable content. HTML extraction only returns text.
- Dates reject leap seconds and nonzero sub-millisecond precision instead of
  rounding. UTC formatting supports years 0000–9999.
- WebSocket endpoints must be exactly `ws://127.0.0.1:PORT/` or
  `ws://[::1]:PORT/`. There are no hostname lookups, TLS, proxies, redirects,
  configurable headers or arbitrary routes. Each call opens and closes one
  socket, with a total deadline of at most five seconds and a 32 KiB message
  limit. It is not a general HTTP or remote-network adapter.

See `cargo prebind explain PREBIND-E106` for setup failures. For provider
distribution and explicitly authorized fetching, see [Distribution](../guides/distribution.md).
