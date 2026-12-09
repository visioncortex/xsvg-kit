# Document Queries

**Status: steps 1–2 landed; steps 3–6 proposed (2026-10-15).** The remaining
steps give the compiler and the editor one implementation of the document's
rules (§2.2). Crates/packages:
`xsvg-kit-wasm`, `../Stylus/frontend/host`; a small seam in upstream `xsvg-core`;
consumers in Stylus. Extends [Transactions.md](Transactions.md) §4
(ChangeSet) and [Rendering.md](Rendering.md) §5–6 (host reconcile,
scheduling).

## 0. Why

Problems addressed:

1. **Document semantics live in JS, rebuilt from raw reads** (the helpers
   in §2.1's last column).
2. **The read surface is too low-level**: `nodeInfo` is the only general
   read.
3. **Change information is discarded at the boundary**: the host ignores
   `setOnChange`'s `ChangeSet`, and `onRender` reports only
   `"patch" | "full"`.
4. **No budget** for a keystroke's end-to-end cost.

## 1. Principle

**Wasm answers questions; JS only remembers answers.**

Every question chrome asks about the document is one wasm call returning a
small, final answer. JS keeps a pass-through cache of those answers and
nothing else: no replica of the document, no rules, no dependency tracking.

## 2. Queries in wasm

### 2.1 The surface

Each query returns JSON sized to the answer, never a subtree.

| Query | Answer | Replaces (JS) |
|---|---|---|
| `attrs(node, names[])` | the node's own values for `names` | `nodeInfo(id).attrs` |
| `resolved(node, names[])` | effective values: own, inherited by the core's rules, the `x:font` token | `baseAttr`, `borderOf`, `baseSize` |
| `node(node)` | `{ name, parent, children: [{id, name}] }`, no text | `nodeInfo` for structure |
| `theme()` | `{ fonts: {name → props}, colors: [{name, value}] }`, `x:doc` excluded | `themeFonts`, `themeColors` |
| `artboards()` | `[{ id, label, frame }]` in deck order | `listArtboards` (doc part) |
| `artboardSettings()` | the `x:doc` settings, defaults filled | `artboardSettings` |
| `blocks(box)` | the box's block leaves: `[{ id, kind: p\|li, level, list }]` | `blockLeaves`, `leavesOf`, item kinds |
| `textStyle(node, start, end)` | per uniform piece: resolved run style (family, size, weight, style, decoration, fill, highlight) | `textRuns` + `baseAttr` per attribute |
| `textShape(node)` | the shape/text pair of a shape holding text, or null | `textShapeOf` |
| `textTargets(objects[])` | every text target (Text.md §4 find's) inside an element named in `objects`, document order: `[{ node, value, object, artboard: {id, name} \| null }]` — `object` the nearest such element, `artboard` the nearest `x:artboard` below the root | a `nodeInfo` walk (each container's answer carries its whole text) |

`queries(doc).nodeHeader(id)` returns the name, attributes, parent, and element children without collecting descendant text. Use it for tree walks and container metadata.

`nodeInfo` stays for deep reads (a node's XML, debugging). New chrome code
does not call it in a render path.

### 2.2 One set of rules, shared with the core (upstream spec)

The compiler's rules (`inherited()` in `compile/plugin.rs`, `load_theme`,
the run filtering in the text emitters) move into the core as **functions
over a small node trait** that the compiler's parse and the kit's live
`xsvg_dom::Dom` both implement. The compiler calls them in place of its
private versions.

```rust
/// Any tree the rules can read: the compiler's parse, the kit's live Dom.
/// Names are (prefix, local) with the xsvg namespace's prefix normalized to
/// "x" whatever the document binds (Extensibility.md §10.3).
pub trait StyleNode: Copy {
    fn name(&self) -> (Option<&str>, &str);
    fn attr(&self, prefix: Option<&str>, local: &str) -> Option<&str>;
    fn parent(&self) -> Option<Self>;
    fn children(&self) -> impl Iterator<Item = Self>;
}

/// Every <x:theme> in document order, a later token of a name replacing an
/// earlier one; nothing inside <x:doc> (§4.1, §4.4).
pub fn load_theme<N: StyleNode>(root: N) -> Theme;
pub struct Theme {
    pub fonts: Vec<(String, Vec<(String, String)>)>, // name → its properties, in order
    pub colors: Vec<(String, String)>,               // name → value, in order
}

/// A property's effective value on `node`, by the compiler's own rules: its
/// own attribute, else its x:font token's, else inherited where the property
/// inherits (font-family only, today), else the initial value.
pub fn resolve<N: StyleNode>(node: N, property: &str, theme: &Theme) -> Resolved;
pub struct Resolved {
    pub value: Option<String>,   // None: no value and no initial (the renderer's default)
    pub source: Source,          // Own | Token(name) | Inherited(from) | Initial
}

/// What a run (<tspan>) inside a text element of this name may carry — the
/// table the emitters apply (§6.11, §6.13, §6.17), so an editor offers
/// exactly the controls that draw.
pub fn run_support(element: (Option<&str>, &str)) -> RunSupport;
pub struct RunSupport {
    pub typography: bool, // font-family / -size / -weight / -style
    pub fill: bool,
    pub border: bool,     // x:border-*
    pub highlight: bool,  // x:highlight
    pub decoration: bool, // text-decoration
    pub href: bool,
}
```

Open for the core's author:

- **Run inheritance.** A run's missing border attribute comes from the
  enclosing run, else the nearest bordered container (upstream a0cb297). If
  that chain differs from `resolve`'s for any run property, `resolve` takes
  the run chain into account or a second entry (`resolve_run`) does.
- **Where run support lives.** A function (above), or a value derived from
  the declared parameters (`describe()`, Extensibility.md).

Kit side (step 4): `xsvg_dom::Dom` implements `StyleNode`, and wasm answers
`theme()`, `resolved(node, [properties])` and `runSupport(node)`. Stylus's
`baseAttr`, `borderOf`, the theme readers and the hand-edited sets
(`HIGHLIGHTED`, `PAINT_ONLY_RUNS`) are deleted and replaced by these queries.
**Agreement test:** over the dataset, for every text element and run,
`resolved` (through the kit's Dom) equals what the compiler emitted (through
its parse).

### 2.3 Caching in Rust

Rust keeps the theme, the artboard list and the settings, and drops each when
an op touches what it reads (an `x:theme` subtree, the root's children,
`x:doc`). No other dependency logic exists. `attrs` and `node` are not
cached.

## 3. The pass-through cache in JS

```ts
const q = host.queries;            // one per document
q.theme();                          // first call per change: wasm; then memo
q.resolved(id, ["font-family", "font-size"]);
```

- **Key:** the query name and its arguments.
- **Invalidation:** the whole cache is cleared when the document's **change
  counter** moves. The counter moves on every applied op: commit,
  open-transaction step (a gesture), rollback, undo, redo, checkout. It
  lives in wasm linear memory and is read through a typed-array view. Every
  cache read checks it first.
- **Freshness (normative):** an answer is never returned across a change,
  including a write and a following read in the same task.
- **Values are immutable.** Answers are frozen in dev.

### 3.1 Scoped invalidation: a declared attribute write (2026-11-16)

A gesture frame is exempt from full clearing. `Gesture.apply`
reads the counter before its writes (`mutationNow()`) and declares them
after: `queries(doc).attrsWritten(ids, since)`. The cache then

- drops the `nodeInfo` of exactly `ids`;
- drops **every** derived answer (resolved values, text runs and styles,
  corners, blocks, the theme);
- keeps every other node's `nodeInfo`, and moves its own mark to the counter.

Conditions (normative):

- the writes were attribute sets only;
- they were on exactly `ids`;
- the cache was current at `since`. If it was not, the declaration is
  ignored and the next read clears everything.

A structural write is never declared.

## 4. Changes, consumers, lanes

The host publishes `setOnChange`'s payload: `onChange(cs)` with the
`ChangeSetJson` (per-node facets, dirty fragments, touched parents) and the
render kind. Chrome uses it only to skip work; correctness never depends on
it.

Each consumer updates incrementally and in its lane:

| Consumer | Update | Lane |
|---|---|---|
| main view | anchor reconcile of the replaced fragments | now |
| scene index | re-measure elements of replaced fragments (landed 2026-10-13) | now, on first query |
| overlay | re-sync when the camera or what it outlines changed | now |
| lazy views (thumbnails) | folded deltas, own artboard only (landed 2026-10-13) | idle |
| verify, lint | full checks | idle, after quiet |

## 5. Budget and plan

**Budget:** one keystroke ≤ 8ms of script on a release build of the sample
deck, chrome included.

- **Bench.** A Node benchmark in the kit's tests: a typed character's
  commit, flush, and the text chrome's queries. Fails over a threshold.
  Excludes browser layout and React.
- **Bridge counter.** In dev, the host counts wasm calls per flush by method
  and logs flushes over budget.

**Plan.** Each step is measured by the bench before and after.

1. **Bench and bridge counter.** Baseline; no behaviour change. *Landed
   2026-10-14:* `npm run bench` (perf/keystroke.perf.ts over
   fixtures/deck.xsvg, release wasm) and `countBridgeCalls` (src/bridge.ts;
   Stylus logs a window over 100 calls in dev).
2. **Change counter and the JS cache.** The counter in linear memory; the
   pass-through cache wrapping the existing reads (`nodeInfo`, `textRuns`).
   *Landed 2026-10-14:* `xsvg_dom::MUTATIONS` (a static `AtomicU32` that
   every raw mutator and the snapshot restore bump), exported as
   `mutationCount` / `mutationCountAddress` / `wasmMemory`; `src/queries.ts`
   (`installMutationClock`, `queries(doc)`: `nodeInfo`, `textRuns`, `memo`).
   The kit's editing helpers and Stylus's session, editor, select tool and
   clipboard read through it. The theme memo is keyed on the counter, not
   the head.
3. **Rules in the core** (upstream, the user's change): `StyleNode`,
   `load_theme`, `resolve`, `run_support`, with the compiler calling them in
   place of its private versions (§2.2).
4. **Queries in wasm:** `theme`, `resolved` and `runSupport` first (the
   rules, over the kit's Dom), then the structural ones (`attrs`, `node`,
   `artboards`, `artboardSettings`, `blocks`, `textStyle`, `textShape`). The
   JS copies are deleted; the agreement test guards the rules. *Landed
   2026-10-16,* on the core's `ParsedDocument` (upstream Incremental.md §10)
   rather than a node trait. The kit
   holds one parse until the mutation counter moves (`held.rs`) and wraps
   `queryResolved` / `queryTheme` / `queryTextStyle` / `queryBlocks` /
   `queryRunSupport` in `queries(doc)`. Stylus's `baseAttr`, the theme
   readers, the run-support sets, the paragraph cluster's list kinds and
   align, and the shape cluster's defaults (a connector's declared stroke
   and arrow) answer from them. **Agreement:**
   `editing_lines_are_the_compilers_blocks_over_the_dataset` pins the kit's
   editing lines (`block_leaves`) to the core's `blocks` on every box. A
   block's `align`, `direction` and `text-indent` cascade from its box in
   `resolved` (upstream 9bbc8ab).
5. **Chrome on queries.** *Landed 2026-10-16:* the chrome reads through
   `queries`. `RenderHost.onChange` / `touches` (Rendering.md §5.3) let the
   toolbar clusters, the Select tool's box and the caret skip a flush whose
   changes cannot reach what they show. The clusters ignore state changes
   other than selection, editing and tool (the camera's zoom).
6. **Overlay and handlers by change.** *Landed 2026-10-16:* a flush that
   re-emitted nothing skips the scene invalidation and the overlay redraw.

## 6. Rejected: a JS mirror

A replica of the document's structure in JS, updated from a per-flush delta,
with derived values that record their dependencies. Rejected: it is a second
implementation of the core's semantics.

## 7. Open questions

- **Text runs per keystroke.** If `textStyle`'s cost shows in the bench,
  Rust can keep runs per text node, dropped when an op touches that node.
- **Release wasm in dev.** Whether a `--profiling` build should be the
  default for `npm run dev`.
- **Multiple documents.** One cache per `KitDoc`, each with its own counter.

## Authored element queries (Rust)

`xsvg-dom-query::query_elements(&dom, xpath, context)` returns retained element
IDs in document order. The default context is the synthetic document node.
Absolute paths start there even with an explicit context. The static XPath
1.0 prefixes are `svg`, `x`, `xml` and `xlink`. Source namespace declarations
are inherited and can use other prefixes for the same URIs. Unprefixed XPath
names match unqualified names. Scalars and results containing non-elements
are errors. Empty node sets succeed.

The read builds temporary preorder ranks and shares inherited namespace
bindings. No compilation, DOM serialization, mutation or rendering is involved.
The default allowance is 250,000 work units and expressions are limited to
8 KiB. The caller can set the work allowance with
`query_elements_with_budget`. This is a deterministic traversal and evaluation
limit, not a wall-clock deadline. All state is discarded after each call.

For a single authored ID, use `doc.elementById(value)`. Its document-wide
index covers both `id` and `xml:id` on every element, including resources in
nested `<defs>` and ordinary artwork referenced by `<use>`. It returns the
first matching wire ID in document order, or `undefined`. The first lookup
builds the ID map and its reverse reference map together. Mask release and
cleanup use this same snapshot to find surviving references to a definition
or its named descendants. Stylesheets, scripts and ambiguous escaped links
conservatively retain definitions. Subsequent lookups reuse it until the kit's element
mutation counter advances, including during a gesture or history replay.

The kit Wasm read method is `doc.queryElements(xpath, contextWireId?)`.
It returns wire IDs as a string array and throws on invalid input or exhaustion.
