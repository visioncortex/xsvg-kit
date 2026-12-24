# xsvg-kit: Vision

## Mission

**xsvg-kit is the open-source editor core for xsvg.** xsvg v1 ([visioncortex/xsvg](https://github.com/visioncortex/xsvg)) is the
*language* and *compiler*: a superset of SVG that lowers to static SVG.
xsvg-kit adds:

1. a retained **DOM** for xsvg documents (the source of truth; `.xsvg` text is derived),
2. a **transaction-based editing API** through which every mutation is
   recorded, down to every action,
3. a **durable file format** that contains the full editing history, with **git-like
   branches**. One document is one append-only piece set, packed as a single
   `.xsvgproj` file or exploded as a store directory, merged by
   union in either form ([Store.md](Store.md)),
4. **incremental compilation & rendering**: editing one node re-lowers one fragment
   and patches one node in the browser DOM through a JS host.

The kit is product-agnostic. The Stylus app is its first consumer, the
way Safari is WebKit's.

## Relationship to xsvg v1

The kit **consumes** `xsvg-core` and relies on three v1
contracts:

- The **fragment invariant** ([xsvg docs/Incremental.md](https://github.com/visioncortex/xsvg/blob/main/docs/Incremental.md) §2):
  a fragment compile of a top-level element is byte-identical to that element's span in
  the full compile.
- The **degradation contract**: unknown/foreign content is preserved by the DOM and
  skipped by the compiler.
- The **platform seams** (`Measurer` / `Shaper` / `GlyphOutliner`): text metrics
  come from the host, never the kit.

## Design principles

- **The DOM is the document.**
- **Every mutation is an op; every op is invertible; nothing is ever lost.** Undo,
  redo, time travel, and branching all use replay.
- **The container is semantically dumb.** The file format versions an XML tree
  and knows nothing about graphics.
- **Convergence-ready, not convergence-shipping.** Single-user now; total apply,
  canonical linearization and Lamport-pair ids keep collaboration addable
  ([Format.md](Format.md) §9).
- **Docs before code; format before everything.** The file format gets the heaviest
  test/fuzz investment ([Testing.md](Testing.md)).

## Territory: this repo is WebKit, not Safari

[Architecture.md](Architecture.md) defines this line and wins where this
section differs.

The application is a **downstream project** that embeds the kit.

| In the kit (mechanism) | In the app (policy & chrome) |
|---|---|
| document model, ops, history, format, persistence, stores | file-management UX (dialogs, recents, autosave policy knobs) |
| compile pipeline, deltas, host reconcile, overlay infrastructure | windows, toolbars, panels, menus, preferences, theming |
| SceneIndex, scene queries, hit/marquee semantics | which gesture/shortcut triggers what |
| **editing mechanisms**: align/distribute/snap resolution, gesture-txn patterns, selection math | buttons/icons/UX around those verbs; app-level selection model |
| history *data* (log, refs, diffs) | history UI (timeline scrubber, branch picker) |
| the wasm boundary + persist-bridge protocol | Tauri IPC glue, app processes |
| **the command layer** ([Commands.md](Commands.md)): one named, JSON-shaped handler for every write from every surface, user and agent alike, with conflicts rejected on the agent's side | which gesture or shortcut sends which command; agent UX |

Rules of thumb:

- The kit ships **verbs and answers**: functions that
  return data or commit transactions. The app ships the widgets that call
  them and owns *policy knobs*.
- **The app is Safari, and it lives downstream.** The editor surface is in Stylus.
- A downstream app should be buildable **without forking the kit**, from
  `../Stylus/frontend/host` and the crates.

## Non-goals (v1)

- Real-time multiplayer (designed-for).
- Branch *merge* (the format supports it; semantics deferred).
- Master artboards/animations (format roadmap).
- PDF/PPTX export (app-level).

## The documents

| Doc | Layer (normative for) |
|---|---|
| [Format.md](Format.md) | the logical format: ids, ops, DAG, refs semantics, linearization |
| [Store.md](Store.md) | the physical format: segments, baselines, pending log, sharing/union |
| [Dom.md](Dom.md) | node model, identity, serialization + span tables |
| [Transactions.md](Transactions.md) | op semantics, validation, coalescing, change events |
| [History.md](History.md) | undo/redo/branches, time travel, snapshots |
| [Rendering.md](Rendering.md) | incremental compile pipeline, RenderDelta, JS host |
| [Query.md](Query.md) | scene queries: spatial predicates, gutters, the read API |
| [Editing.md](Editing.md) | editing verbs: align/distribute/arrange, snap resolution, lint |
| [Artboards.md](Artboards.md) | the artboard model, facades, duplicate-with-remap, multi-view |
| [Text.md](Text.md) | text editing: caret tiers, paragraph/item verbs, run styling |
| [Testing.md](Testing.md) | fuzz targets, property suites, corpus parity, CI |
| [Commands.md](Commands.md) | the command layer: the registry, gestures, agents and conflicts |
| [Queries.md](Queries.md) | document reads and the read cache |
| [Assets.md](Assets.md) | images and fonts: references, storage, resolution |
| [Islands.md](Islands.md) | linked drawings with their own history |
| [Architecture.md](Architecture.md) | the line between the kit and an editor built on it |
| [Roadmap.md](Roadmap.md) | *informative, dated*: milestone report, parity ledger |
