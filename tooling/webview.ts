import { randomUUID } from "node:crypto";
import { existsSync, mkdirSync, readFileSync, realpathSync, renameSync, rmSync, statSync, writeFileSync } from "node:fs";
import { delimiter, dirname, isAbsolute, join, resolve } from "node:path";

import { dev } from "./webview-dev";

const root = resolve(import.meta.dir, "..");
const receipt = join(root, "target", "webview-process.json");
const provider = "examples/webview/provider/Cargo.toml";
const app = "examples/webview/app/Cargo.toml";
const pinPattern = /^[a-f0-9]{64}$/i;
const targetPattern = /^[a-z0-9][a-z0-9_-]*$/i;
const protocol = 2;

type Authorization = { path: string; sha256: string };

function toolchain() {
  const rustup = Bun.which("rustup");
  if (rustup) {
    const result = Bun.spawnSync([rustup, "which", "cargo"], { cwd: root, stderr: "inherit" });
    checkExit(result, "locating Cargo");
    const cargo = result.stdout.toString().trim();
    if (!isAbsolute(cargo)) throw new Error("rustup did not report an absolute Cargo path");
    return { cargo, env: { ...Bun.env, PATH: `${dirname(cargo)}${delimiter}${Bun.env.PATH ?? ""}` } };
  }
  return { cargo: "cargo", env: Bun.env };
}

function checkExit(result: { exitCode: number | null; signalCode?: string | number | null }, label: string) {
  if (result.signalCode) {
    console.error(`${label} terminated by ${result.signalCode}`);
    process.kill(process.pid, result.signalCode);
    process.exit(1);
  }
  if (result.exitCode !== 0) {
    console.error(`${label} failed (exit ${result.exitCode ?? "unknown"})`);
    process.exit(result.exitCode || 1);
  }
}

function prepare(target: string | undefined) {
  if (target !== undefined && !targetPattern.test(target)) throw new Error("invalid Rust target triple");
  const { cargo, env } = toolchain();
  const rustc = Bun.spawnSync([env.RUSTC || "rustc", "-vV"], { cwd: root, env, stderr: "inherit" });
  checkExit(rustc, "reading the Rust host target");
  const host = /^host: (\S+)$/m.exec(rustc.stdout.toString())?.[1];
  if (!host || !targetPattern.test(host)) throw new Error("rustc did not report a valid host target");

  const result = Bun.spawnSync(
    [cargo, "prebind-build", ...(target ? [target] : []), "--manifest-path", provider],
    { cwd: root, env: { ...env, CARGO_TARGET_DIR: join(root, "target") }, stdin: "inherit", stderr: "inherit" },
  );
  checkExit(result, "building the local WebView provider");
  const report = result.stdout.toString().trimEnd();
  const fields = new Map<string, string>();
  for (const line of report.split(/\r?\n/)) {
    const match = /^(artifact|sha256|protocol|target|size)=(.+)$/.exec(line);
    if (!match || fields.has(match[1])) throw new Error("unexpected prebind-builder report");
    fields.set(match[1], match[2]);
  }
  const path = fields.get("artifact");
  const sha256 = fields.get("sha256");
  const triple = fields.get("target");
  const size = fields.get("size");
  if (!path || !isAbsolute(path) || !sha256 || !pinPattern.test(sha256) ||
      !triple || !targetPattern.test(triple) || triple !== (target ?? host) ||
      fields.get("protocol") !== String(protocol) || !size || !/^[1-9]\d*$/.test(size)) {
    throw new Error(`prebind-builder did not report a complete protocol ${protocol} executable for the requested target`);
  }
  const filename = triple.includes("-windows-") ? "webview-provider.exe" : "webview-provider";
  const expected = join(root, "dist", triple, sha256, filename);
  const info = statSync(path, { bigint: true });
  if (realpathSync(path) !== realpathSync(expected) || !info.isFile() || info.size !== BigInt(size)) {
    throw new Error("prebind-builder reported an unexpected artifact path or size");
  }
  console.log(report);
  if (triple !== host) {
    console.log("Built for a different target; the local authorization receipt was not changed.");
    return;
  }
  mkdirSync(dirname(receipt), { recursive: true });
  const tmp = `${receipt}.${randomUUID()}`;
  try {
    writeFileSync(tmp, `${JSON.stringify({ path, sha256, protocol }, null, 2)}\n`, { mode: 0o600, flag: "wx" });
    renameSync(tmp, receipt);
  } finally {
    rmSync(tmp, { force: true });
  }
  console.log(`Authorized this trusted local build in ${receipt}`);
}

function authorization(): Authorization {
  const { PREBIND_WEBVIEW_PATH: path, PREBIND_WEBVIEW_SHA256: sha256 } = Bun.env;
  if (path !== undefined || sha256 !== undefined) {
    if (!path || !sha256 || !pinPattern.test(sha256)) {
      throw new Error("set both PREBIND_WEBVIEW_PATH and PREBIND_WEBVIEW_SHA256 (64 hexadecimal digits)");
    }
    return { path: resolve(root, path), sha256 };
  }
  if (!existsSync(receipt)) {
    throw new Error("no local provider authorized; run `bun run webview:prepare` or set the explicit path and pin");
  }
  const local = JSON.parse(readFileSync(receipt, "utf8"));
  if (!local || typeof local.path !== "string" || !isAbsolute(local.path) ||
      typeof local.sha256 !== "string" || !pinPattern.test(local.sha256)) {
    throw new Error(`invalid local authorization receipt: ${receipt}`);
  }
  if (local.protocol !== protocol) {
    throw new Error(`local provider receipt requires protocol ${protocol}; run \`bun run webview:prepare\``);
  }
  return { path: local.path, sha256: local.sha256 };
}

function run(smoke: boolean) {
  const { path, sha256 } = authorization();
  if (!existsSync(path)) throw new Error(`authorized provider does not exist: ${path}`);
  const { cargo, env } = toolchain();
  const result = Bun.spawnSync(
    [cargo, "run", "--locked", "-j2", "--manifest-path", app, "--", path, sha256, ...(smoke ? ["--smoke"] : [])],
    { cwd: root, env: { ...env, CARGO_TARGET_DIR: join(root, "target", "webview-app") }, stdin: "inherit", stdout: "inherit", stderr: "inherit" },
  );
  checkExit(result, "running the WebView app");
}

try {
  const [command, ...args] = Bun.argv.slice(2);
  if (command === "prepare" && args.length <= 1) prepare(args[0]);
  else if ((command === "run" || command === "smoke") && args.length === 0) run(command === "smoke");
  else if (command === "dev" && args.length === 0) {
    process.exitCode = await dev({ root, ...toolchain(), authorization: authorization() });
  } else throw new Error("usage: bun tooling/webview.ts prepare [target] | run | smoke | dev");
} catch (error) {
  console.error(`webview: ${error instanceof Error ? error.message : String(error)}`);
  process.exit(1);
}
