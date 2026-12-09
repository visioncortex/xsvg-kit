# Editing Verbs

**Status: normative** for the kit's write-side mechanisms above raw
transactions. Package: `../Stylus/frontend/host` (`src/editing.ts`, `src/snap.ts`).
Read side: [Query.md](Query.md). Territory rule ([Vision.md](Vision.md)):
the kit ships verbs, the app ships chrome.

## 1. Contract shared by every verb

A verb is reachable in-process as the function below, or by name through the
command layer ([Commands.md](Commands.md)), which every surface (toolbar,
keyboard, gesture, agent) uses. Chrome holds a `ReadDoc` and cannot call a
write method directly.

- Input: `(doc, scene, ids, …params)`, a selection of wire ids plus data.
- Effect: **one owned transaction** ([Transactions.md](Transactions.md) §1),
  labeled with the verb and the affected count. Returns the commit id, or
  `null` when nothing effective happened. Verbs are **idempotent**: a re-run
  commits nothing.
- Placement: each node's root-space delta comes from its scene bbox and is
  applied with `planMove` (§8), so every kind moves in its own frame.
  Slides (artboards) are placed only by the artboard facades.

## 2. `align(doc, scene, ids, edge, anchor?)`

`edge ∈ {left, hcenter, right, top, vcenter, bottom}`. Requires ≥ 2 placeable
nodes.

- Without `anchor`, targets are the selection bounds: `left`/`top` = min
  edge, `right`/`bottom` = max edge, centers = the min/max span's midpoint.
- With `anchor` (a selected node id), targets are that node's bounds and it
  stays fixed. An anchor outside the placeable selection is a no-op.
- `align` command accepts the same optional `anchor` field.

## 3. `distributeCenters(doc, scene, ids, axis)`

Equal spacing between bbox **centers**. First and last stay fixed; ties
break by id. Well-defined under overlap. Requires ≥ 3.

## 4. `distributeGutters(doc, scene, ids, axis)`

Equal **edge gaps**. Nodes sort by leading edge (ties by id). First and last
stay fixed; interior nodes are placed so every adjacent gap equals
`(span − Σ sizes) / (n − 1)`, which may be **negative** (equal overlap).
Requires ≥ 3.

## 5. `arrangeArtboards(doc, scene, {columns?, gutter?})`

Lays every artboard (document order = reading order) into a `columns`-wide
grid. Columns and gaps default to the document settings. Automatic columns
use `ceil(√n)`.

- Within each row, adjacent frames have the configured horizontal gap. Rows
  are separated by the vertical gap measured from the tallest frame in the
  preceding row (`gridTargets`).
- Grid anchors at the min x/y of the existing frames; a re-run on an
  arranged deck returns `null`.
- Per artboard the placement is the [Artboards.md](Artboards.md) §2 move:
  `x:frame` is set to the target and the content translated to match, with
  the leading translate chain folded into one
  (`collapseLeadingTranslates`, pure and exported).
- Root viewBox is set to cover **exactly** the new frames plus the
  bboxes of top-level non-artboard content. It may shrink (the exception to
  §2's never-shrink rule) but never clips loose content.

## 6. Snap resolution

Normative in [Query.md](Query.md) §4.1. `resolveSnap` returns edge/center
stops only. `resolveSnaps` adds equal-gap candidates and badge payloads. The
host renders default guide/badge styling (`RenderHost.setGuides`); apps
restyle by drawing from the same data.

## 7. Layout lint

Read-only findings over the scene (`src/lint.ts`), semantics in
[Query.md](Query.md) §4.2. Lint belongs to the **query layer**: findings are
plain data (`{ rule, axis, ids, gap, expected }`), never DOM references.

## 8. The transform box: move, resize, rotate

The selection's box is a **transform box**. Pure parts: `src/transform.ts`,
`src/resize.ts`. Verbs: `src/editing.ts`. Overlay: `src/host.ts`. Gestures
are chrome.

**The box (pure).** An `OrientedBox` is a centre, width, height and angle in
root space.

- Single node shows **its own box rotated with it**: its local `getBBox`
  (the viewport rect for an external node) placed by its local→root CTM,
  whenever that CTM has **no shear** (`isRectilinear`: a rotation, any two
  scales and a translation).
- Sheared frame, and a selection of several nodes, use the axis-aligned
  union.
- Eight compass handles sit on the box's own edges. The rotate knob sits on
  a stem above the top edge's midpoint, along the box's up direction.

**Transforms (pure).** A node's `transform` attribute is parsed to a matrix
(`parseTransform`: translate / scale / rotate / skew / matrix, in list
order; unparseable input is the identity, never a throw), composed with the
gesture's map and re-emitted **canonically** (`formatTransform`:
`translate rotate scale` with identity parts omitted, or `matrix` when a
shear cannot be expressed that way).

**Frames.** The scene answers `ctm(id)` and `localBox(id)`. `ctm(id)` is
local → root, the frame the node's own attributes live in; an external
viewport's is its parent's. Every verb reasons per node in that frame:

- **`moveBy(ids, dx, dy)`**: root-space translation through `planMove`.
  - Translates positions in each node's frame without fitting bounds or
    rewriting dimensions. Unchanged-size `planBox` calls delegate here.
  - Selected descendants move once, with their selected ancestor.
  - Chart movement updates plots' `x`/`y` and pies' `cx`/`cy`, mapped
    through the full chart frame so existing transforms stay intact. Plots
    positioned by `in` use a transform (their reference overrides `x`/`y`).
  - When an offset and its referenced source move together, the planner
    subtracts movement already inherited through `in`, including offset
    chains and existing offset transforms. An offset moved alone receives
    the full translation.
- **`rotateBy(ids, deg, centre)`**: rotation about the centre, in each
  node's parent frame, composed in front of its own transform. Shift snaps
  the resulting angle to 15° (`snapAngle`). While turning, the demo shows
  the angle in a tip beside the knob (`RenderHost.setTip`).
- **`flip(ids, axis)`**: reflection across the selection box's own axis
  through its centre (`x` mirrors left↔right along the box's width),
  composed in front of each node's transform in its parent frame.
  - Single rotated node flips along its own axes. A multi-selection flips
    as one about the union's centre.
  - Flipped box stays oriented (`isRectilinear` admits a negative scale).
  - Text mirrors as glyphs. Artboards are skipped.
- **`setBox(ids, box)`**: resize.
  - **Single node.** Resizes **in its own frame**: the box's centre maps
    into local space and its size divides by the frame's scale.
  - **Several nodes.** Each follows the union box proportionally, in the
    AABB of its local frame. A **rotated** member keeps its angle and its
    own tight box: its centre follows the union's fit, its width and height
    scale by the group's x and y factors, and it then resizes in its own
    frame like a single node.
  - **Sheared frame.** A node whose frame is already **sheared** takes the
    root-space fit of the union as a transform. `box.resetTransform` keeps
    only a node's translation, which removes the shear.
  - **Geometry override on a multi-selection.** With the geometry override
    (⌘), every member takes the root-space fit of the union as a transform,
    including a shear when a turned member is scaled non-uniformly.
  - **Flatten transform** (`flattenTransform`, `node.flattenTransform`)
    bakes a transform into geometry:
    - Basic shape or path becomes a `<path>` with the map carried into
      its `d` (`xsvg-path`'s `transform` op: arcs stay arcs under a
      similarity and become cubics otherwise); its stroke width is scaled
      by the map's area root.
    - Group pushes its transform into its children.
    - Box-native node under translate and scale alone folds them into
      its frame.
    - Rotated picture or textbox is unchanged.
  - **Box-native elements** rewrite their **attributes**: `rect`, `image`,
    `use` (a linked drawing), nested `svg`, `foreignObject`, `x:textbox`,
    and `ellipse`/`circle`/`line`.
    - Textbox reflows instead of stretching glyphs.
    - On the step where a resize changes a `<circle>`'s aspect, chrome
      swaps it for the equivalent `<ellipse>` (`circleAsEllipse`,
      `Gesture.replace`); swap and size are one commit. On the step where
      ⇧ restores the aspect, chrome swaps back (`ellipseAsCircle`).
  - **Tables and lists** (`x:table`, `x:list`) are placed by `x`/`y` and
    widened by `width`. Their height is their content's, so a vertical
    drag only moves them. The position is written as attributes while the
    node carries no transform, and as a composed transform otherwise.
  - **Everything else** gets the local fit map composed **after** its own
    transform, which scales strokes with the shape.
  - **The frame is the content.** The insert verbs author
    `preserveAspectRatio="none"` on pictures and drawings. A resize adds it
    to a viewport-bearing frame authored without one when the frame's
    aspect changes.
  - Crop is the deferred image verb ([Assets.md](Assets.md) §7).
  - **The geometry override** (`geometry: true`, ⌘ in the demo, read live
    like Shift and Alt): every node, framed text included, takes the fit
    map on its transform; glyphs are squashed with the box.
  - On a flip mid-drag the gesture restarts from its origin
    (`Gesture.reset`: roll back, render, reopen).

**Resize maths.** `resizeBox` works on an upright rect; `resizeOriented`
first turns a root drag into the box's frame.

- Edge moves one axis against the opposite edge; a corner moves both
  against the opposite corner.
- `lockAspect` (Shift) holds the ratio. A corner projects the dragged corner
  onto the box's diagonal through the anchor. An edge lets the other axis
  follow, centred.
- `fromCenter` (Alt) mirrors the opposite side.
- **Drag-through** (`allowFlip`): past the anchor the box continues mirrored
  on the far side with a positive size, and the result says which axis
  crossed. The gesture applies one `planFlip` per crossing (rendered at
  once) and keeps sizing. Without `allowFlip` the size clamps at `minSize`
  (the crop window, the geometry override).
- **The dragged edge snaps** (`resolveEdgeSnap`) to the stops of
  [Query.md](Query.md) §4.1 (other objects' edges and centres) within 8
  screen px. Only the dragged edge moves; the anchor stays. Upright boxes
  only, and not while the resize mirrors (Alt). With the aspect locked on a
  corner, the first axis that finds a stop wins and the other follows the
  ratio. Guides draw as for a move.

**Plans and the gesture lane.** `planMove` / `planRotate` / `planBox`
return the per-node writes (attributes and/or the new own transform).
`moveBy` / `rotateBy` / `setBox` apply one plan in an owned transaction (§1).
A gesture uses **one open transaction**
([Transactions.md](Transactions.md) §3):

1. `begin()` on the press.
2. `applyPlansOpen(plan)` every frame.
3. `RenderHost.preview()`, the gesture lane of [Rendering.md](Rendering.md)
   §6: an rAF-throttled render of the *uncommitted* state.
4. One `commit()` on release, or a `rollback()` when nothing moved.

- `SetAttr` on a (node, attr) the open transaction already set **fuses**
  with it: a gesture commits one op per attribute.
- Plans are absolute (a target box, not a delta).

The overlay (`RenderHost.setTransformBox`, `handleAt`) draws the oriented
outline, the handles and the knob at constant screen size, on the one
overlay layer that takes pointer events.

**Gesture policy (the demo's, and the Slides one).**

- Press on a handle resizes, on the knob rotates, inside the active box
  moves.
- Press on an unselected object selects it and the same drag moves it;
  the click on release is that selection, never the slow second click.
- Press anywhere else is a click or a marquee.
- Corners keep the aspect ratio by default for pictures and drawings, and
  are free for shapes, text boxes and shapes with text. Shift inverts
  either. A selection with any picture in it locks. Edges are single-axis
  unless Shift is held.
- **⌥ on the press inside the box duplicates.** `Gesture.duplicate` clones
  the selection inside the open transaction; the clones become the
  selection and move (one commit). A press that never moves rolls them
  back.
- Hover outlines the object a click would take (`RenderHost.setHover`),
  never the selection itself.
- Press that never moves falls through as a click (the slow second click
  enters text).
- Shift makes a click a selection edit: it toggles the object's membership
  and never enters text. A Shift-marquee adds its hits.
- Press on a handle that never moved is not a click on whatever the
  handle overhangs.
- Handles carry their cursor (the editor's `cursorForTurned`, over the
  kit's `handleAxes`): the compass arrow for the handle's on-screen
  direction, binned to 45°. The knob shows a crosshair. The demo pins the
  cursor from press to release.

**Slides** are the one node kind with its own planner (`planArtboard`,
[Artboards.md](Artboards.md) §2 "the canvas artboard"). A same-size target is
a placement (frame + content), a resized one is a reframe (frame only), and
`planRotate` skips them.

Nothing of the transform box is deferred.


**Paths (2026-10-18).** A move or resize of a `<path>` rewrites its `d`
(`transformPath` under the fit), not a `transform`. Rotation stays a
transform.

A compound path's components are addressable alone:

- `pathParts`: each sub-path's box in root space.
- `partsBox`: the box around a chosen set, in the path's own space (a
  rotated path gets a rotated box).
- `planParts(scene, id, d0, indices, m)` carries the chosen sub-paths of
  the press-time `d` through a root-space affine and leaves every other
  sub-path unchanged (`transformParts`).

A path's **anchors** are Direct Select's nodes. An anchor is a segment's end
point, addressed by the segment's index.

- `pathNodes` gives them in root space.
- `planNodes(scene, id, d0, indices, dx, dy)` moves chosen ones from the
  press-time `d`. With `moveAnchors`, a cubic's handle into a moved anchor
  and the next cubic's handle out of it move with it. `moveNodes` gives the
  moved segments themselves, for a gesture that keeps its live geometry.
- `removeAnchors` deletes them; the path closes over each gap.
- `RenderHost.setPathNodes` draws them, filled when picked.

**The closing segment folds** (2026-10-19). SVG closes with a curve only as
`… Q c p₀ Z`.

- Last segment of a Z-closed subpath that ends where the subpath starts
  is its closing edge (`closingSegments`). Its end is the first anchor, not
  a node of its own.
- Moving the first anchor carries the closing segment's end (and a
  quadratic's control) with it.
- Deleting the first anchor takes the closing segment too; the `Z` closes
  over the gap.
- Hit test takes the closing curve as the piece back to the first
  anchor and the `Z` after it as nothing.
- Straight seam `L p₀ Z` folds the same way.

**Path geometry lives in Rust** (`crates/xsvg-path`, 2026-10-21). The crate
is pure, `d` in and `d` out, with no document and no dependencies. It
contains the parser (relatives, `H`/`V`, `S`/`T` resolved; an arc's flags
read glued, `0 0110 10`), the formatter (full floating-point precision;
callers choose output rounding), the anchor walk by ordinal (xsvg §5.4:
on-curve points in order, a closed subpath's closing segment folded into its
first anchor), handles, and every edit op.

TypeScript reaches it through `src/pathwasm.ts`. `installPathBackend(mod)`
takes the wasm module once (the app uses the web build; tests the node
build, `src/test-setup.ts`). `pathInfo(d)` is Rust's report (memoised on
`d`) and `editPath(d, op)` applies one edit. `PathOp` is keyed by ordinal:

- `moveAnchors`.
- `moveAnchorsProportional`: cubic handles follow the similarity between
  old and new endpoint chords, preserving their shares of control-polygon
  length. Coincident starting endpoints retain ordinary handle movement.
- `transformAnchors`: an affine in the path's own space. An arc whose two
  ends both move is carried whole, with its radii and axis. When one end
  moves, the arc keeps its radii and re-fits the chord.
- `removeAnchors`: the path closes over each gap; a subpath left with
  fewer than two anchors is removed.
- `setHandle {anchor, side, at, break_pair}`.
- `pullHandles {anchor, out}`.
- `smooth {anchors, mirror}`.
- `corner {anchors}`.
- `reshape {anchor, t, delta}`: acts on the segment into the anchor.
- `insertAnchor {anchor, t}`: a new anchor on the segment into the anchor
  at `t`, with the curve unchanged. A line splits at the point, a cubic or
  a quadratic by de Casteljau, and an arc at its angle with each half
  taking its own flags. A bare `Z`'s line is split before the `Z`.
- `transformParts {components, m}`.
- `transform {m}`.
- `arcsToCubics`.

`nearestT(d, anchor, pt)` and `shapeToPath(name, attrs)` are exported beside
them. An ordinal survives every op that keeps its anchor (a closing cubic
inserted for a subpath's first anchor folds into it).

The ordinal that `x:corners` keys is shared with the compiler and pinned
case by case in `src/pathgeom.test.ts` (2026-11-20): every corner the
compiler reports must sit on the anchor `pathInfo` gives that ordinal. The
seam folds within the compiler's tolerance (the last point within 1e-9 of
the start), not the looser one the rest of the crate uses.

**One known divergence, upstream's.** In the kit an arc ends at one anchor;
the compiler counts each cubic piece of an arc as an anchor. After an arc of
more than a quarter turn the ordinals differ, and a per-anchor corner on
such a path lands on the wrong anchor. The test holds
the three arc cases as expected failures.

**Curve handles** (2026-10-21). An anchor's handles are the control points
either side of it, reported as `in` and `out` in its `AnchorInfo`:

- In: its own cubic's second control, or a quadratic's one control.
- Out: the next segment's first control.
- Closed subpath's first anchor takes its in-handle from the closing
  segment.
- Line has none.

An anchor is **smooth** by its geometry alone, with no attribute: both
handles are extended, in line through the anchor within a degree, and on
opposite sides. It is **mirrored** when the handles are also the same length
within a thousandth.

`setHandle` puts a handle at a point:

- On a smooth anchor the opposite handle turns to stay in line and keeps
  its own length; when the pair was mirrored, it takes the dragged handle's
  length.
- With `break_pair` (⌥) the opposite handle is left alone and the anchor is
  a corner from then on.
- Corner's or a quadratic's handle moves alone.
- Cubic left with both controls on their anchors is written as a line
  (`L`), as is a quadratic whose control is on either anchor.

`smooth` and `corner`:

- `smooth` turns the handles onto one line through the anchor: the line
  through both handle points, or the one handle's, or the chord between the
  anchor's neighbours. Each handle keeps its length; a retracted one is
  pulled out to a third of its segment's chord. `mirror` gives both the
  mean length.
- `corner` retracts both handles; straight segments are written as lines.

`pullHandles` makes a symmetric pair: the out-handle at `out`, the in-handle
its mirror through the anchor at the same length. The anchor is smooth.

- Line beside the anchor becomes a cubic, with its far control on the
  far anchor.
- Quadratic becomes a cubic of the same curve.
- Bare `Z` gets a cubic closing segment inserted before it.
- Arc is unchanged.
- Open end gets the one handle its segment carries.

`PathGeometry.handles(picked)` lists the handles shown for a set of picked
anchors, in root space: every handle of a curved segment that touches a
picked anchor (the anchor's own in and out, and the far end's handle on each
segment beside it). A retracted handle is left out. A quadratic's one
control is listed once, with the other anchor named as sharing it.
`RenderHost.setCurveHandles` draws them in the handle layer (a hairline to a
dot, `bez:<i>`), after the box and the corner widgets.

**A segment reshapes** without its handles. `nearestT` is the parameter of
the segment's point nearest a press. `reshape` moves the point at `t` by
`delta` while the anchors stay:

- Cubic's two controls share the move by their Bernstein weights at `t`.
- Quadratic's one control takes the whole move.
- Each control moves through `setHandle`, so a smooth anchor beside the
  segment keeps its other handle in line.
- Line or an arc is unchanged.

A segment hit (`segmentAt`) says whether it is `curved`.

**Arcs**: a rounded corner is a native arc, `A r r 0 0 s`; the model keeps
arcs as arcs.
`RenderHost.setOutlineMode(on)` sets a class on the rendered content for the
app's stylesheet and re-indexes the scene so an unfilled shape is hit only at
its edges.

**A path read once (`pathgeom.ts`, 2026-10-18; over Rust's report since
2026-10-21).** `pathGeometry(doc, scene, id)` takes Rust's `pathInfo` once
into a `PathGeometry`, which holds:

- the anchors in root space by ordinal (`index`), with their type and
  handles;
- which component each anchor is in (`componentOf`, `anchorsOf`);
- the components as root-space boxes (`parts`);
- an outline in root space for the hover (`outline`);
- the hit tests below.

| Hit test | Result |
| --- | --- |
| `anchorAt(pt, tol, shown?)` | The nearest anchor within a tolerance. |
| `segmentAt(pt, slack)` | The segment whose outline, stroked or not, takes the point within a slack either side. A Z runs back to its component's start. |
| `partAt(pt, slack)` | The smallest component whose fill or stroke takes the point, so a hole's ring wins over the shape around it. |
| `shapeAt(pt, slack)` | What Direct Selection takes from a compound path's fill; see below. |

`shapeAt`: where the point is painted, even-odd (an odd number of components
hold it), it returns the smallest of those components with the holes it
encloses (`holesOf`: the components whose first anchor lies inside it,
together with a hole's own islands). Where the point is not painted, it
returns a component whose outline is within the slack, alone.

The paint probes are a canvas context's (`hitProbe`). Where none exists
(tests), a segment never hits and a component is taken by its box;
`setHitProbe` installs a fake. `withD` derives the live geometry of a gesture
from its edited data (`edit(op)` applies one), with the frame and the
component layout carried over. `pathNodes` and `pathParts` remain as one-shot
readings of the same.

**A table's row or column** (2026-10-23). `tablePartBox(doc, scene, id)`
gives an `<x:tr>` the union of its cells' boxes and an `<x:col>` (the n-th)
the union of the n-th cell of every row. `selectionBox` falls back to it for
a node with no frame. No planner moves a row or column: chrome shows the box
without handles.

**Editing inside a group** (2026-10-22). The kit has no mode for it. Chrome
resolves a hit to the entered group's member instead of the top-level object,
and `RenderHost.setScopeBox(box)` draws the entered group's faint dashed
outline under the hover.

**An entered `<x:boolean>`** (2026-10-23). Its operands are not painted on
their own.

- `operandGhosts(doc, host, scope, cache)` (`operands.ts`) converts each
  child through `RenderHost.toSpline`:
  - a shape as its `<path>` with live corners baked into cubic curves;
  - a text as its glyph paths;
  - a nested boolean as its result;
  - a `<g>` as its members under its transform;
  - a `<use>`, or anything the compiler cannot convert alone, is left out.
- `RenderHost.setScopeGhosts(scope, scene.ctm(scope), ghosts)` places them
  in the overlay as ghosts the scene indexes (Rendering.md §5.2), so chrome
  can pick, box, marquee and drag an operand as it does a group's member.
- Plans write the operand's own attributes, and the live boolean
  recombines on each preview (`previewRest` paces an expensive one).
- Cache keeps a child's ghost while its XML is unchanged.
- Chrome re-syncs the ghosts after every render while the boolean is
  entered.

Direct select needs no entering. It installs invisible ghosts for every
boolean of the document (`setGhosts(groups, {visible: false})`), so its
innermost-element pick reaches an operand directly. A path operand's anchors
edit as any path's do (`pathGeometry` reads the operand's frame from its
ghost entry).

## 9. Stacking order: `reorder(doc, ids, dir)`

`dir ∈ {forward, backward, front, back}`. The verb **moves nodes in the
tree** (`MoveNode`, one owned transaction). It never writes `x:order`.

`x:layer` / `x:order` remain **authored** layering (upstream §5.1), which
the verb respects and never crosses. The pure planner (`src/stack.ts`,
`planReorder`) sorts a parent's element children by the upstream key
`(band, x:order, index)`, where band is −1 for background, +1 for foreground
and 0 otherwise, and `x:order` is a number, default 0. It groups them into
**strata** by `(band, order)`. Within a stratum the effective order is
document order:

- `forward`: each selected node moves after the next unselected stratum
  member in document order. `backward` moves it before the previous one.
  Selected nodes are processed back-to-front (forward) or front-to-back
  (backward), so a block keeps its relative order.
- `front`: the selection, in document order, moves after the stratum's
  last member. `back` moves it before the first.
- A node with no stratum member beyond it does not move.

Siblings only: a selection across parents is handled per parent, and nothing
leaves its group or artboard. An artboard backdrop is `x:fill` on the
artboard ([Artboards.md](Artboards.md) §1), not a rect in the stack. In a
container with no layering attributes every child is stratum `(0, 0)`. The
render side is the `order` reconcile for a top-level fragment
([Rendering.md](Rendering.md) §3) and one fragment re-emit for a nested node.

Commands: `order.forward` / `order.backward` / `order.front` / `order.back
{ids}` ([Commands.md](Commands.md) §5). Crossing strata is a layers verb
(`node.setAttrs` on `x:layer`), chrome for later.

## 10. The object clipboard and the nudge

**Copy is the source text.** `KitDoc.nodeXml(id)` serializes a node's
subtree as `exportXsvg` would (Verbatim mode, the same emitter), with its
`xsvg-asset://` and `xsvg-doc://` references intact.

- Paste is `node.insertFragment` into the target parent, as the last child
  (the top of the stack).
- Demo puts that text on the system clipboard as `text/plain` and
  accepts any pasted text that parses as a fragment.
- References resolve wherever the asset store or workspace holds them. An
  unresolvable reference renders as a missing asset.
- Paste into the **same parent** the copy came from lands 12px down-right
  like `node.duplicate`. Elsewhere it lands at the source coordinates.
- Cut is copy then `node.remove`.

**Nudge** is chrome over `planMove`: arrows move 1 unit, Shift 10, in root
user space. A held key is a gesture:

- First arrow opens one `Commands.gesture`.
- Every repeat applies and previews a delta plan, which reads the node's
  own attributes live.
- Release of the last arrow commits (one undo step).
- Window blur commits too.
- ⌥ keeps spatial navigation ([Query.md](Query.md) §3).

**Properties use the gesture lane too.** The demo's property bar (fill,
stroke, stroke width, opacity) opens one `Commands.gesture` on the first
`input`, applies and previews per event (same-attribute sets fuse), and
commits once on `change`. A blur with the value back at its origin rolls
back. An artboard's fill is its `x:fill` backdrop
([Artboards.md](Artboards.md) §1), never an inherited `fill` on the group,
and an artboard takes no stroke.

## 11. Group and ungroup

`group(doc, ids)` wraps two or more **siblings** in a new `<g>` that takes
the frontmost member's place in the stack, with members in their document
order. One transaction: insert, one `MoveNode` for the group, one per member.
A selection across parents is refused (null). The new group is an object by
the scene's rule (an artboard's direct child, or a top-level node).

`ungroup(doc, ids)` hoists each selected `<g>`'s children into its place,
in order, then removes it.

- Group's `transform` is composed in **front** of each child's own.
- Presentation attributes inherited from it are copied onto each child
  that does not set its own (`src/group.ts`, `foldGroupInto`, `INHERITED`:
  fill, stroke, stroke-width, stroke-dasharray, the font properties,
  text-anchor).
- Group `opacity` is dropped.
- Artboards and non-groups in the selection are skipped.
- Returns the hoisted ids.

Commands `group {ids}` → the group's id, `ungroup {ids}` → the hoisted ids
([Commands.md](Commands.md) §5).

## 12. Shape tools and endpoints

**Drawing is a gesture.** A tool (rectangle, ellipse, line, arrow) arms
the next press.

- Press opens one `Commands.gesture` and **inserts** the shape at the
  point (`Gesture.insert`: `InsertFragment` inside the open transaction,
  the new ids joining the gesture's targets).
- Every move sizes it with the ordinary attribute plans. Shape and size are
  one commit; a press that never moves rolls back.
- Shift draws a square or circle, or snaps a line to 45°.
- Tool disarms after one shape.
- Shapes are inserted into the placement target (the active artboard, else
  the root), at the point in that parent's own frame.

The vocabulary is upstream's: `<rect>`, `<ellipse>`, `<line>`, and an
arrow is `<x:connector from-point to-point arrow="end">`, the free form of
the connector (upstream §7.6). A connector bound to elements (`from`/`to`)
has no free ends and shows the box instead.

**Endpoints, not a box.** A single line-like selection shows its two
endpoints (`endpointsOf`, root space) as handles `a` / `b` in place of the
transform box (`RenderHost.setEndpointHandles`).

- Dragging one is the `planEndpoint` plan, committed as "Move endpoint",
  written in the node's own frame.
- Press on the line's own paint moves it.
- `planMove` shifts a free connector's two points. `planBox` maps them like
  a line's ends.

**Bound connectors.** A connector end released over a shape **binds** to
it (`planBind`):

- Shape gets an `id` when it has none (`freshId`, `shape-<n>`, unique
  by a scan).
- End becomes `from="#id:anchor"` / `to="#id:anchor"` with the
  **nearest of the shape's anchors**, and its point attribute is removed.
  The anchors are the shape's four edge midpoints, plus on an ellipse the
  four diagonals on the circumference (`anchorsOf`; a rounded corner plays
  no part).
- Nearest anchor is chosen in the shape's own frame (Specification
  §7.6).
- Compiler places the end from then on.
- While an end is dragged over a shape, chrome shows the anchors as rings
  with the nearest filled (`RenderHost.setAnchors`), and the end snaps onto
  it within 14 screen px.

**A connector never takes a `transform`.** Every planner moves, scales,
rotates or flips a connector by its free points (`planConnectorEnds`). A
bound end never moves; the compiler places it.

- Drawn arrow binds both ends to the shapes it was pressed and released
  on.
- Bound end's handle sits where the compiler put it
  (`SceneIndex.renderedEndpoints`, the rendered path's ends).
- Dragging a bound end frees it (`planEndpoint` on a bound end is an unbind
  to the point). Release over another shape rebinds.
- Binding writes an `id`, which the render classifier treats as a full
  compile, once per bind.

**Ends snap**: a dragged endpoint, and the press and drag of a shape tool,
snap per axis to other objects' edges and centres (`resolveEdgeSnap` on a
zero-size box) with a guide each, unless Shift constrains the angle or
shape.

## 13. Text in a shape

A shape with text is **one unit**: a `<g>` holding the shape, which carries
an `id`, and an `<x:textbox in="#id">` bound to it. The textbox has no
geometry of its own; upstream lays it out in the shape's box (Specification
§6.10, any shape).

- `textShapeOf(doc, id)` recognises the unit: a `<g>` of exactly a shape
  with an `id` and a textbox whose `in` names it.
- `addTextToShape(doc, id, text?)` makes one from a shape. It adds the `id`
  when the shape has none (`freshId`), puts the `<g>` in the shape's place
  in the stack, and adds the textbox centred, middle-aligned, padded and
  shrink-to-fit (Text.md §6). Command `shape.addText {id, text?}` → the
  unit's id.
- **Resizing the unit resizes the shape** (`planBox`: the unit's box goes
  to the shape, in a group resize its member box) and the text reflows.
- Move, rotate, flip, order and group act on the `<g>` as on any object.
- Double-click enters the textbox (`editTargetOf` finds the text-bearing
  child of an object).
- Double-click on a bare shape makes the unit, with a placeholder word
  entered and selected whole.

Ungroup takes the unit apart into a shape and a bound textbox that still
follows it; `node.setAttrs {in: null}` on the textbox frees it.

## 14. Table columns

A table's column widths are its `cols` tokens (upstream §6.15: a length, or
a flex weight sharing what the fixed ones leave). `resolveCols` is that
rule in the kit. `tableColumns(doc, scene, id)` gives the resolved widths,
the left edge and the vertical extent in the table's own frame.

**A divider drag** runs `planColumnWidth` through the gesture lane. Chrome
starts it within 4 screen px of an interior column edge of the selected
table, with cursor `col-resize`.

- Every column is frozen to its resolved width as a fixed token.
- Dragged column follows the divider, and its right-hand neighbour
  gives or takes the difference.
- Both columns keep at least 8.
- Table's `width` does not change.

The box's east and west handles size the table. They are the only handles a
table or a list shows (`setTransformBox(…, {handles})`). A flex column
absorbs the change by upstream's rule. When every column is fixed, `planBox`
scales the columns together.

Row heights are the content's and have no gesture. Command
`table.setColumnWidth {table, at, width}`.

**Rows and columns as things** (2026-10-25). `tableRows(doc, table)` lists
the rows with their cells. `tableColumnCells(doc, table, at)` lists the n-th
cell of every row; a column exists whether or not an `<x:col>` declares it.
`tableColumnBox` / `tablePartBox` (§8) give their boxes. An `<x:col>` a pick
needs for a write is made in the write's own commit: `Gesture.insert` adds
it, `Gesture.move(id, parent, before)` puts it before the rows, and `apply`
sets the attribute.

## 15. Convert to path: `node.toPath {ids}`; to curves: `node.toCurves {ids}`

Uses the compiler's own answer (xsvg docs/Incremental.md §11, `to_path`):
the node compiled alone with outlining forced, in the form that goes back
into the source in its place.

- Text becomes its glyph paths (and the backdrop rects its runs baked)
  under one group.
- Basic shape becomes its `<path>`.
- Every attribute the conversion did not spend is kept as authored: `id`,
  `x:label` and the editor's other `x:` attributes, `transform`, `opacity`,
  `filter`, `clip-path`, `mask`, and every paint with its `var()` token.

`RenderHost.toPath(id)` asks the compiler, with the host's own measurer and
outliner (the fonts the app registered). The command then:

- Unwraps a group holding exactly one `<path>` and nothing else. The
  group's attributes are folded onto the path, with the path's own winning,
  transforms composed, and `class` and `style` joined.
- Inserts the markup before the node and removes the node.
- Makes one commit for every id that converted, and reports the rest as
  `{ids, failed: [{id, reason, family?}]}`. The reason names the font the
  outliner had no file for ("Inter 700 has no font file to trace") or the
  limit that stopped it: text on a path in `follow` or `stair`, a per-glyph
  list or `rotate` on point text, or an element that is neither text nor a
  basic shape.

A text converts whole or stays. Selection and the tree move to the new
nodes, which the host keys afresh.

`to_path` keeps live what has a live form and writes the rest as arcs. A
rect's circular corners become the sharp rect with `x:corners` (a token
radius kept as its `var()`). A path comes back as authored. A circle, an
ellipse and a rect with `rx ≠ ry` are `A` quarter turns.

**Convert to curves** is the same conversion with every arc written as cubic
Béziers.

- `RenderHost.toSpline(id)` is `toPath` through xsvg's `to_spline`
  (Incremental.md §11): at most a quarter turn per cubic, with
  κ = 4/3·tan(θ/4). It never flattens, and the shape's `x:corners` are
  baked first.
- `node.toCurves {ids}` converts every node that way, including a `<path>`
  (its corners baked, its arcs expanded, the rest of its `d` byte for
  byte). The result goes in the node's place as `node.toPath` does. A path
  with neither an arc nor a corner is unchanged and appears in neither list
  of the answer. One commit for everything that changed, and the same
  `{ids, failed}` answer.
- `RenderHost.arcsToCubics(d)` (xsvg `arcs_to_cubics`) is the pure utility
  beneath. It expands the arcs and leaves everything else as given. A
  degenerate arc is dropped, and a zero-radius arc becomes the line SVG
  draws.

**An `<x:boolean>`** (2026-10-23) converts, under either verb, to the one
`<path>` of its result. The element's other attributes are kept; `op` and
the children are spent. The compiler's own answer is the flattened path it
renders (Incremental.md §11).

The **curve-keeping** answer comes from xsvg's `xsvg-path-ops` crate
(uncut Béziers kept as authored, cut ones written as exact sub-curves, holes
wound against their outers). The crate must never be linked into the module
that holds the document:

- It is built as its own wasm module, `crates/xsvg-pathops-wasm`
  (`npm run wasm:pathops` → `pkg-pathops/`), with its linear memory capped
  at 256 MiB at link time.
- `src/pathops.ts` runs it off the document's thread.
- `RenderHost.booleanOperands(id)` is the core's `boolean_operands`. It
  returns each operand lowered as convert-to-path lowers it under its fill
  rule, the op, and the flattened `d` that gates the curved one.
- `curvedBoolean(input)` asks the installed `PathOpsBackend` for the
  curves. It returns null when the flattened path is the answer: the engine
  declined, its result failed the sampled gate, it trapped, it stalled, or
  no backend is seated.
- `workerPathOps(spawn, {timeoutMs})` is the app's backend: one fresh
  Worker (`pathops.worker.ts`) per call, terminated on its answer or at the
  timeout (5 s). The app bundles the Worker's URL and installs it with
  `installPathOpsBackend`.

The command stays synchronous. The host asks `curvedBoolean` for each
selected `<x:boolean>` first and passes what came back as
`node.toPath {ids, curved: {id: d}}` (`node.toCurves` the same). The command
writes that `d` in place of the flattened one and touches nothing else of the
markup. When `curved` has no entry for the id, it writes the flattened one.

## 16. Live corners: `x:corners` (xsvg §5.4)

`x:corners` on a path, rect, polygon or polyline names a radius for every
corner or for some anchors (`anchor:radius`). The anchor is given by its
ordinal: on-curve points in order, with a closed subpath's end folded into
its first (the kit's own anchor list, §8). The compiler draws the arc
(`A r r 0 0 s`, exact), chamfer or scallop. It limits the radius so the
trims on a segment never exceed the segment: a lone corner may take a whole
one, and two asking for more share it.

The kit's `corners.ts` is the editor's side:

- `parseCorners` / `withCorner(value, ordinal, radius)` read and write one
  corner of the value. Every other entry is kept, and the attribute is
  removed when nothing is left.
- `withCorners(value, ordinals, radius, total)` writes several at once, as
  one value for the whole shape when they are all of its anchors.
- `cornerGeometry(geom, ordinal)` gives a widget's frame in root space,
  from the arms Rust reports at the anchor: the sharp point, the unit
  bisector into the corner, and the interior angle. It applies no limit of
  its own: the compiler's limit applies to the radius written, and the
  widgets show the radius drawn.
- `cornerWidgetAt(c, r, pad)` puts a widget on the bisector, a pad beyond
  the arc's midpoint.
- `cornerRadiusAt(c, pt, pad)` reads a radius back from where a widget is
  dragged.
- `queries.corners(id)` is the compiler's account of each corner as drawn:
  the radius asked for and the one drawn, whether it was limited, the trim
  points and the centre. It supplies the widgets' positions and is fresh on
  every write (a gesture's writes included).
- `RenderHost.setCornerHandles(pts)` draws the widgets (diamonds,
  `data-xsvg-handle` "corner:<i>").

A drag of any widget runs through the gesture lane as one `x:corners` write
per path per move, with the same radius on every picked corner. The commit is
"Corner radius".



**Editable shear frames.** Whole-object shear is retained as an affine transform,
serialized as `translate(…) rotate(…) skewX(…) scale(…)` when nonsingular
(a canonical decomposition of the current map); reflections retain a signed
scale and singular transforms retain `matrix(…)`. `selectionAffineBox`
exposes the unskewed oriented box plus the map onto its parallelogram, using
the substrate frame for text-in-shape units, so selection, resize and shear
handles follow the slanted edges after release. `canFlattenTransform`
supplies the same eligibility rules as the explicit Flatten command. Shape
geometry is baked only by that command during these affine operations;
editing individual path components and connector endpoints continues to
modify their geometry.
