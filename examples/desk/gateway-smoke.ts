import { strict as assert } from "node:assert";
import { existsSync, mkdirSync, mkdtempSync, readFileSync, realpathSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";

const [executable, ...extra] = Bun.argv.slice(2);
if (!executable || extra.length) {
  console.error("usage: bun examples/desk/gateway-smoke.ts PACKAGED_EXE");
  process.exit(2);
}
const app = realpathSync(executable);
const png = readFileSync(join(import.meta.dir, "../resources/fixtures/sample.png"));
const workspace = mkdtempSync(join(realpathSync(tmpdir()), "prebind-desk-gateway-"));
const policy = join(workspace, "gateway.json");
const history = join(workspace, "history");
const database = join(history, "prebind-desk-v1.sqlite3");
const seen: string[] = [];
const env = Object.fromEntries(Object.entries(process.env).filter(([name]) => !name.toUpperCase().startsWith("PREBIND_GATEWAY_")));
const server = Bun.serve({
  hostname: "127.0.0.1",
  port: 0,
  fetch(request) {
    const path = new URL(request.url).pathname;
    seen.push(`${request.method} ${path}`);
    switch (path) {
      case "/good": return new Response(png, { headers: { "content-type": "image/png" } });
      case "/redirect": return new Response(null, { status: 302, headers: { location: "/good" } });
      case "/not_found": return new Response(null, { status: 404 });
      case "/wrong_mime": return new Response(png, { headers: { "content-type": "text/plain" } });
      case "/signature": return new Response("not a PNG", { headers: { "content-type": "image/png" } });
      case "/malformed": return new Response(png.subarray(0, 24), { headers: { "content-type": "image/png" } });
      case "/oversize": return new Response(Buffer.concat([png, Buffer.alloc(160 * 1024 + 1 - png.length)]), {
        headers: { "content-type": "image/png" },
      });
      default: return new Response(null, { status: 500 });
    }
  },
});

async function run(args: string[], allowed: boolean, requests: string[]) {
  seen.length = 0;
  const child = Bun.spawn([app, "--smoke", ...args], {
    cwd: workspace,
    env: allowed ? { ...env, PREBIND_GATEWAY_POLICY: policy } : env,
    stdout: "pipe",
    stderr: "pipe",
    timeout: 30_000,
  });
  const [exit, stdout, stderr] = await Promise.all([
    child.exited, new Response(child.stdout).text(), new Response(child.stderr).text(),
  ]);
  const output = stdout + stderr;
  assert.equal(child.signalCode, null, output);
  assert.deepEqual(seen, requests, output);
  return { exit, output };
}

try {
  mkdirSync(history);
  writeFileSync(policy, JSON.stringify({
    http: Object.fromEntries(["good", "redirect", "not_found", "wrong_mime", "signature", "malformed", "oversize"].map(name => [
      name, { url: new URL(name, server.url).href, methods: ["GET"] },
    ])),
  }));
  const local = await run([], true, []);
  assert.equal(local.exit, 0, local.output);
  assert.match(local.output, /Prebind Desk smoke passed/);
  assert.doesNotMatch(local.output, /fetch_ms=/);

  for (const [alias, configured, reason, requests] of [
    ["good", false, /denied by policy/, []],
    ["denied", true, /denied by policy/, []],
    ["redirect", true, /expected HTTP 200 from Gateway, got 302/, ["GET /redirect"]],
    ["not_found", true, /expected HTTP 200 from Gateway, got 404/, ["GET /not_found"]],
    ["wrong_mime", true, /expected image\/png/, ["GET /wrong_mime"]],
    ["signature", true, /invalid PNG signature/, ["GET /signature"]],
    ["malformed", true, /invalid PNG/, ["GET /malformed"]],
    ["oversize", true, /exceeds 160 KiB/, ["GET /oversize"]],
    ["https://example.invalid/img", true, /expected a lowercase Gateway policy alias/, []],
  ] as const) {
    const result = await run(["--remote-png", alias, "--history", history], configured, [...requests]);
    assert.notEqual(result.exit, 0, result.output);
    assert.match(result.output, reason);
    assert(!existsSync(database), `${alias} unexpectedly created a database`);
  }
  const conflicting = await run(["--remote-png", "good", "--png", "unused", "--history", history], true, []);
  assert.notEqual(conflicting.exit, 0, conflicting.output);
  assert.match(conflicting.output, /usage: desk/);
  assert(!existsSync(database));

  const good = await run(["--remote-png", "good", "--history", history], true, ["GET /good"]);
  assert.equal(good.exit, 0, good.output);
  assert.match(good.output, new RegExp(`fetch_ms=\\d+ fetch_bytes=${png.length}\\b`));
  assert.match(good.output, /Prebind Desk smoke passed.*history_before=0 history_after=1/);
  assert(existsSync(database));
  console.log("Desk Gateway smoke passed: one explicit fetch, zero default fetches, redirect/denial/error cases left no database");
} finally {
  await server.stop(true);
  rmSync(workspace, { recursive: true, force: true });
}
