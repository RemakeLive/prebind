// Measure edit -> changed output, including the actual Prebind watcher and pinned SQLite IPC.
import { appendFileSync, mkdtempSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { resolve } from "node:path";

const [cli, catalog, pin, mode, ...extra] = Bun.argv.slice(2);
const compare = mode === "--compare-cli";
const leanCompare = mode === "--lean-compare";
const leanMatrix = mode === "--lean-matrix";
const secondCli = compare || leanCompare;
if (!cli || !catalog || !/^[a-f0-9]{64}$/.test(pin ?? "") || (secondCli ? extra.length !== 1 || !extra[0] : extra.length) ||
    !secondCli && !leanMatrix &&
    (mode && !["--turbo-matrix", "--digest-matrix", "--direct-matrix", "--session-matrix", "--cranelift-matrix"].includes(mode)))
  throw Error("expected installed cargo-prebind, catalog directory and trusted index SHA256 [--turbo-matrix|--digest-matrix|--direct-matrix|--session-matrix|--cranelift-matrix|--lean-matrix|--compare-cli SECOND_CLI|--lean-compare SECOND_CLI]");
const session = mode === "--session-matrix";
const codegen = mode === "--cranelift-matrix";
const isolated = session || codegen || compare || leanCompare || leanMatrix || mode === "--direct-matrix";
const dir = mkdtempSync(resolve(isolated ? tmpdir() : "target", "watch-"));
const env = { ...process.env, CARGO_NET_OFFLINE: "true", RUSTC_WRAPPER: "",
  PREBIND_CACHE_DIR: `${dir}/cache`, CARGO_PROFILE_DEV_DEBUG: isolated ? undefined : "0" };
let compiler: string | undefined;
if (leanMatrix || leanCompare) {
  const version = Bun.spawnSync(["rustc", "-vV"], { env });
  if (!version.success) throw Error(version.stderr.toString());
  compiler = version.stdout.toString().trim();
}
if (codegen || compare) {
  const which = (tool: string) => {
    const result = Bun.spawnSync(["rustup", "which", "--toolchain", "nightly", tool]);
    if (!result.success) throw Error(result.stderr.toString());
    return result.stdout.toString().trim();
  };
  Object.assign(env, { RUSTUP_TOOLCHAIN: "nightly", CARGO: which("cargo"), RUSTC: which("rustc"),
    RUSTC_WORKSPACE_WRAPPER: "", CARGO_ENCODED_RUSTFLAGS: "", RUSTFLAGS: undefined,
    CARGO_TARGET_DIR: undefined, RUSTC_BOOTSTRAP: undefined });
  const version = Bun.spawnSync([which("rustc"), "-vV"], { env });
  if (!version.success) throw Error(version.stderr.toString());
  compiler = version.stdout.toString().trim();
}
const binaries = secondCli ? await Promise.all([cli, extra[0]].map(async path =>
  new Bun.CryptoHasher("sha256").update(await Bun.file(path).arrayBuffer()).digest("hex"))) : undefined;
if (binaries && binaries[0] === binaries[1]) throw Error("expected different CLI binaries");
const rows = [];
// Reverse the second pass so each configuration has the same mean run position.
// Bits: Forge, Turbo, direct, auto, persistent, Cranelift, second CLI, lean.
const order = leanCompare ? [138, 202, 202, 138, 202, 138, 138, 202] :
  leanMatrix ? [10, 138, 138, 10, 138, 10, 10, 138] :
  compare ? [2, 66, 66, 2, 66, 2, 2, 66] :
  codegen ? [2, 34, 34, 2, 34, 2, 2, 34] :
  session ? [2, 3, 6, 10, 26, 26, 10, 6, 3, 2] :
  mode === "--direct-matrix" ? [2, 3, 6, 6, 3, 2] :
  mode ? [0, 3, 1, 2, 2, 1, 3, 0] : [0, 1, 1, 0];
const stages = ["prepare_us", "verify_us", "select_us", "build_us", "stage_us", "restart_us"];
for (const [i, variant] of order.entries()) {
  const forge = Boolean(variant & 1);
  const turbo = Boolean(variant & 2);
  const direct = Boolean(variant & 4);
  const auto = Boolean(variant & 8);
  const persist = Boolean(variant & 16);
  const cranelift = Boolean(variant & 32);
  const cwd = `${dir}/app${i}`;
  const candidate = Boolean(variant & 64);
  const lean = Boolean(variant & 128);
  const command = (...args: string[]) => [resolve(candidate ? extra[0] : cli), "prebind", ...args];
  function link(...args: string[]) {
    const p = Bun.spawnSync(command(...args), { cwd: args[0] === "new" ? dir : cwd, env });
    if (!p.success) throw Error(p.stderr.toString());
  }
  link("new", cwd, "--profile", "micro", ...(lean ? ["--lean"] : []));
  if (!leanMatrix && !leanCompare && (mode === "--digest-matrix" || isolated))
    appendFileSync(`${cwd}/Cargo.toml`, '\n[profile.dev.package.hmac-sha256]\nopt-level = 3\n');
  link("catalog", "import", resolve(catalog), pin);
  link("add", "sqlite");
  link("install");
  function edit(n: number) {
    writeFileSync(`${cwd}/src/main.rs`, `include!("../.prebind/modules.rs");
fn main() -> prebind::Result<()> {
    sqlite::with(|db| {
        let id = db.db_open(":memory:".into())?;
        let rows = db.db_query(id.clone(), "select ${n}".into(), vec![], 1)?;
        assert_eq!(rows, vec![vec![sqlite::Cell::Integer(${n})]]);
        db.db_close(id)
    })?;
    println!("verified=${n}");
    Ok(())
}
`);
  }
  edit(0);
  const flags = [...(cranelift ? ["--backend", "cranelift"] : forge ? ["--forge"] : direct || auto ? ["--backend", auto ? "auto" : "rustc"] : []),
    ...(persist ? ["--persist", "sqlite"] : []),
    ...(turbo ? ["--turbo"] : []), ...(mode ? ["--timings"] : [])];
  const proc = Bun.spawn(command("dev", ...flags), {
    cwd, env, stdin: "pipe", stdout: "pipe", stderr: "pipe",
  });
  const diagnostics = new Response(proc.stderr).text();
  const reader = proc.stdout.getReader();
  const decoder = new TextDecoder();
  let pending = "";
  async function wait(n: number) {
    const timer = setTimeout(() => proc.stdin.end(), 60_000);
    try {
      for (;;) {
        const { done, value } = await reader.read();
        if (done) throw Error(`watcher closed before edit ${n}`);
        pending += decoder.decode(value, { stream: true });
        const lines = pending.split(/\r?\n/);
        pending = lines.pop()!;
        for (const line of lines) {
          if (!line.startsWith("verified=")) continue;
          if (line !== `verified=${n}`) throw Error(`unexpected result: ${line}`);
          return;
        }
      }
    } finally {
      clearTimeout(timer);
    }
  }
  const editsMs = [];
  try {
    await wait(0);
    for (let n = 1; n <= 5; n++) {
      const start = performance.now();
      edit(n);
      await wait(n);
      editsMs.push(performance.now() - start);
    }
  } finally {
    proc.stdin.end();
    const code = await proc.exited;
    if (code !== 0 || editsMs.length !== 5) throw Error(`watcher failed (${code}): ${await diagnostics}`);
  }
  const log = await diagnostics;
  if (!mode) {
    rows.push({ forge, editsMs });
    continue;
  }
  const timings = log.split(/\r?\n/).filter(l => l.startsWith("prebind-dev-timing="))
    .map(l => JSON.parse(l.slice("prebind-dev-timing=".length)));
  if (timings.length !== editsMs.length + 1) throw Error(`unexpected launch count: ${log}`);
  for (const [n, t] of timings.entries()) {
    const sum = stages.reduce((a, key) => a + t[key], 0);
    if (t.backend !== (cranelift ? "cranelift" : forge ? "forge" : (direct || auto) && n > 0 ? "rustc" : "cargo") || t.turbo !== turbo ||
        t.metadata_hit !== (turbo && n > 0) ||
        [...stages, "debounce_us", "total_us"].some(k => !Number.isSafeInteger(t[k]) || t[k] < 0) ||
        sum > t.total_us || t.total_us - sum >= stages.length)
      throw Error(`inconsistent stage profile for launch ${n}: ${JSON.stringify(t)}`);
  }
  rows.push({ forge, turbo, ...(direct && { direct }), ...(session && { auto, persist }), ...(codegen && { cranelift }), ...(secondCli && { candidate }), ...((leanMatrix || leanCompare) && { auto, lean }), editsMs, launches: timings });
}
console.log(JSON.stringify({ pin, mode, compiler, binaries, rows }, null, 2));
