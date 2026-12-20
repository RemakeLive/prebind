// Performance gate for the Rust consumer. Bun only runs the reference and reports.
import assert from "node:assert/strict";
import { mkdirSync, readFileSync, writeFileSync } from "node:fs";
import { join } from "node:path";

const dir = Bun.argv[2] ?? "results/direct";
const engines = ["rust", "napi"];
if (Bun.argv.includes("--run")) {
  mkdirSync(dir);
  for (let pair = 0; pair < 4; pair++) {
    for (const engine of pair % 2 ? engines.toReversed() : engines) {
      const cmd = engine === "rust"
        ? ["./target/release/examples/direct"]
        : [process.execPath, join(import.meta.dir, "bench.ts"), "--baseline"];
      const r = Bun.spawnSync(cmd, { stderr: "inherit" });
      assert(r.success, `${engine} failed in pair ${pair}`);
      writeFileSync(join(dir, `${engine}-${pair}.csv`), r.stdout);
    }
  }
}

function median(values: number[]) {
  const sorted = values.toSorted((a, b) => a - b);
  assert(sorted.length && sorted.every(x => Number.isFinite(x) && x > 0));
  return (sorted[sorted.length / 2 - 1] + sorted[sorted.length / 2]) / 2;
}

function capture(engine: string, pair: number) {
  const file = join(dir, `${engine}-${pair}.csv`);
  const rows = readFileSync(file, "utf8").trim().split("\n").slice(1).map(r => r.split(","));
  return (name: string, mode: string) => {
    const matching = rows.filter(r => engine === "rust"
      ? r[0] === name && r[1] === mode
      : r[1] === name && r[2] === mode);
    assert.equal(matching.length, engine === "rust" ? 30 : 24, `${file} ${name} ${mode}`);
    return median(matching.map(row => +row.at(-1)! / +row.at(-2)!));
  };
}
const pairs = [0, 1, 2, 3].map(i => ({ rust: capture("rust", i), napi: capture("napi", i) }));
let passed = true;
console.log("case std_ns rust_ns napi_ns speedup wins rust/std");
for (const name of ["basename", "owned-1", "owned-16", "owned-256", "read-64", "read-4096",
  "read-65536", "borrowed-single", "borrowed-1", "borrowed-16", "borrowed-256"]) {
  const std = median(pairs.map(p => p.rust(name, "std")));
  const rust = pairs.map(p => p.rust(name, "library"));
  const linked = median(rust);
  const base = `${name} ${std.toFixed(2)} ${linked.toFixed(2)}`;
  const overhead = (linked / std).toFixed(3);
  // A borrowed iterator has no equivalent JS result ownership. Report against std only.
  if (name.startsWith("borrowed")) {
    console.log(base, "- - -", overhead);
    continue;
  }
  const size = name.split("-")[1] ?? "1";
  const mode = name === "basename" ? "basename" : name.startsWith("read") ? "native_read" : "typed";
  const napi = pairs.map(p => p.napi(size, mode));
  const reference = median(napi);
  const wins = rust.filter((t, i) => t < napi[i]).length;
  console.log(base, reference.toFixed(2), (reference / linked).toFixed(2), `${wins}/4`, overhead);
  passed &&= wins === pairs.length;
}
if (!passed) process.exitCode = 1;
