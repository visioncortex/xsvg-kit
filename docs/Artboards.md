# Artboards

**Status: normative** for the kit's artboard model and the artboard-specific editing
mechanisms. An artboard is a framed page of a document. Artboard *chrome*
(thumbnail strips, present mode, artboard panels; see [Vision.md](Vision.md))
belongs to the downstream app.

## 1. The model: an artboard is a fragment

The kit adds no new elements:

- An artboard is a top-level `<g x:artboard="Label" x:frame="x y w h">`. The
  compiler passes it through as a plain `<g data-xsvg-artboard="Label"
  data-xsvg-frame="…">`.
- Its backdrop is `x:fill` on the same `<g>` (upstream §5.2, 2026-10-09). The
  compiler lowers it to a first-child `<rect>` of the frame, mapped into the
  group's own space. The rect has no source node, so the scene attributes it to
  the artboard container, which `object` granularity resolves to *nothing*
  ([Rendering.md](Rendering.md) §5). `addArtboard` writes `x:fill`, never a
  rect.
- Artboards are top-level fragments: incremental patching re-emits only the
  edited artboard, the SceneIndex resolves hits to artboard granularity
  (`topLevelOnly`), restack order is artboard order, and `x:hidden` skips the
  artboard.
- Artboard membership = §2 containment: a `within` query against the artboard's
  frame (or its bbox when it has no explicit frame).

## 2. Facades (kit verbs, docs/Editing.md contract)

- `addArtboard(doc, scene, {label, frame?, fill?, content?})` inserts an empty
  artboard group at the end, with `fill` as its `x:fill` backdrop, in one owned
  transaction (`reorderArtboard` places it). Optional `content` is an initial
  child XML fragment inserted in the same transaction; default empty. Fragments
  may use the `x:` prefix and the svg default namespace without declaring them.
- `reorderArtboard` is a `moveNode` among top-level children. Document order is
  presentation order; `x:order` restack composes.
- `deleteArtboard` is a `remove` on the group, in one transaction. Per the
  id-capture rule in [Rendering.md](Rendering.md) §3 this is a full re-render.
- `duplicateArtboard` is §3 cloning plus placement, in one transaction. The
  clone's `x:frame` moves to a free spot (right of the deck's rightmost frame,
  same row as the original) and the clone's content is translated by the same
  offset (a `translate` prepended to any existing `transform`).

- `arrangeArtboards` lays the whole deck into an M×N grid with a configurable
  gutter ([Editing.md](Editing.md) §5). It sets per-artboard `x:frame` plus
  translate placement, folds leading translate chains, and sets the root
  viewBox to cover the result, with loose non-artboard content unioned in.
  Arrange is the one verb allowed to shrink the viewBox.

**Viewport growth** (`addArtboard` and `duplicateArtboard`, same transaction).
Any artboard verb that places a frame grows the root viewBox to the union of
the old viewBox and the new frame. Numeric `width`/`height` attributes that
mirror the old viewBox dimensions keep mirroring the new ones; non-numeric or
independent sizing is left alone. `deleteArtboard` does NOT shrink the viewBox.

**The canvas artboard** (2026-10-10). An artboard is also a node the transform box
can hold, with its own rules in the planners ([Editing.md](Editing.md) §8):

- Its box is its `x:frame`. The frame is in document space, so the scene takes
  it as the root bbox and maps it back through the placement to get the local
  box ([Rendering.md](Rendering.md) §5.2).
- A plan that keeps the frame's size is a **placement**: frame and content move
  together by a translate in front of the group's transform, and the viewport
  grows to cover.
- A plan that changes the size is a **reframe**: only the frame changes and
  content stays put.
- An artboard does not rotate, and its box shows no knob
  (`setTransformBox(…, {rotatable: false})`).
- Chrome reaches an artboard by a click on its own backdrop (the demo selects
  the artboard and makes it current). A marquee never reaches an artboard.

Surface note (app guidance, not kit policy): object verbs and artboard verbs are
separate surfaces. `doc.duplicate` / `doc.remove` take the exact node; the
artboard facades take an artboard id from `listArtboards`. Chrome should never
escalate an object selection to its artboard. With `granularity: "object"`
([Rendering.md](Rendering.md) §5.2), clicks and marquees resolve to artboard
CONTENTS (the artboard's direct children), never the artboard container; the
backdrop click above is the one exception. On documents without artboards these
paths degrade to top-level resolution.

## 3. Duplicate with id remap (normative)

Cloning a subtree must not create duplicate `id` attributes.
`Txn::duplicate_with_id_remap(node)` (xsvg-edit) lowers to plain `InsertNode`s
in ONE transaction (one undo step):

1. **Clone**: the subtree is re-minted pre-order as new nodes (fresh NodeIds,
   payloads copied) inserted immediately after the original.
2. **Freshen**: every `id` attribute value inside the clone gets a fresh name:
   `<old>-<n>` for the smallest `n ≥ 2` that collides with no id anywhere in
   the document nor with any other freshened name in this clone.
3. **Remap**: in every attribute value inside the clone, an occurrence of
   `#<old>` is rewritten to `#<new>` iff `<old>` is in the clone's rename set
   and the match is not a proper prefix of a longer id (boundary-checked). This
   covers `from="#a"`, `to="#a"`, `in="#a"`, `href="#a"`/`xlink:href`, and
   `url(#a)` paint refs.
4. References to ids **outside** the clone are untouched, and nothing outside
   the clone changes: a connector outside the clone keeps pointing at the
   ORIGINAL box.

## 4. Multi-view (delta bus) (implemented)

Each flush pulls one `RenderDelta` and fans it out to N attached views
([Rendering.md](Rendering.md) §7): the main canvas plus `attachView`
projections. Filmstrip thumbnails are frame-cropped full views; only the
edited artboard's group re-patches in each. Thumbnails are inert: nothing in
one selects, focuses or navigates. `listArtboards`
(Editing.md facades) supplies `{id, label, frame}` per artboard.

## 5. Deferred

Master artboards / layout inheritance (format roadmap), speaker-notes UI (plain
`x:` elements already survive round-trips), transitions (app-level CSS),
text caret geometry (`text_layout_impl`, its own M9 slice).

## 6. Artboard settings: `<x:doc><x:artboards/></x:doc>` (2026-10-10)

Artboard settings are document state, stored in the document and its history,
in upstream's `<x:doc>` (Specification §4.4), which is dropped whole at compile.
The kit's child is:

```xml
<x:doc>
  <x:artboards width="720" height="405" fill="#ffffff" columns="4" gap="120 60"/>
</x:doc>
```

| Attribute | Meaning | Default |
|---|---|---|
| `width`, `height` | a new artboard's frame | 720 × 405 |
| `fill` | its `x:fill` backdrop; `none` for none | `#ffffff` |
| `columns` | grid columns for arrange and the next slot | absent = ⌈√n⌉ |
| `gap` | horizontal and vertical space between artboards (`"x y"`, or one value for both) | `60 60` |

**Mechanism.** `artboardSettings(doc)` reads the first top-level `<x:doc>`'s
first `<x:artboards>` with defaults filled in (`ARTBOARD_DEFAULTS`).
`setArtboardSettings(doc, patch)` writes a patch in one transaction. When
absent, it creates `<x:doc>` as the root's **first child** (like `<x:theme>`)
and `<x:artboards>` inside it.

The verbs take their defaults from the settings:

- `addArtboard` without a frame places the artboard at the **next grid slot**
  with the settings' backdrop. `nextArtboardFrame` computes the slot: a frame
  of the settings' size in the first cell, in reading order from the existing
  frames' origin, that no artboard touches where it actually is.
- `arrangeArtboards` places artboards in document order, up to the configured
  number per row. Each artboard starts one horizontal gap after its neighbor.
  The next row starts one vertical gap below the tallest frame in the previous
  row. Arrangement uses each artboard’s actual dimensions.

Commands ([Commands.md](Commands.md) §5):

- `artboards.settings` returns the settings.
- `artboards.configure {width?, height?, fill?, columns?, gap?}`.
- `artboards.add {label, frame?, fill?, before?, arrange?, content?}`.
  `before` is the artboard the new one goes in front of. With `arrange`, the
  deck is re-laid around it in the same commit.
- `artboards.delete {artboard, arrange?}`. With `arrange`, the gap closes in
  the same commit.
- `artboards.duplicate {artboard, arrange?}`. The copy goes right after its
  original, named with the first free " (Copy)", " (Copy 2)", … suffix. With
  `arrange`, the deck is re-laid around it.
- `artboards.arrange {columns?, gap?}`.

`artboards.add`, `artboards.delete` and `artboards.duplicate` keep the grid
only for a deck that is on its grid (`deckOnGrid`): every artboard is where an
arrange would put it, using the kept columns (the settings' columns, or else
the ones the deck occupies). Otherwise a new artboard takes the next free cell.

**What stays the app's.**

- The dialog that edits the settings.
- The artboard *tool*.
- The preferences for what a brand-new document starts with.

## 7. Artboard focus (2026-10-11)

After every camera change and render the host measures each top-level
artboard's **visible area**: the intersection of its frame with the viewport's
rect in root user space (`SceneIndex.artboards`, `visibleRect`). The artboard
with the largest visible area is the focused artboard (`focusedArtboard`,
pure, tested).

- The current artboard keeps the focus while its visible area is within 10% of
  the leader's.
- A tie with no current artboard goes to document order.
- The result is null when no artboard is in view; chrome then keeps the last
  current one.

`RenderHost.onArtboardFocus(cb)` fires on a change with the new id,
rAF-coalesced, and returns the unsubscribe.
