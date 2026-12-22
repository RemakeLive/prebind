import { join } from "node:path";

const root = join(import.meta.dir, "..");
const image = "mysql:8.4";
const imageId = "sha256:a0225d1ea6631c8bc2385dc4c2faba17bbf1834ecf369e1659a9a382bd8d5dd7";
const password = Buffer.from(crypto.getRandomValues(new Uint8Array(32))).toString("hex");

async function docker(args: string[], timeout?: number, env = process.env) {
  const child = Bun.spawn(["docker", ...args], { env, timeout, stdout: "pipe", stderr: "ignore" });
  const [status, output] = await Promise.all([child.exited, new Response(child.stdout).text()]);
  return { status, output: output.trim() };
}

const context = await docker(["context", "inspect", "--format", "{{.Endpoints.docker.Host}}"], 5000);
const local = (address: string) =>
  address.startsWith("unix:///") || address.startsWith("npipe:////./pipe/");
if (context.status !== 0 || !local(context.output)
    || (process.env.DOCKER_HOST && !local(process.env.DOCKER_HOST))) {
  throw Error("MySQL smoke requires a local Docker socket");
}
const cached = await docker(["image", "inspect", "--format", "{{.Id}}", image], 5000);
if (cached.status !== 0 || cached.output !== imageId) {
  throw Error(`MySQL smoke requires the cached ${image} image at ${imageId}; no image was pulled`);
}

let id: string | undefined;
let interrupted = false;
const interrupt = () => { interrupted = true; };
process.on("SIGINT", interrupt);
process.on("SIGTERM", interrupt);
try {
  const started = await docker([
    "run", "--pull=never", "--rm", "--detach", "--tmpfs", "/var/lib/mysql:rw,nosuid,size=768m",
    "-p", "127.0.0.1::3306", "-e", "MYSQL_RANDOM_ROOT_PASSWORD=yes", "-e", "MYSQL_DATABASE=linkfixture",
    "-e", "MYSQL_USER=fixture", "-e", "MYSQL_PASSWORD", imageId, "--mysqlx=0",
  ], undefined, { ...process.env, MYSQL_PASSWORD: password });
  if (started.status !== 0 || !/^[0-9a-f]{64}$/.test(started.output)) {
    throw Error("could not start the disposable MySQL fixture");
  }
  id = started.output;
  const published = await docker(["port", id, "3306/tcp"], 5000);
  const port = published.output.match(/^127\.0\.0\.1:([1-9][0-9]{0,4})$/)?.[1];
  if (published.status !== 0 || !port || Number(port) > 65535) {
    throw Error("expected exactly one randomly published MySQL loopback port");
  }

  const deadline = performance.now() + 120_000;
  for (;;) {
    if (interrupted) throw Error("MySQL smoke interrupted");
    const remaining = deadline - performance.now();
    if (remaining <= 0) throw Error("MySQL fixture did not become ready");
    const ping = await docker(["exec", id, "mysqladmin", "ping", "-h127.0.0.1", "--silent"],
      Math.min(5000, Math.ceil(remaining)));
    if (ping.status === 0) break;
    await Bun.sleep(250);
  }
  if (interrupted) throw Error("MySQL smoke interrupted");

  const child = Bun.spawn([
    "cargo", "test", "--offline", "--locked", "--manifest-path", "examples/gateway/provider/Cargo.toml",
    "mysql_loopback_named_queries", "--", "--ignored", "--nocapture",
  ], {
    cwd: root,
    env: {
      ...process.env,
      PREBIND_GATEWAY_DB_MYSQL_FIXTURE: `mysql://fixture:${password}@127.0.0.1:${port}/linkfixture`,
    },
    stdin: "ignore",
    stdout: "pipe",
    stderr: "pipe",
    timeout: 300_000,
  });
  const stopTest = () => { child.kill(); };
  process.on("SIGINT", stopTest);
  process.on("SIGTERM", stopTest);
  try {
    const [status, stdout, stderr] = await Promise.all([
      child.exited, new Response(child.stdout).text(), new Response(child.stderr).text(),
    ]);
    process.stdout.write(stdout.replaceAll(password, "[redacted]"));
    process.stderr.write(stderr.replaceAll(password, "[redacted]"));
    if (status !== 0 || interrupted || !stdout.includes("test result: ok. 1 passed;")) {
      throw Error("Gateway MySQL smoke failed");
    }
  } finally {
    process.off("SIGINT", stopTest);
    process.off("SIGTERM", stopTest);
  }
} finally {
  try {
    if (id) {
      const stopped = await docker(["stop", "--time", "3", id], 15_000);
      if (stopped.status !== 0) throw Error("could not stop the disposable MySQL fixture");
    }
  } finally {
    process.off("SIGINT", interrupt);
    process.off("SIGTERM", interrupt);
  }
}
