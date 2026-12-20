#!/usr/bin/env node
// Refresh fixtures/dataset from a checkout of xsvg.
//
//   node scripts/import-fixtures.mjs [path-to-xsvg] [--ref <commit>]
//
// The corpus tests compare the kit against the compiler it depends on, so the
// dataset must be the one that compiler shipped with. By default the files are
// taken at the commit the depended-on xsvg-core was published from (crates.io
// records it in the package's .cargo_vcs_info.json), not at the checkout's
// HEAD. `--ref` overrides that. The checkout defaults to ../xsvg and needs
// only to contain that commit; its working tree is not read.

import { execFileSync } from "node:child_process";
import { existsSync, mkdtempSync, readdirSync, readFileSync, rmSync, copyFileSync, writeFileSync, mkdirSync } from "node:fs";
import { tmpdir } from "node:os";
import { dirname, join, resolve } from "node:path";
import { fileURLToPath } from "node:url";

const root = resolve(dirname(fileURLToPath(import.meta.url)), "..");
const dest = join(root, "fixtures/dataset");

let checkout = resolve(root, "../xsvg"), ref = null;
const args = process.argv.slice(2);
for (let i = 0; i < args.length; i++) {
  if (args[i] === "--ref") ref = args[++i];
  else if (args[i] === "-h" || args[i] === "--help") {
    console.log("usage: node scripts/import-fixtures.mjs [path-to-xsvg] [--ref <commit>]");
    process.exit(0);
  } else checkout = resolve(args[i]);
}
const die = (msg) => { console.error(`✗ ${msg}`); process.exit(1); };
if (!existsSync(join(checkout, ".git"))) die(`no git checkout of xsvg at ${checkout}`);

// the xsvg-core the workspace resolves to, and the commit it was published from
const meta = JSON.parse(execFileSync("cargo", ["metadata", "--format-version", "1"], { cwd: root, encoding: "utf8", maxBuffer: 1 << 28 }));
const core = meta.packages.find((p) => p.name === "xsvg-core");
if (!core) die("the workspace does not depend on xsvg-core");
if (!ref) {
  const vcs = join(dirname(core.manifest_path), ".cargo_vcs_info.json");
  if (!existsSync(vcs)) die(`xsvg-core ${core.version} has no .cargo_vcs_info.json (a path dependency?); pass --ref`);
  ref = JSON.parse(readFileSync(vcs, "utf8")).git.sha1;
}
const git = (...a) => execFileSync("git", ["-C", checkout, ...a], { encoding: "utf8" }).trim();
try { git("cat-file", "-e", `${ref}^{commit}`); } catch { die(`${checkout} does not contain ${ref}; fetch it first`); }
const short = git("rev-parse", "--short", ref);

// extract dataset/*.xsvg at that commit into a scratch directory
const scratch = mkdtempSync(join(tmpdir(), "xsvg-dataset-"));
try {
  execFileSync("sh", ["-c", `git -C "$0" archive "$1" dataset | tar -x -C "$2"`, checkout, ref, scratch]);
  const files = readdirSync(join(scratch, "dataset")).filter((f) => f.endsWith(".xsvg")).sort();
  if (!files.length) die(`no dataset/*.xsvg at ${short}`);

  mkdirSync(dest, { recursive: true });
  const before = new Set(readdirSync(dest).filter((f) => f.endsWith(".xsvg")));
  for (const f of before) if (!files.includes(f)) rmSync(join(dest, f));
  for (const f of files) copyFileSync(join(scratch, "dataset", f), join(dest, f));

  writeFileSync(join(dest, "README.md"), `# Corpus

The \`.xsvg\` files of the xsvg dataset at the commit xsvg-core ${core.version} was
published from (visioncortex/xsvg \`${short}\`), so the corpus tests run without
a checkout of the compiler. MIT licensed, © 2026 Seafire Software Limited, as
the xsvg repository.

Do not edit these files. Refresh them with \`node scripts/import-fixtures.mjs\`
when the kit moves to a new xsvg-core release.
`);
  const added = files.filter((f) => !before.has(f)).length, removed = [...before].filter((f) => !files.includes(f)).length;
  console.log(`✓ fixtures/dataset: ${files.length} files from xsvg ${short} (xsvg-core ${core.version}); ${added} added, ${removed} removed`);
} finally {
  rmSync(scratch, { recursive: true, force: true });
}
