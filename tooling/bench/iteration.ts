// Run from the checkout. Use only a trusted local CLI and independently pinned Math build.
import { mkdirSync, mkdtempSync, readFileSync, writeFileSync } from "node:fs";
import { resolve } from "node:path";

const [cli, provider, pin, matrix, ...extra] = Bun.argv.slice(2);
if (!cli || !provider || !/^[a-f0-9]{64}$/.test(pin ?? "") || extra.length ||
    (matrix !== undefined && matrix !== "--linkers" && matrix !== "--codegen")) {
  throw Error("usage: bun tooling/bench/iteration.ts CLI MATH_EXE SHA256 [--linkers|--codegen]");
}
const codegen = matrix === "--codegen";
const root = process.cwd();
const env = { ...process.env, RUSTC_WRAPPER: "", CARGO_INCREMENTAL: "1" };
function run(cmd: string[], cwd = root, extra = {}) {
  const start = performance.now();
  const result = Bun.spawnSync(cmd, { cwd, env: { ...env, ...extra }, maxBuffer: 16 << 20 });
  const ms = performance.now() - start;
  if (!result.success) throw Error(`${cmd[0]}: ${result.stderr.toString()}`);
  return { ms, out: result.stdout.toString().trim() };
}
const dir = mkdtempSync(resolve("target/iteration-"));
mkdirSync(`${dir}/src`);
const contract = `${dir}/math.json`;
writeFileSync(contract, run([cli, "export", "examples/portable/src/math.rs", "Math", "1.0.0"]).out);
writeFileSync(`${dir}/src/math.rs`, run([cli, "generate", contract, "--lite"]).out);
writeFileSync(`${dir}/Cargo.toml`, `[package]
name = "iteration"
edition = "2021"
version = "0.1.0"
[workspace]
[dependencies]
prebind = { package = "prebind-lite", path = ${JSON.stringify(resolve("crates/prebind-lite"))}, default-features = false, features = ["micro"] }
`);
function edit(n: number) {
  writeFileSync(`${dir}/src/main.rs`, `mod math;
fn main() -> prebind::Result<()> {
    let args: Vec<_> = std::env::args().collect();
    let runtime = prebind::Runtime::spawn(std::path::Path::new(&args[1]), &args[2], std::time::Duration::from_secs(5))?;
    let mut client = math::MathClient::resolve(runtime)?;
    println!("{}", client.add(${n}, 11)?);
    Ok(())
}
`);
}
edit(0);
const which = (tool: string) => run(["rustup", "which", ...(codegen ? ["--toolchain", "nightly"] : []), tool]).out;
const rustc = which("rustc");
const cargo = which("cargo");
run([cargo, "generate-lockfile", "--offline"], dir);
const modes: Record<string, string[]> = codegen ? {
  llvm: [cargo, "build"],
  cranelift: [cargo, "build"],
} : matrix ? {
  cargo: [cargo, "build"],
  kache: [cargo, "build"],
  lld: [cargo, "build"],
  mold: [cargo, "build"],
  forge: ["forge", "build", "--no-llvm-fallback", "--no-store"],
} : {
  cargo: [cargo, "build"],
  forge: ["forge", "build", "--no-llvm-fallback", "--no-store"],
  shared: ["forge", "build", "--no-llvm-fallback"],
};
const linker = { lld: "/usr/bin/ld.lld", mold: "/usr/bin/mold" };
const kache = matrix === "--linkers" ? Bun.which("kache") : undefined;
if (matrix === "--linkers" && (!kache || process.platform !== "linux")) throw Error("linker matrix requires Linux and Kache");
const versions = codegen ? { cargo: run([cargo, "-V"]).out, compiler: run([rustc, "-vV"]).out } : matrix ? {
  kache: run([kache!, "--version"]).out,
  clang: run(["/usr/bin/clang", "--version"]).out.split("\n")[0],
  lld: run([linker.lld, "--version"]).out,
  mold: run([linker.mold, "--version"]).out,
} : undefined;
const samples = [];
for (let round = 0; round < (codegen ? 6 : Object.keys(modes).length); round++) {
  const order = Object.entries(modes);
  const offset = round % order.length;
  for (const [mode, cmd] of [...order.slice(offset), ...order.slice(0, offset)]) {
    const target = `${dir}/${mode}-${round}`;
    const ld = mode === "lld" || mode === "mold" ? linker[mode] : undefined;
    const build = () => run([...cmd, "--locked", "--offline", "-j2"], dir, {
      CARGO_TARGET_DIR: target,
      ...(cmd[0] === cargo ? { RUSTC: rustc } : {}),
      ...(codegen ? { RUSTC_WORKSPACE_WRAPPER: "", CARGO_ENCODED_RUSTFLAGS: `-Zcodegen-backend=${mode}` } :
        matrix ? { RUSTC_WORKSPACE_WRAPPER: "", CARGO_ENCODED_RUSTFLAGS: ld
        ? `-Clinker=/usr/bin/clang\x1f-Clink-arg=--ld-path=${ld}` : "" } : {}),
      ...(mode === "kache" ? { RUSTC_WRAPPER: kache! } : {}),
    }).ms;
    const check = (n: number) => {
      if (run([`${target}/debug/iteration`, resolve(provider), pin], dir).out !== String(n + 11))
        throw Error("stale build or incorrect IPC result");
    };
    edit(0);
    const fresh = build();
    check(0);
    const warm = build();
    const edits = [];
    for (let n = 1; n <= 3; n++) {
      edit(n);
      edits.push(build());
      check(n);
    }
    samples.push({ mode, round, fresh, warm, edits });
  }
}
function median(xs: number[]) {
  xs.sort((a, b) => a - b);
  return (xs[Math.floor((xs.length - 1) / 2)] + xs[Math.floor(xs.length / 2)]) / 2;
}
const p50 = Object.keys(modes).map(mode => {
  const rows = samples.filter(row => row.mode === mode);
  return { mode, fresh: median(rows.map(r => r.fresh)), warm: median(rows.map(r => r.warm)),
    edit: median(rows.flatMap(r => r.edits)) };
});
console.log(JSON.stringify({ rustc: run([rustc, "-V"]).out, forge: codegen ? undefined : run(["forge", "-V"]).out, versions,
  pin, lock: Bun.SHA256.hash(readFileSync(`${dir}/Cargo.lock`), "hex"), unit: "ms", samples, p50 }, null, 2));
