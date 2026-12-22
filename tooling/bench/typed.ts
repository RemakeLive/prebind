import assert from "node:assert/strict";
import { mkdirSync, readFileSync, writeFileSync } from "node:fs";
import { join } from "node:path";

const [dir = "results/typed", provider, pin] = Bun.argv.slice(2);
const rounds = [0, 1, 2, 3];
if (provider || pin) {
  assert(provider && pin, "Expected NEW_DIR PATH TRUSTED_SHA256");
  mkdirSync(dir);
  for (const round of rounds) {
    for (const mode of round % 2 ? ["napi", "rust"] : ["rust", "napi"]) {
      const command = mode === "rust"
        ? [join(import.meta.dir, "typed/target/release/prebind-timing"), provider, pin]
        : [process.execPath, join(import.meta.dir, "bench.ts"), "--baseline"];
      const child = Bun.spawnSync(command, { stderr: "inherit" });
      assert(child.success);
      writeFileSync(join(dir, `${mode}-${round}.csv`), child.stdout);
    }
  }
}
function median(values: number[]) {
  const sorted = values.toSorted((a, b) => a - b);
  assert(sorted.length > 0 && sorted.every(v => v > 0 && Number.isFinite(v)));
  return (sorted[Math.floor((sorted.length - 1) / 2)] + sorted[Math.floor(sorted.length / 2)]) / 2;
}
function report(mode: string, size: number) {
  const napi = mode === "napi";
  return median(rounds.map(round => {
    const path = join(dir, `${napi ? "napi" : "rust"}-${round}.csv`);
    const rows = readFileSync(path, "utf8").trim().split("\n").slice(1)
      .map(line => line.split(","))
      .filter(row => +row[1] === size && (napi ? row[2] === "typed" : row[0] === mode));
    assert.equal(rows.length, napi ? 24 : mode === "startup" ? 1 : 12);
    return median(rows.map(row => Number(row.at(-1)) / Number(row.at(-2))));
  }));
}
console.log("Verified spawn and resolution (ms):", (report("startup", 0) / 1e6).toFixed(3));
console.log("paths direct_ns typed_ipc_ns dynamic_ipc_ns napi_ns");
for (const size of [1, 16, 256]) {
  console.log(size, ...["direct", "typed", "dynamic", "napi"].map(mode => report(mode, size).toFixed(1)));
}
