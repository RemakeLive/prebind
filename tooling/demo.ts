// Demonstrative provider smoke: builds every example provider and runs the relocated desktop demo. Manual/demo use only — these providers are examples and are never distributed in releases.
import { copyFileSync, mkdirSync, mkdtempSync, readFileSync, writeFileSync } from "node:fs";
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
const target = run(root, ["rustc", "-vV"]).match(/^host: ([\w-]+)\r?$/m)?.[1];
if (!target || !/-(linux|windows)-/.test(target)) throw Error("unsupported native release target");
mkdirSync(assets);
const project = join(work, "producer");
run(work, [cli, "new", project, "--profile", "micro"]);
const started = Date.now();
const names = [
  "sqlite", "image", "http", "regex", "wav", "webview", "localnet", "sqlx", "photo", "zipfile",
  "audio", "notify", "csv", "markdown", "xml", "html", "toml", "url", "mime", "date", "uuid",
  "zstd", "brotli", "zip", "tar", "hex", "blake3", "websocket", "gzip", "base64", "sha256",
  "json", "pipeline", "gateway", "compute", "media", "inference",
];
for (const [index, name] of names.entries()) {
  const before = Date.now();
  run(project, [cli, "prepare", name]);
  console.log(
    `prepared ${name} (${index + 1}/${names.length}) in ${((Date.now() - before) / 1000).toFixed(1)}s; elapsed ${((Date.now() - started) / 1000).toFixed(1)}s`,
  );
}
const sdkPin = pin(run(work, [cli, "sdk", "export", "sdk"]));
run(work, [cli, "sdk", "verify", "sdk", sdkPin]);
const catalogPin = pin(run(project, [cli, "catalog", "export", join(work, "catalog")]));
const installed = join(work, "sdk", "bin", `cargo-prebind${ext}`);
const app = join(work, "desktop");
const consume = (cwd: string, ...args: string[]) => run(cwd, [installed, "prebind", ...args], "consumer-cache");
const smokePassed = "Generated pipeline, pinned tokenization and Candle, and GStreamer, OpenCV, PDFium, audio, and Redis default denial passed";
consume(work, "new", app, "--profile", "micro", "--lean");
consume(app, "catalog", "import", join(work, "catalog"), catalogPin);
for (const name of ["sqlite", "image", "webview", "toolbox", "sqlx", "localnet", "inference", "media", "gateway", "audio"]) consume(app, "add", name);
const example = readFileSync("docs/examples/desktop-example.rs", "utf8").replace(/\r\n/g, "\n");
let source = example.replace("use prebind::prelude::*;\n\nprebind::import!();",
  'use prebind::Result;\ninclude!("../.prebind/modules.rs");\nmod proof;')
  .replace("let db =", `eprintln!("smoke-phase: sqlx");
    assert_eq!(sqlx::with(|s| s.sqlx_group_totals(vec![20, 22]))?, 42);
    eprintln!("smoke-phase: toolbox");
    toolbox::with(|t| {
        assert_eq!(t.hex_encode(vec![0xab].into())?, "ab");
        Ok(())
    })?;
    eprintln!("smoke-phase: pipeline");
    assert_eq!(proof::run("6869".into())?, "aGk=");
    eprintln!("smoke-phase: inference");
    inference::with(|api| {
        let ids = api.tokenize("café 世界".into())?;
        assert_eq!(ids, [1, 2]);
        assert_eq!(api.detokenize(ids)?, "café 世界");
        assert_eq!(api.candle_shape()?, (2, 3));
        assert_eq!(api.candle_predict(vec![2.0, 1.0])?, [0.0, 11.0, 0.0]);
        Ok(())
    })?;
    eprintln!("smoke-phase: media");
    media::with(|api| {
        let denied = api.media_gst_pcm_to_flac(vec![0; 2].into(), 8000, 1).unwrap_err();
        assert!(denied.to_string().contains("Media GStreamer access denied"));
        assert!(api.media_opencv_canny_ref(&[0; 4], 1, 1, 20, 100).unwrap_err().to_string().contains("Media OpenCV access denied"));
        assert!(api.media_pdf_page_count_ref(b"%PDF-1.4").unwrap_err().to_string().contains("Media PDFium access denied"));
        Ok(())
    })?;
    eprintln!("smoke-phase: audio");
    audio::with(|api| {
        assert!(api.audio_play_wav_ref(&[]).unwrap_err().to_string().contains("playback denied by policy"));
        assert!(api.audio_capture_wav(0).unwrap_err().to_string().contains("capture denied by policy"));
        Ok(())
    })?;
    eprintln!("smoke-phase: gateway");
    gateway::with(|api| {
        assert!(api.redis_get("fixture".into(), "item".into()).unwrap_err().to_string().contains("denied by policy"));
        assert!(api.redis_subscribe("fixture".into()).unwrap_err().to_string().contains("denied by policy"));
        Ok(())
    })?;
    println!("${smokePassed}; generation={}", proof::GENERATION);
    let db =`);
if (!source.includes("proof::run") || !source.includes("mod proof;")) throw Error("desktop template drift");
source = source
  .replace("let db = sqlite::with", 'eprintln!("smoke-phase: sqlite");\n    let db = sqlite::with')
  .replace("image::with(|studio| {", 'eprintln!("smoke-phase: image");\n    image::with(|studio| {')
  .replace("let mut view = webview::connect_with_timeout(std::time::Duration::from_secs(20))?;", 'eprintln!("smoke-phase: webview");\n    let mut view = webview::connect_with_timeout(std::time::Duration::from_secs(20))?;');
if (!source.includes("smoke-phase: webview")) throw Error("desktop phase markers drifted");
writeFileSync(join(app, "src/main.rs"), source);
copyFileSync("examples/resources/fixtures/sample.png", join(app, "src/sample.png"));
consume(app, "install");
consume(app, "check");
const proof = consume(app, "pipeline", "generate", "toolbox.hex_decode", "services.http_local_echo", "toolbox.base64_encode");
writeFileSync(join(app, "src/proof.rs"), proof);
const bundle = join(work, "relocated");
const bundlePin = pin(consume(app, "package", "--release", "--out", bundle));
consume(work, "package", "verify", bundle, bundlePin);
const lock = readFileSync(join(app, "Cargo.lock"), "utf8");
if (/^name = "(?:tokenizers|ort(?:-sys)?|candle-core|safetensors|wgpu|reqwest|sqlx|rodio|alsa(?:-sys)?|cpal|redis|tokio|pdfium-render|opencv)"\r?$/m.test(lock))
  throw Error("provider dependencies leaked into the Micro consumer");
const tokenizer = Buffer.from(JSON.stringify({
  version: "1.0", truncation: null, padding: null, added_tokens: [], normalizer: null,
  pre_tokenizer: { type: "WhitespaceSplit" }, post_processor: null, decoder: null,
  model: { type: "WordLevel", unk_token: "[UNK]", vocab: { "[UNK]": 0, "café": 1, "世界": 2 } },
}), "utf8");
const tokenizerPath = join(work, "tokenizer.json");
writeFileSync(tokenizerPath, tokenizer, { mode: 0o600 });
const candleHeader = Buffer.from(JSON.stringify({
  weight: { dtype: "F32", shape: [3, 2], data_offsets: [0, 24] },
  bias: { dtype: "F32", shape: [3], data_offsets: [24, 36] },
}), "utf8");
const headerBytes = Math.ceil(candleHeader.length / 8) * 8;
const weightsAndBias = [1, -2, 3, 4, -1, 0, 0, 1, -2];
const candle = Buffer.alloc(8 + headerBytes + weightsAndBias.length * 4, 0x20);
candle.writeBigUInt64LE(BigInt(headerBytes));
candleHeader.copy(candle, 8);
weightsAndBias.forEach((value, i) => candle.writeFloatLE(value, 8 + headerBytes + 4 * i));
const candlePath = join(work, "candle.safetensors");
writeFileSync(candlePath, candle, { mode: 0o600 });
const smokeEnv = Object.fromEntries(Object.entries(process.env).filter(([key]) =>
  !/^PREBIND_(?:MEDIA|INFERENCE|SERVICES_AUDIO|GATEWAY)_/i.test(key)));
smokeEnv.PREBIND_INFERENCE_TOKENIZER = tokenizerPath;
smokeEnv.PREBIND_INFERENCE_TOKENIZER_SHA256 = new Bun.CryptoHasher("sha256").update(tokenizer).digest("hex");
smokeEnv.PREBIND_INFERENCE_CANDLE_MODEL = candlePath;
smokeEnv.PREBIND_INFERENCE_CANDLE_MODEL_SHA256 = new Bun.CryptoHasher("sha256").update(candle).digest("hex");
const message = run(work, [join(bundle, `desktop${ext}`)], "empty-cache", smokeEnv);
if (!message.includes("WebView, SQLite, image and shared Studio session passed")) throw Error("desktop smoke failed");
if (!message.includes(smokePassed))
  throw Error("typed pipeline or provider-policy smoke failed");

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
  run(work, ["tar", "-czf", join("assets", `prebind-${name}-${target}.tar.gz`), name]);
}
writeFileSync(join(assets, `prebind-release-${target}.json`), JSON.stringify({
  format: 1, target, sdk_index_sha256: sdkPin, catalog_index_sha256: catalogPin, providers: release,
}, null, 2));
{
  const sums = [...new Bun.Glob("*").scanSync({ cwd: assets, onlyFiles: true })]
    .filter((entry) => entry !== "SHA256SUMS.txt").sort()
    .map((entry) => {
      const digest = new Bun.CryptoHasher("sha256").update(readFileSync(join(assets, entry))).digest("hex");
      return `${digest}  ${entry}`;
    });
  writeFileSync(join(assets, "SHA256SUMS.txt"), sums.join("\n") + "\n");
}
const destination = resolve(Bun.argv[3] ?? "target/demo-assets");
mkdirSync(destination);
for (const entry of new Bun.Glob("*").scanSync({ cwd: assets, onlyFiles: true })) {
  copyFileSync(join(assets, entry), join(destination, entry));
}
console.log(`Verified ${target}: ${message}`);
