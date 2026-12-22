import { Database } from "bun:sqlite";
import { strict as assert } from "node:assert";
import { mkdirSync, mkdtempSync, realpathSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";

const [executable, ...extra] = Bun.argv.slice(2);
if (!executable || extra.length) {
  console.error("usage: bun examples/desk/effects-smoke.ts PACKAGED_EXE");
  process.exit(2);
}
const app = realpathSync(executable);
const engine = process.env.PREBIND_MEDIA_FFMPEG;
const pin = process.env.PREBIND_MEDIA_FFMPEG_SHA256;
assert.equal(process.platform, "linux", "this smoke uses the Linux FFmpeg fixture");
assert.equal(process.env.PREBIND_COMPUTE_GPU, "1", "explicit GPU opt-in is required");
assert(engine === "/usr/bin/ffmpeg", "use the local /usr/bin/ffmpeg fixture");
assert(pin && /^[0-9a-f]{64}$/i.test(pin), "supply the fixture SHA-256 pin");

const workspace = mkdtempSync(join(realpathSync(tmpdir()), "prebind-desk-effects-"));
const source = join(workspace, "RGBA fixture.png");
const history = join(workspace, "history");
const database = join(history, "prebind-desk-v1.sqlite3");
const base = Object.fromEntries(Object.entries(process.env).filter(([name]) => {
  const key = name.toUpperCase();
  return !["PREBIND_COMPUTE_", "PREBIND_MEDIA_", "PREBIND_GATEWAY_"].some(prefix => key.startsWith(prefix));
}));
const media = { PREBIND_MEDIA_FFMPEG: engine, PREBIND_MEDIA_FFMPEG_SHA256: pin };
const enabled = { ...media, PREBIND_COMPUTE_GPU: "1" };
const wrongPin = `${pin[0] === "0" ? "1" : "0"}${pin.slice(1)}`;
const wrong = { ...enabled, PREBIND_MEDIA_FFMPEG_SHA256: wrongPin };

function run(mode: string | null, overrides: Record<string, string>) {
  const args = ["--png", source, "--history", history, "--smoke", ...(mode ? ["--smoke-effect", mode] : [])];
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
  writeFileSync(source, Buffer.from("iVBORw0KGgoAAAANSUhEUgAAAAIAAAACCAYAAABytg0kAAAAGklEQVR4nGNgZGJOUZ329z/DScFYh28Z/RMBNJIHF5R88CEAAAAASUVORK5CYII=", "base64"));
  for (const [i, mode] of ["gray", "invert"].entries()) {
    const result = run(mode, enabled);
    assert.equal(result.exit, 0, result.output);
    assert.match(result.output, new RegExp(`effect=${mode} exact_rgba_verified=true`));
    assert.match(result.output, new RegExp(`history_before=${i} history_after=${i + 1}\\b`));
  }
  const saved = rows();
  assert.equal(saved.length, 2);
  for (const env of [media, wrong]) {
    const denied = run("gray", env);
    assert.notEqual(denied.exit, 0, denied.output);
    assert.match(denied.output, /Effect unavailable\. Select Original to continue\./);
    assert.doesNotMatch(denied.output, /exact_rgba_verified/);
    assert.deepEqual(rows(), saved);
  }
  const original = run(null, { ...wrong, PREBIND_COMPUTE_GPU: "0" });
  assert.equal(original.exit, 0, original.output);
  assert.match(original.output, /history_before=2 history_after=3\b/);
  assert.doesNotMatch(original.output, /exact_rgba_verified/);
  assert.equal(rows().length, 3);
  console.log("Desk effects smoke passed: grayscale and invert exact RGBA, no history change on denial, Original independent");
} finally {
  rmSync(workspace, { recursive: true, force: true });
}
