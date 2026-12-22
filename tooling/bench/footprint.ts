// Linux only. Input: trusted project directory left by desktop.ts.
import { mkdtempSync, readFileSync, readdirSync, statSync } from "node:fs";
import { join, resolve } from "node:path";

if (process.platform !== "linux" || !Bun.argv[2]) throw Error("expected Linux desktop fixture directory");
const root = resolve(Bun.argv[2]);
const cargo = Bun.spawnSync(["rustup", "which", "cargo"]).stdout.toString().trim();
const dir = mkdtempSync(resolve("target/footprint-"));
function read(path: string): string {
  try { return readFileSync(path, "utf8"); } catch { return ""; } // exited process
}
function rss(pid: number, seen = new Set<number>()): number {
  if (seen.has(pid)) return 0;
  seen.add(pid);
  const path = `/proc/${pid}`;
  const own = Number(read(`${path}/status`).match(/^VmRSS:\s+(\d+) kB/m)?.[1] ?? 0);
  let tasks: string[];
  try { tasks = readdirSync(`${path}/task`); } catch { return own; }
  let total = own;
  for (const task of tasks) {
    const children = read(`${path}/task/${task}/children`).match(/\d+/g) ?? [];
    for (const child of children) total += rss(Number(child), seen);
  }
  return total;
}
async function measure(cmd: string[], cwd: string, target: string) {
  const p = Bun.spawn(cmd, { cwd, env: { ...process.env, CARGO_TARGET_DIR: target,
    CARGO_PROFILE_DEV_DEBUG: "0", RUSTC_WRAPPER: "", GDK_BACKEND: "x11", LIBGL_ALWAYS_SOFTWARE: "1" },
    stdout: "inherit", stderr: "inherit" });
  let peak = 0;
  while (p.exitCode === null && !p.signalCode) {
    peak = Math.max(peak, rss(p.pid));
    await Bun.sleep(40);
  }
  if (await p.exited !== 0 || !peak) throw Error(`invalid sample: ${cmd[0]}`);
  return peak;
}
for (const mode of ["micro", "lite", "standard", "direct"]) {
  const cwd = join(root, mode);
  const target = join(dir, mode);
  const buildKiB = await measure([cargo, "build", "--locked", "--offline", "-j2"], cwd, target);
  const app = join(target, "debug", mode);
  const launchKiB = await measure([app], cwd, target);
  const providers = mode === "direct" ? [] : JSON.parse(readFileSync(join(cwd, ".prebind/prebind.lock"), "utf8")).index.entries;
  const providerBytes = providers.map((p: { path: string }) => statSync(join(cwd, ".prebind", p.path)).size);
  console.error(JSON.stringify({ mode, buildKiB, launchKiB, appBytes: statSync(app).size, providerBytes }));
}
