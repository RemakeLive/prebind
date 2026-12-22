import assert from "node:assert/strict";
import { Database } from "bun:sqlite";
import { mkdirSync, readFileSync, writeFileSync } from "node:fs";
import { join } from "node:path";

function reference() {
  const db = new Database(":memory:");
  db.run("CREATE TABLE sample (value TEXT)");
  db.run("INSERT INTO sample VALUES (?1)", ["hello"]);
  const query = () => {
    const statement = db.prepare("SELECT value FROM sample WHERE rowid = ?1");
    try { return statement.values("1"); } finally { statement.finalize(); }
  };
  const pattern = /^item-[0-9]+$/;
  const regex = () => pattern.test("item-1234");
  assert.deepEqual(query(), [["hello"]]);
  assert(regex());
  console.log("case,round,calls,ns");
  let sink = 0;
  for (const [label, calls, run] of [
    ["query", 1024, () => query().length],
    ["regex", 100000, () => Number(regex())],
  ] as const) {
    for (let round = 0; round <= 12; round++) {
      const start = Bun.nanoseconds();
      for (let i = 0; i < calls; i++) sink += run();
      const elapsed = Bun.nanoseconds() - start;
      if (round > 0) console.log(`${label},${round},${calls},${elapsed}`);
    }
  }
  assert(sink > 0);
  db.close();
}

const [dir = "results/resources", path, pin] = Bun.argv.slice(2);
if (dir === "--reference") {
  reference();
  process.exit(0);
}
if (path || pin) {
  assert(path && pin);
  mkdirSync(dir);
  writeFileSync(join(dir, "pin.txt"), `${pin}\n`);
  const exe = "prebind-resource-timing" + (process.platform === "win32" ? ".exe" : "");
  for (let i = 0; i < 4; i++) {
    for (const mode of i % 2 ? ["bun", "ipc"] : ["ipc", "bun"]) {
      const cmd = mode === "ipc" ? [join(import.meta.dir, "resources/target/release", exe), path, pin]
        : [process.execPath, import.meta.path, "--reference"];
      const child = Bun.spawnSync(cmd, { stderr: "inherit" });
      assert(child.success);
      writeFileSync(join(dir, `${mode}-${i}.csv`), child.stdout);
    }
  }
}
for (const mode of ["bun", "ipc"]) {
  const rows = [0, 1, 2, 3].flatMap(i => readFileSync(join(dir, `${mode}-${i}.csv`), "utf8")
    .trim().split("\n").slice(1).map(s => s.split(",")));
  for (const label of new Set(rows.map(r => r[0]))) {
    const ns = rows.filter(r => r[0] === label).map(r => +r[3] / +r[2]).sort((a,b) => a-b);
    assert(ns.length === 48 && ns.every(t => t > 0 && Number.isFinite(t)));
    console.log(mode, label, ((ns[23] + ns[24]) / 2).toFixed(1), "ns");
  }
}
