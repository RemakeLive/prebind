import assert from "node:assert/strict";
import { mkdtempSync, readSync, openSync, closeSync, writeFileSync, unlinkSync, rmdirSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { basename, basenames, basenamesJson, Reader } from "../napi/index";

console.log("runtime,size,mode,round,calls,ns");
let sink = 0;
function compare(size: number, calls: number, modes: Record<string, () => number>) {
  const keys = Object.keys(modes);
  for (let round = 0; round <= 24; round++) {
    for (let step = 0; step < keys.length; step++) {
      const mode = keys[(step + round) % keys.length];
      const call = modes[mode];
      const start = Bun.nanoseconds();
      for (let i = 0; i < calls; i++) sink += call();
      const ns = Bun.nanoseconds() - start;
      if (round) console.log(`bun,${size},${mode},${round},${calls},${ns}`);
    }
  }
}

if (Bun.argv.includes("--baseline")) {
  const path = "work/data/0/file-0.txt";
  assert.equal(basename(path), "file-0.txt");
  compare(1, 12000, { basename: () => basename(path)!.length });
}
for (const size of [1, 16, 256]) {
  const paths = Array.from({ length: size }, (_, i) => `work/data/${i}/file-${i}.txt`);
  const expected = paths.map((_, i) => `file-${i}.txt`);
  const roundTrip = () => JSON.parse(basenamesJson(JSON.stringify({ paths }))).names;
  const singles = () => paths.map(p => basename(p));
  assert.deepEqual(singles(), expected);
  assert.deepEqual(basenames(paths), expected);
  assert.deepEqual(roundTrip(), expected);
  compare(size, Math.floor(12000 / size), {
    singles: () => singles()[size - 1]!.length,
    typed: () => basenames(paths)[size - 1]!.length,
    jzon: () => roundTrip()[size - 1].length,
  });
}

const dir = mkdtempSync(join(tmpdir(), "linux-link-"));
const file = join(dir, "input");
try {
  const data = Buffer.alloc(65536, 37);
  writeFileSync(file, data);
  const fd = openSync(file, "r");
  const reader = new Reader(file);
  try {
    for (const size of [64, 4096, 65536]) {
      const buf = Buffer.alloc(size);
      const reads = {
        bun_read: () => readSync(fd, buf, 0, size, 0),
        native_read: () => reader.readInto(buf, 0n),
      };
      for (const read of Object.values(reads)) {
        buf.fill(0);
        assert.equal(read(), size);
        assert.deepEqual(buf, data.subarray(0, size));
      }
      compare(size, size === 65536 ? 1000 : 4000, reads);
    }
  } finally {
    reader.close();
    closeSync(fd);
  }
} finally {
  unlinkSync(file);
  rmdirSync(dir);
}
assert(Number.isSafeInteger(sink) && sink > 0);
