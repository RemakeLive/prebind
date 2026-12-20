import assert from "node:assert/strict";
import { mkdirSync, writeFileSync } from "node:fs";
import { join } from "node:path";

const [out, host, component, pin] = Bun.argv.slice(2);
assert(out && host && component && pin, "NEW_DIR TIMING_HOST COMPONENT PIN");
mkdirSync(out);
writeFileSync(join(out, "component-pin.txt"), pin + "\n");
const peak = [];
for (let i = 0; i < 3; i++) {
  const p = Bun.spawnSync([host, component, pin], { stderr: "inherit" });
  assert(p.success);
  writeFileSync(join(out, `component-${i}.csv`), p.stdout);
  peak.push(p.resourceUsage?.maxRSS);
}
writeFileSync(join(out, "max-rss.json"), JSON.stringify(peak) + "\n");
