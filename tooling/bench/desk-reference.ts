// Matched non-GUI Desk workload comparing native Rust, Node-API under Bun and Node.js, and Prebind Micro.
import { copyFileSync, mkdirSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { resolve } from "node:path";

const [sdk, catalog, pin, ...extra] = Bun.argv.slice(2);
if (process.platform !== "linux" || !sdk || !catalog || !/^[a-f0-9]{64}$/.test(pin ?? "") || extra.length)
  throw Error("Linux: bun tooling/bench/desk-reference.ts SDK CATALOG INDEX_SHA256");
const node = Bun.which("node");
if (!node) throw Error("node executable not found on PATH");
const dir = mkdtempSync(resolve(tmpdir(), "desk-reference-"));
const cli = resolve(sdk, "bin/cargo-prebind");
const env = { ...process.env, CARGO_NET_OFFLINE: "true", CARGO_INCREMENTAL: "1",
  CARGO_PROFILE_DEV_DEBUG: "0", RUSTC_WRAPPER: "", RUSTC_WORKSPACE_WRAPPER: "", PREBIND_CACHE_DIR: `${dir}/cache` };
function run(cwd: string, ...args: string[]) {
  const start = performance.now();
  const p = Bun.spawnSync(args, { cwd, env, timeout: 420_000, maxBuffer: 8 << 20 });
  const ms = performance.now() - start;
  if (!p.success) throw Error(`${args[0]} ${p.stderr.toString().slice(-2500)}`);
  return { ms, text: p.stdout.toString().trim() };
}
try {
const cargo = run(dir, "rustup", "which", "cargo").text;
env.RUSTC = run(dir, "rustup", "which", "rustc").text;
const engines = `rusqlite = { version = "=0.41.1", features = ["bundled"] }
image = { version = "=0.25.10", default-features = false, features = ["png"] }`;
const native = `fn resize(width: u32) -> Vec<u8> {
    let conn = rusqlite::Connection::open_in_memory().unwrap();
    let w: u32 = conn.query_row(&format!("select {width}"), [], |r| r.get(0)).unwrap();
    assert_eq!(w, width);
    let source = image::load_from_memory(include_bytes!("sample.png")).unwrap().to_rgba8();
    let resized = image::imageops::resize(&source, w, 72, image::imageops::FilterType::Triangle);
    let mut png = Vec::new();
    use image::ImageEncoder;
    image::codecs::png::PngEncoder::new(&mut png).write_image(&resized, w, 72, image::ExtendedColorType::Rgba8).unwrap();
    png
}`;
const micro = `include!("../.prebind/modules.rs");
fn resize(width: u32) -> Vec<u8> {
    sqlite::with(|api| {
        let id = api.db_open(":memory:".into())?;
        let rows = api.db_query(id.clone(), format!("select {width}"), vec![], 1)?;
        assert_eq!(rows, vec![vec![sqlite::Cell::Integer(width.into())]]);
        api.db_close(id)
    }).unwrap();
    image::with(|api| {
        let mut image = image::Image::load(api, include_bytes!("sample.png").to_vec().into())?;
        image.resize(width, 72)?;
        let png = image.encode()?;
        image.close()?;
        Ok(png.0)
    }).unwrap()
}`;
const modes = ["native", "napi", "node", "micro", "micro-lean"] as const;
type Mode = typeof modes[number];
const isJs = (mode: Mode) => mode === "napi" || mode === "node";
const isMicro = (mode: Mode) => mode === "micro" || mode === "micro-lean";
const modeDir = (mode: Mode) => `${dir}/${mode === "node" ? "napi" : mode}`;
const build = (mode: Mode) => run(modeDir(mode), cargo, "build", "--offline", "--locked",
  "-j2", "--target-dir", `${modeDir(mode)}/target`, ...(mode === "napi" ? ["--release"] : [])).ms;
function edit(mode: Mode, width: number) {
  const path = modeDir(mode);
  if (isJs(mode)) {
    writeFileSync(`${path}/index.cjs`, `require('node:fs').writeFileSync('out.png', require('./engine.node').proof(${width}));`);
  } else {
    writeFileSync(`${path}/src/main.rs`, `${isMicro(mode) ? micro : native}
fn main() { std::fs::write("out.png", resize(${width})).unwrap(); }`);
  }
}
function execute(mode: Mode, width: number) {
  const path = modeDir(mode);
  const ms = mode === "napi" ? run(path, process.execPath, "index.cjs").ms :
    mode === "node" ? run(path, node!, "index.cjs").ms :
    run(path, `${path}/target/debug/${mode}`).ms;
  const png = readFileSync(`${path}/out.png`);
  if (png.readUInt32BE(16) !== width || png.readUInt32BE(20) !== 72) throw Error("unexpected PNG dimensions");
  return { ms, sha256: Bun.SHA256.hash(png, "hex") };
}
const initial = [];
for (const mode of modes) {
  if (mode === "node") {
    edit(mode, 96);
    initial.push({ mode, buildMs: 0, ...execute(mode, 96) });
    continue;
  }
  const path = modeDir(mode);
  if (isMicro(mode)) {
    run(dir, cli, "prebind", "new", path, "--profile", "micro", ...(mode === "micro-lean" ? ["--lean"] : []));
    run(path, cli, "prebind", "catalog", "import", resolve(catalog), pin);
    run(path, cli, "prebind", "add", "sqlite", "image");
    run(path, cli, "prebind", "install");
  } else {
    mkdirSync(`${path}/src`, { recursive: true });
    writeFileSync(`${path}/Cargo.toml`, `[workspace]
[package]
name = "${mode === "napi" ? "engine" : mode}"
version = "0.1.0"
edition = "2021"
[dependencies]
${engines}
${mode === "napi" ? `napi = { version = "=3.16.3", default-features = false, features = ["napi6"] }
napi-derive = "=3.7.2"
[lib]
crate-type = ["cdylib"]
[build-dependencies]
napi-build = "=2.7.0"` : ""}`);
    if (mode === "napi") {
      writeFileSync(`${path}/build.rs`, "fn main() { napi_build::setup(); }");
      writeFileSync(`${path}/src/lib.rs`, `${native}
#[napi_derive::napi]
pub fn proof(width: u32) -> napi::bindgen_prelude::Buffer { resize(width).into() }`);
    }
  }
  copyFileSync("examples/resources/fixtures/sample.png", `${path}/src/sample.png`);
  edit(mode, 96);
  if (!isMicro(mode)) run(path, cargo, "generate-lockfile", "--offline");
  const buildMs = build(mode);
  if (mode === "napi") copyFileSync(`${path}/target/release/libengine.so`, `${path}/engine.node`);
  initial.push({ mode, buildMs, ...execute(mode, 96) });
}
if (new Set(initial.map(r => r.sha256)).size !== 1) throw Error("initial PNG mismatch");
const rounds = [];
for (let i = 0; i < 10; i++) {
  const width = 97 + i;
  const samples = [];
  for (const mode of [...modes.slice(i % modes.length), ...modes.slice(0, i % modes.length)]) {
    edit(mode, width);
    const buildMs = isJs(mode) ? 0 : build(mode);
    const { ms, sha256 } = execute(mode, width);
    samples.push({ mode, buildMs, runMs: ms, combinedMs: buildMs + ms, sha256 });
  }
  if (new Set(samples.map(r => r.sha256)).size !== 1) throw Error(`PNG mismatch at ${width}`);
  rounds.push({ width, samples });
}
console.log(JSON.stringify({
  pin,
  bun: Bun.version,
  node: run(dir, node, "--version").text,
  rustc: run(dir, env.RUSTC, "-V").text,
  initial,
  rounds,
}, null, 2));
} finally {
  rmSync(dir, { recursive: true, force: true });
}
