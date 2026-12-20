#!/usr/bin/env node
// Copy the root README into every publishable crate, the `readme` crates.io
// shows. Run by bump.mjs and publish.sh; the copies are committed.
import { copyFileSync } from "node:fs";
import { execFileSync } from "node:child_process";
import { fileURLToPath } from "node:url";
import { dirname, join, resolve } from "node:path";

const root = resolve(dirname(fileURLToPath(import.meta.url)), "..");
const meta = JSON.parse(execFileSync("cargo", ["metadata", "--no-deps", "--format-version", "1"], { cwd: root, encoding: "utf8" }));
// publish === [] means publish = false
for (const p of meta.packages) {
  if (Array.isArray(p.publish) && p.publish.length === 0) continue;
  const dir = dirname(p.manifest_path);
  copyFileSync(join(root, "README.md"), join(dir, "README.md"));
  console.log(`  ${dir.slice(root.length + 1)}/README.md`);
}
