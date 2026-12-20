#!/usr/bin/env node
// Copy the root README and LICENSE into every workspace crate: the README is
// the page crates.io shows, and the GPL's text has to travel with each
// package. Crates held back from crates.io get them too, so every manifest's
// `readme` resolves. Run by bump.mjs and publish.sh; the copies are committed.
import { copyFileSync } from "node:fs";
import { execFileSync } from "node:child_process";
import { fileURLToPath } from "node:url";
import { dirname, join, resolve } from "node:path";

const root = resolve(dirname(fileURLToPath(import.meta.url)), "..");
const meta = JSON.parse(execFileSync("cargo", ["metadata", "--no-deps", "--format-version", "1"], { cwd: root, encoding: "utf8" }));
for (const p of meta.packages) {
  const dir = dirname(p.manifest_path);
  for (const f of ["README.md", "LICENSE"]) {
    copyFileSync(join(root, f), join(dir, f));
    console.log(`  ${dir.slice(root.length + 1)}/${f}`);
  }
}
