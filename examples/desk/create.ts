import { appendFileSync, copyFileSync, realpathSync } from "node:fs";
import { dirname, join, resolve } from "node:path";

const [sdkDir, catalogDir, indexPin, newDir, ...extra] = Bun.argv.slice(2);
const gateway = extra.length === 1 && extra[0] === "--gateway";
if (!sdkDir || !catalogDir || !indexPin || !newDir || (extra.length && !gateway) || !/^[a-fA-F0-9]{64}$/.test(indexPin)) {
  console.error("usage: bun examples/desk/create.ts SDK_DIR CATALOG_DIR INDEX_SHA256 NEW_DIR [--gateway]");
  process.exit(2);
}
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
run(app, "add", "webview", "sqlite", "image", "pipeline", "base64", "localnet", ...(gateway ? ["gateway"] : []));
copyFileSync(join(import.meta.dir, "src/main.rs"), join(app, "src/main.rs"));
copyFileSync(join(import.meta.dir, "../resources/fixtures/sample.png"), join(app, "src/sample.png"));
appendFileSync(join(app, "Cargo.toml"), "\n[profile.dev.package.hmac-sha256]\nopt-level = 3\n");
if (gateway) appendFileSync(join(app, "Cargo.toml"), '\n[features]\ndefault = ["gateway"]\ngateway = []\n');
run(app, "install");
run(app, "check");
