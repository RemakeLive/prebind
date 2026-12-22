# Prebind Desk

Prebind Desk is a native PNG inspector built from an independent Prebind Micro
SDK and a pinned provider catalog. It displays an embedded or local PNG
(or an opt-in Gateway PNG),
resizes it through Studio, checks a gzip round trip through Toolbox and a
loopback echo through Services, then shows the six latest resize results
from SQLite. The WebView loads no external URLs.
Use the Small, Medium, and Large buttons by mouse, Tab/Enter, or keys 1–3.

## Create and run

Use a verified [exported SDK](../../docs/distribution.md#export-an-independent-sdk)
and a catalog for the current host containing WebView 1.1 or newer, Studio,
Toolbox 1.1 or newer, and Services. Get the catalog's index pin independently.
With Bun, Rust, and the needed Cargo registry dependencies already cached:

```sh
bun examples/desk/create.ts /path/to/sdk /path/to/catalog INDEX_SHA256 /path/to/new/desk
export PATH="/path/to/sdk/bin:$PATH"
cd /path/to/new/desk
cargo prebind run
```

The destination must not exist. The script scaffolds a Micro `--lean`
project, copies the Rust template and
sample PNG and installs the catalog's pinned providers offline. The app
depends on the installed SDK, not this checkout. With no arguments it
uses the embedded image and an in-memory history.

To inspect a local PNG and keep resize history across launches:

```sh
mkdir -p "$HOME/desk-history"
cargo prebind run -- --png "/path/to/my photo.png" --history "$HOME/desk-history"
cargo prebind package --release
./dist/desk/desk --png "/path/to/my photo.png" --history "$HOME/desk-history"
```

Use a trusted, existing history directory. Desk uses only the fixed
database name `prebind-desk-v1.sqlite3` and records resize presets, dimensions,
and byte counts, not paths or pixels. Omit `--history` for an isolated
session or `--png` for the embedded image. Local PNGs must be regular,
non-symlink files at most 160 KiB and within the Studio decoder's limits.

## Optional Gateway source

Add `--gateway` when creating Desk to select the Gateway provider and
enable `--remote-png ALIAS`. The normal template has no Gateway dependency.
Set `PREBIND_GATEWAY_POLICY` to an absolute path to a trusted
[Gateway policy](../../docs/guides/catalog.md#gateway-120) with `GET` permission
for the named HTTP endpoint. Desk never accepts a URL on the command line.

```sh
bun examples/desk/create.ts /path/to/sdk /path/to/catalog INDEX_SHA256 /path/to/new/desk --gateway
cd /path/to/new/desk
PREBIND_GATEWAY_POLICY=/path/to/policy.json cargo prebind run -- --remote-png widgets
# Or pass the same environment and arguments to the packaged executable.
```

With this option Desk fetches once at startup, accepts only HTTP 200 with
`image/png` and a valid PNG at most 160 KiB, and shows the fetch time and
byte count. It does not follow redirects. `--remote-png` and `--png` are
mutually exclusive. No remote alias, URL, or pixels are stored in history,
and the WebView still loads no external URLs. Without `--remote-png`, Desk
makes no Gateway request, even when a policy is set.

## Optional live reload for local PNGs

Create Desk with `--watch` to select Services 1.2 or newer's `notify`
alias. You can combine it with `--gateway` and `--effects` at creation
time, but `--watch ALIAS` at runtime requires `--png FILE`, never a
Gateway source. Point the matching uppercase policy key at the exact
parent directory of the PNG:

```sh
bun examples/desk/create.ts /path/to/sdk /path/to/catalog INDEX_SHA256 /path/to/new/desk --watch
cd /path/to/new/desk
PREBIND_SERVICES_WATCH_INBOX=/path/to/images cargo prebind run -- \
  --png /path/to/images/proof.png --watch inbox
```

Use a trusted, stable directory. Desk rejects `..`, symlinks, and reparse
points in watched paths. It accepts only the configured file's basename
events or directory rescan hints and rereads only the original path, with
a short debounce. A valid replacement updates the original in the same
window and clears the current proof and effect. An invalid or missing
replacement leaves the last good image and proof in place. A watcher
failure stops automatic reloads without disabling manual resizing.
Reloads do not add history rows; a new proof action does.

## Optional proof effects

Create Desk with `--effects` (independently of `--gateway`) to add the
Grayscale, Invert, and Edges proof modes. The catalog must include Services
1.1 or newer, Compute, and Media 1.3 or newer. Original remains the default
and does not access those engines. Selecting an effect applies it to the chosen
size (Medium until you choose another). Desk resizes through Studio,
decodes through Services, and encodes through Media. It checks the resulting PNG against the exact
transformed RGBA8 before continuing to gzip, echo, and history.

All three effects require the operator's `PREBIND_MEDIA_FFMPEG` absolute
executable path and `PREBIND_MEDIA_FFMPEG_SHA256` pin. Grayscale and Invert
also require `PREBIND_COMPUTE_GPU=1`. Edges does not use Compute or require a
GPU: it runs Canny with thresholds 20 and 100 through the [local OpenCV
helper](../../docs/guides/catalog.md#media-130), keeping the resized source alpha.
Set `PREBIND_MEDIA_OPENCV` and `PREBIND_MEDIA_OPENCV_SHA256` to the helper's
absolute executable path and independently authorized pin. FFmpeg and the
helper are not bundled. Desk does not switch engines or fall back to
Original if an effect fails; it keeps the previous proof and history,
displays a fixed error, and lets you choose Original. History still
records only resize presets, dimensions, and byte counts.

```sh
bun examples/desk/create.ts /path/to/sdk /path/to/catalog INDEX_SHA256 /path/to/new/desk --effects --gateway
```

## Smoke tests

For a bounded native smoke, including a real button event and checks of the
resulting PNG dimensions, gzip, echo, and SQL row:

```sh
xvfb-run -a env GDK_BACKEND=x11 LIBGL_ALWAYS_SOFTWARE=1 cargo prebind dev --once -- --smoke
# Optional strict Forge backend: add --backend forge before --.
cargo prebind package --release
# From the template checkout, verify two persistent runs and session isolation:
xvfb-run -a env GDK_BACKEND=x11 LIBGL_ALWAYS_SOFTWARE=1 bun examples/desk/smoke.ts /path/to/packaged/desk
# For the Gateway build, exercise the single fetch and rejection cases on loopback:
xvfb-run -a env GDK_BACKEND=x11 LIBGL_ALWAYS_SOFTWARE=1 bun examples/desk/gateway-smoke.ts /path/to/packaged/desk
# For a watch build, corrupt and atomically replace an authorized local PNG:
xvfb-run -a env GDK_BACKEND=x11 LIBGL_ALWAYS_SOFTWARE=1 bun examples/desk/watch-smoke.ts /path/to/packaged/desk
# For an effects build on Linux with a Vulkan adapter and a trusted local FFmpeg:
xvfb-run -a env GDK_BACKEND=x11 LIBGL_ALWAYS_SOFTWARE=1 \
  PREBIND_COMPUTE_GPU=1 PREBIND_MEDIA_FFMPEG=/usr/bin/ffmpeg \
  PREBIND_MEDIA_FFMPEG_SHA256="$(sha256sum /usr/bin/ffmpeg | cut -d' ' -f1)" \
  bun examples/desk/effects-smoke.ts /path/to/packaged/desk
# For Edges, use trusted local paths and independently authorized pins:
env -u PREBIND_COMPUTE_GPU xvfb-run -a env GDK_BACKEND=x11 LIBGL_ALWAYS_SOFTWARE=1 \
  PREBIND_MEDIA_FFMPEG=/usr/bin/ffmpeg PREBIND_MEDIA_FFMPEG_SHA256="$FFMPEG_PIN" \
  PREBIND_MEDIA_OPENCV="$OPENCV_HELPER" PREBIND_MEDIA_OPENCV_SHA256="$OPENCV_PIN" \
  bun examples/desk/edges-smoke.ts /path/to/packaged/desk
```

The effects smoke clicks the DOM controls and uses `--smoke-effect gray`
and `--smoke-effect invert` with `--smoke` to compare every RGB and alpha
byte against a CPU reference. It also checks denial without GPU permission
and with an incorrect FFmpeg pin, with no history changes.
The Edges smoke uses `--smoke-effect edges` with `--smoke` to click the
Edges control. It checks a synthetic 96×72 image against an exact
vertical edge mask with preserved alpha, without GPU permission. Missing
or incorrect OpenCV pins and incorrect FFmpeg pins must leave history
unchanged. Original still works with neither engine authorized.
The watch smoke verifies live reload in one process, with no history
added for an invalid replacement. `--smoke-watch` requires `--watch` and
`--smoke`; it delays the existing DOM Medium click until a valid change
is displayed.

Xvfb is for headless Linux; a normal desktop does not need it. On Linux the
pinned WebView requires GTK/WebKitGTK at runtime. See the
[package guide](../../docs/guides/packaging.md) for independently verifying the
index pin and launching a relocated package.
