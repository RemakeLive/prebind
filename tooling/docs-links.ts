// Fail on broken relative links and anchors in Markdown files.
// Usage: bun tooling/docs-links.ts
import { existsSync, readFileSync } from "node:fs";
import { join, dirname, resolve } from "node:path";

const roots = ["docs", "README.md", "results"];
const files: string[] = [];
for (const root of roots) {
  if (root.endsWith(".md")) files.push(root);
  else for (const entry of new Bun.Glob("**/*.md").scanSync({ cwd: root })) files.push(join(root, entry));
}
function anchors(path: string): Set<string> {
  const set = new Set<string>();
  if (!existsSync(path)) return set;
  for (const line of readFileSync(path, "utf8").split("\n")) {
    const match = line.match(/^#{1,6}\s+(.*)$/);
    if (!match) continue;
    const slug = match[1].trim().toLowerCase()
      .replace(/[`*_]/g, "")
      .replace(/[^\p{L}\p{N}\s-]/gu, "")
      .replace(/\s+/g, "-");
    set.add(slug);
  }
  return set;
}
let broken = 0;
for (const file of files) {
  const text = readFileSync(file, "utf8");
  const dir = dirname(resolve(file));
  for (const match of text.matchAll(/\]\((?!https?:|mailto:)([^)\s]+)\)/g)) {
    let target = match[1];
    if (target.startsWith("#")) {
      if (!anchors(resolve(file)).has(target.slice(1))) {
        console.log(`${file}: broken in-file anchor ${target}`);
        broken++;
      }
      continue;
    }
    const [path, anchor] = target.split("#");
    const full = resolve(dir, decodeURIComponent(path));
    if (!existsSync(full)) {
      console.log(`${file}: missing ${target}`);
      broken++;
      continue;
    }
    if (anchor && full.endsWith(".md") && !anchors(full).has(anchor)) {
      console.log(`${file}: missing anchor ${target}`);
      broken++;
    }
  }
}
if (broken) {
  console.error(`${broken} broken link(s)`);
  process.exit(1);
}
console.log(`${files.length} files: all relative links and anchors resolve`);
