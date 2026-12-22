import { strict as assert } from "node:assert";
import { copyFileSync, existsSync, mkdirSync, mkdtempSync, readFileSync, realpathSync, rmSync, statSync, symlinkSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";

const [executable, ...extra] = Bun.argv.slice(2);
if (!executable || extra.length) {
  console.error("usage: bun examples/desk/smoke.ts PACKAGED_EXE");
  process.exit(2);
}
const app = realpathSync(executable);
const workspace = mkdtempSync(join(realpathSync(tmpdir()), "prebind-desk-smoke-"));
const png = join(workspace, "Sample with spaces.png");
const history = join(workspace, "Saved history");
const untouched = join(workspace, "Should remain empty");
const database = "prebind-desk-v1.sqlite3";

function run(...args: string[]) {
  const result = Bun.spawnSync([app, ...args], { cwd: workspace, timeout: 30_000 });
  const output = result.stdout.toString() + result.stderr.toString();
  assert.equal(result.signalCode ?? null, null, output);
  return { exit: result.exitCode, output };
}

function success(before: number, after: number, ...args: string[]) {
  const result = run(...args);
  assert.equal(result.exit, 0, result.output);
  assert.match(result.output, /Prebind Desk smoke passed/);
  assert.match(result.output, new RegExp(`history_before=${before} history_after=${after}\\b`));
}

try {
  mkdirSync(history);
  mkdirSync(untouched);
  copyFileSync(join(import.meta.dir, "../resources/fixtures/sample.png"), png);
  success(0, 1, "--png", png, "--history", history, "--smoke");
  assert(statSync(join(history, database)).isFile());
  success(1, 2, "--history", history, "--smoke", "--png", png);
  success(0, 1, "--smoke", "--png", png);
  assert(!existsSync(join(workspace, database)));
  const malformed = join(workspace, "Truncated PNG.png");
  writeFileSync(malformed, readFileSync(png).subarray(0, 24));
  const oversized = join(workspace, "Oversized PNG.png");
  writeFileSync(oversized, Buffer.alloc(160 * 1024 + 1));
  for (const [label, args, reason] of [
    ["malformed PNG", ["--png", malformed], /invalid PNG/],
    ["oversized PNG", ["--png", oversized], /exceeds 160 KiB/],
    ["duplicate PNG switch", ["--png", png, "--png", png], /usage: desk/],
    ["duplicate history switch", ["--png", png, "--history", untouched], /usage: desk/],
    ["duplicate smoke switch", ["--smoke"], /usage: desk/],
    ["unknown switch", ["--unknown"], /usage: desk/],
  ] as const) {
    const result = run("--smoke", "--history", untouched, ...args);
    assert.notEqual(result.exit, 0, `${label}: ${result.output}`);
    assert.match(result.output, reason);
    assert(!existsSync(join(untouched, database)), `${label} unexpectedly created a database`);
  }
  const collision = join(untouched, database);
  copyFileSync(png, collision);
  const collided = run("--smoke", "--history", untouched, "--png", collision);
  assert.notEqual(collided.exit, 0, collided.output);
  assert.match(collided.output, /must be different files/);
  assert.deepEqual(readFileSync(collision), readFileSync(png));
  rmSync(collision);
  if (process.platform !== "win32") {
    const symlink = join(workspace, "Linked PNG.png");
    symlinkSync(png, symlink);
    const linked = run("--smoke", "--history", untouched, "--png", symlink);
    assert.notEqual(linked.exit, 0, linked.output);
    assert.match(linked.output, /symlinks and reparse points/);
    assert(!existsSync(collision));
  }
  console.log("Desk history smoke passed: 0→1→2 persisted, 0→1 in a separate session, invalid inputs left no database");
} finally {
  rmSync(workspace, { recursive: true, force: true });
}
