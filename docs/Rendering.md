# Incremental Rendering

**Status: normative** for the compile pipeline, the RenderDelta protocol, and the JS
host's patching contract. Crates/packages: `xsvg-render`, `xsvg-kit-wasm`,
`../Stylus/frontend/host`. Extends
[xsvg docs/Incremental.md](https://github.com/visioncortex/xsvg/blob/main/docs/Incremental.md) (v1: the engine
invariant and the wasm API).

Pipeline per committed transaction:

```
ChangeSet ──► dirty classifier ──► serialize (spans) ──► dependents closure
          ──► compile_fragment_impl_keyed per dirty fragment ──► RenderDelta
          ──► JS host reconcile (anchors) ──► surgical browser-DOM patch
```

## 1. Ground truth from v1 (verified)

- The **fragment invariant**: a fragment compile equals the byte-verbatim span of
  the full compile.
- One source fragment emits **0..N output nodes**: none for `x:hidden`/`x:theme`,
  marker comments, a `<filter>` def *before* the element.
- Stock v1 fragment output is **byte-offset-dependent** through
  `data-xsvg-pos` spans and `x-flt-{byte_start}` filter ids; the NodeKeys seam
  (§2.1) removes that.
- Root restack (`x:layer`/`x:order`) is a **stable sort by (layer band, x:order, doc
  index)** over direct children. Fragments stay byte-verbatim; only placement
  moves.

## 2. Upstream v1 extensions (all additive)

1. **NodeKeys seam**: `trait NodeKeys { fn key(&self, byte_start: usize) -> Option<String> }`
   plus `compile_impl_keyed` / `compile_fragment_impl_keyed`. With a provider,
   `pos_attr` emits `data-xsvg-node="<key>"` (not byte spans) and filter ids
   become `x-flt-<key>`. Existing entry points delegate with a
   no-key provider. In kit builds, a `None` key for an element the serializer
   recorded is a debug assertion.
2. **`dependents_multi_impl(input, seeds) -> Vec<(usize, usize)>`**: the existing
   fixpoint seeded from k fragments at once (one parse, union closure, seed ranges
   excluded from the result).
3. **`load_theme` in `compile_fragment_impl`**.
4. **Test doubles public**: a `test-doubles` feature exports `Mono`/`BoxShaper`/
   `NoShaper`/`BoxOutliner`, and the wasm adapters (`JsMeasurer`/`JsShaper`/
   `JsOutliner`) are `pub`.

The key provider is the serializer's `starts` table ([Dom.md](Dom.md) §5): element
start byte to `NodeId`, rendered as `n<base36(packed)>`.

## 3. Dirty classification

Runs per flush over the `ChangeSet`s accumulated core-side since the last pull.

| Change | Action |
|---|---|
| inside an `<x:theme>` subtree (incl. add/remove of one) | **full recompile** |
| root element renamed | **full** |
| root element attributes only | `rootOpenTag` patch (§4); never replace the root node |
| font availability changed (registry, `document.fonts` loadingdone) | **full** |
| quality/sourcemap/settings changed | **full** |
| top-level child added/removed, subtree carries NO `id` attribute | fragment insert/remove via `order` reconcile |
| `id`-bearing fragment added/removed, or any `id` attribute edited | **full** |
| only `x:layer`/`x:order`/`x:hidden` on a top-level child | reorder and/or single re-emit (hidden re-emits to empty; anchor keeps the slot) |
| anything else | containing fragment dirty |

For dependents, serialize first, then call
`session.dependents(dirty_span_starts)`. **v1's `baked_refs` stays the single
point of truth**; the kit never reimplements the baked-vs-live distinction.

**One parse per flush (normative).** Every flush builds ONE upstream
`CompileSession` over the text it just serialized (upstream `docs/Compile
Session.md`). The dependents closure, every dirty-fragment compile, and the
verifier's fresh compiles run against it, and it is dropped with the flush. The
island recorder names the fragment being compiled, so edges are recorded per
fragment.

The document keeps a **measurement cache** across flushes (upstream
`MeasureCache` over the browser measurer), keyed by the JS functions it was
built over and dropped on `invalidateRender` (font availability changed).

### 3.1 Units through nested groups and layers

Units are defined upstream (xsvg `docs/Incremental.md` §9): a top-level
passthrough container (a deck's artboard `<g>`) is cached with each independent
leaf's output span and each eligible group's opening-tag span (`compile_fragment_edit_spans`). The classifier maps every touched
node, and every parent an insert, remove or move touched (`ChangeSet::parents`),
to a level:

| Change | Recompiles |
|---|---|
| inside a child, or the child's own attributes and text | that child alone (`compile_unit`), spliced over its span; later spans shift |
| only the `transform` on a passthrough group with an opening-tag span | the compiled opening tag and any baked dependents |
| other changes to the container's own tag; a child added, removed, moved or renamed; `x:layer` / `x:order` / `x:hidden` on a child | the container whole, with fresh spans |

For repeated text or geometry edits within one independent unit, the kit retains the source subtrees returned by `independent_edit_scope` along with their ancestor tags. Each flush serializes and parses that projection, preserving theme order, inherited attributes and stable node keys. A requested caret layout uses the same session. A change to structure, styling, references, the display overrides or a different unit discards the projection. The full document remains the verification oracle.

Rules:

- A spliced child's `unit_dependents` are spliced too.
- A dependent that is itself top-level re-emits whole.
- A child the cache has no span for falls back to its container.
- The cache keeps the complete spliced fragment for verification. The wire
  delta sends only changed `replacedUnits`.
- Full fragment replacements include UTF-8 unit spans. The host inserts comment
  anchors around each span. A leaf span covers its complete output run, including generated definitions. A group opening-tag span ends directly inside the group. A `groupOpen` patch updates the existing element’s transform from the compiled tag and keeps its children mounted.
- A formerly empty unit, or one becoming empty, falls back to the whole fragment.
- Plain groups and layers are traversed recursively. A filled artboard and its ancestors
  use the whole-unit or fragment fallback for transforms so the generated backdrop stays
  in document space. Groups beneath the artboard can still take opening-tag patches.
- Containers with compiler-lowered filter lists stay whole. Native `url(#…)`
  and CSS filters pass through.
- Bound text and references to ancestor groups participate in the same
  dependency closure.
- Editor output stamps layers with `data-xsvg-layer`, which scene indexing uses
  to distinguish layers from selectable groups.
- `verify` (§6) also checks every cached span list against a fresh
  `compile_fragment_edit_spans`.

### 3.2 Render overrides: drawn, never written (2026-10-14)

A render override changes how a node is drawn without changing the document,
its history or the file.

`RenderState::override_attr(dom, node, name, value)` (`None`: as if absent)
and `clear_override` keep a per-node map (`xsvg_dom::AttrOverrides`).
`serialize_with` applies the map when the document is serialized **for the
compiler**: every flush and `verify`. Setting or clearing an override dirties
the node's fragment (the root's open tag for the root).

Text layout and caret stops serialize with the same map. The full compile
(export, flatten) and `measureTextbox` do not apply it. wasm:
`overrideRenderAttr` / `clearRenderOverride`; host: `RenderHost.overrideAttr` /
`clearOverride`.

Stylus's text editor sets `overflow="visible"` on the box being edited
(upstream §6.6, `<x:textbox>` / `<textArea>`):

- Every line renders. The block keeps its `valign` placement.
- `text-overflow` has nothing to act on.
- The frame, its `data-xsvg-frame` stamp and `fit` are unchanged.
- The lines a cropping box would drop are stamped `data-xsvg-overflow="1"` on
  every piece (the line's `<tspan>`, outline `<path>`, highlight and decoration
  rects, list marker), and `textLayout` flags them `overflow: true`.

The compiler only marks. The app draws the look, scoped to the edited box:

```css
[data-xsvg-node="<box>"] [data-xsvg-overflow] { opacity: .7 }
[data-xsvg-node="<box>"] tspan[data-xsvg-overflow] { fill-opacity: .7; stroke-opacity: .7 }
```

## 4. RenderDelta

Produced by `take_render_delta()` (pull model), serde-serialized over the boundary:

```ts
type NodeId = string;                       // "n<base36>" — opaque to the host

interface RenderDelta {
  rev: number;
  kind: "none" | "patch" | "full";
  order: NodeId[];                          // authoritative post-restack order of ALL fragments
  replacedUnits: { fragmentId: NodeId; nodeId: NodeId; markup: string; groupOpen?: boolean }[];
  replaced: { nodeId: NodeId; markup: string; units: { nodeId: NodeId; start: number; end: number }[] }[];  // re-emitted fragments; "" = now empty
  rootOpenTag?: string;                     // present iff root attrs changed (always on full)
}
```

- `order` is a **full reconcile target**, not a diff.
- A `full` delta ships the **same shape, complete**: every fragment in `replaced`,
  the whole `order`, and the root open tag. The root open tag is compiled from
  a mini-document (the tag plus one `<g/>` probe child, keyed with the root's
  key at byte 0) and sliced before the probe.
- The core computes output order by replicating the restack sort.
- Byte-equal re-emits are dropped from `replaced`.

## 5. Host reconcile (../Stylus/frontend/host)

Per-fragment **anchor comments**:

```
<svg …>
  <!--xf:n17--><filter id="x-flt-n17">…</filter><path data-xsvg-node="n17" …/>
  <!--xf:n23--><text data-xsvg-node="n23">…</text>
  <!--xf:n31-->                                   ← hidden fragment: anchor only
</svg>
<svg data-xsvg-overlay viewBox="<camera>">…</svg>  ← the UI layer: a SECOND svg over the viewport
```

Algorithm:

1. Drop anchors absent from `order`.
2. Walk `order` with a cursor over the root's children, moving
   `[anchor, …nodes]` groups into place.
3. For `replaced` (or unknown) ids, parse the markup with `DOMParser` in an SVG
   namespace context (injectable `parseFragment` seam for linkedom tests) and
   insert **all** parsed nodes, marker comments included (v1 Incremental.md §5).
4. Apply `rootOpenTag` by diffing attributes onto the live `<svg>` element.

The root element and pan-zoom state survive every patch, including
`kind:"full"`. Events are **delegated at the svg root only**, and the nearest `data-xsvg-node`
ancestor is the hit identity. Native hover/focus inside a replaced fragment
resets.

**The UI layer (normative).** Everything drawn for the editor (selection
highlights, snap guides, the text caret and selection, the transform box) lives
in a **second `<svg>`** over the main viewport (`OverlayLayer`), never inside
the compiled document.

- **Camera.** The overlay's viewBox is the **camera**. Pan-zoom is a CSS
  transform on the wrapper around the content `<svg>`. The overlay derives the
  same mapping from the content root's screen CTM against the viewport rect on
  every pan-zoom change, viewport resize and render. Overlay code draws in root
  user space, and the overlay never enters the patch reconcile.
- **Screen-sized geometry.** Geometry that must hold its screen size (handle
  squares, pads, labels, strokes) is sized through `px()`, one screen pixel in
  camera units. `vector-effect: non-scaling-stroke` is not relied on.
- **Redraw on camera change.** `px()` is evaluated at draw time, so everything
  sized with it is redrawn on every camera change.
- **Line style.** Lines are **solid**, except the demo's dashed marquee.
- **Hit-testing.** The overlay is `pointer-events: none` throughout except the
  handle layer, carries no `data-xsvg-node`, and `elementsFromPoint` skips it.
- Attached views (thumbnails) have no overlay.

**Who draws in it (2026-11-18, [Architecture.md](Architecture.md) §2).** The
kit owns the layer, its camera, `px()` and one group, the ghosts (§5.2).
Everything else shown there is the editor's: it appends its own groups to
`host.overlay.svg`, draws them through `host.px()`, and redraws on
`host.onOverlaySync()`. The painters this and other documents name
(`setTransformBox`, `setGuides`, `setCaret`, `setTextSelection`, `highlight`,
`setHover`, `handleAt` and the rest) and `onNodeClick` are the application's
(stylus, `session/CanvasOverlay.ts`, `overlayOf(host)`). Where a layer document
says the host draws one, read "the editor draws it over the kit's layer".

Vendored v1 modules (`src/vendor/`, synced-from headers + CI drift check against
xsvg's `packages/xsvg-viewer/src`): `bboxInRoot` and the measurement seams
(canvas measure/metrics, raster probe, fontkit outline). These must be
behavior-identical to upstream.

The **camera** (`src/camera.ts`, `host.camera`) is the kit's own. It holds the
transform, the insets, the fits and two verbs, `zoomBy(factor, cx, cy)` and
`panBy(dx, dy)`. It listens to nothing; the input that moves it is the editor's
([Architecture.md](Architecture.md) §2).

### 5.0 render totality (normative)

Rendering is **total over every reachable history state**. For a document with
no root element (a fresh document, or undo stepped past the first commit)
`renderFull` returns `""` and does not surface a compiler parse error. Hosts
render `""` as a blank canvas: clear the content, no svg root; the UI layer
stays, empty.

### 5.1 wasm-boundary re-entrancy (normative)

`KitDoc.setOnChange` callbacks fire **while the document is still mutably
borrowed** by the operation that raised them. Any synchronous KitDoc call from
the callback throws (wasm-bindgen's recursive-borrow guard). Defer all document
access with `queueMicrotask`.

### 5.2 SceneIndex: spatial queries (normative)

The host maintains a geometry index over the compiled output. **The browser's
layout is the scene graph**: the kit never computes geometry natively.

- **Space**: all results are in **root user space** (viewBox units), independent
  of pan and zoom. `toUserPoint`/`toUserRect` convert from client px via the
  root's screen CTM.
- **Entries**: one per source id found on output elements (`data-xsvg-node`),
  nested elements included. A node's bbox is the **union** of its output
  elements' bboxes, each 4-corner-transformed into root space. Each entry also
  records its containing **top-level** fragment id and its **object** id.
- **Granularity**: every hit path takes `granularity: "leaf" | "object" |
  "topLevel"` (`topLevelOnly` is legacy sugar for the last).
  - `leaf` is the exact source node.
  - `topLevel` is its top-level fragment.
  - `object` is the canvas selection unit. When the top-level fragment is an
    **artboard** (`data-xsvg-artboard`, [Artboards.md](Artboards.md)), hits
    resolve to the artboard's **direct child**, and the artboard container
    itself resolves to *nothing*.

  The rule (`objectIdFor`, pure): top-level artboard → container (null); other top-level
  → itself; nested → the ancestor's object, or itself when the ancestor is a
  container. Compiler-generated elements with no source node (the `x:fill`
  backdrop rect of an artboard) belong to the nearest keyed ancestor, so a
  click on the backdrop is background.
- **Invalidation**: every patch marks the index dirty, and it rebuilds lazily on
  the next query (§5.2.1).
- **`nodesAt(clientX, clientY)`**: the full paint-order stack under a point,
  **front-to-back**, via `elementsFromPoint` mapped to source ids.
- **`nodesInRect(rect, mode)`**: results in document order (= back-to-front
  paint order), inclusive edge semantics.
  - `intersect` is **geometry-true**: the rect must touch the element's painted
    outline or overlap its filled interior.

    After the bbox broad phase, the narrow phase uses outline samples
    via `getPointAtLength` (≤256 per leaf, cached with the index, in root user
    space) inflated by half the stroke width, plus `isPointInFill` probes of
    the rect's corners/center.

    Text, images, framed elements and nested viewports are solid **oriented**
    boxes: the local rect's four corners in root space, tested against the
    marquee by separating axes (`rectIntersectsQuad`).

    Entries inside a nested viewport (a cropped picture's unit image, a baked
    drawing's content) are **clipped** and skipped by rect queries; the
    viewport's own box is the hit area.

    `bboxOnly` opts back into coarse AABB hits.

    **Lowered viewports (2026-10-18).** The compiler emits no nested
    `<svg>` (upstream §5.3). A viewport is a keyed `<g>` whose transform
    folds the element's own and the viewBox fit, clipped, with
    `data-xsvg-viewport="x y w h"`: the frame mapped back into its content
    space. The index takes that rect through the group's own CTM as the
    entry's box, solid quad and hit area (`isViewport`), and what lies inside
    it is clipped. Its `ctm` and `localBox` are therefore CONTENT space. The
    planners work in the frame's own space (the authored `x y width height`),
    so `frameOf` / `frameCtm` undo the fit (the map from the authored frame
    onto the marker rect), and `orientedBoxOf` places frame-space rects with
    it. A nested `<svg>` the compiler keeps (marked) is measured as an
    external viewport (below).
  - `contain` is exact in the same way. An enclosed AABB is a fast yes.
    Otherwise, when the AABB still intersects, every oriented corner and
    outline sample must lie inside (`containLeaves`; a fill-only leaf defers
    to the AABB).
- **External viewports are solid boxes.** A baked drawing
  ([Islands.md](Islands.md) §7) arrives as a keyed nested
  `<svg x y width height viewBox>`. Its entry's bbox is the **viewport rect in
  its parent's user space**, never its content's `getBBox`. It is one solid
  box like text and images: `nodesInRect` never descends into the drawing.

  **Visual bounds.** An entry's bounds are its **visual** bounds: `getBBox`
  cut to the element's `clip-path`. A container's bounds are the union of its
  children's, cut the same way. The clip is measured as the compiler lowered
  it (upstream `compile/clipping.rs`): a `<clipPath>`'s own `transform` moves
  its content into the referencing space, and its own `clip-path` and each
  shape's (generated `…-clip{n}` definitions) cut further (2026-11-17).

  **Nested svg frame.** A nested svg's frame is its parent's CTM times its own
  `transform` when it carries one (SVG 2; a cropped picture keeps the
  image's), since x/y/width/height live inside that transform.

  **Point hits.** `nodesAt` appends the entries whose solid area contains the
  point behind the browser's painted hits. A solid area is the **oriented
  quad** (`Entry.solids`), never its upright bounds. `RenderHost.nodeAt` is
  the DOM-first, viewport-fallback resolution chrome should use for clicks,
  with 6 screen px of **slop**: a near miss runs a small rect about the point
  against each entry's painted outline (`HitOptions.slop`).

  **Framed elements are solid boxes too.** Keyed (editor) output stamps a
  textbox's authored frame as `data-xsvg-frame="x y w h"`. The index takes
  that frame, not the ink, as the entry's bbox, local box and hit box.

  An **artboard's** `data-xsvg-frame` is in document space (its `x:frame`,
  upstream §5.2). The index takes it as the artboard's root bbox and pulls it
  back through the artboard's placement for the local box. The frame is a
  solid hit box like a viewport, so a blank spot on an artboard without an
  `x:fill` backdrop still resolves to the artboard. That hit sits behind
  painted hits and is dropped at `object` granularity.

  Viewer output is untouched.
- Neither hit path sees the host overlay (§5, the UI layer).
- **The root `<svg>` is background.** It is keyed like every element, but hit
  paths never resolve to it: `nodeIdOf` stops below it, the index carries no
  entry for it, and the top-level ancestor chain ends beneath it. "Top-level"
  means direct children of the root, and clicking bare canvas deselects.
- **Ink hits (2026-10-19).** With `ink: true` (`RenderHost.nodeAt(…, {ink})`),
  ink alone hits: painted geometry and text's own lines. A solid area never hits, and neither does a soft
  frame in the slop pass.

Gesture slot: pan-zoom pans on space+drag / middle-drag from anywhere. A plain
drag on empty background is the editor's (marquee).

**A click is a press without a drag**: the editor's chrome measures
press-to-release travel and delivers `onNodeClick` only under `CLICK_SLOP_PX`
(4px).

The cursor is chrome ([Editing.md](Editing.md) §8).

**Ghost entries** (2026-10-23). A source node the compiled output does not
paint on its own (an `<x:boolean>`'s operand) has no element to index. While
chrome needs it picked and framed (the boolean entered, Editing.md §8), the
host supplies a **ghost** for it.

- **Structure.** A ghost is an element in the overlay's ghost layer
  (`OverlayLayer.ghostG`) carrying the node's `data-xsvg-node`, under a group
  whose `data-xsvg-ghost-parent` names the parent node and whose `transform`
  is that node's frame. The ghost layer sits beneath everything and is the one
  other layer that takes pointer events.
- **Indexing.** `SceneIndex.attachGhosts(layer)` points the index at the layer.
  After the content, `ensure` indexes every keyed ghost as an entry of the
  parent's object, measured like any element, with leaves for exact hits. A
  key the content already has is left to the content.
- **Space.** A ghost's frame is read against its own `<svg>` (the overlay,
  whose user space is root user space), never the content root's.
- **Hits.** `nodesAt` accepts a pointer target inside the layer, and
  `elementOf` falls back to it.
- **Geometry source.** The compiler's own conversion of the node (`toPath`),
  laid out by the browser.
- **Filling the layer.** `RenderHost.setGhosts(groups, style)` fills the layer,
  one group per parent node with its frame, from `{id, markup}` pairs, and
  invalidates the index. In the markup, paint, ids and the editor's attributes
  are stripped; the geometry's `transform` and `fill-rule` are kept. An empty
  list clears the layer.
- **Style.** The look is the caller's `style`. The kit always keeps the fill
  slightly above fully transparent, because hit probes test the fill.

### 5.2.1 Keeping the index current (2026-11-17)

By what the render did:

| The render | The index |
|---|---|
| replaced **units in place** | **incremental**: `SceneIndex.patch(parent, removed, added)` per unit. Only the nodes those elements carry and `parent`'s ancestors are re-read; every other entry keeps its measures and its narrow-phase geometry |
| replaced, added, removed or moved a **whole fragment** | the entries are re-walked; measures are kept per element, so only new elements are measured |
| a **full** render | everything is measured again |

The incremental lane requires the SET of indexed nodes to be unchanged.
Entries keep their order, which is document order and determines "topmost".
A node appearing or vanishing, or a ghost's node, falls back to the re-walk.

A replacement that touches **definitions** is classed (`definitionChange`,
host.ts):

- **paint only**: `linearGradient`, `radialGradient`, `filter`, `mask`,
  `marker`, `pattern`. No measure is dropped.
- **geometry**: `clipPath`, `symbol`, `style`, and a plain shape kept in
  `<defs>`. Every measure is reset.

`RenderHostOptions.verify` turns on an oracle (`SceneIndex.checkIncremental`):
after every incremental update the index is rebuilt in full and any differing
entry is reported.

### 5.3 What changed: `onChange` (2026-10-16)

Rust computes an exact `ChangeSet` per commit and replay (Transactions.md
§4) and hands it to `setOnChange`. The host keeps the touched node ids and,
after each flush, publishes `RenderHost.onChange({kind, nodes})` beside
`onRender(kind)`. `nodes` is null on a full render or a structural change.
Treat null as everything.

A gesture's preview has no ChangeSet, so the writer names its nodes itself
(2026-11-16):

- `Gesture.apply` writes only attributes, on exactly its plans' nodes, and
  tells the host (`noteChanged(ids)`).
- Its structural steps (`insert`, `duplicate`, `replace`, `move`) call
  `noteChanged(null)`.
- A preview whose transaction was written some other way (raw `txn*` calls and
  `host.preview()`) names nothing and is null.

`touches(doc, event, ids)` (queries.ts) says whether a flush could reach
some objects. It is true for a changed node that is one of them, inside one,
or one of their ancestors, for anything in a theme, and for a node already
gone. A listener should either test `touches` or wait for the commit. A flush
that re-emitted nothing (`kind: "none"`) skips the scene invalidation and the
overlay redraw.

## 6. Scheduling, fallback, verification

- **Normal lane**: commit events → `queueMicrotask(flush)` under a `scheduled` flag.
- **Gesture lane**: `host.preview()` is rAF-throttled against uncommitted
  (open-transaction) state. `takeRenderDelta` mid-transaction notes the ops
  applied since the last pull as dirt. The commit only queues the unpreviewed
  tail. Fused attribute updates keep their pending dirt, and rollback notes the
  inverses. Verify stays off mid-transaction. Quality stays the host's.

  **A heavy frame earns a rest** (2026-10-23, `previewRest`): a preview render
  that took longer than 8 ms holds the next preview off for as long as it took
  (a quarter second at most). The last frame always lands: a call during the
  rest schedules the render for its end.
- **Fallbacks** (→ `kind:"full"` + `fallback` event): the full-recompile rows of §3,
  plus lost bookkeeping, patch-application exception, or verifier mismatch.
- **Debug verify** (core-side, exact bytes; enabled in CI fuzz and opt-in
  diagnostics): the delta-maintained cache must equal a from-scratch compile of
  the current document. Four checks:
  - (a) `order` equals a fresh restack computation;
  - (b) every fresh per-fragment compile equals the cached markup
    **byte-for-byte**;
  - (c) the fresh full compile contains the cached fragments as an ordered
    subsequence;
  - (d) the root open tag reproduces.

  On mismatch: log the divergence, emit a `full` delta, fail CI.

  **Scheduling**: a verify never runs on the flush path. The host defers it
  until the document has sat still for 2000ms (each flush restarts the wait),
  then to idle where `requestIdleCallback` exists. While a transaction is open
  the core skips the check and returns Ok; the post-commit flush reschedules.

### 6.1 What a flush costs, and the dev build (2026-11-17)

Flush stages (upstream `Compile Session.md`) on a 4,000-shape document (231 KB
of text), one attribute moved per frame
(`crates/xsvg-render/tests/bench_flush.rs`):

| Stage | optimized | opt-level 0 |
|---|---|---|
| serialize | 1.6 ms | 12 ms |
| theme + id scans | 0.8 ms | |
| parse + session | 1.0 ms | 9.4 ms |
| compile the unit, splice | under 0.1 ms | |

In the dev profile (`wasm:dev`) every dependency and the `xsvg-dom` and
`xsvg-render` crates build at opt-level 2, keeping debug assertions and debug
info.

## 7. Multi-view (artboards) (implemented)

The host is a **delta bus**: ONE `takeRenderDelta` pull per flush, fanned to
every attached view. A view (`DeltaView`) is a full anchor-reconcile projection
of the document into its own `<svg>`. The main canvas is one, and
`host.attachView(container, { frame? })` adds more.

A `frame` view overrides the root viewBox with an artboard's rect. The frame
also wins over `rootOpenTag` viewBox syncs.

Attaching a view uses `cachedRenderDelta()` to materialize the last completed
output, including unit spans, without recompiling or replacing the main canvas.
For an artboard thumbnail, the host passes the other rendered artboard IDs
as the optional exclusion list. The snapshot keeps the full fragment order
and includes markup and unit spans for the target artboard and shared
fragments. The host checks the canvas revision before using its exclusions.
Pending changes flow through the next flush. With no cache yet, attachment
requests a full render.

**Overflow (normative).** The root viewBox is the document's EXPORT crop,
not the editor's window.

- An unframed view renders its root `<svg>` with `overflow: visible`, so
  content beyond the viewBox paints and hit-tests.
- A framed view (a thumbnail or present mode) shows exactly its artboard and
  clips.
- `ViewOptions.overflow` overrides either default.
- The root's `overflow` and `style` are view-managed like its sizing:
  `rootOpenTag` syncs never strip them.
- A viewer of the exported `.svg` clips ([Artboards.md](Artboards.md) §2).

**Projections are inert (normative).** An attached view's DOM is `inert`
(skipped by hit-testing, focus and selection), with `pointer-events: none` and
`user-select: none`. A click on it lands on the CONTAINER. Only the main view
takes input (`ViewOptions.interactive` overrides: `attachView` defaults to
`false`, the main view is always `true`). The main view never ACTIVATES the
document: a click on a link run ([Text.md](Text.md) §6) selects or places the
caret and does not navigate.

Slides are artboard groups = top-level fragments. Text caret/selection geometry for the editing overlay
comes from the upstream `text_layout_impl`.

### Render profiling

Set `host.debugTimings = true` to log `takeRenderDelta`, `applyDelta`,
`sceneEnsure` and total host milliseconds. The first two stages also produce
Performance timeline measures. Lazy views fold the last update for each unit, retaining spans on full fragments
and discarding superseded unit patches. A clean render pull returns before
serialization, parsing or dependency scans. Wire keys format node IDs only when
the compiler emits them.
