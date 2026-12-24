# Islands: linked drawings with their own history

**Status: normative** (decided and implemented 2026-09-27; §10 is the one
open upstream item). How a document places another document that keeps its
own history inside the same `.xsvgproj`. Builds on
[Assets.md](Assets.md) (external bytes), [Store.md](Store.md) (the
container), [Rendering.md](Rendering.md) (dirty classification), and upstream
Specification §4.2 (cross-file `<use>` links). Territory per
[Vision.md](Vision.md): the kit ships the island model, the resolver, the
dependency index and the verbs; the app ships tabs, dialogs and update policy.

## 1. The model in one paragraph

An **island** is a complete document: its own tree, document id, history DAG,
refs and HEAD, undo and site clock. The **container** places it with
`<use href="xsvg-doc://<island id>" x y width height>`, which the upstream
compiler bakes into a nested `<svg>` sized by the island's viewBox. The link
is **live**: it renders the island's current state and records no version.
Both live in one `.xsvgproj`, a **bundle** of piece sets with one root.

## 2. External nodes: the two forms

An **external node** is an element whose `href` leaves the document. Both
forms share:

- a frame (`x`/`y`/`width`/`height`);
- numeric placement, so every placement verb applies unchanged;
- a single hit target in the container;
- the `filter` attribute.

| Form | Element | Points at | Content is |
|---|---|---|---|
| picture | `<image href="xsvg-asset://<hash>">` | immutable bytes ([Assets.md](Assets.md)) | opaque: raster or SVG as a picture |
| drawing | `<use href="xsvg-doc://<id>">` | a live document (an island) | compiled and baked in: text, themes, its own links |

An inline nested `<svg>` authored directly in a tree is a **copy**: editable
in place, shared history, ids freshened on duplicate. It is not an external
node. Conversions between the three are in §9.

## 3. Identity and the href

- `xsvg-doc://<32 lowercase hex>`: the island's 128-bit document id
  ([Store.md](Store.md) §3.1), nothing else. No commit, no branch, no path.
  Producers emit lowercase; anything else is not an island reference.
- A `#fragment` suffix (`xsvg-doc://<id>#icon`) is legal and means what
  upstream §4.2 says: one element of the island by id.
- **Live, not pinned (normative).** The compiler resolves the island at
  compile time to its **HEAD position**: the state its editor shows,
  including an undone position. It never resolves to a branch tip or a
  recorded commit.
- Rendering the container at an old commit uses the islands' current states.
  Content hashes and baselines are over trees.

## 4. Isolation: why an island is a separate document

- **Own line of history.** Undo moves only the HEAD of the document it runs
  in.
- **Independent site clocks (decided).** An island mints `(site, seq)` ids
  from its own counter and claims its own site in its own refs. Node ids are
  unique per tree, not per file. Anything that addresses nodes across islands
  carries `(document id, node id)` pairs. A writer
  MAY reuse one site *number* across the islands of a bundle; the sequence
  counters stay separate ([Store.md](Store.md) §4.2 contiguity).
- **Moving content between islands is a copy**: remove, then insert with
  fresh ids, via fragment serialization.
- **Assets are bundle-level.** One `AssetStore` serves every document in the
  bundle; islands carry no `assets/` of their own.

## 5. Nesting: the link graph is a DAG

An island MAY place other islands. Upstream bakes recursively with a depth
cap (16) and degrades a cycle with a marker. **The insert verb refuses to
create a cycle**: inserting B into A fails if B reaches A in the dependency
index (§7). A master is a drawing the *root* places beneath
each artboard and needs no nesting.

## 6. The container: a bundle of piece sets (implemented)

In code: `xsvg_store_log::Bundle` (root + islands, exploded or packed over
one shared `PackedFile`; `create_island`, `open_island`, `pack`,
`import_archive`, `reach`, `unreachable_islands`, `unreferenced_assets`;
`AssetStore` via the root), the `xsvg-doc://` grammar and the combined `Refs`
scanner in `xsvg_store::refs`. [Store.md](Store.md) §2 gains:

- **Packed.** The root document's entries stay where they are; a file with
  no islands is a valid bundle. Each island is a complete piece set under
  `docs/<island id>/…`: its segments and baselines by their grammar names,
  and an optional advisory `refs` seed. Assets stay at bundle root
  (`assets/<hash>`, §4). Old readers ignore `docs/*`
  ([Store.md](Store.md) §10).
- **Exploded.** `<store>/docs/<island id>/` is a complete store directory,
  private working set included (`docs/<id>/cache/`). Every per-store rule
  applies per island.
- **Union** of two bundles is the union of piece sets per document id; an
  island on one side only is carried.
- **Reachability** generalizes [Assets.md](Assets.md) §2.1: the set of islands
  and blobs the root reaches through any attribute value in any commit of any
  reachable document. Unreachable islands are reported and never deleted.
- **The manifest** names the root document id. Islands are discovered from
  the entries, never listed.
- **Writers keep what they cannot read** ([Store.md](Store.md) §2.1): a
  single-document reader edits the root and carries the `docs/*` entries
  verbatim through its rewrites.

## 7. Rendering: the resolver and the dependency index (implemented)

In code: `xsvg_render::Seams.resolver` and the recording resolver in the
render crate (`RenderState::island_changed`, `islands_used`); the wasm
`Workspace` (`publish`, `dependentsOf`, `linksOf`, `wouldCycle`) and
`KitDoc.attachWorkspace` / `islandChanged`; the host `Workspace` class in
`src/workspace.ts` that runs the publish → dirty → refresh protocol.

- **The kit implements upstream's `Resolver`** over a **workspace**: given
  `(base, href)` where the href parses as an island reference, it returns
  `(canonical key = the href, source = the island's tree serialized at its
  HEAD position)`. Same-document `#id` and every other href fall through to
  the resolver the host already had. Missing islands degrade with upstream's marker.
- **Workspace at the wasm boundary.** A `Workspace` owns several `KitDoc`s
  (root plus loaded islands) and hands every compile a resolver that reads
  any member synchronously. Unloaded islands load on first resolve from the
  bundle. The persist bridge is per document, one batch stream per island.
- **The dependency index is recorded, not scanned.** The render state
  records `fragment → islands` edges from resolver calls, misses included: a
  fragment whose island arrives later re-emits when that island is first
  published. The publisher keys fragments by subtree digest and keeps the children of groups, nested SVGs, and definitions separately. An edit reuses the unchanged siblings inside its artboard and preserves the surrounding XML. A linked render assembles them into the exact current source on demand. The workspace answers document-level questions (who links whom,
  would this insert cycle) from the published texts, also for documents
  never drawn.
- **Invalidation.** An island commit, undo, redo or checkout (any HEAD
  change) marks every fragment that resolved it dirty, in every referrer,
  transitively up the DAG. Those fragments re-emit on the next flush through
  the [Rendering.md](Rendering.md) §3 path.
- **Hit-testing.** The `<use>` is the object: a click on painted content
  anywhere in the drawing resolves to the wrapper. The scene index treats
  the wrapper's viewport as a solid box: the bbox and a hit target even
  where the drawing paints nothing ([Rendering.md](Rendering.md) §5.2).
  Double-click is chrome: the app opens the island in a tab (a second
  `KitDoc` + `RenderHost`). Demo policy: one document per browser tab
  (`?doc=<id>` edits an island); a tab receiving the `storage` event reloads
  the changed member into the workspace.

## 8. Verbs (implemented as `Workspace.createDrawing`, `insertDrawing`, `islandOf`, `blankIslandXsvg`)

- **`createDrawing(ws, doc, {parent, frame, label})`**: mints a new island in
  the workspace (an empty document with `viewBox="0 0 w h"` from the frame
  and an `x:artboard` label). Then, in the container, ONE transaction inserts
  `<use href="xsvg-doc://<id>" x y width height/>` as the last child of
  `parent` (frame in the parent's local coordinates, as `insertImage`).
  Returns `{island, node}`.
- **`insertDrawing(ws, doc, {parent, island, frame})`**: places an existing
  island. Returns `null` without committing when it would create a cycle.
  Authors `preserveAspectRatio="none"`: a free resize stretches
  ([Editing.md](Editing.md) §8).
- **`importDrawing(ws, {parent, frame, xsvg, label})`**: imports a file as an
  island. Its `.svg` / `.xsvg` text becomes the island's first commit
  (`KitDoc.importXsvg`), registered and placed like `createDrawing`. Chrome
  decides whether a file becomes a **picture** (`insertImage`) or a
  **drawing** (this verb). Demo policy: `.xsvg` is a drawing, `.svg` a picture, ⌥ on the drop
  flips it, and the Insert menu's "Drawing from file…" always seeds a
  drawing. Command `drawing.import {into, parent, frame, xsvg}`.
- **`islandOf(node)`** → the island id a `<use>` points at, or `null`;
  **`referrersOf(ws, island)`** → `(document, fragment)` pairs from the
  index.
- Deleting the last `<use>` of an island does **not** delete the island;
  the kit never collects unreachable islands (§6).

## 9. Conversions: unlink, carve, flatten (2026-10-10)

One-transaction verbs. Each swaps a node for its converted form **in place in
the stack** (`swapNode`: insert last, move before the old node's next
sibling, remove the old node), keeping stacking order and frame.

- **`unlinkDrawing(ws, doc, node)`**: the drawing becomes a **copy**: a
  nested `<svg>` with the `<use>`'s frame, transform and
  `preserveAspectRatio`, the island's `viewBox`, and the island's root
  children as text (`nodeXml`). Every `id` and every reference to one is
  suffixed per copy (`src/islands.ts`, `remapIds`). The island is
  untouched.
- **`Workspace.carveDrawing(into, node, scene)`**: a node becomes a
  **drawing** with its own history. A nested `<svg>` carves exactly (its
  children, its viewBox, its frame). Any other node carves whole, into an
  island whose viewBox is the node's box in the parent frame (`carveSource`,
  `placeCarved`). The
  island is minted and registered first; a failed swap removes it again.
- **`flattenDrawing(doc, node, hash)`**: the drawing becomes a **picture**.
  Chrome compiles the island through the host's seams
  (`RenderHost.compileFull`, the canvas's own measurer), inlines its assets
  and stores the SVG bytes; the verb swaps the `<use>` for an `<image>` of
  them with the same frame. The island stays.

- **`Workspace.embedPicture(into, node, svg)`** (2026-10-18): an SVG
  **picture** becomes a drawing. The picture's text (read by chrome from the
  asset store) seeds a new island. `islandSourceOf` gives a root sized only
  by `width` / `height` the matching `viewBox`. `placeEmbedded`
  swaps the `<image>` (a bare one, or a crop wrapper's inner one) for a
  `<use>` of the island carrying every other attribute. The picture stays
  stored.

Commands `drawing.unlink {node}`, `drawing.carve {into, node, label?}`,
`drawing.flatten {node, hash}`, `drawing.embed {into, node, svg, label?}`.
Still deferred: islands shared across bundles (app territory), and masters
(layout inheritance is an upstream format roadmap item).

## 10. Open upstream item: id scoping in baked dependencies

Upstream inlines a dependency's compiled output **without prefixing its
`id`s**. Two islands that both carry `id="bg"` emit duplicate ids, and
`url(#bg)` resolves to the first in document order. Upstream needs to
namespace ids and rewrite `url(#…)` in baked links. The collision is a
rendering defect, not a data one.
