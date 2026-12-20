import { expect, test } from "bun:test";
import { Buffer } from "node:buffer";
import { mkdtempSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import { createRequire } from "node:module";
import { tmpdir } from "node:os";
import { join } from "node:path";

import { Reader, basename, basenames, basenamesJson } from "./index";

function withFile<T>(bytes: Buffer, run: (path: string) => T): T {
  const dir = mkdtempSync(join(tmpdir(), "linux-link-"));
  try {
    const path = join(dir, "input");
    writeFileSync(path, bytes);
    return run(path);
  } finally {
    rmSync(dir, { recursive: true });
  }
}

test("single, batched, and JSON calls agree on Linux basename semantics", () => {
  const long = "x".repeat(7000);
  const inputs = ["", "/", ".", "..", "dir/.", "dir/..", "dir/file/", "café/雪", long];
  const expected = [null, null, null, null, "dir", null, "file", "雪", long];
  expect(inputs.map(basename)).toEqual(expected);
  expect(basenames(inputs)).toEqual(expected);
  expect(JSON.parse(basenamesJson(JSON.stringify({ paths: inputs })))).toEqual({ names: expected });
  expect(JSON.parse(basenamesJson(String.raw`{"paths":["x\/\u96ea","/","a/\""]}`))).toEqual({
    names: ["雪", null, '"'],
  });
  expect(basenames([])).toEqual([]);
});

test("strict JSON rejects unknown fields, malformed input and trailing data", () => {
  for (const input of [
    '{"paths":["x"],"extra":0}',
    String.raw`{"paths":["x"],"\u006fther":0}`,
    String.raw`{"paths":["\q"]}`,
    '{"paths":[null]}',
    '{"paths":[],',
    '{"paths":[]}{}',
    '{"paths":[]} true',
    "{}",
  ]) {
    expect(() => basenamesJson(input)).toThrow();
  }
});

test("positional reads reuse large Buffer views and leave bytes past the count untouched", () => {
  const data = Buffer.alloc(80_000, 0x37);
  withFile(data, (path) => {
    const reader = new Reader(path);
    try {
      const backing = Buffer.alloc(70_004, 0xff);
      const buf = backing.subarray(2, -2);
      expect(reader.readInto(buf, 4n)).toBe(buf.length);
      expect(buf).toEqual(data.subarray(4, 70_004));
      expect(backing.subarray(0, 2)).toEqual(Buffer.alloc(2, 0xff));
      expect(backing.subarray(-2)).toEqual(Buffer.alloc(2, 0xff));
      buf.fill(0xff);
      expect(reader.readInto(buf, 79_997n)).toBe(3);
      expect(buf.subarray(0, 3)).toEqual(data.subarray(79_997));
      expect(buf.subarray(3)).toEqual(Buffer.alloc(buf.length - 3, 0xff));
      expect(reader.readInto(buf, 80_000n)).toBe(0);
      expect(reader.readInto(Buffer.alloc(0), 0n)).toBe(0);
    } finally {
      reader.close();
    }
    expect(readFileSync(path)).toEqual(data);
  });
});

test("offsets are lossless bigint values and a closed reader stays closed", () => {
  withFile(Buffer.from("abcd"), (path) => {
    const reader = new Reader(path);
    const buf = Buffer.alloc(2, 0xff);
    try {
      expect(reader.readInto(buf, 1n)).toBe(2);
      expect(buf.toString()).toBe("bc");
      expect(reader.readInto(buf, (1n << 53n) + 1n)).toBe(0);
      for (const offset of [-1n, 1n << 63n, (1n << 64n) + 1n]) {
        expect(() => reader.readInto(buf, offset)).toThrow(/offset/i);
      }
      expect(buf.toString()).toBe("bc");
    } finally {
      reader.close();
      reader.close();
    }
    expect(() => reader.readInto(buf, 0n)).toThrow(/closed/i);
  });
});

test("the wrapper and native entry both reject shared backing even with a shadowed buffer property", () => {
  withFile(Buffer.from("abcd"), (path) => {
    const native = createRequire(import.meta.url)("./dist/linux_link.node");
    for (const Read of [Reader, native.Reader]) {
      const reader = new Read(path);
      try {
        const shared = new SharedArrayBuffer(4);
        const buf = Buffer.from(shared).fill(0xff);
        Object.defineProperty(buf, "buffer", { value: new ArrayBuffer(4) });
        expect(() => reader.readInto(buf, 0n)).toThrow(/SharedArrayBuffer/);
        expect(Array.from(new Uint8Array(shared))).toEqual([0xff, 0xff, 0xff, 0xff]);
      } finally {
        reader.close();
      }
    }
  });
});
