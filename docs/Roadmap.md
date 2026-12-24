# Roadmap: Milestone Report & Parity Ledger

**Status: informative, dated.** A snapshot as of **2026-10-01** (kit commit
`c65a010`, 98 commits in). It describes *progress*, not contracts; where it
disagrees with a normative doc, the layer doc wins. Update it when a
milestone-sized arc lands.

## 1. Milestone report

| M | Scope | Status |
|---|---|---|
| M0 | Design docs | **Done, and grew.** The planned set shipped; [Editing.md](Editing.md), [Query.md](Query.md), [Artboards.md](Artboards.md), [Store.md](Store.md) and [Text.md](Text.md) were added. |
| M1 | Format foundations | **Done.** Six self-inverse ops, postcard codec + version byte, total apply, canonical linearization ([Format.md](Format.md) §3/§9); fuzz targets in `fuzz/`, property suites ([Testing.md](Testing.md)). |
| M2 | History DAG | **Done.** Commits, refs/HEAD, undo groups, fork-on-edit, checkout planning ([History.md](History.md)). Exposed through wasm (`checkout`, `branch`, `checkoutBranch`, refs, head). |
| M3 | Storage | **Done, redesigned.** The append-only **piece-set log store** (`xsvg-store-log`) replaced the planned SQLite/sea-orm container: commit segments, baselines + compaction, frontiers, the private working set, total salvage, `.xsvgproj` tar packing ([Store.md](Store.md), Appendix B). No longer native-only. |
| M4 | XML DOM | **Done.** roxmltree import, Verbatim serializer + span tables, corpus round-trip and byte-equal compile parity ([Dom.md](Dom.md)). |
| M5 | Transactions + upstream seams | **Done.** Txn builder with validation/rollback, ChangeSets/observers ([Transactions.md](Transactions.md)). Upstream: NodeKeys seam, `dependents_multi_impl`, fragment stale-theme fix, `test-doubles` feature. |
| M6 | wasm + host, full-compile | **Done.** `Doc` handles, events, the demo editing dataset files with undo. |
| M7 | Incremental patching | **Done.** Dirty classifier, `RenderDelta`, anchor reconcile, microtask scheduler, fallback table, exact-string debug verifier ([Rendering.md](Rendering.md)). |
| M8 | Polish lanes | **Mostly done.** Reorder deltas, `rootOpenTag` sync, the gesture lane (`quality: "fast"`), Pretty export (`exportXsvg`). **Open:** the *debounced incremental* persist bridge; today it ships whole-history batches (`exportBatch`/`importBatch`). The "minimal Tauri shell" moved to app territory ([Vision.md](Vision.md)). |
| M9 | Slides enablers | **Four of four done.** Slide facades incl. duplicate-with-id-remap and viewport growth ([Artboards.md](Artboards.md)); multi-view delta bus + filmstrip; text caret geometry (now the text tier below); the asset pipeline (2026-09-26, [Assets.md](Assets.md)): reference grammar, `AssetStore` seam, `.xsvgproj` assets, whole-history liveness, BLAKE3, `insertImage`, `inlineAssets`. |

**Landed beyond the plan:**

- **Scene queries** ([Query.md](Query.md)): SceneIndex, spatial predicates,
  gutters, snap resolution, layout lint.
- **Editing verbs** ([Editing.md](Editing.md)): align, distribute
  (centers/gutters), `arrangeArtboards`, snap.
- **The transform box** ([Editing.md](Editing.md) §8, 2026-09-30): eight
  handles and a rotate knob; frame-aware move, resize (Shift locks aspect,
  Alt mirrors) and rotate (Shift snaps to 15°).
- **The command layer** ([Commands.md](Commands.md), 2026-10-05): every
  write goes through `Commands.dispatch`; agents carry a head precondition
  and are rejected `busy` / `stale` on conflict; commits carry their actor.
- **The gesture lane** ([Rendering.md](Rendering.md) §6,
  [Transactions.md](Transactions.md) §3): one open transaction per gesture,
  one commit on release.
- **Assets and islands** ([Assets.md](Assets.md), [Islands.md](Islands.md),
  2026-09-26/27): content-addressed pictures and live-linked drawings,
  bundled in one `.xsvgproj`.
- **The text tier** ([Text.md](Text.md), all seven sections): multiline
  textboxes; soft breaks (`\v` ↔ `<tbreak/>`); list-item
  split/merge/nest/escalate; caret and selection; IME composition and
  click-to-edit; run styling (`styleTextRange`/`textRuns`).

## 2. Open kit work

**Landed 2026-10-09/10, the object verbs:** stacking order (Editing.md §9),
the object clipboard (§10), group/ungroup (§11), flip, the dragged-edge
resize snap and the rotated-member group resize (§8), shape tools and
endpoint handles (§12), the canvas artboard (Artboards.md §2), image crop and
replace (Assets.md §8), island unlink/carve/flatten (Islands.md §9), and the
demo's menubar, typography controls and property bar.

Remaining, in suggested order (all mechanism territory):

1. **Islands follow-ups**: upstream id-scoping (Islands.md §10);
   browser-side bundle open/pack; masters (§9).
2. **Debounced incremental persist bridge**: the M8 remainder.
3. **History polish**: `deleteRef`/`renameRef` kit bindings (to tidy
   fork-preserved `auto/<n>` refs), then commit-diff summaries for a
   timeline scrubber.
4. **Embedded fonts**: the store and grammar carry them; emitting
   `@font-face` is an upstream format question ([Assets.md](Assets.md) §7).
5. **`doc.read` / `doc.patch`**: the file-shaped agent surface
   ([Commands.md](Commands.md)); then a generated MCP adapter over the
   registry (app territory).
6. **Deferred gesture edges**: drag-through flipping, endpoint snapping,
   a crop mask.

## 3. Parity ledger: the Google editors

Since 2026-11-18 the kit names no product target ([Vision.md](Vision.md)).
The ledger is kept as a benchmark: what a Google Slides-class application
would need, with text measured against Docs-class editing. Territory tags: **kit** (ours to build), **app** (downstream chrome), **format**
(upstream xsvg vocabulary), **deferred** (designed-for, not v1).

### 3.1 Docs-class text

**Have:** paragraphs with authored/default spacing; soft breaks; nested
lists with keyboard verbs; the full caret model; IME; char-grade undo; the
full run vocabulary
(bold/italic/underline/strikethrough/color/family/size/super-subscript/link/highlight);
styled
clipboard; selection spanning bullets; find & replace; right-to-left
paragraphs.

**Need:**

| Gap | Territory |
|---|---|
| Spellcheck | app (platform surface) |
| Inline bidi caret sides (mixed-direction lines), deterministic bidi, vertical text | format (upstream Typography roadmap) |
| IME composition over a cross-item span | kit (one v1 edge, Text.md §7) |

The Docs *page model* (flowing multi-page text, headers/footers, footnotes,
pagination) is a non-goal.

### 3.2 Slides-class decks

**Have:** images as content-addressed assets; artboards with full facades;
filmstrip multi-view; snap/align/distribute/lint; marquee + hit-testing; the
transform box; branch-shaped undo; single-file `.xsvgproj`; a shape vocabulary
beyond Slides (connectors, boolean ops, warp, mesh, charts, themes).

**Need:**

| Gap | Territory |
|---|---|
| Group/ungroup facade (§2 item 2) | kit |
| Embedded fonts declared in the document (§2 item 6; the store carries them today) | format |
| RTL lists and tables (marker side, column order) | format |
| Master artboards / layout inheritance / placeholders | format (roadmap'd upstream) |
| Slide transitions & object animations | format + app (static-SVG output contract; CSS transitions meanwhile) |
| Present mode, speaker-notes UI (the `x:` elements already round-trip) | app |
| Comments / suggestions (anchored annotations in the format, threaded UI) | format + app |
| Real-time co-editing & presence | deferred ([Format.md](Format.md) §9 keeps it adoptable: canonical linearization, total apply, version vectors) |
| PPTX import/export, PDF export | app (native CLI compile feeds a PDF backend) |
| Video/audio embeds | out of scope for the static-SVG contract; a host-overlay question if ever |

### 3.3 The line to parity

The kit offers every text mechanism a Google-editors-class app needs. On the
deck side the group facade remains, then masters and transitions (both
upstream format arcs). The rest of the ledger is app chrome, buildable
without forking the kit ([Vision.md](Vision.md)).
