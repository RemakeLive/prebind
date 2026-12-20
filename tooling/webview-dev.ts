import { copyFileSync, existsSync, mkdirSync, mkdtempSync, readFileSync, readdirSync, renameSync, rmSync, writeFileSync } from "node:fs";
import { join } from "node:path";

type Options = {
  root: string;
  cargo: string;
  env: Record<string, string | undefined>;
  authorization: { path: string; sha256: string };
};

const windows = process.platform === "win32";
const suffix = windows ? ".exe" : "";
const pollMs = 20;
const nativePollMs = 1000;

function fileKey(path: string) {
  try {
    return String(Bun.hash(readFileSync(path)));
  } catch (error) {
    return `unreadable:${(error as NodeJS.ErrnoException).code}`;
  }
}

function treeKey(path: string, excluded?: string): string {
  try {
    return JSON.stringify(readdirSync(path, { withFileTypes: true })
      .sort((a, b) => a.name.localeCompare(b.name))
      .flatMap((entry) => {
        const child = join(path, entry.name);
        if (child === excluded) return [];
        if (entry.isDirectory()) return [[entry.name, treeKey(child, excluded)]];
        return entry.isFile() ? [[entry.name, fileKey(child)]] : [];
      }));
  } catch (error) {
    return `unreadable:${(error as NodeJS.ErrnoException).code}`;
  }
}

function revisionPage(html: string, revision: number): string {
  const opening = /^\uFEFF?\s*(?:<!doctype html>\s*)?<html(?=[\s>])[^>]*>/i.exec(html);
  if (!opening || !/<\/html>\s*$/i.test(html) || html.includes("{{headline}}") ||
      /\bdata-link-revision\s*=/i.test(opening[0])) {
    throw new Error("rendered page needs one HTML root, a closing tag, and no preexisting revision or unresolved headline");
  }
  const stamped = opening[0].replace(/<html/i, `<html data-link-revision="${revision}"`);
  return stamped + html.slice(opening[0].length);
}

function waitForExit(child: Bun.Subprocess, ms: number): Promise<boolean> {
  return new Promise((resolve) => {
    const timer = setTimeout(() => resolve(false), ms);
    void child.exited.then(() => {
      clearTimeout(timer);
      resolve(true);
    });
  });
}

export async function dev({ root, cargo, env, authorization }: Options): Promise<number> {
  if (!existsSync(authorization.path)) {
    throw new Error(`authorized provider not found: ${authorization.path}; run \`bun run webview:prepare\``);
  }

  const app = join(root, "examples", "webview", "app");
  const sources = join(app, "src");
  const template = join(app, "index.html");
  const entry = join(app, "render.rs");
  const view = join(sources, "view.rs");
  const manifest = join(app, "Cargo.toml");
  const native = join(app, "..", "provider");
  const target = join(root, "target");
  const hostTarget = join(target, "webview-app");
  mkdirSync(target, { recursive: true });
  const session = mkdtempSync(join(target, "webview-dev-"));
  const preview = join(session, "preview.html");
  const stopFile = join(session, "preview.stop");
  const buildEnv = { ...env, RUSTC_WRAPPER: "", RUSTC_WORKSPACE_WRAPPER: "" };
  const rustc = env.RUSTC || "rustc";
  const state = () => ({
    view: `${fileKey(entry)}:${fileKey(view)}`,
    page: fileKey(template),
    host: `${fileKey(manifest)}:${fileKey(join(app, "Cargo.lock"))}:${treeKey(sources, view)}`,
  });
  const nativeKey = () => JSON.stringify([
    fileKey(join(app, "..", "ui.rs")), treeKey(join(native, "src")),
    ...["Cargo.toml", "Cargo.lock", "build.rs"].map((name) => fileKey(join(native, name))),
  ]);
  type State = ReturnType<typeof state>;
  type Host = { child: Bun.Subprocess; executable: string; stopping: boolean };

  let sequence = 0;
  let revision = 0;
  let lastHtml: string | undefined;
  let renderer: { executable: string; key: string } | undefined;
  let host: Host | undefined;
  let task: Bun.Subprocess | undefined;
  let exitCode: number | undefined;
  let attemptedView: string | undefined;
  let attemptedHost: string | undefined;
  let lastNative = nativeKey();
  let nextNativeCheck = performance.now() + nativePollMs;

  function askHostToStop() {
    if (!host || host.stopping) return;
    host.stopping = true;
    try {
      writeFileSync(stopFile, "");
    } catch (error) {
      console.error(`link-dev: could not request graceful close: ${error}`);
      host.child.kill();
    }
  }

  function finish(code: number) {
    if (exitCode !== undefined) return;
    exitCode = code;
    askHostToStop();
    if (task && !windows) {
      try {
        process.kill(-task.pid, "SIGTERM");
      } catch (error) {
        if ((error as NodeJS.ErrnoException).code !== "ESRCH") throw error;
      }
    }
  }

  const interrupt = () => finish(130);
  const terminate = () => finish(143);
  process.on("SIGINT", interrupt);
  process.on("SIGTERM", terminate);

  async function command(args: string[], input?: Buffer) {
    const child = Bun.spawn(args, {
      cwd: root,
      env: buildEnv,
      detached: !windows,
      stdin: input ?? "ignore",
      stdout: input === undefined ? "inherit" : "pipe",
      stderr: "inherit",
    });
    task = child;
    try {
      const output = input === undefined ? undefined : await new Response(child.stdout).text();
      return { status: await child.exited, output };
    } finally {
      task = undefined;
    }
  }

  async function render(snapshot: State) {
    let candidate: string | undefined;
    try {
      let executable = renderer?.executable;
      if (renderer?.key !== snapshot.view || !executable) {
        candidate = join(session, `render-${++sequence}${suffix}`);
        const build = await command([rustc, "--edition=2021", "-C", "debuginfo=0", entry, "-o", candidate]);
        if (exitCode !== undefined) return;
        if (build.status !== 0) throw new Error("Rust view compilation failed; keeping the last preview");
        executable = candidate;
      }
      if (fileKey(template) !== snapshot.page || `${fileKey(entry)}:${fileKey(view)}` !== snapshot.view) return;
      const result = await command([executable], readFileSync(template));
      if (exitCode !== undefined) return;
      if (result.status !== 0 || result.output === undefined) throw new Error("render failed; keeping the last preview");
      if (fileKey(template) !== snapshot.page || `${fileKey(entry)}:${fileKey(view)}` !== snapshot.view) return;

      if (result.output !== lastHtml) {
        const tmp = join(session, `page-${++sequence}.html`);
        try {
          writeFileSync(tmp, revisionPage(result.output, revision + 1), { flag: "wx" });
          renameSync(tmp, preview);
        } finally {
          rmSync(tmp, { force: true });
        }
        lastHtml = result.output;
        revision++;
      }
      if (candidate) {
        if (renderer) rmSync(renderer.executable, { force: true });
        renderer = { executable: candidate, key: snapshot.view };
        candidate = undefined;
      }
    } catch (error) {
      console.error(`link-dev: ${error instanceof Error ? error.message : String(error)}`);
    } finally {
      if (candidate) rmSync(candidate, { force: true });
    }
  }

  async function closeHost() {
    if (!host) return;
    const active = host;
    askHostToStop();
    if (!await waitForExit(active.child, 1200)) {
      active.child.kill();
      if (!await waitForExit(active.child, 800)) active.child.kill("SIGKILL");
      await active.child.exited;
    }
    host = undefined;
    rmSync(stopFile, { force: true });
    rmSync(active.executable, { force: true });
  }

  async function buildHost(snapshot: State) {
    const child = Bun.spawn(
      [cargo, "build", "--locked", "-j2", "--features", "dev-host", "--manifest-path", manifest],
      {
        cwd: root,
        env: { ...buildEnv, CARGO_TARGET_DIR: hostTarget },
        detached: !windows,
        stdin: "ignore",
        stdout: "inherit",
        stderr: "inherit",
      },
    );
    task = child;
    const status = await child.exited;
    task = undefined;
    if (exitCode !== undefined) return;
    if (status !== 0) {
      console.error("link-dev: host build failed; keeping the last window");
      return;
    }
    if (state().host !== snapshot.host) return;
    const executable = join(session, `host-${++sequence}${suffix}`);
    try {
      copyFileSync(join(hostTarget, "debug", `webview-app${suffix}`), executable);
    } catch (error) {
      console.error(`link-dev: could not stage the new host; keeping the last window: ${error}`);
      return;
    }
    await closeHost();
    if (exitCode !== undefined) return;
    const active: Host = {
      child: Bun.spawn([executable, authorization.path, authorization.sha256, "--dev", preview], {
        cwd: root,
        env,
        detached: !windows,
        stdin: "ignore",
        stdout: "inherit",
        stderr: "inherit",
      }),
      executable,
      stopping: false,
    };
    host = active;
    void active.child.exited.then((code) => {
      if (host === active && !active.stopping) finish(code);
    });
  }

  try {
    let observed = "";
    let stableSince = 0;
    while (exitCode === undefined) {
      const now = performance.now();
      if (now >= nextNativeCheck) {
        nextNativeCheck = now + nativePollMs;
        const currentNative = nativeKey();
        if (lastNative !== currentNative) {
          lastNative = currentNative;
          console.error("link-dev: native source changed; rerun `bun run webview:prepare` and restart dev to load it");
        }
      }
      const snapshot = state();
      const key = JSON.stringify(snapshot);
      if (key !== observed) {
        observed = key;
        stableSince = now;
      } else if (now - stableSince >= 16) {
        const requestedView = `${snapshot.view}:${snapshot.page}`;
        if (attemptedView !== requestedView) {
          attemptedView = requestedView;
          await render(snapshot);
        }
        if (exitCode === undefined && lastHtml !== undefined &&
            attemptedHost !== snapshot.host && state().host === snapshot.host) {
          attemptedHost = snapshot.host;
          await buildHost(snapshot);
        }
      }
      if (exitCode === undefined) await Bun.sleep(pollMs);
    }
    return exitCode;
  } finally {
    process.off("SIGINT", interrupt);
    process.off("SIGTERM", terminate);
    await closeHost();
    rmSync(session, { recursive: true, force: true });
  }
}
