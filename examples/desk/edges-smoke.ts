import { Database } from "bun:sqlite";
import { strict as assert } from "node:assert";
import { mkdirSync, mkdtempSync, realpathSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { isAbsolute, join } from "node:path";
import { deflateSync } from "node:zlib";

const [executable, ...extra] = Bun.argv.slice(2);
if (!executable || extra.length) {
  console.error("usage: bun examples/desk/edges-smoke.ts PACKAGED_EXE");
  process.exit(2);
}
const app = realpathSync(executable);
const ffmpeg = process.env.PREBIND_MEDIA_FFMPEG;
const ffmpegPin = process.env.PREBIND_MEDIA_FFMPEG_SHA256;
const opencv = process.env.PREBIND_MEDIA_OPENCV;
const opencvPin = process.env.PREBIND_MEDIA_OPENCV_SHA256;
assert(ffmpeg && isAbsolute(ffmpeg) && ffmpegPin && /^[0-9a-f]{64}$/i.test(ffmpegPin),
  "supply the absolute FFmpeg path and independently authorized SHA-256 pin");
assert(opencv && isAbsolute(opencv) && opencvPin && /^[0-9a-f]{64}$/i.test(opencvPin),
  "supply the absolute OpenCV helper path and independently authorized SHA-256 pin");

const width = 96;
const height = 72;
const boundary = 48;
function chunk(name: string, data = Buffer.alloc(0)) {
  const type = Buffer.from(name, "ascii");
  const out = Buffer.alloc(data.length + 12);
  out.writeUInt32BE(data.length, 0);
  type.copy(out, 4);
  data.copy(out, 8);
  out.writeUInt32BE(Bun.hash.crc32(out.subarray(4, -4)), out.length - 4);
  return out;
}

function fixture() {
  const header = Buffer.alloc(13);
  header.writeUInt32BE(width, 0);
  header.writeUInt32BE(height, 4);
  header[8] = 8;
  header[9] = 6;
  const scanline = Buffer.alloc(1 + width * 4);
  for (let x = 0; x < width; x++) {
    const i = 1 + 4 * x;
    scanline.fill(x < boundary ? 0 : 255, i, i + 3);
    scanline[i + 3] = 173;
  }
  return Buffer.concat([
    Buffer.from("89504e470d0a1a0a", "hex"),
    chunk("IHDR", header),
    chunk("IDAT", deflateSync(Buffer.concat(Array.from({ length: height }, () => scanline)))),
    chunk("IEND"),
  ]);
}

const workspace = mkdtempSync(join(realpathSync(tmpdir()), "prebind-desk-edges-"));
const source = join(workspace, "vertical step.png");
const history = join(workspace, "history");
const database = join(history, "prebind-desk-v1.sqlite3");
const base = Object.fromEntries(Object.entries(process.env).filter(([name]) =>
  !/^PREBIND_(?:COMPUTE|MEDIA|GATEWAY)_/i.test(name)));
const encoder = { PREBIND_MEDIA_FFMPEG: ffmpeg, PREBIND_MEDIA_FFMPEG_SHA256: ffmpegPin };
const engines = { ...encoder, PREBIND_MEDIA_OPENCV: opencv, PREBIND_MEDIA_OPENCV_SHA256: opencvPin };
const wrong = (pin: string) => `${pin[0] === "0" ? "1" : "0"}${pin.slice(1)}`;

function run(edges: boolean, overrides: Record<string, string>) {
  const args = ["--png", source, "--history", history, "--smoke",
    ...(edges ? ["--smoke-effect", "edges"] : [])];
  const result = Bun.spawnSync([app, ...args], { cwd: workspace, env: { ...base, ...overrides }, timeout: 30_000 });
  const output = result.stdout.toString() + result.stderr.toString();
  assert.equal(result.signalCode ?? null, null, output);
  return { exit: result.exitCode, output };
}

function rows() {
  const db = new Database(database, { readonly: true });
  try {
    return db.query("SELECT * FROM prebind_desk_history_v1 ORDER BY id").all();
  } finally {
    db.close();
  }
}

try {
  mkdirSync(history);
  writeFileSync(source, fixture());
  const result = run(true, engines);
  assert.equal(result.exit, 0, result.output);
  assert.match(result.output, /effect=edges exact_rgba_verified=true/);
  assert.match(result.output, /history_before=0 history_after=1\b/);
  const mask = result.output.match(/^edge_mask_hex=([0-9a-f]+)\r?$/m)?.[1];
  assert(mask, result.output);
  const row = Buffer.alloc(width);
  row[boundary - 1] = 255;
  assert.equal(mask, row.toString("hex").repeat(height), "decoded mask differs from expected column x=47");
  const saved = rows();
  assert.equal(saved.length, 1);

  const badEncoder = { ...engines, PREBIND_MEDIA_FFMPEG_SHA256: wrong(ffmpegPin) };
  for (const env of [
    { ...encoder, PREBIND_MEDIA_OPENCV: opencv },
    { ...engines, PREBIND_MEDIA_OPENCV_SHA256: wrong(opencvPin) },
    badEncoder,
  ]) {
    const denied = run(true, env);
    assert.notEqual(denied.exit, 0, denied.output);
    assert.match(denied.output, /Effect unavailable\. Select Original to continue\./);
    assert.doesNotMatch(denied.output, /exact_rgba_verified|edge_mask_hex=/);
    assert.deepEqual(rows(), saved);
  }
  const original = run(false, { ...badEncoder, PREBIND_MEDIA_OPENCV_SHA256: wrong(opencvPin) });
  assert.equal(original.exit, 0, original.output);
  assert.match(original.output, /history_before=1 history_after=2\b/);
  assert.doesNotMatch(original.output, /exact_rgba_verified|edge_mask_hex=/);
  assert.equal(rows().length, 2);
  console.log("Desk Edges smoke passed: exact x=47 mask with source alpha and no GPU, no history change on denial, Original independent");
} finally {
  rmSync(workspace, { recursive: true, force: true });
}
