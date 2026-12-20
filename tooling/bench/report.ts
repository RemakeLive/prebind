import assert from "node:assert/strict";
import { readFileSync } from "node:fs";

for (const runtime of ["rust", "bun"]) {
  const text = readFileSync(`results/${runtime}.csv`, "utf8").trim();
  const groups = new Map<string, number[]>();
  for (const line of text.split("\n").slice(1)) {
    const [engine, size, mode, round, calls, elapsed] = line.split(",");
    assert.equal(engine, runtime);
    const key = `${engine} ${size} ${mode}`;
    const values = groups.get(key) ?? [];
    assert.equal(+round, values.length + 1);
    assert(+calls > 0 && +elapsed > 0);
    values.push(+elapsed / +calls);
    groups.set(key, values);
  }
  assert.equal(groups.size, runtime === "rust" ? 9 : 15);
  for (const [key, values] of groups) {
    assert.equal(values.length, 24);
    values.sort((a, b) => a - b);
    const median = (values[11] + values[12]) / 2;
    console.log(key, "median/p95 ns per batch", median.toFixed(1), values[22].toFixed(1));
  }
}
