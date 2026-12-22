// Local-only experiment using iteration.ts's disposable project, never external rlibs.
import { cpSync, mkdtempSync, readFileSync, writeFileSync } from "node:fs";
import { dirname, resolve } from "node:path";

const [project, provider, pin] = Bun.argv.slice(2);
if (!project || !provider || !/^[a-f0-9]{64}$/.test(pin ?? "")) {
  throw Error("expected trusted iteration project, Math provider and SHA256");
}
const cwd = mkdtempSync(resolve("target/rlib-"));
for (const file of ["Cargo.toml", "Cargo.lock", "src"]) {
  cpSync(resolve(project, file), `${cwd}/${file}`, { recursive: true });
}
function run(cmd: string[]) {
  const start = performance.now();
  const p = Bun.spawnSync(cmd, { cwd, env: { ...process.env, RUSTC_WRAPPER: "",
    CARGO_TARGET_DIR: `${cwd}/target` } });
  const ms = performance.now() - start;
  if (!p.success) throw Error(p.stderr.toString());
  return { ms, out: p.stdout.toString().trim() };
}
const rustc = run(["rustup", "which", "rustc"]).out;
const cargo = run(["rustup", "which", "cargo"]).out;
const build = [cargo, "build", "--locked", "--offline", "--message-format=json"];
const initial = run(build);
const libs = initial.out.split("\n").flatMap(line => JSON.parse(line).filenames ?? [])
  .filter((name: string) => name.endsWith(".rlib"));
const link = libs.find(path => path.endsWith(".rlib") && path.includes("/libprebind_lite-"));
if (!link || libs.length !== 2) throw Error("expected Micro dependency closure");
const source = readFileSync(`${cwd}/src/main.rs`, "utf8");
const times = { cargo: [] as number[], rustc: [] as number[] };
for (let i = 0; i < 6; i++) {
  writeFileSync(`${cwd}/src/main.rs`, source.replace(/client\.add\(\d+,/, `client.add(${i + 20},`));
  for (const direct of [i % 2 === 0, i % 2 !== 0]) {
    const exe = direct ? "./direct" : "./target/debug/iteration";
    const cmd = direct ? [rustc, "--edition=2021", "--crate-name=iteration", "-Cdebuginfo=2",
      "-Cincremental=inc", "--extern", `prebind=${link}`, ...libs.map(path => `-Ldependency=${dirname(path)}`),
      "src/main.rs", "-o", exe] : build;
    const { ms } = run(cmd);
    if (run([exe, resolve(provider), pin]).out !== String(i + 31)) throw Error("incorrect result");
    times[direct ? "rustc" : "cargo"].push(ms);
  }
}
console.log(JSON.stringify({ rustc: run([rustc, "-vV"]).out, pin, initialBuildMs: initial.ms,
  libraries: libs.map(path => Bun.SHA256.hash(readFileSync(path), "hex")),
  editMs: times, note: "First direct invocation populates a separate incremental directory." }, null, 2));
