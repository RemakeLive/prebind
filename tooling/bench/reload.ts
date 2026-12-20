// Drive a private copy under Xvfb. The endpoint is the page ACK, not Cargo exit.
import assert from "node:assert/strict";
import { cpSync, mkdirSync, mkdtempSync, readFileSync, readdirSync, renameSync, statSync, writeFileSync } from "node:fs";
import { basename, dirname, join, resolve } from "node:path";
import { createInterface } from "node:readline";
import { Readable } from "node:stream";

const root = resolve(import.meta.dir, "../..");
const [destination = "results/reload", provider, pin] = Bun.argv.slice(2);
const output = resolve(destination);
const phases = ["html", "rust-view", "rust-host"] as const;
type Phase = typeof phases[number];
type Ack = { revision: number; pid: number; replies: number; at: number };
type Sample = { phase: Phase; round: number; ms: number; restarted: boolean; publishedMs?: number };

async function capture(path: string, sha256: string) {
  assert(process.platform === "linux" && Bun.env.DISPLAY, "Run under xvfb-run on Linux");
  assert(/^[0-9a-f]{64}$/i.test(sha256));
  mkdirSync(output);
  mkdirSync(join(root, "target"), { recursive: true });
  const scratch = mkdtempSync(join(root, "target/reload-bench-"));
  console.log("Isolated copy:", scratch);
  for (const part of ["tooling", "package.json", "examples/webview/app", "examples/webview/ui.rs",
    "crates/link-consumer", "crates/link-abi", "crates/link-macros"]) {
    const dest = join(scratch, part);
    mkdirSync(dirname(dest), { recursive: true });
    cpSync(join(root, part), dest, {
      recursive: true, filter: file => ![".git", "target", "dist", "node_modules"].includes(basename(file)),
    });
  }
  const app = join(scratch, "examples/webview/app");
  const files = { html: "index.html", "rust-view": "src/view.rs", "rust-host": "src/main.rs" };
  const original = Object.fromEntries(phases.map(key => [key, readFileSync(join(app, files[key]), "utf8")]));
  const child = Bun.spawn([process.execPath, "tooling/webview.ts", "dev"], {
    cwd: scratch, stdout: "pipe", stderr: "inherit", stdin: "ignore",
    env: {
      ...Bun.env, GDK_BACKEND: "x11", LIBGL_ALWAYS_SOFTWARE: "1", CARGO_NET_OFFLINE: "true",
      RUSTC_WRAPPER: "", RUSTC_WORKSPACE_WRAPPER: "", LINK_WEBVIEW_PATH: resolve(path),
      LINK_WEBVIEW_SHA256: sha256,
    },
  });
  const lines = createInterface({ input: Readable.fromWeb(child.stdout) });
  const iterator = lines[Symbol.asyncIterator]();
  async function ack(): Promise<Ack> {
    for (;;) {
      const line = await iterator.next();
      if (line.done) throw new Error("Dev supervisor exited before the WebView confirmed the edit");
      const match = /link-dev: ready rev=(\d+) pid=(\d+) replies=(\d+)/.exec(line.value);
      if (match) return { revision: +match[1], pid: +match[2], replies: +match[3], at: performance.now() };
      console.log(line.value);
    }
  }
  async function waitAck() {
    let timer: ReturnType<typeof setTimeout> | undefined;
    try {
      return await Promise.race([ack(), new Promise<never>((_, reject) => {
        timer = setTimeout(() => reject(new Error("No WebView ACK within 30 s")), 30_000);
      })]);
    } finally {
      clearTimeout(timer);
    }
  }
  const samples: Sample[] = [];
  try {
    let previous = await waitAck();
    const session = readdirSync(join(scratch, "target")).find(name => name.startsWith("webview-dev-"));
    assert(session);
    const preview = join(scratch, "target", session, "preview.html");
    for (let round = 1; round <= 5; round++) {
      for (const phase of phases) {
        const target = join(app, files[phase]);
        const source = original[phase];
        const edited = phase === "html"
          ? source.replace("A local WebView connected", `Preview ${round}: a local WebView connected`)
          : phase === "rust-view" ? source.replace("A signal through Rust.", `Rust view ${round}.`)
          : source.replace("let count = ui.webview_dev(", `eprintln!("dev host ${round}");\n    let count = ui.webview_dev(`);
        assert.notEqual(edited, source, `Missing ${phase} edit marker`);
        // Vary delay to avoid sampling the same point in the watcher's poll interval.
        await Bun.sleep(150 + 17 * round);
        writeFileSync(`${target}.swap`, edited, { flag: "wx" });
        const wallStart = Date.now();
        const start = performance.now();
        renameSync(`${target}.swap`, target);
        const next = await waitAck();
        const restarted = previous.pid !== next.pid;
        assert.equal(restarted, phase === "rust-host", `${phase} PID change`);
        if (!restarted) assert(next.revision > previous.revision, "Stale acknowledgement");
        const publishedMs = restarted ? undefined : Math.round(statSync(preview).mtimeMs - wallStart);
        if (!restarted) assert(readFileSync(preview, "utf8").includes(
          phase === "html" ? `Preview ${round}:` : `Rust view ${round}.`));
        samples.push({ phase, round, ms: Number((next.at - start).toFixed(2)), restarted, publishedMs });
        previous = next;
        console.log(phase, samples.at(-1)!.ms, "ms", publishedMs ?? "restart");
        writeFileSync(join(output, "samples.json"), JSON.stringify({ sha256, samples }, null, 2) + "\n");
      }
    }
  } finally {
    child.kill("SIGTERM");
    await child.exited;
    lines.close();
  }
}

if (provider || pin) {
  assert(provider && pin, "Expected NEW_DIR PATH TRUSTED_SHA256");
  await capture(provider, pin);
}
const data: Sample[] = JSON.parse(readFileSync(join(output, "samples.json"), "utf8")).samples;
for (const phase of phases) {
  const samples = data.filter(s => s.phase === phase);
  assert.equal(samples.length, 5);
  assert(samples.every(s => s.ms > 0 && s.restarted === (phase === "rust-host")));
  const times = samples.map(s => s.ms).sort((a, b) => a - b);
  console.log(phase, "min/median/max ms", times[0], times[2], times[4]);
}
