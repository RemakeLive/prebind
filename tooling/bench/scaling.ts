// Measure consumer code growth without claiming 100 independently installed providers.
import { mkdirSync, mkdtempSync, statSync, writeFileSync } from "node:fs";
import { resolve } from "node:path";

const [sdk, provider, pin, ...extra] = Bun.argv.slice(2);
if (!sdk || !provider || !/^[a-f0-9]{64}$/.test(pin ?? "") || extra.length)
  throw Error("usage: bun tooling/bench/scaling.ts SDK_DIR MATH_PROVIDER SHA256");
const root = mkdtempSync(resolve("target/scaling-"));
const ext = process.platform === "win32" ? ".exe" : "";
const cli = resolve(sdk, `bin/cargo-prebind${ext}`);
const env = { ...process.env, CARGO_NET_OFFLINE: "true", CARGO_INCREMENTAL: "1",
  CARGO_PROFILE_DEV_DEBUG: "0", RUSTC_WRAPPER: "", RUSTC_WORKSPACE_WRAPPER: "" };
function run(cwd: string, args: string[]) {
  const start = performance.now();
  const p = Bun.spawnSync(args, { cwd, env, timeout: 180_000 });
  if (!p.success) throw Error(`${args[0]}: ${p.stderr.toString()}`);
  return { ms: performance.now() - start, text: p.stdout.toString().trim() };
}
run(root, [cli, "prebind", "verify", resolve(provider), pin]);
const contract = `${root}/math.json`;
writeFileSync(contract, run(root, [cli, "prebind", "export", resolve("examples/portable/src/math.rs"), "Math", "1.0.0"]).text);
const client = run(root, [cli, "prebind", "generate", contract, "--lite"]).text;
const cargo = run(root, ["rustup", "which", "cargo"]).text;
const counts = [1, 5, 10, 25, 50, 100];
const samples = [];
for (const n of counts) {
  const cwd = `${root}/app${n}`;
  mkdirSync(`${cwd}/src`, { recursive: true });
  writeFileSync(`${cwd}/Cargo.toml`, `[package]
name = "consumer"
version = "0.1.0"
edition = "2021"
[workspace]
[dependencies]
prebind = { package = "prebind-lite", path = ${JSON.stringify(resolve(sdk, "crates/prebind-lite"))}, default-features = false, features = ["micro"] }
`);
  const ids = Array.from({ length: n }, (_, i) => i);
  for (const i of ids) writeFileSync(`${cwd}/src/api${i}.rs`, client);
  function edit(value: number) {
    writeFileSync(`${cwd}/src/main.rs`, `#![allow(dead_code)]
${ids.map(i => `mod api${i};`).join("\n")}
fn main() -> prebind::Result<()> {
    let path = std::env::args_os().nth(1).unwrap();
    let mut total = 0u64;
    let open = || prebind::Runtime::spawn(std::path::Path::new(&path), "${pin}", std::time::Duration::from_secs(5));
    ${ids.map(i => `total += api${i}::MathClient::resolve(open()?)?.add(${i}, ${value})?;`).join("\n    ")}
    println!("{total}");
    Ok(())
}
`);
  }
  edit(0);
  run(cwd, [cargo, "generate-lockfile", "--offline"]);
  const target = `${cwd}/target`;
  const build = () => run(cwd, [cargo, "build", "--locked", "--offline", "-j2", "--target-dir", target, "--message-format=json"]);
  const exe = `${target}/debug/consumer${ext}`;
  function check(v: number) {
    const result = run(cwd, [exe, resolve(provider)]);
    if (result.text !== String(n * (n - 1) / 2 + n * v)) throw Error("stale or incorrect consumer");
  }
  const initial = build();
  const packages = [...new Set(initial.text.split("\n").map(l => JSON.parse(l))
    .filter(m => m.reason === "compiler-artifact").map(m => m.target.name))].sort();
  check(0);
  const warmMs = build().ms;
  const editsMs = [];
  for (let v = 1; v <= 3; v++) {
    edit(v);
    editsMs.push(build().ms);
    check(v);
  }
  samples.push({ modules: n, packages, freshMs: initial.ms, warmMs, editsMs,
    bytes: statSync(exe).size, bindingBytes: n * Buffer.byteLength(client) });
}
console.log(JSON.stringify({ pin, rustc: run(root, ["rustc", "-V"]).text, samples }, null, 2));
