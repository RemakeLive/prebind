import { copyFileSync, mkdirSync } from "node:fs";
import { join, resolve } from "node:path";

const tooling = import.meta.dir;
const root = resolve(tooling, "..", "..");
const target = join(root, "target", "napi");
const dist = join(tooling, "dist");
if (process.platform !== "linux") throw new Error("linux-link requires Linux");

const result = Bun.spawnSync(
  ["cargo", "build", "--manifest-path", join(tooling, "binding", "Cargo.toml"), "--locked", "-j2", "--release"],
  {
    cwd: root,
    env: { ...Bun.env, CARGO_TARGET_DIR: target },
    stdin: "inherit",
    stdout: "inherit",
    stderr: "inherit",
  },
);
if (result.exitCode !== 0) process.exit(result.exitCode || 1);

mkdirSync(dist, { recursive: true });
copyFileSync(
  join(target, "release", "liblinux_link_bun.so"),
  join(dist, "linux_link.node"),
);
