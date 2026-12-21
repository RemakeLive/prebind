// Same-toolchain experiment, not a loader. Consume only fresh local compiler outputs.
import { copyFileSync, mkdirSync, mkdtempSync, readFileSync, statSync, writeFileSync } from "node:fs";
import { basename, join, resolve } from "node:path";

const cwd = mkdtempSync(resolve("target/native-rlib-"));
const env = { ...process.env, CARGO_NET_OFFLINE: "true", RUSTC_WRAPPER: "",
  RUSTC_WORKSPACE_WRAPPER: "", CARGO_TARGET_DIR: join(cwd, "target"), CARGO_PROFILE_DEV_DEBUG: "0" };
function run(cmd: string[]) {
  const start = performance.now();
  const p = Bun.spawnSync(cmd, { cwd, env, maxBuffer: 16 << 20 });
  const ms = performance.now() - start;
  if (!p.success) throw Error(p.stderr.toString());
  return { ms, text: p.stdout.toString().trim() };
}
const cargo = run(["rustup", "which", "cargo"]).text;
const rustc = run(["rustup", "which", "rustc"]).text;
Object.assign(env, { RUSTC: rustc, RUSTFLAGS: "", CARGO_ENCODED_RUSTFLAGS: "" });
const compiler = run([rustc, "-vV"]).text;
const target = compiler.match(/^host: ([\w-]+)$/m)?.[1];
if (!target?.includes("linux")) throw Error("Linux native experiment only");
mkdirSync(`${cwd}/src`);
mkdirSync(`${cwd}/local`);
copyFileSync("examples/resources/fixtures/sample.png", `${cwd}/src/sample.png`);
writeFileSync(`${cwd}/Cargo.toml`, `[workspace]
[package]
name = "pixels"
version = "0.1.0"
edition = "2021"
[dependencies]
rusqlite = { version = "=0.41.1", features = ["bundled"] }
image = { version = "=0.25.10", default-features = false, features = ["png"] }
`);
function edit(size: number) {
  writeFileSync(`${cwd}/src/main.rs`, `fn main() {
    let image = image::load_from_memory(include_bytes!("sample.png")).unwrap();
    let pixels = image.resize_exact(${size}, 10, image::imageops::FilterType::Triangle).to_rgba8();
    let db = rusqlite::Connection::open_in_memory().unwrap();
    let bytes: i64 = db.query_row("select length(?1)", [pixels.as_raw()], |row| row.get(0)).unwrap();
    println!("{bytes}");
}
`);
}
edit(1);
run([cargo, "generate-lockfile", "--offline"]);
const build = [cargo, "build", "--locked", "--offline", "-j2", "--message-format=json"];
const initial = run(build);
const files = initial.text.split("\n").flatMap(line => JSON.parse(line).filenames ?? [])
  .filter((p: string) => p.endsWith(".rlib") || p.endsWith(".so"));
const extern = [], hashes: Record<string, string> = {};
let bytes = 0;
for (const file of files) {
  const name = basename(file);
  if (hashes[name]) throw Error("ambiguous compiler artifact");
  const local = join(cwd, "local", name);
  copyFileSync(file, local);
  hashes[name] = Bun.SHA256.hash(readFileSync(local), "hex");
  bytes += statSync(local).size;
  const dep = name.match(/^lib(image|rusqlite)-[\da-f]+\.rlib$/)?.[1];
  if (dep) extern.push("--extern", `${dep}=${local}`);
}
if (extern.length !== 4 || compiler !== run([rustc, "-vV"]).text) throw Error("toolchain or dependency mismatch");
const direct = [rustc, "--edition=2021", "--crate-name=pixels", "-Cincremental=inc", "-Ldependency=local",
  ...extern, "src/main.rs", "-o", "standalone"];
const times = [];
for (let i = 1; i <= 7; i++) {
  edit(i);
  const pair: Record<string, number> = {};
  for (const raw of [i % 2 === 1, i % 2 === 0]) {
    const result = run(raw ? direct : build);
    if (run([raw ? "./standalone" : "./target/debug/pixels"]).text !== String(i * 40))
      throw Error("incorrect native image/SQLite result");
    pair[raw ? "rustc" : "cargo"] = result.ms;
  }
  times.push(pair);
}
console.log(JSON.stringify({ compiler, initialBuildMs: initial.ms, warmupMs: times.shift(),
  editsMs: times, bytes, lock: Bun.SHA256.hash(readFileSync(`${cwd}/Cargo.lock`), "hex"), hashes }, null, 2));
