import { Buffer } from "node:buffer";
import { createRequire } from "node:module";

type NativeReader = {
  readInto(buffer: Buffer, offset: bigint): number;
  close(): void;
};

type NativeBinding = {
  basename(path: string): string | null | undefined;
  basenames(paths: string[]): (string | null)[];
  basenamesJson(input: string): string;
  Reader: new (path: string) => NativeReader;
};

const native: NativeBinding = createRequire(import.meta.url)("./dist/linux_link.node");
const isBuffer = Buffer.isBuffer;

export function basename(path: string): string | null {
  return native.basename(path) ?? null;
}

export function basenames(paths: string[]): (string | null)[] {
  return native.basenames(paths);
}

export function basenamesJson(input: string): string {
  return native.basenamesJson(input);
}

export class Reader {
  #native: NativeReader;

  constructor(path: string) {
    this.#native = new native.Reader(path);
  }

  readInto(buffer: Buffer, offset: bigint): number {
    if (!isBuffer(buffer)) throw new TypeError("Expected a Buffer");
    return this.#native.readInto(buffer, offset);
  }

  close(): void {
    this.#native.close();
  }
}
