import { Database } from "bun:sqlite";
import { strict as assert } from "node:assert";
import { existsSync, mkdirSync, mkdtempSync, readFileSync, realpathSync, renameSync, rmSync, symlinkSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join, sep } from "node:path";

const [executable, ...extra] = Bun.argv.slice(2);
if (!executable || extra.length) {
  console.error("usage: bun examples/desk/watch-smoke.ts PACKAGED_EXE");
  process.exit(2);
}
const app = realpathSync(executable);
const workspace = mkdtempSync(join(realpathSync(tmpdir()), "prebind-desk-watch-"));
const watched = join(workspace, "watched");
const history = join(workspace, "history");
const database = join(history, "prebind-desk-v1.sqlite3");
const source = join(watched, "Local proof.png");
const next = join(watched, "replacement.png");
const fixture = readFileSync(join(import.meta.dir, "../resources/fixtures/sample.png"));
const replacement = Buffer.from("iVBORw0KGgoAAAANSUhEUgAAAAIAAAACCAYAAABytg0kAAAAGklEQVR4nGNgZGJOUZ329z/DScFYh28Z/RMBNJIHF5R88CEAAAAASUVORK5CYII=", "base64");
const env = Object.fromEntries(Object.entries(process.env).filter(([name]) =>
  !["PREBIND_SERVICES_WATCH_", "PREBIND_GATEWAY_", "PREBIND_COMPUTE_", "PREBIND_MEDIA_"].some(prefix => name.toUpperCase().startsWith(prefix))));
const authorized = { ...env, PREBIND_SERVICES_WATCH_FIXTURE: watched };
const flags = ["--png", source, "--watch", "fixture", "--smoke", "--smoke-watch"];

function count() {
  const db = new Database(database, { readonly: true });
  try {
    return db.query<{ count: number }, []>("SELECT count(*) AS count FROM prebind_desk_history_v1").get()?.count;
  } finally {
    db.close();
  }
}

function rejected(args: string[], vars: typeof env, reason: RegExp) {
  const result = Bun.spawnSync([app, "--history", history, ...args], { cwd: workspace, env: vars, timeout: 5_000 });
  const output = result.stdout.toString() + result.stderr.toString();
  assert.equal(result.signalCode ?? null, null, output);
  assert.notEqual(result.exitCode, 0, output);
  assert.match(output, reason);
  assert(!existsSync(database), "a rejected watch opened history");
}

async function live() {
  const child = Bun.spawn([app, "--history", history, ...flags], {
    cwd: workspace, env: authorized, stdout: "pipe", stderr: "pipe", timeout: 27_000,
  });
  const stderr = new Response(child.stderr).text();
  const stdout = child.stdout.pipeThrough(new TextDecoderStream()).getReader();
  let output = "";
  let finished = false;
  async function read(deadline: number) {
    if (finished) return;
    let timer: ReturnType<typeof setTimeout> | undefined;
    try {
      const chunk = await Promise.race([
        stdout.read(),
        new Promise<never>((_, reject) => { timer = setTimeout(() => reject(new Error(`timed out reading watch smoke:\n${output}`)), Math.max(0, deadline - performance.now())); }),
      ]);
      if (chunk.done) finished = true;
      else {
        output += chunk.value;
        assert(output.length <= 32_768, "too much watch smoke output");
      }
    } finally {
      clearTimeout(timer);
    }
  }
  async function milestone(event: "ready" | "invalid" | "reloaded", width: number, height: number) {
    const deadline = performance.now() + 7_000;
    const pattern = new RegExp(`^desk-watch ${event} pid=(\\d+) revision=(\\d+) width=(\\d+) height=(\\d+)\\r?$`, "m");
    for (;;) {
      const match = output.match(pattern);
      if (match) {
        assert.equal(Number(match[1]), child.pid, output);
        assert.deepEqual([Number(match[3]), Number(match[4])], [width, height], output);
        return Number(match[2]);
      }
      if (finished) throw new Error(`missing watch milestone ${event}:\n${output}\n${await stderr}`);
      await read(deadline);
    }
  }

  try {
    const ready = await milestone("ready", 32, 24);
    assert.equal(ready, 1);
    assert.equal(count(), 0);
    writeFileSync(source, fixture.subarray(0, 24));
    const invalid = await milestone("invalid", 32, 24);
    assert(invalid > ready, output);
    assert.equal(count(), 0, "invalid replacement added history");
    writeFileSync(next, replacement);
    renameSync(next, source);
    const reloaded = await milestone("reloaded", 2, 2);
    assert(reloaded > invalid, output);
    const deadline = performance.now() + 7_000;
    while (!finished) await read(deadline);
    assert.equal(await child.exited, 0, output + await stderr);
    assert.equal(child.signalCode, null);
    assert.match(output, /Prebind Desk smoke passed: WebView resize, 96x72 PNG.*history_before=0 history_after=1/);
    const db = new Database(database, { readonly: true });
    try {
      const rows = db.query("SELECT preset, width, height, png, gzip FROM prebind_desk_history_v1").all();
      assert.equal(rows.length, 1);
      const row = rows[0] as { preset: number; width: number; height: number; png: number; gzip: number };
      assert.deepEqual([row.preset, row.width, row.height], [1, 96, 72]);
      assert(row.png > 0 && row.gzip > 0);
    } finally {
      db.close();
    }
    console.log(`Desk watch smoke passed: PID ${child.pid}, revisions ${ready}→${invalid}→${reloaded}, 32x24→2x2, one Medium history row`);
  } finally {
    if (child.exitCode === null && child.signalCode === null) child.kill();
    await child.exited;
    await stdout.cancel();
    await stderr;
  }
}

try {
  mkdirSync(watched);
  mkdirSync(history);
  mkdirSync(join(watched, "nested"));
  writeFileSync(source, fixture);
  rejected(flags, env, /not authorized by the watch directory policy/);
  rejected(flags, { ...env, PREBIND_SERVICES_WATCH_FIXTURE: workspace }, /not authorized by the watch directory policy/);
  rejected(["--png", `${watched}${sep}nested${sep}..${sep}Local proof.png`, "--watch", "fixture"], authorized, /not authorized by the watch directory policy/);
  rejected(["--png", source, "--watch", "FIXTURE"], authorized, /expected a lowercase Services watch alias/);
  rejected(["--watch", "fixture"], authorized, /requires a local --png FILE/);
  rejected(["--remote-png", "fixture", "--watch", "fixture"], authorized, /requires a local --png FILE/);
  rejected(["--png", source, "--smoke", "--smoke-watch"], authorized, /requires --watch and --smoke/);
  rejected(["--png", source, "--watch", "fixture", "--smoke-watch"], authorized, /requires --watch and --smoke/);
  if (process.platform !== "win32") {
    const link = join(watched, "symlink.png");
    symlinkSync(source, link);
    rejected(["--png", link, "--watch", "fixture"], authorized, /not authorized by the watch directory policy/);
  }
  await live();
} finally {
  rmSync(workspace, { recursive: true, force: true });
}
