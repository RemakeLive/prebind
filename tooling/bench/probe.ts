import assert from "node:assert/strict";
import { existsSync, mkdirSync, readFileSync, writeFileSync } from "node:fs";
import { join } from "node:path";

const [dir = "results/probe", ...paths] = Bun.argv.slice(2);
const modes = ["direct", "local", "ipc"];
if (paths.length) {
  assert(paths.length === 2 || paths.length === 5 && paths[2] === "--trust-native-probe",
    "NEW_DIR EXE SHA256 [--trust-native-probe PATH PIN]");
  mkdirSync(dir);
  writeFileSync(join(dir, "pin.txt"), paths[1] + "\n");
  if (paths.length === 5) {
    modes.push("native");
    writeFileSync(join(dir, "native-pin.txt"), paths[4] + "\n");
  }
  for (let i = 0; i < 3; i++) {
    for (const mode of modes) {
      const exe = "prebind-probe-timing" + (process.platform === "win32" ? ".exe" : "");
      const cmd = [join(import.meta.dir, "probe/target/release", exe), mode];
      if (mode === "ipc") cmd.push(...paths.slice(0, 2));
      if (mode === "native") cmd.splice(1, 1, ...paths.slice(2));
      const p = Bun.spawnSync(cmd, { stderr: "inherit" });
      assert(p.success);
      writeFileSync(join(dir, `${mode}-${i}.csv`), p.stdout);
    }
    modes.push(modes.shift()!);
  }
} else if (existsSync(join(dir, "component-pin.txt"))) {
  modes.splice(0, modes.length, "component");
} else if (existsSync(join(dir, "native-pin.txt"))) modes.push("native");
console.log("engine workload p50_ns p95_ns calls_per_s");
for (const mode of modes) {
  const rows = [0, 1, 2].flatMap(i =>
    readFileSync(join(dir, `${mode}-${i}.csv`), "utf8").trim().split("\n").slice(1).map(l => l.split(",")));
  for (const name of ["startup", "first", "noop", "increment", "echo-64", "echo-4096", "echo-65536", "increment-256"]) {
    if (name === "startup" && (mode === "local" || mode === "direct")) continue;
    const samples = rows.filter(r => r[0] === name).map(r => +r[3] / +r[2]).sort((a, b) => a - b);
    assert.equal(samples.length, ["first", "startup"].includes(name) ? 3 : 1503);
    assert(samples.every(t => Number.isFinite(t) && t >= 0));
    const pct = (p: number) => samples[Math.ceil(samples.length * p) - 1].toFixed(2);
    const throughput = Math.round(1e9 * samples.length / samples.reduce((s, n) => s + n, 0));
    console.log(mode, name, pct(0.5), samples.length > 3 ? pct(0.95) : "-", samples.length > 3 ? throughput : "-");
  }
}
