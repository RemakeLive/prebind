// Measure edit -> changed output, including the actual Link watcher and pinned SQLite IPC.
import { mkdtempSync, writeFileSync } from "node:fs";
import { resolve } from "node:path";

const [cli, catalog, pin] = Bun.argv.slice(2);
if (!cli || !catalog || !/^[a-f0-9]{64}$/.test(pin ?? "")) throw Error("expected installed cargo-link, catalog directory and trusted index SHA256");
const dir = mkdtempSync(resolve("target/watch-"));
const env = { ...process.env, CARGO_NET_OFFLINE: "true", RUSTC_WRAPPER: "",
  LINK_CACHE_DIR: `${dir}/cache`, CARGO_PROFILE_DEV_DEBUG: "0" };
const rows = [];
for (const [i, forge] of [false, true, true, false].entries()) {
  const cwd = `${dir}/app${i}`;
  const command = (...args: string[]) => [resolve(cli), "link", ...args];
  function link(...args: string[]) {
    const p = Bun.spawnSync(command(...args), { cwd: args[0] === "new" ? dir : cwd, env });
    if (!p.success) throw Error(p.stderr.toString());
  }
  link("new", cwd, "--profile", "micro");
  link("catalog", "import", resolve(catalog), pin);
  link("add", "sqlite");
  link("install");
  function edit(n: number) {
    writeFileSync(`${cwd}/src/main.rs`, `include!("../.link/modules.rs");
fn main() -> link::Result<()> {
    sqlite::with(|db| {
        let id = db.db_open(":memory:".into())?;
        let rows = db.db_query(id.clone(), "select ${n}".into(), vec![], 1)?;
        assert_eq!(rows, vec![vec![sqlite::Cell::Integer(${n})]]);
        db.db_close(id)
    })?;
    println!("verified=${n}");
    Ok(())
}
`);
  }
  edit(0);
  const proc = Bun.spawn(command("dev", ...(forge ? ["--forge"] : [])), {
    cwd, env, stdin: "pipe", stdout: "pipe", stderr: "inherit",
  });
  const reader = proc.stdout.getReader();
  const decoder = new TextDecoder();
  let pending = "";
  async function wait(n: number) {
    const timer = setTimeout(() => proc.stdin.end(), 60_000);
    try {
      for (;;) {
        const { done, value } = await reader.read();
        if (done) throw Error(`watcher closed before edit ${n}`);
        pending += decoder.decode(value, { stream: true });
        const lines = pending.split(/\r?\n/);
        pending = lines.pop()!;
        for (const line of lines) {
          if (!line.startsWith("verified=")) continue;
          if (line !== `verified=${n}`) throw Error(`unexpected result: ${line}`);
          return;
        }
      }
    } finally {
      clearTimeout(timer);
    }
  }
  try {
    await wait(0);
    const editsMs = [];
    for (let n = 1; n <= 5; n++) {
      const start = performance.now();
      edit(n);
      await wait(n);
      editsMs.push(performance.now() - start);
    }
    rows.push({ forge, editsMs });
  } finally {
    proc.stdin.end();
    if (await proc.exited !== 0) throw Error("watcher failed");
  }
}
console.log(JSON.stringify({ pin, rows }, null, 2));
