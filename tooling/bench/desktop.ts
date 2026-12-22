// Linux: run under Xvfb from the checkout with a trusted checkout builder.
import { copyFileSync, mkdirSync, mkdtempSync, readFileSync, statSync, writeFileSync } from "node:fs";
import { resolve } from "node:path";

const root = process.cwd();
const dir = mkdtempSync(resolve("target/desktop-"));
const cli = resolve(Bun.argv[2]);
const env = { ...process.env, PREBIND_CACHE_DIR: `${dir}/cache`, CARGO_NET_OFFLINE: "true",
  GDK_BACKEND: "x11", LIBGL_ALWAYS_SOFTWARE: "1" };
function run(cwd: string, cmd: string[], extra = {}) {
  const start = performance.now();
  const p = Bun.spawnSync(cmd, { cwd, env: { ...env, ...extra }, maxBuffer: 32 << 20 });
  const ms = performance.now() - start;
  if (!p.success) throw Error(`${cwd}: ${cmd[0]} ${p.stderr.toString().slice(-2400)}`);
  return { ms, text: p.stdout.toString() };
}
const cargo = run(root, ["rustup", "which", "cargo"]).text.trim();
const rustc = run(root, ["rustup", "which", "rustc"]).text.trim();
const direct = `mod ui;
fn main() -> Result<(), Box<dyn std::error::Error>> {
    let db = rusqlite::Connection::open_in_memory()?;
    assert_eq!(db.query_row("select 42", [], |r| r.get::<_, i32>(0))?, 42);
    drop(db);
    let image = image::load_from_memory(include_bytes!("sample.png"))?;
    let mut output = std::io::Cursor::new(Vec::new());
    image.resize_exact(16, 12, image::imageops::FilterType::Triangle)
        .write_to(&mut output, image::ImageFormat::Png)?;
    assert_eq!(&output.into_inner()[16..24], &[0, 0, 0, 16, 0, 0, 0, 12]);
    assert_eq!(ui::run_source("<h1>SQLite and image share one Studio session</h1>".into(), true)?.revision, 1);
    Ok(())
}`;
const example = readFileSync("docs/examples/desktop-example.rs", "utf8");
for (const mode of ["micro", "forge", "lite", "standard", "direct"]) {
  const cwd = `${dir}/${mode}`;
  const profile = mode === "forge" ? "micro" : mode;
  const link = (...args: string[]) => run(cwd, [cli, ...args]);
  let source = example;
  if (mode === "direct") {
    mkdirSync(`${cwd}/src`, { recursive: true });
    copyFileSync("examples/webview/ui.rs", `${cwd}/src/ui.rs`);
    writeFileSync(`${cwd}/Cargo.toml`, `[workspace]
[package]
name = "direct"
edition = "2021"
version = "0.1.0"
[dependencies]
tao = "=0.37.3"
wry = "=0.57.4"
rusqlite = { version = "=0.41.1", features = ["bundled"] }
image = { version = "=0.25.10", default-features = false, features = ["png"] }
`);
    source = direct;
  } else {
    run(root, [cli, "new", cwd, "--profile", profile]);
    if (mode === "micro") {
      for (const name of ["sqlite", "image", "webview"]) link("prepare", name);
    } else copyFileSync(`${dir}/micro/Prebind.toml`, `${cwd}/Prebind.toml`);
    for (const name of ["sqlite", "image", "webview"]) link("add", name);
    link("install");
    if (profile !== "standard") source = example.replace("use prebind::prelude::*;\n\nprebind::import!();",
      'use prebind::Result;\ninclude!("../.prebind/modules.rs");');
  }
  copyFileSync("examples/resources/fixtures/sample.png", `${cwd}/src/sample.png`);
  const edit = (n: number) => writeFileSync(`${cwd}/src/main.rs`,
    source.replace("    Ok(())\n}", `    println!("iteration ${n}");\n    Ok(())\n}`));
  edit(0);
  if (mode === "direct") run(cwd, [cargo, "generate-lockfile", "--offline"]);
  const build = () => run(cwd, [...(mode === "forge" ? ["forge", "build", "--no-llvm-fallback"] :
    [cargo, "build"]), "--offline", "--locked", "-j2", "--message-format=json-render-diagnostics"],
    { RUSTC_WRAPPER: "", CARGO_TARGET_DIR: `${cwd}/target`, CARGO_PROFILE_DEV_DEBUG: "0",
      ...(mode === "forge" ? {} : { RUSTC: rustc }) });
  const fresh = build();
  const artifacts = fresh.text.trim().split("\n").map(s => JSON.parse(s))
    .filter(r => r.reason === "compiler-artifact");
  if (!artifacts.length || (mode !== "direct" && artifacts.some(r =>
    ["wry", "tao", "rusqlite", "image"].includes(r.target.name)))) throw Error("unexpected graph");
  const warm = build().ms;
  const edits = [], launches = [];
  const exe = `${cwd}/target/debug/${mode}`;
  for (let i = 1; i <= 3; i++) {
    edit(i);
    edits.push(build().ms);
    const launch = run(cwd, [exe]);
    if (!launch.text.includes(`iteration ${i}`)) throw Error("stale binary");
    launches.push(launch.ms);
  }
  console.log(JSON.stringify({ mode, freshMs: fresh.ms, warmMs: warm, editMs: edits,
    launchExitMs: launches, bytes: statSync(exe).size, artifacts: artifacts.length,
    packages: new Set(artifacts.map(r => r.package_id)).size }));
}
