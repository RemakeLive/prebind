import assert from "node:assert/strict";
import { createHash } from "node:crypto";
import { existsSync, mkdirSync, mkdtempSync, readFileSync, writeFileSync } from "node:fs";
import { join } from "node:path";
import { gzipSync, gunzipSync } from "node:zlib";

const sizes = [64, 4096, 65536];
const names = ["sha256", "base64", "decode", "gzip", "gunzip"];
const hash = (bytes: Buffer) => createHash("sha256").update(bytes).digest();
function chunks(raw: Buffer, width = 64) {
  return Array.from({ length: raw.length / width }, (_, i) => raw.subarray(i * width, (i + 1) * width));
}
function packed(raw: Buffer, width: number) {
  const out = Buffer.allocUnsafe(raw.length / width * 32);
  for (let i = 0; i < raw.length; i += width) {
    out.set(hash(raw.subarray(i, i + width)), i / width * 32);
  }
  return out;
}
function input(size: number) {
  const parts = [];
  for (let n = 0; n < size / 32; n++) {
    parts.push(`{"seq":${n},"source":"chat","message":"test-${n % 113}","ok":true}\n`);
  }
  return Buffer.from(parts.join("")).subarray(0, size);
}

function nodeApi() {
  console.log("operation,bytes,round,calls,ns");
  let sink = 0;
  for (const size of sizes) {
    const raw = input(size);
    const encoded = raw.toString("base64");
    const compressed = gzipSync(raw, { level: 6 });
    const ops: Record<string, () => Buffer | string | Buffer[]> = {
      sha256: () => hash(raw),
      base64: () => raw.toString("base64"),
      decode: () => Buffer.from(encoded, "base64"),
      gzip: () => gzipSync(raw, { level: 6 }),
      gunzip: () => gunzipSync(compressed, { maxOutputLength: size }),
    };
    assert.deepEqual(ops.gunzip(), raw);
    assert.deepEqual(ops.decode(), raw);
    if (size >= 4096) {
      const records = chunks(raw);
      ops.list64 = () => records.map(hash);
      for (const width of [64, 16]) {
        ops[`packed${width}`] = () => packed(raw, width);
        assert.deepEqual(packed(raw, width), Buffer.concat(chunks(raw, width).map(hash)));
      }
    }
    for (const [name, call] of Object.entries(ops)) {
      const calls = name.includes("zip") || name.startsWith("packed") || name === "list64"
        ? 48 : Math.min(5000, Math.floor(2097152 / size));
      for (let round = 0; round <= 9; round++) {
        const start = Bun.nanoseconds();
        for (let i = 0; i < calls; i++) {
          const value = call();
          sink += typeof value === "string" ? value.charCodeAt(0) : Array.isArray(value) ? value[0][0] : value[0];
        }
        const elapsed = Bun.nanoseconds() - start;
        if (round) console.log(`${name},${size},${round},${calls},${elapsed}`);
      }
    }
  }
  assert(sink > 0);
}

function fixtures() {
  const dir = mkdtempSync("target/common-");
  for (const size of sizes) {
    const raw = input(size);
    writeFileSync(join(dir, `${size}.bin`), raw);
    writeFileSync(join(dir, `${size}.b64`), raw.toString("base64"));
    writeFileSync(join(dir, `${size}.gz`), gzipSync(raw, { level: 6 }));
    writeFileSync(join(dir, `${size}.sha`), hash(raw));
    writeFileSync(join(dir, `${size}.hashes`), packed(raw, 64));
    writeFileSync(join(dir, `${size}.hashes16`), packed(raw, 16));
  }
  return dir;
}

function capture(output: string, path: string, pin: string, legacy: boolean) {
  const dir = fixtures();
  mkdirSync(output);
  writeFileSync(join(output, "pin.txt"), pin + "\n");
  for (let pair = 0; pair < 4; pair++) {
    const modes = legacy ? ["rust", "bun"] : ["ipc", "bun", "direct"];
    for (const mode of pair % 2 ? modes.reverse() : modes) {
      const binary = process.platform === "win32" ? "common-timing.exe" : "common-timing";
      const cmd = mode === "bun" ? [process.execPath, import.meta.path, "--node-api"]
        : [join(import.meta.dir, "common/target/release", binary), legacy ? "legacy" : mode, dir, path, pin];
      const child = Bun.spawnSync(cmd, { stderr: "inherit" });
      assert(child.success);
      if (mode !== "bun") {
        for (const size of sizes) {
          const output = readFileSync(join(dir, `${size}.out`));
          assert.deepEqual(gunzipSync(output, { maxOutputLength: size }), input(size));
        }
      }
      writeFileSync(join(output, `${mode}-${pair}.csv`), child.stdout);
    }
  }
}

function median(xs: number[]) {
  assert(xs.length && xs.every(x => x > 0 && Number.isFinite(x)));
  const sorted = xs.toSorted((a,b) => a-b);
  return (sorted[Math.floor(xs.length/2)] + sorted[Math.floor((xs.length-1)/2)]) / 2;
}
function report(output: string) {
  const legacy = existsSync(join(output, "rust-0.csv"));
  const batch = ["list64", "packed64"];
  if (!legacy && readFileSync(join(output, "ipc-0.csv"), "utf8").includes("packed16,")) batch.push("packed16");
  const scores = new Map<string, { cases: number; faster: number; consistent: number }>();
  console.log("operation bytes bun_ns", legacy ? "decimal_ns wins" : "direct_ns wins ipc_ns wins");
  for (const size of sizes) for (const name of legacy || size < 4096 ? names : [...names, ...batch]) {
    const data = (mode: string) => [0, 1, 2, 3].map(pair => {
      const rows = readFileSync(join(output, `${mode}-${pair}.csv`), "utf8").trim().split("\n")
        .slice(1).map(s => s.split(",")).filter(r => r[0] === name && +r[1] === size);
      assert.deepEqual(rows.map(r => +r[2]), [1,2,3,4,5,6,7,8,9]);
      return median(rows.map(r => +r[4] / +r[3]));
    });
    const bun = data("bun");
    const compare = (mode: string) => {
      const rust = data(mode);
      const wins = rust.filter((n, i) => n < bun[i]).length;
      const score = scores.get(mode) ?? { cases: 0, faster: 0, consistent: 0 };
      score.cases++;
      if (median(rust) < median(bun)) score.faster++;
      if (wins === rust.length) score.consistent++;
      scores.set(mode, score);
      return [median(rust).toFixed(1), wins];
    };
    console.log(name, size, median(bun).toFixed(1), ...compare(legacy ? "rust" : "direct"),
      ...(legacy ? [] : compare("ipc")));
  }
  for (const [mode, score] of scores) {
    console.log(`${mode}: faster median ${score.faster}/${score.cases}, won all pairs ${score.consistent}/${score.cases}`);
  }
}
const [output = "results/common-binary", exe, pin, option] = Bun.argv.slice(2);
if (output === "--node-api") nodeApi();
else {
  if (exe || pin) {
    assert(exe && pin);
    capture(output, exe, pin, option === "--legacy");
  }
  report(output);
}
