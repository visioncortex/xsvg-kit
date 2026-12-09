// Persist-bridge round-trip, wasm side (docs/Testing.md §5): build a document
// in the NODEJS WASM BUILD, edit it, export the batch bytes + expected SHA-1.
// The native half (`cargo test -p xsvg-store-log --test bridge -- --ignored`)
// decodes these bytes, appends them to a real on-disk store, reloads, and
// verifies the materialized state against the pin.
//
// Run via: npm run test:bridge --prefix packages/wasm

import { mkdirSync, readFileSync, writeFileSync } from "node:fs";
import { dirname, join } from "node:path";
import { fileURLToPath, pathToFileURL } from "node:url";

const here = dirname(fileURLToPath(import.meta.url));
const kit = join(here, "..");
const { KitDoc } = await import(
  pathToFileURL(join(kit, "packages/wasm/pkg-node/xsvg_kit_wasm.js")).href
);

const sample = readFileSync(
  join(kit, "fixtures/deck.xsvg"),
  "utf8",
);

const doc = KitDoc.importXsvg(sample);
// a few edits across op kinds, including an undo (head ends mid-history? no —
// redo back so the head chain includes everything)
const anyRect = JSON.parse(doc.log())[0]; // just to exercise log()
void anyRect;
const roots = JSON.parse(doc.insertFragment('<rect id="added" x="600" y="20" width="40" height="40" fill="#4f8ef7"/>', rootId(doc), "Paste"));
doc.setAttr(roots[0], "x", "610", "Nudge", undefined);
doc.undo();
doc.redo();

// Typing lane (docs/Transactions.md §3): per-keystroke commits sharing a
// coalesce key form ONE undo group; set_text diffs to minimal splices.
{
  const labeled = JSON.parse(
    doc.insertFragment(`<text id="lbl" x="0" y="0">Hi</text>`, rootId(doc), "Paste"),
  );
  const info = JSON.parse(doc.nodeInfo(labeled[0]));
  if (!info.textNode || info.text !== "Hi") throw new Error("nodeInfo must expose the text child");
  const before = doc.contentHash();
  const commitsBefore = doc.commitCount();
  const key = 424242n;
  doc.setText(info.textNode, "Hie", "Type", key);
  doc.setText(info.textNode, "Hiel", "Type", key);
  doc.setText(info.textNode, "Hiello", "Type", key);
  doc.setText(info.textNode, "Hiello", "Type", key); // no-op: equal text, no commit
  if (doc.commitCount() !== commitsBefore + 3)
    throw new Error("each keystroke commits (and equal text does not)");
  doc.undo(); // one step: the whole coalesce run
  if (doc.contentHash() !== before) throw new Error("undo must step over the typing run as one group");
  doc.redo();
  if (JSON.parse(doc.nodeInfo(labeled[0])).text !== "Hiello")
    throw new Error("redo must restore the typed text");
}

function rootId(d) {
  // the root element is the first data-carrying node; find it via nodeInfo on
  // the import commit's first op id — simpler: exportXsvg + reimport gives the
  // same doc; instead expose the root through refs of the rendered markup.
  // The serializer's first start is the root: render with stub seams.
  const svg = d.renderFull(
    "fast",
    () => 0,
    () => [],
    () => [],
    () => "",
    () => NaN,
  );
  const m = svg.match(/data-xsvg-node="(n[0-9a-z]+)"/);
  if (!m) throw new Error("no keyed nodes in render");
  return m[1];
}

// Render totality (docs/Rendering.md §5.0): undo past the first commit lands
// on the empty pre-history state — renderFull must yield "" there, not throw.
const shaBefore = doc.contentHash();
while (doc.undo()) {}
const emptyRender = doc.renderFull("fast", () => 0, () => [], () => [], () => "", () => NaN);
if (emptyRender !== "") throw new Error("empty document must render as \"\"");
while (doc.redo()) {}
if (doc.contentHash() !== shaBefore) throw new Error("redo after undo-to-empty lost state");

// Undo-position persistence (docs/Format.md §5 `refat:`): undo once, export,
// reimport — the branch association and redo must both survive the reopen.
doc.undo();
const reopened = KitDoc.importBatch(doc.exportBatch());
if (JSON.parse(reopened.head()).branch !== "main")
  throw new Error("undo position lost its branch across export/import");
if (!reopened.redo()) throw new Error("redo dead after reopen from an undo position");
if (reopened.contentHash() !== shaBefore)
  throw new Error("redo after reopen diverged from the tip SHA-1");
doc.redo();

// Owned-txn handle (docs/Transactions.md §1): several ops, ONE commit, one
// undo step; rollback restores bit-exactly; travel is refused while open.
{
  const before = doc.contentHash();
  const commits = doc.commitCount();
  doc.begin();
  doc.txnSetAttr(roots[0], "x", "700", undefined);
  doc.txnSetAttr(roots[0], "y", "50", undefined);
  const cid = doc.commit("Move both axes");
  if (!cid) throw new Error("txn with effective ops must mint a commit");
  if (doc.commitCount() !== commits + 1) throw new Error("owned txn must be ONE commit");
  doc.undo();
  if (doc.contentHash() !== before) throw new Error("one undo must revert the whole txn");
  doc.redo();

  doc.begin();
  doc.txnSetAttr(roots[0], "x", "999", undefined);
  let refused = false;
  try { doc.undo(); } catch { refused = true; }
  if (!refused) throw new Error("travel while a txn is open must be refused");
  doc.rollback();
  const after = doc.contentHash();
  doc.begin(); doc.commit("empty");
  if (doc.contentHash() !== after) throw new Error("rollback + empty txn must not change state");
}

const origin = {kind: "imported", filename: "deck.xsvg", format: "xsvg"};
const hash = doc.contentHash(), count = doc.commitCount();
doc.setDocumentOrigin(JSON.stringify(origin));
doc.setDocumentOrigin(JSON.stringify(origin));
if (hash !== doc.contentHash() || count !== doc.commitCount()) throw Error("provenance edited the document");
let refused = false;
try { doc.setDocumentOrigin('{"kind":"created"}'); } catch { refused = true; }
if (!refused) throw Error("origin was overwritten");
const bytes = doc.exportBatch();
const withOrigin = KitDoc.importBatch(bytes);
if (JSON.parse(withOrigin.documentOrigin()).filename !== origin.filename) throw Error("origin lost from batch");
withOrigin.free();
const outDir = join(kit, "target", "bridge-roundtrip");
mkdirSync(outDir, { recursive: true });
writeFileSync(join(outDir, "batch.bin"), Buffer.from(bytes));
writeFileSync(
  join(outDir, "expected.json"),
  JSON.stringify({
    origin,
    sha1: doc.contentHash(),
    commits: doc.commitCount(),
  }),
);
console.log(
  `bridge-roundtrip: wrote ${bytes.length} bytes, ${doc.commitCount()} commits, sha1 ${doc.contentHash().slice(0, 12)}…`,
);
