// Serial, matched release runs. Pass the authorized artifact and pin explicitly.
import assert from "node:assert/strict";
import { mkdirSync, readFileSync, writeFileSync } from "node:fs";
import { join } from "node:path";

const [dir = "results/precompiled", artifact, pin] = Bun.argv.slice(2);
const suffix = process.platform === "win32" ? ".exe" : "";
const cases = ["basename", "owned-1", "owned-16", "owned-256", "read-64", "read-4096", "read-65536"];
const modes = ["direct", "dynamic", "napi"];
if (artifact || pin) {
  assert(artifact && pin && /^[0-9a-f]{64}$/i.test(pin), "expected directory, artifact, trusted SHA-256");
  mkdirSync(dir);
  writeFileSync(join(dir, "sha256.txt"), `${pin}\n`);
  const commands: Record<string, string[]> = {
    direct: [`./target/release/examples/direct${suffix}`],
    dynamic: [`./target/release/benchmark${suffix}`, artifact, pin],
    napi: [process.execPath, join(import.meta.dir, "bench.ts"), "--baseline"],
  };
  for (let run = 0; run < 6; run++) {
    for (let step = 0; step < 3; step++) {
      const mode = modes[(run + (run % 2 ? 2 - step : step)) % 3];
      const result = Bun.spawnSync(commands[mode], { stderr: "pipe" });
      assert(result.success, `${mode} failed: ${result.stderr.toString()}`);
      writeFileSync(join(dir, `${mode}-${run}.csv`), result.stdout);
    }
  }
}

function median(values: number[]) {
  const xs = values.toSorted((a, b) => a - b);
  assert(xs.length % 2 === 0 && xs.length && xs.every(x => x > 0 && Number.isFinite(x)));
  return (xs[xs.length / 2] + xs[xs.length / 2 - 1]) / 2;
}

const samples = modes.map(mode => Array.from({ length: 6 }, (_, run) => {
  const csv = readFileSync(join(dir, `${mode}-${run}.csv`), "utf8").trim().split(/\r?\n/);
  const rows = csv.slice(1).map(line => line.split(","));
  return cases.map(name => {
    const size = name.split("-")[1] ?? "1";
    const op = name === "basename" ? name : name.startsWith("read") ? "native_read" : "typed";
    const subset = rows.filter(r => mode === "napi"
      ? r[0] === "bun" && r[1] === size && r[2] === op
      : r[0] === name && r[1] === (mode === "direct" ? "library" : "dynamic"));
    assert.equal(subset.length, mode === "napi" ? 24 : 30);
    subset.forEach((r, i) => assert.equal(+r.at(-3)!, mode === "napi" ? i + 1 : i));
    return median(subset.map(r => +r.at(-1)! / +r.at(-2)!));
  });
}));

console.log("operation direct_ns dynamic_ns napi_ns napi/dynamic wins");
for (const [i, name] of cases.entries()) {
  const [direct, dynamic, napi] = samples.map(group => median(group.map(row => row[i])));
  const wins = samples[1].filter((row, run) => row[i] < samples[2][run][i]).length;
  console.log(name, direct.toFixed(2), dynamic.toFixed(2), napi.toFixed(2),
    (napi / dynamic).toFixed(2), `${wins}/6`);
  if (wins !== 6) process.exitCode = 1;
}
