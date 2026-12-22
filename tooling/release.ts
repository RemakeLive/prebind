// Local toolchain assembly only. Publication and provenance belong to the
// manual release workflow. Releases distribute the toolchain alone: the
// cargo-prebind CLI and the SDK sources needed to scaffold and build
// consumers and providers. Example providers are demonstrative and are
// never shipped; the smoke below builds one small fixture provider from
// source exactly like a consuming repo would.
import { copyFileSync, cpSync, mkdirSync, mkdtempSync, readFileSync, writeFileSync } from "node:fs";
import { join, resolve } from "node:path";

const root = process.cwd();
const cli = resolve(Bun.argv[2]);
const work = mkdtempSync(join(root, "target", "release-stage-"));
const assets = join(work, "assets");
const ext = process.platform === "win32" ? ".exe" : "";
function run(cwd: string, cmd: string[], cache = "producer-cache", env = process.env) {
  const result = Bun.spawnSync(cmd, {
    cwd, env: { ...env, CARGO_NET_OFFLINE: "true", PREBIND_CACHE_DIR: join(work, cache) },
    stderr: "inherit", maxBuffer: 4 << 20,
  });
  if (!result.success) throw Error(`release step failed: ${cmd[0]} ${cmd[1]}`);
  return result.stdout.toString().trim();
}
function pin(output: string) {
  const matches = [...output.matchAll(/^index_sha256=([a-f0-9]{64})\r?$/gm)];
  if (matches.length !== 1) throw Error("expected one index pin");
  return matches[0][1];
}
function sha256(path: string) {
  return new Bun.CryptoHasher("sha256").update(readFileSync(path)).digest("hex");
}
const target = run(root, ["rustc", "-vV"]).match(/^host: ([\w-]+)\r?$/m)?.[1];
if (!target || !/-(linux|windows)-/.test(target)) throw Error("unsupported native release target");
mkdirSync(assets);

// Export and verify the toolchain SDK, then repackage it as the archive
// the release ships.
const sdkPin = pin(run(work, [cli, "sdk", "export", "sdk"]));
run(work, [cli, "sdk", "verify", "sdk", sdkPin]);
const archive = `prebind-sdk-${target}.tar.gz`;
run(work, ["tar", "-czf", join("assets", archive), "sdk"]);

// Toolchain SBOM: the resolved non-dev dependency graph of the CLI itself.
{
  const manifest = join(root, "crates/prebind-builder/Cargo.toml");
  const metadata = JSON.parse(run(root, ["cargo", "metadata", "--locked", "--offline",
    "--format-version=1", "--filter-platform", target, "--manifest-path", manifest]));
  const packages = new Map<string, any>(metadata.packages.map((p: any) => [p.id, p]));
  const nodes = new Map<string, any>(metadata.resolve.nodes.map((n: any) => [n.id, n]));
  const ids = new Map<string, string>();
  const components = [], dependencies = [];
  function visit(id: string): string {
    const known = ids.get(id);
    if (known) return known;
    const pkg = packages.get(id), node = nodes.get(id);
    if (!pkg || !node) throw Error("incomplete toolchain graph");
    const ref = `cargo-${ids.size}`;
    ids.set(id, ref);
    components.push({ "bom-ref": ref, type: id === metadata.resolve.root ? "application" : "library",
      name: pkg.name, version: pkg.version,
      ...(pkg.license ? { licenses: [{ expression: pkg.license.replaceAll("/", " OR ") }] } : {}),
      properties: [{ name: "cargo:features", value: node.features.join(",") }] });
    const deps = node.deps.filter((d: any) => d.dep_kinds.some((k: any) => k.kind !== "dev")).map((d: any) => visit(d.pkg));
    dependencies.push({ ref, dependsOn: [...new Set(deps)].sort() });
    return ref;
  }
  visit(metadata.resolve.root);
  writeFileSync(join(assets, `prebind-sdk-${target}.cdx.json`), JSON.stringify({
    bomFormat: "CycloneDX", specVersion: "1.5", version: 1,
    metadata: { component: components.shift() }, components, dependencies,
  }, null, 2));
}

// Smoke: install the SDK from the archive exactly like a consumer machine,
// build one small fixture provider from source, pin it into a fresh micro
// consumer through the documented add path, and run the consumer.
const installed = join(work, "sdk", "bin", `cargo-prebind${ext}`);
const consume = (cwd: string, ...args: string[]) => run(cwd, [installed, "prebind", ...args], "consumer-cache");

const fixture = join(work, "fixture");
cpSync(join(root, "examples/fixture"), fixture, { recursive: true });
writeFileSync(join(fixture, "Cargo.toml"), readFileSync(join(fixture, "Cargo.toml"), "utf8")
  .replace('prebind = { path = "../../crates/prebind", features = ["mux"] }',
    `prebind = { path = ${JSON.stringify(join(work, "sdk", "crates", "prebind").replaceAll("\\", "/"))}, features = ["mux"] }`));
run(fixture, ["cargo", "build", "--release", "--offline"], "fixture-cache");
const providerExe = join(fixture, "target", "release", `prebind-fixture-math${ext}`);
const contractJson = run(root, [installed, "prebind", "export",
  join(fixture, "src", "math.rs"), "Math", "1.0.0"]);
const contractPath = join(fixture, "math.json");
writeFileSync(contractPath, contractJson);
const providerPin = sha256(providerExe);

const app = join(work, "app");
consume(work, "new", app, "--profile", "micro", "--lean");
consume(app, "add", "math", "--contract", contractPath, "--provider", providerExe, "--sha256", providerPin);
writeFileSync(join(app, "src/main.rs"), `use prebind::Result;
include!("../.prebind/modules.rs");

fn main() -> Result<()> {
    assert_eq!(math::with(|m| m.add(19, 23))?, 42);
    println!("fixture provider smoke passed: 19 + 23 = 42");
    Ok(())
}
`);
const message = consume(app, "run");
if (!message.includes("fixture provider smoke passed")) throw Error("fixture provider smoke failed");
const lock = readFileSync(join(app, "Cargo.lock"), "utf8");
if (/^name = "(?:tokenizers|ort(?:-sys)?|candle-core|wgpu|reqwest|sqlx|rodio|tokio)"\r?$/m.test(lock))
  throw Error("provider dependencies leaked into the Micro consumer");

writeFileSync(join(assets, `prebind-release-${target}.json`), JSON.stringify({
  format: 1, target, sdk_index_sha256: sdkPin, archive, sha256: sha256(join(assets, archive)),
}, null, 2));
{
  const sums = [...new Bun.Glob("*").scanSync({ cwd: assets, onlyFiles: true })]
    .filter((entry) => entry !== "SHA256SUMS.txt").sort()
    .map((entry) => `${sha256(join(assets, entry))}  ${entry}`);
  writeFileSync(join(assets, "SHA256SUMS.txt"), sums.join("\n") + "\n");
}
const destination = resolve(Bun.argv[3] ?? "target/release-assets");
mkdirSync(destination, { recursive: true });
for (const entry of new Bun.Glob("*").scanSync({ cwd: assets, onlyFiles: true })) {
  copyFileSync(join(assets, entry), join(destination, entry));
}
console.log(`Verified ${target}: ${message}`);
