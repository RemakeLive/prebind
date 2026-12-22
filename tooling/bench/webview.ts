// Run from the repository root. Never edit the developer's working copy to time rebuilds.
import assert from "node:assert/strict";
import { copyFileSync, cpSync, existsSync, mkdirSync, mkdtempSync, readFileSync, statSync, writeFileSync } from "node:fs";
import { basename, dirname, join, resolve } from "node:path";

const root = resolve(import.meta.dir, "../..");
const output = resolve(Bun.argv[2] ?? "results/process-build");
const [artifact, pin] = Bun.argv.slice(3);
const phases = ["cold", "warm", "edit"] as const;
type Phase = typeof phases[number];
type Arm = "app" | "source";
type Sample = {
  arm: Arm;
  phase: Phase;
  pair: number;
  ms: number;
  compiled: string[];
  executableBytes: number;
};
const text = (path: string) => readFileSync(path, "utf8");
const ms = (start: number) => Number((performance.now() - start).toFixed(2));

function collect(artifact: string, pin: string) {
  assert(process.platform === "linux", "This capture uses Linux Xvfb; the app itself also supports Windows");
  assert(/^[0-9a-f]{64}$/i.test(pin), "Expected an authorized SHA-256 digest");
  mkdirSync(output);
  mkdirSync(join(root, "target"), { recursive: true });
  const scratch = mkdtempSync(join(root, "target/webview-pair-"));
  const env = {
    ...process.env,
    CARGO_NET_OFFLINE: "true",
    CARGO_TERM_COLOR: "never",
    RUSTC_WRAPPER: "",
    RUSTC_WORKSPACE_WRAPPER: "",
    CARGO_PROFILE_DEV_DEBUG: "0",
  };
  console.log(`Isolated builds: ${scratch}`);
  const t = performance.now();
  const library = join(scratch, "app", "webview-provider");
  mkdirSync(dirname(library));
  copyFileSync(artifact, library);
  const copyMs = ms(t);
  const check = performance.now();
  const digest = Bun.CryptoHasher.hash("sha256", readFileSync(library), "hex");
  assert.equal(digest, pin.toLowerCase());
  const verifyMs = ms(check);
  const sdk = ["crates/prebind", "crates/prebind-webview", "crates/prebind-macros"];
  const inputs: Record<Arm, string[]> = {
    app: ["examples/webview/app", ...sdk],
    source: ["examples/webview/source", "examples/webview/ui.rs", "examples/webview/app/index.html",
      "examples/webview/app/src/view.rs", "examples/webview/app/src/logic.rs", ...sdk],
  };
  const binaries = new Map<Arm, string>();
  const observations: Sample[] = [];
  const summary = {
    artifact: { sha256: digest, bytes: statSync(library).size, copyMs, verifyMs },
    observations,
  };
  const manifest = (arm: Arm) => join(scratch, arm, "examples/webview", arm, "Cargo.toml");
  const html = (arm: Arm) => join(scratch, arm, "examples/webview/app/index.html");
  const original = text(join(root, "examples/webview/app/index.html"));
  for (const arm of ["app", "source"] as const) {
    for (const part of inputs[arm]) {
      const dest = join(scratch, arm, part);
      mkdirSync(dirname(dest), { recursive: true });
      cpSync(join(root, part), dest, {
        recursive: true,
        filter: file => ![".git", "dist", "target"].includes(basename(file)),
      });
    }
    assert(!existsSync(join(scratch, arm, "examples/webview/provider")));
    const tree = Bun.spawnSync(["cargo", "tree", "--locked", "--offline", "--manifest-path", manifest(arm),
      "--edges", "normal,build", "--prefix", "none"], { env, cwd: join(scratch, arm) });
    assert(tree.success, tree.stderr.toString());
    const packages = [...new Set(tree.stdout.toString().trim().split("\n").map(line => line.split(" (")[0]))].sort();
    const names = packages.map(line => line.split(" ")[0]);
    for (const name of ["tao", "wry", "gtk", "webkit2gtk"]) {
      assert.equal(names.includes(name), arm === "source", `${arm}: unexpected dependency graph for ${name}`);
    }
    writeFileSync(join(output, `${arm}-packages.txt`), packages.join("\n") + "\n");
  }
  function build(arm: Arm, phase: Phase, pair: number) {
    const target = join(scratch, arm, "build");
    assert.equal(existsSync(target), phase !== "cold");
    if (phase === "edit") writeFileSync(html(arm), `${original}\n<!-- edit ${pair} -->\n`);
    const start = performance.now();
    const child = Bun.spawnSync(["cargo", "build", "--offline", "--locked", "-j2",
      "--manifest-path", manifest(arm), "--message-format=json-render-diagnostics"], {
      cwd: join(scratch, arm), env: { ...env, CARGO_TARGET_DIR: target },
    });
    const elapsed = ms(start);
    assert(child.success, child.stderr.toString());
    const compiled = new Set<string>();
    for (const line of child.stdout.toString().trim().split("\n")) {
      const msg = JSON.parse(line);
      if (msg.reason !== "compiler-artifact") continue;
      if (!msg.fresh) compiled.add(msg.target.name);
      if (msg.executable && msg.target.kind.includes("bin")) binaries.set(arm, msg.executable);
    }
    const exe = binaries.get(arm);
    assert(exe);
    if (phase === "cold") {
      for (const dep of ["tao", "wry"]) assert.equal(compiled.has(dep), arm === "source");
    } else if (phase === "warm") {
      assert.equal(compiled.size, 0, `Unexpected compilation: ${[...compiled]}`);
    } else {
      assert.deepEqual([...compiled], [basename(exe)]);
    }
    observations.push({ arm, phase, pair, ms: elapsed, compiled: [...compiled].sort(),
      executableBytes: statSync(exe).size });
    writeFileSync(join(output, "builds.json"), JSON.stringify(summary, null, 2) + "\n");
    console.log(`${phase} ${pair} ${arm}: ${elapsed} ms`);
  }

  for (const phase of phases) {
    for (let pair = 0; pair < (phase === "cold" ? 1 : 3); pair++) {
      const order: Arm[] = pair % 2 ? ["source", "app"] : ["app", "source"];
      for (const arm of order) build(arm, phase, pair);
    }
  }
  for (const [arm, exe] of binaries) {
    const args = arm === "app" ? [library, pin, "--smoke"] : ["--smoke"];
    const child = Bun.spawnSync(["timeout", "35s", "xvfb-run", "-a", exe, ...args], {
      cwd: join(scratch, arm), env: { ...env, GDK_BACKEND: "x11", LIBGL_ALWAYS_SOFTWARE: "1" },
    });
    assert(child.success, child.stderr.toString());
    assert(child.stdout.toString().includes("webview: ready"), child.stdout.toString());
    writeFileSync(join(output, `${arm}-smoke.txt`), child.stdout);
  }
}

if (artifact || pin) {
  assert(artifact && pin, "Usage: bun tooling/bench/webview.ts NEW_DIR TRUSTED_PROVIDER SHA256");
  collect(artifact, pin);
}
const results: Sample[] = JSON.parse(text(join(output, "builds.json"))).observations;
for (const phase of phases) {
  const [app, source] = (["app", "source"] as const).map(arm => {
    const values = results.filter(r => r.phase === phase && r.arm === arm).map(r => r.ms).sort((a, b) => a - b);
    assert.equal(values.length, phase === "cold" ? 1 : 3);
    return values[Math.floor(values.length / 2)];
  });
  console.log(`${phase}: consumer ${app} ms, source ${source} ms, ${(source / app).toFixed(2)}x`);
}
