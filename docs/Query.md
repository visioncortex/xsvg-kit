# Scene Queries

**Status: normative** for the scene query layer's semantics. Package:
`../Stylus/frontend/host` (`src/query.ts`), over the SceneIndex
([Rendering.md](Rendering.md) §5.2). The kit's **read API**.

Consumers, in roadmap order: editor features (now), the extension framework,
MCP tools (a SQL-shaped textual form parsing to the same predicate calls).
Every predicate is data: serializable inputs/outputs, no callbacks.

## 1. Ground rules

- **Coordinate space**: all inputs and results are in **root user space**
  (viewBox units), independent of pan and zoom. The SceneIndex's
  `toUserPoint`/`toUserRect` convert from client px.
- **Read-only**: queries never touch the document or the transaction system.
- **Time travel**: queries run against the currently rendered state.
- **Fact tiers**: each predicate reads one tier, part of its contract.
  - *structure*: names, attributes, text. Answered by KitDoc.
  - *geometry*: bboxes. Answered by the SceneIndex, refreshed lazily.
  - *raster*: pixel mass. Deferred; see §5.

  A query that needs an unattached tier fails with a typed error.
- **Determinism**: geometry answers depend on the engine and
  are stable only under the deterministic test seams ([Testing.md](Testing.md)
  §5.1). The predicate algebra (§§2–4) is pure over a bbox table.

## 2. Sets and filters

The id universe is all indexed nodes, or `topLevelOnly` (Rendering.md §5.2:
top-level resolution, root-is-background). Filters:

- `named(qname)`: structure tier. Exact qualified-name match (`"rect"`,
  `"x:textbox"`).
- `withAttr(name, value?)`: structure tier.
- `within(rect)`: the bbox is fully inside `rect`, edges inclusive (geometry
  containment, Rendering.md §5.2).
- `touching(rect)`: geometry-true intersection. `bboxOnly` opts out.

Results are wire-id strings in **document order** (= back-to-front paint
order) unless a query says otherwise.

## 3. Directional predicates (normative)

For `leftOf(B)` over candidate A with bboxes `a`, `b`:

1. **Band overlap**: `overlap_y(a, b) > 0`, where
   `overlap_y = min(a.bottom, b.bottom) − max(a.top, b.top)`. Zero-height
   bands (hairlines) count when the coordinate coincides (`≥ 0` after an ε
   widening of 0.5 on each side).
2. **Beyond the facing edge**: `a.right ≤ b.left + ε`, ε = 0.5 user units.
3. **`neighbor("left")`** = the candidate with the **greatest `a.right`**.
   Ties: greater band overlap, then document order. Returns one id or null.
4. `allLeftOf` = every candidate passing 1–2, sorted nearest-first.

`rightOf`, `above`, `below` mirror with the axes/edges swapped.

## 4. Gutters (normative)

`gutter(A, B)` returns `{ axis, gap, rect }`, the empty band between two
disjoint bboxes:

- **Axis**: the axis on which the bboxes are disjoint. If disjoint on both,
  the axis with the **smaller** gap. If disjoint on neither (overlap), the
  result is `null`.
- **Gap**: distance between facing edges (`b.left − a.right` for x).
- **Rect**: spans the gap on the gutter axis and the bboxes' band overlap on
  the other axis (zero-height if the bands barely touch).
- **`strict`** option: additionally require that no third indexed bbox
  intersects the gutter rect. Default off.

## 4.1 Snap resolution (normative)

Pure; each axis resolves independently (`src/snap.ts`). `tolerance` is in user units; callers divide
screen px by the zoom scale. Two candidate families per axis:

- **Edge/center stops**: the moving bbox's `[low, center, high]` is compared
  with every fact's, **like with like**. An edge meets the same or the
  opposite edge. The center meets the center only. Result: the delta to the nearest coincidence within
  tolerance, plus a guide line at the stop spanning the snapped and matched
  bboxes.
- **Equal gaps**. Candidates come only from facts whose cross-axis band
  overlaps the moving bbox (ε-widened, as §3):
  - *Equidistant*: for any flanking pair L, R with inner span wider than the
    moving box, the position where `gap(L, moving) == gap(moving, R)`.
  - *Chain*: for any **adjacent** banded pair A, B with gap `g`, the
    positions after B at gap `g` or before A at gap `g`.

  Result: the delta, plus **two gap badges**, the pair of now-equal gutter
  rects computed by §4's `gutter` on the snapped position. Both gutters must
  run along the snapping axis and be at least 1 user unit wide (2026-10-19).

Choice rules, per axis:

- Within a family, the smallest `|delta|` wins.
- Between families, the smaller `|delta|` wins, and **edge beats gap on a
  tie**.
- Among equal gap candidates, the first pair in document order wins.

## 4.2 Gutter-consistency lint (normative)

- **Runs**: maximal chains of **mutual §3 neighbors** along the axis. B
  follows A when B is A's `neighbor("right")` AND A is B's `neighbor("left")`
  (or down/up for the y axis). Only runs of ≥ 3 members are judged.
- **Expected gap**: the **median** of the run's adjacent gaps (the lower
  median for even counts).
- **Finding**: every adjacent pair whose `|gap − expected| > tolerance`
  (default 1 user unit) yields
  `{ rule: "gutter-consistency", axis, ids: [a, b], gap, expected }`.
- Findings are ordered by axis (`x` first), then by run position.

The kit does not act on findings. An auto-fix is
`distributeGutters` over the run ([Editing.md](Editing.md) §4).

## 5. Raster tier (deferred; contract reserved)

`mass(id)` returns the fraction of non-transparent pixels (α > 8/255) of the
fragment rasterized **in isolation** at 1 user unit : 1 px (long side capped
4096), plus the pixel count and the sampling scale. Cross-engine tolerance is
±1%; the result is byte-stable only under the test seams. Masks are cached by
fragment **content**, and RenderDelta invalidates them per replaced fragment.
The same masks serve the exact marquee's narrow phase (area-scaling) and
empty-region search. Not built.

## 6. Surface

Typed combinators on `host.scene` (v1):

```ts
host.query({ topLevelOnly: true }).named("x:textbox").within(r).ids()
host.scene.neighbor(id, "left", { topLevelOnly: true })  // → NodeId | null
host.scene.allInDirection(id, "left")                    // → NodeId[], nearest first
host.scene.gutter(a, b, { strict: true })                // → { axis, gap, rect } | null
```

Geometry-only predicates live on the SceneIndex; the filter builder lives on
the host. The SQL-shaped textual form is **not** designed yet and must parse
to exactly these calls.
