import { realpathSync, watch } from "node:fs";
import { delimiter, dirname, isAbsolute, join, resolve } from "node:path";
import { createInterface } from "node:readline";

const root = resolve(import.meta.dir, "..");
const source = join(root, "examples", "live", "src", "bin");
const manifest = join(root, "examples", "live", "Cargo.toml");
const target = resolve(root, Bun.env.CARGO_TARGET_DIR ?? "target");
const executable = process.platform === "win32" ? ".exe" : "";

function toolchain() {
  const rustup = Bun.which("rustup");
  if (!rustup) return { cargo: "cargo", env: Bun.env };
  const found = Bun.spawnSync([rustup, "which", "cargo"], { cwd: root, stderr: "inherit" });
  const cargo = found.stdout.toString().trim();
  if (found.exitCode !== 0 || !isAbsolute(cargo)) throw new Error("cannot locate Cargo");
  return { cargo, env: { ...Bun.env, PATH: `${dirname(cargo)}${delimiter}${Bun.env.PATH ?? ""}` } };
}

type Artifact = { path: string; pin: string };

async function main() {
  const { cargo, env } = toolchain();
  let stopping = false;
  let changed = false;
  let running: Promise<void> | undefined;
  let timer: ReturnType<typeof setTimeout> | undefined;
  let reader: ReturnType<typeof createInterface> | undefined;
  const launch = (artifact: Artifact) => Bun.spawn(
    [join(target, "debug", `live-host${executable}`), "--watch", artifact.path, artifact.pin],
    { cwd: root, stdin: "pipe", stdout: "inherit", stderr: "inherit" },
  );
  let host: ReturnType<typeof launch> | undefined;

  async function buildProvider(): Promise<Artifact> {
    const builder = Bun.spawn([cargo, "prebind-build", "--manifest-path", manifest, "--bin", "live-v1"], {
      cwd: root, env, stdin: "ignore", stdout: "pipe", stderr: "inherit",
    });
    const [status, report] = await Promise.all([builder.exited, new Response(builder.stdout).text()]);
    if (status !== 0) throw new Error("provider build failed");
    const lines = report.trim().split(/\r?\n/);
    const fields = new Map(lines.map(line => line.split(/=(.*)/s, 2) as [string, string]));
    const path = fields.get("artifact");
    const pin = fields.get("sha256");
    const triple = fields.get("target");
    if (lines.length !== 5 || fields.size !== 5 || fields.get("protocol") !== "2" ||
        !pin || !/^[a-f0-9]{64}$/.test(pin) || !triple || !/^[a-z0-9_-]+$/i.test(triple) ||
        !path || !isAbsolute(path) ||
        realpathSync(path) !== realpathSync(join(root, "dist", triple, pin, `live-v1${executable}`))) {
      throw new Error("builder returned an unexpected artifact identity");
    }
    return { path, pin };
  }

  function send(command: object) {
    if (stopping || !host || host.exitCode !== null) return;
    const message = `${JSON.stringify(command)}\n`;
    if (Buffer.byteLength(message) > 8192) {
      console.error("live: command exceeds 8 KiB");
      return;
    }
    host.stdin.write(message);
    host.stdin.flush();
  }

  function schedule() {
    if (stopping || running || !host || timer !== undefined) return;
    timer = setTimeout(() => {
      timer = undefined;
      changed = false;
      running = buildProvider()
        .then(artifact => send({ op: "reload", ...artifact }))
        .catch(error => console.error(`live: ${error.message}; keeping last working provider`))
        .finally(() => {
          running = undefined;
          if (changed) schedule();
        });
    }, 100);
  }

  const watcher = watch(source, (_event, file) => {
    if (file !== null && file !== "live-v1.rs") return;
    changed = true;
    schedule();
  });

  function stop() {
    if (stopping) return;
    stopping = true;
    watcher.close();
    clearTimeout(timer);
    reader?.close();
    if (host?.exitCode === null) host.stdin.end();
  }

  process.on("SIGINT", stop);
  process.on("SIGTERM", stop);
  try {
    const build = Bun.spawn([cargo, "build", "--locked", "-j2", "-p", "prebind-live-example", "--bin", "live-host"], {
      cwd: root, env: { ...env, CARGO_TARGET_DIR: target }, stdin: "ignore", stdout: "inherit", stderr: "inherit",
    });
    if (await build.exited !== 0) throw new Error("host build failed");
    if (stopping) return;
    const initial = await buildProvider();
    if (stopping) return;
    host = launch(initial);
    if (changed) schedule();
    reader = createInterface({ input: process.stdin, terminal: false });
    reader.on("close", stop);
    reader.on("line", line => {
      if (line === "quit") stop();
      else if (line === "view" || line === "recover") send({ op: line });
      else if (line === "increment" || line.startsWith("label ")) send({ op: "command", name: line });
      else console.error("live: commands: increment, label TEXT, view, recover, quit");
    });
    const status = await host.exited;
    if (status !== 0 && !stopping) throw new Error(`host exited with status ${status}`);
  } finally {
    stop();
    await running;
    process.off("SIGINT", stop);
    process.off("SIGTERM", stop);
  }
}

try {
  if (Bun.argv.length !== 2) throw new Error("usage: bun tooling/live.ts");
  await main();
} catch (error) {
  console.error(`live: ${error instanceof Error ? error.message : String(error)}`);
  process.exitCode = 1;
}
