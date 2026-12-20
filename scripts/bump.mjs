#!/usr/bin/env node
// Bump the release version everywhere it lives, in one shot.
//
//   node scripts/bump.mjs 0.3.1
//
// Every workspace crate carries the version, and so does each path dependency
// on another workspace crate (`cargo publish` needs it). The series (0.3)
// follows the xsvg series the kit builds on; the patch number is the kit's
// own. This rewrites those manifests,
// re-syncs the crate READMEs, refreshes Cargo.lock and stages the result,
// then stops so the diff can be reviewed. Publishing is scripts/publish.sh.

import { readFileSync, writeFileSync } from "node:fs";
import { execFileSync } from "node:child_process";
import { fileURLToPath } from "node:url";
import { dirname, resolve } from "node:path";

const root = resolve(dirname(fileURLToPath(import.meta.url)), "..");
const R = (p) => resolve(root, p);

const version = process.argv[2];
if (!version || !/^\d+\.\d+\.\d+(?:-[0-9A-Za-z.-]+)?$/.test(version)) {
  console.error(`usage: node scripts/bump.mjs <version>   (semver, e.g. 0.3.1)`);
  console.error(version ? `  '${version}' is not a valid version` : "  no version given");
  process.exit(1);
}

// Every workspace member, read from cargo itself, so a new crate cannot be missed.
const CRATES = JSON.parse(
  execFileSync("cargo", ["metadata", "--no-deps", "--format-version", "1"], { cwd: root, encoding: "utf8" }),
).packages.map((p) => p.manifest_path.slice(root.length + 1));

const edit = (rel, fn) => {
  const before = readFileSync(R(rel), "utf8");
  const after = fn(before);
  if (after === before) throw new Error(`no version field changed in ${rel}`);
  writeFileSync(R(rel), after);
  console.log(`  ${rel}`);
};

console.log(`bump → ${version}`);
// the package version (`version = "…"` at column 0), and every workspace path
// dependency that carries a version; external dependencies have no path
for (const c of CRATES)
  edit(c, (s) =>
    s
      .replace(/^version = "[^"]*"/m, `version = "${version}"`)
      .replace(/(path = "\.\.[^"]*",\s*version = ")[^"]*(")/g, `$1${version}$2`)
      .replace(/(version = ")[^"]*(",\s*path = "\.\.)/g, `$1${version}$2`),
  );

const run = (cmd, args) => {
  console.log(`  $ ${cmd} ${args.join(" ")}`);
  execFileSync(cmd, args, { cwd: root, stdio: ["ignore", "inherit", "inherit"] });
};

console.log("syncing crate READMEs:");
run("node", ["scripts/sync-readme.mjs"]);

console.log("refreshing Cargo.lock:");
try {
  run("cargo", ["update", "--workspace", "--offline"]);
} catch {
  console.warn("  ! could not refresh Cargo.lock offline; run `cargo update --workspace` before committing");
}

console.log("staging changes:");
try {
  run("git", ["add", "--", ...CRATES, "Cargo.lock", "crates"]);
  console.log(`\n✓ bumped to ${version} and staged. Add the CHANGELOG entry, review with \`git diff --staged\`, commit "Release ${version}", then run scripts/publish.sh`);
} catch {
  console.warn("  ! git add failed; stage the changes manually");
}
