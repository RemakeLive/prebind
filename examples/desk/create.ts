import { appendFileSync, copyFileSync, realpathSync } from "node:fs";
import { dirname, join, resolve } from "node:path";

const [sdkDir, catalogDir, indexPin, newDir, ...extra] = Bun.argv.slice(2);
const flags = new Set(extra);
if (!sdkDir || !catalogDir || !indexPin || !newDir || flags.size !== extra.length ||
    extra.some(flag => !["--gateway", "--effects", "--watch"].includes(flag)) || !/^[a-fA-F0-9]{64}$/.test(indexPin)) {
  console.error("usage: bun examples/desk/create.ts SDK_DIR CATALOG_DIR INDEX_SHA256 NEW_DIR [--gateway] [--effects] [--watch]");
  process.exit(2);
}
const gateway = flags.has("--gateway");
const effects = flags.has("--effects");
const sdk = realpathSync(sdkDir);
const catalog = realpathSync(catalogDir);
const app = resolve(newDir);
const cli = join(sdk, "bin", process.platform === "win32" ? "cargo-link.exe" : "cargo-link");

function run(cwd: string, ...args: string[]) {
  const { exitCode } = Bun.spawnSync([cli, "link", ...args], {
    cwd,
    env: { ...process.env, CARGO_NET_OFFLINE: "true" },
    stdout: "inherit",
    stderr: "inherit",
  });
  if (exitCode !== 0) throw new Error(`cargo link ${args[0]} failed (${exitCode})`);
}

run(dirname(app), "new", app, "--profile", "micro");
run(app, "catalog", "import", catalog, indexPin);
run(app, "add", "webview", "sqlite", "image", "pipeline", "base64", "localnet",
  ...(gateway ? ["gateway"] : []), ...(effects ? ["photo", "compute", "media"] : []),
  ...(flags.has("--watch") ? ["notify"] : []));
copyFileSync(join(import.meta.dir, "src/main.rs"), join(app, "src/main.rs"));
copyFileSync(join(import.meta.dir, "../resources/fixtures/sample.png"), join(app, "src/sample.png"));
appendFileSync(join(app, "Cargo.toml"), "\n[profile.dev.package.hmac-sha256]\nopt-level = 3\n");
const features = [...flags].map(flag => flag.slice(2));
if (features.length) appendFileSync(join(app, "Cargo.toml"),
  `\n[features]\ndefault = ${JSON.stringify(features)}\n${features.map(name => `${name} = []`).join("\n")}\n`);
run(app, "install");
run(app, "check");
