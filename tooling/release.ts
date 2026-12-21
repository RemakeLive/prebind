// Local assembly only. Publication and provenance belong to the manual release workflow.
import { copyFileSync, mkdirSync, mkdtempSync, readFileSync, writeFileSync } from "node:fs";
import { join, resolve } from "node:path";

const root = process.cwd();
const cli = resolve(Bun.argv[2]);
const work = mkdtempSync(join(root, "target", "release-stage-"));
const assets = join(work, "assets");
const ext = process.platform === "win32" ? ".exe" : "";
function run(cwd: string, cmd: string[], cache = "producer-cache") {
  const result = Bun.spawnSync(cmd, {
    cwd, env: { ...process.env, CARGO_NET_OFFLINE: "true", LINK_CACHE_DIR: join(work, cache) },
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
const target = run(root, ["rustc", "-vV"]).match(/^host: ([\w-]+)\r?$/m)?.[1];
if (!target || !/-(linux|windows)-/.test(target)) throw Error("unsupported native release target");
mkdirSync(assets);
const project = join(work, "producer");
run(work, [cli, "new", project, "--profile", "micro"]);
for (const name of [
  "sqlite", "image", "http", "regex", "wav", "webview", "localnet", "sqlx", "photo", "zipfile",
  "audio", "notify", "csv", "markdown", "xml", "html", "toml", "url", "mime", "date", "uuid",
  "zstd", "brotli", "zip", "tar", "hex", "blake3", "websocket", "gzip", "base64", "sha256",
  "json", "pipeline", "gateway", "compute", "media", "inference",
]) {
  run(project, [cli, "prepare", name]);
}
const sdkPin = pin(run(work, [cli, "sdk", "export", "sdk"]));
run(work, [cli, "sdk", "verify", "sdk", sdkPin]);
const catalogPin = pin(run(project, [cli, "catalog", "export", join(work, "catalog")]));
const installed = join(work, "sdk", "bin", `cargo-link${ext}`);
const app = join(work, "desktop");
const consume = (cwd: string, ...args: string[]) => run(cwd, [installed, "link", ...args], "consumer-cache");
consume(work, "new", app, "--profile", "micro");
consume(app, "catalog", "import", join(work, "catalog"), catalogPin);
for (const name of ["sqlite", "image", "webview", "toolbox", "sqlx"]) consume(app, "add", name);
const example = readFileSync("docs/desktop-example.rs", "utf8").replace(/\r\n/g, "\n");
const source = example.replace("use link::prelude::*;\n\nlink::import!();",
  'use link::Result;\ninclude!("../.link/modules.rs");')
  .replace("let db =", `assert_eq!(sqlx::with(|s| s.sqlx_group_totals(vec![20, 22]))?, 42);
    toolbox::with(|t| {
        assert_eq!(t.hex_encode(vec![0xab].into())?, "ab");
        Ok(())
    })?;
    let db =`);
if (!source.includes("toolbox::with") || !source.includes("modules.rs")) throw Error("desktop template drift");
writeFileSync(join(app, "src/main.rs"), source);
copyFileSync("examples/resources/fixtures/sample.png", join(app, "src/sample.png"));
consume(app, "install");
consume(app, "check");
const bundle = join(work, "relocated");
const bundlePin = pin(consume(app, "package", "--release", "--out", bundle));
consume(work, "package", "verify", bundle, bundlePin);
const message = run(work, [join(bundle, `desktop${ext}`)], "empty-cache");
if (!message.includes("WebView, SQLite, image and shared Studio session passed")) throw Error("desktop smoke failed");

const index = JSON.parse(readFileSync(join(work, "catalog/catalog.json"), "utf8"));
if (index.target !== target || index.providers.length !== 8 || Object.keys(index.aliases).length !== 32)
  throw Error("unexpected native catalog");
copyFileSync(join(work, "catalog/catalog.json"), join(assets, `catalog-${target}.json`));
const release = [];
const projects = new Map([["studio", "recipes"], ["toolbox", "toolbox"], ["webview", "webview"], ["services", "services"], ["gateway", "gateway"], ["compute", "compute"], ["media", "media"], ["inference", "inference"]]);
for (const entry of index.providers) {
  const { name, version, contract_sha256, provider_sha256 } = entry;
  const project = projects.get(name);
  if (!project) throw Error("unexpected provider in release");
  projects.delete(name);
  const contract_asset = `${name}-${target}.json`;
  const provider_asset = `${name}-${target}${ext}`;
  copyFileSync(join(work, `catalog/contracts/${contract_sha256}.json`), join(assets, contract_asset));
  copyFileSync(join(work, `catalog/providers/${provider_sha256}${ext}`), join(assets, provider_asset));
  const manifest = join(root, `examples/${project}/provider/Cargo.toml`);
  const metadata = JSON.parse(run(root, ["cargo", "metadata", "--locked", "--offline",
    "--format-version=1", "--filter-platform", target, "--manifest-path", manifest]));
  // Record the resolved non-dev graph, not a claim of actual linked machine code.
  const packages = new Map<string, any>(metadata.packages.map(p => [p.id, p]));
  const nodes = new Map<string, any>(metadata.resolve.nodes.map(n => [n.id, n]));
  const ids = new Map<string, string>();
  const components = [], dependencies = [];
  function visit(id: string): string {
    const known = ids.get(id);
    if (known) return known;
    const pkg = packages.get(id), node = nodes.get(id);
    if (!pkg || !node) throw Error("incomplete provider graph");
    const ref = `cargo-${ids.size}`;
    ids.set(id, ref);
    components.push({ "bom-ref": ref, type: id === metadata.resolve.root ? "application" : "library",
      name: pkg.name, version: pkg.version,
      ...(pkg.license ? { licenses: [{ expression: pkg.license.replaceAll("/", " OR ") }] } : {}),
      ...(id === metadata.resolve.root ? { hashes: [{ alg: "SHA-256", content: provider_sha256 }] } : {}),
      properties: [{ name: "cargo:features", value: node.features.join(",") }] });
    const deps = node.deps.filter(d => d.dep_kinds.some(k => k.kind !== "dev")).map(d => visit(d.pkg));
    dependencies.push({ ref, dependsOn: [...new Set(deps)].sort() });
    return ref;
  }
  visit(metadata.resolve.root);
  const sbom = `${name}-${target}.cdx.json`;
  writeFileSync(join(assets, sbom), JSON.stringify({
    bomFormat: "CycloneDX", specVersion: "1.5", version: 1,
    metadata: { component: components.shift() }, components, dependencies,
  }, null, 2));
  release.push({ name, version, contract_sha256, provider_sha256, contract_asset, provider_asset, sbom });
}
for (const name of ["sdk", "catalog"]) {
  run(work, ["tar", "-czf", join("assets", `${name}-${target}.tar.gz`), name]);
}
writeFileSync(join(assets, `release-${target}.json`), JSON.stringify({
  format: 1, target, sdkPin, catalogPin, providers: release,
}, null, 2));
const destination = resolve(Bun.argv[3] ?? "target/release-assets");
mkdirSync(destination);
for (const entry of new Bun.Glob("*").scanSync({ cwd: assets, onlyFiles: true })) {
  copyFileSync(join(assets, entry), join(destination, entry));
}
console.log(`Verified ${target}: ${message}`);
