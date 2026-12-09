# Text Editing

**Status: normative** for the kit's text-editing surface: the `textLayout`
geometry contract and the caret math over it. Upstream seam:
`text_layout_impl` (xsvg `docs/Incremental.md` §6). Per
[Vision.md](Vision.md), the kit ships the geometry and mapping mechanisms; the
app ships the edit-mode chrome (hidden input, blink styling, key policy).

## 1. `doc.textLayout(node)` → geometry

Wasm surface (host binding: `RenderHost.textLayout`, seams injected). For an
`<x:textbox>` wire id, returns:

```ts
{
  content: [x, y, width, height],       // content rect after padding
  paras: [{
    node,                                // wire id: <x:p>, or the textbox itself
    style: { family, size, weight, style, lineHeight, letterSpacing, wordSpacing },
    anchor: "start" | "middle" | "end",
    metrics: { ascent, descent, capHeight, xHeight },   // at the rendered size
    words: ["…"],                        // the flow's whitespace-split words
    lines: [{ text, x, baseline, justifyWidth, words: [start, end] }],
  }],
}
```

- `null` for anything that is not a textbox, or that renders to nothing.
- `style.size` is the **rendered** size, after `fit="shrink"`.
- Coordinates are in the box's **text frame** (§7): its own local space.
  `RenderHost.textFrame(node)` returns the frame's local → root matrix (the
  rendered element's CTM). The overlay draws caret and selection under this
  matrix; chrome maps pointer points into the frame.
- Read-only and legal mid-transaction (like `nodeInfo`). Call it per
  keystroke, not per pointer-move.

## 2. Caret math (`src/text.ts`, pure)

Pure functions over the JSON with an injected `MeasureFn(text, style)` (canvas
`measureText` in production):

- `lineAdvance`: kerned advance, plus `letterSpacing` per inter-grapheme gap,
  plus `wordSpacing` per space. Every caret x derives from it, never from raw
  `measureText` alone.
- `lineStartX` / `caretX` / `caretFromX`: anchor-aware x mapping both ways.
  Justified lines interpolate linearly across `justifyWidth` (§7).
- `pickLine`: nearest line band (`baseline ± ascent/descent`) for a y.
- `sourceWordSpans` / `caretToSource` / `sourceToCaret`: conversion between
  (line, index-into-line-text) and **source-text offsets**, via each line's
  `[start, end)` word range. Exact when clipping drops leading lines.
- `selectionRects`: highlight rects for a source range `[start, end)`: one per
  rendered line touched, endpoints clamped into the line's source span. Ranges
  entirely in collapsed whitespace render nothing. Ellipsized lines are
  skipped.

## 3. Mapping conventions

- While editing, a caret is a **source-text offset** (the space `setText`'s
  minimal splice acts on), converted to geometry per frame.
- Source whitespace runs collapse to single spaces when rendered. A caret
  inside a collapsed run maps to *after the previous word*, both ways;
  round-trips through every line boundary are the identity.
- **Trailing whitespace still moves the caret.** Past the last word the offset
  mapping clamps, but the caret geometry advances one space width per pending
  char (`pendingTrailingWs` on the layout tier, `caretForSource` on the
  char-cell tier). Mid-text collapsed runs keep the canonical snap and never
  advance into the next word's glyphs.
- `text-overflow="ellipsis"` rewrites a line's `text` but not its word range.
  `lineIsExact` is the truncation test; both mappers return null for such
  lines. Chrome clamps to the nearest mappable position.

## 4. The edit loop (app guidance, demo reference)

**Entering.** A double-click resolves **by box, not glyph ink**: the frontmost
object whose bbox contains the point and is an editable textbox. A single
click inside the already-selected object also enters its text at the point; a
fresh click only selects. While editing, the pointer is the text cursor over
the edited object's box, the arrow elsewhere.

Objects whose text lives in **items** (`<x:li>` bullets) resolve one level
deeper: every item is a scene leaf whose `object` is the container (xsvg
§6.14).

- The item nearest the click becomes the edit target; rows dominate.
- The selected object stays the container.
- Enter on the selected container edits the last item, caret at the end.
- While editing, a click on a sibling item of the same object moves the caret
  there instead of exiting.

**Item verbs.** One commit (one undo step) each, labelled distinctly from the
typing lane.

`doc.splitTextItem(item, text)` splits the item's edited value on newlines.

- The item keeps the first line (a styled-run splice).
- Each following line becomes a new sibling element of the same name, inserted
  after it and copying the split item's attributes (`indent`, `marker`, a
  per-item `font-size`).
- Returns the created ids.
- Enter: one `\n` at the caret makes the suffix the next item, caret at its
  start. A multi-line paste is the same call with more lines, caret at the end
  of the last.

`doc.mergeTextItems(first, second)` absorbs the second item's text into the
first and removes the second; the first's attributes and styling win.
Backspace at an item's start merges it into the previous item, Delete at its
end merges the next one in; caret at the join.

**Tab / Shift+Tab set the bullet's nesting level** (`indent`, xsvg §6.14).
**Enter on an empty bullet escalates** instead of splitting: it outdents one
level, and at level 0 removes the bullet (its siblings permitting) and ends
editing.

**Textboxes are whole-box multiline targets.** `<x:p>` paragraphs are the
box's lines, not separate items. The editable value is the paragraphs joined
by `\n` (a plain box is its single flow), under one caret stream that crosses
paragraph boundaries. Commits go through `doc.setTextParagraphs`, the
paragraph reconcile:

- Matching leading and trailing lines leave their paragraphs untouched.
- The changed window splices pairwise.
- An Enter-split truncates its paragraph and inserts a new `<x:p>` copying its
  attributes.
- A merge removes the absorbed paragraph; the first paragraph's styling wins.
- A plain box converts on its first newline by moving its inline content,
  styled runs intact, into a fresh first paragraph.

Enter inserts a paragraph break inside textboxes and a new bullet inside list
items (Escape exits). In plain text (labels, table cells) Enter exits. Pasted
newlines split the same way.

**Cross-item selection.** A selection may span sibling bullets.
`spliceTextItems(first, start, last, end, insert)` replaces `first`'s text
from `start` through `last`'s text before `end` with `insert`:

- The first item keeps its head, then `insert`, then the last item's tail; its
  attributes and styling win.
- The items between, and `last`, are removed.
- One commit on the typing lane; returns the caret's offset in `first`.
- `first == last` is a plain splice.

Chrome over existing verbs:

- Styling across a span is `styleTextRange` per crossed item under one
  coalesce key, with coverage judged over all of them.
- Copy joins the crossed segments with `\n`.
- Cut is copy + splice.

Demo reference: the textarea edits the focus item (caret collapsed at the
focus); a span record holds the anchor in another item.

- Shift+←/→ at an item's edge and Shift+↑/↓ past its first/last row extend
  into the neighbour.
- A drag that crosses bullets spans them.
- ⌘A on a fully selected item escalates to the whole list.
- The highlight unions each item's cells.
- Typing, Backspace, Delete, Enter (split after the splice), Shift+Enter,
  paste and cut all act through the splice.
- A plain arrow or Escape collapses the span at the focus.
- The span collapses to a native selection whenever the focus returns to the
  anchor's item.
- Composition over a span is not handled: the IME candidate lands in the focus
  item and the span stays.

**Find & replace.** `doc.findText(query, caseSensitive, wholeWord)` returns
every match across the document's text targets, in document order, as
`[{node, start, end}]` with offsets in the node's editable value.

- A text target is what chrome edits as one caret stream, found top-down: a
  paragraph box (an `x:textbox` with `x:p` children, its value joining them),
  or any element owning a direct text node with non-whitespace content. A
  target's subtree is not searched further; whitespace between elements never
  makes a container a target.
- Case-insensitive search folds per character with a byte map back to the
  original, so length-changing folds land on original offsets.
- Matches never overlap; `wholeWord` bounds a match by non-word characters.

`doc.replaceTextRange(node, start, end, text, label, key)` replaces a range of
a target's value through the ordinary reconcile (paragraph reconcile for a
box, line reconcile elsewhere). Surrounding runs and breaks survive; the run
owning the match takes the replacement. A replace-all issues one call per hit
under one coalesce key (one undo step), later hits first.

Chrome (demo reference): ⌘F focuses a find bar. Enter or Next cycles the hits,
entering the hit's target and selecting the match. Replace swaps the selected
hit and moves on.

**Table verbs** (kit `tables.rs`, one commit each):

- `insertTableRow(row, after)` adds an empty body row before/after `row` with
  one enterable, **plain** `<x:td>` per cell of its neighbour, and returns the
  new cells in column order. Nothing is copied (Specification §6.15).
- `deleteTableRow(row)` removes it.
- `insertTableColumn(table, at)` gives every row a cell at `at` (a `<x:th>` in
  an all-header row) and returns the cells in row order. When a `cols` list is
  authored, it also adds a token copied from the neighbouring column.
- `deleteTableColumn(table, at)` drops the cells and the token.
- `insertTableColumn` / `deleteTableColumn` keep the `<x:col>` list in step.
  When every column is a fixed length, they refit the columns to the table's
  `width`.
- `tableCellPosition(cell)` reads
  `{table, row, rowIndex, colIndex, rows, cols}`.

Chrome (demo reference): Tab / Shift+Tab walk the cells row-major; Tab past
the last cell appends a row and enters it. ⌘⌥Enter / ⌘⌥⌫ insert / delete the
row and ⌘⌥] / ⌘⌥[ insert / delete the column. The caret moves to a neighbour
cell, or editing ends if there is none. No verb handles merged cells (none
exist upstream, §6.15 v0). A table emptied of rows degrades upstream to a
marker comment, never an error.

**Shift+Enter is a forced line break** within the paragraph, the bullet, or
the table cell. Bullets and cells commit through the break-aware reconcile
`doc.setTextLine`. In the editable value `\n` joins paragraphs/items and
`"\v"` marks a `<tbreak/>` inside one; `textContent` in `nodeInfo` renders
tbreaks as `\v`. The paragraph commit reconciles `\v` boundaries structurally:

- A new `\v` inserts a `<tbreak/>` at the caret. The head keeps its styled
  run; the tail continues as plain text after the break.
- A deleted `\v` removes its break.
- Breaks outside the changed window are untouched; plain-text splices route to
  the owning text nodes as usual.

A forced line advances by `size × line-height` like a wrapped line; paragraphs
stack by that advance plus `paragraph-spacing` (default 0.35em, as the list
`item-spacing`).

**The input.** A hidden `<textarea>` holds the source text; typing, arrow
keys, word-jumps, clipboard (newlines included), and IME composition are
native.

**Composition commits once, on compositionend.** While a candidate is open,
per-update commits pause, chrome shortcuts stand down, and the external resync
waits. The landed text is its own undo step.

**The textarea's private history never runs: every undo/redo inside the editor
is document undo/redo.** ⌘Z/⌘⇧Z/⌘Y are intercepted on keydown. Edit-menu and
context-menu undo/redo are caught as `beforeinput`
`historyUndo`/`historyRedo`, cancelled, and routed the same way. An `input` of
those types that slips through resyncs instead of committing.

**Non-textbox targets.** The value is the target's **full text content**:
every descendant text node concatenated in document order, styled runs
included. Each `input` event commits through `doc.setTextContent` (a `Txn`
verb, the multi-node sibling of `setText`), which routes the minimal splice to
the node(s) owning the changed span. Element structure is never touched:

- A run emptied by a deletion keeps its (empty) text node.
- A pure insertion at a run boundary extends the earlier run.
- A replacement's insertion joins the first run its deletion touches.

**External changes** to the edited text (undo/redo, any commit not typed here)
resync the input on the change event when the value differs from the input's;
no state is kept. The caret clamps into the new content; a deleted target
exits editing.

**Commits and caret.** Commits use the per-keystroke typing lane
([Transactions.md](Transactions.md) §3, one coalesce key per run). The visible
caret re-derives from **fresh** `textLayout` after every patch (one macrotask
after the flush). `RenderHost.setCaret` places the caret line in the overlay
(screen-constant width); blinking is app CSS on `.xsvg-caret`. The input is
parked at the caret's screen position (for IME candidate windows).

**Range selection** is the input's native selection. The demo renders
`[selectionStart, selectionEnd)` through `selectionRects`
(`RenderHost.setTextSelection`, drawn under the caret) and keeps the caret at
the focus end (`selectionDirection`). A drag anchors at the press offset and
extends to the pointer.

**Click count**: 1 = place caret (and arm drag), 2 = select the word under the
click (`wordSpanAt`; whitespace-delimited, gaps belong to the previous word),
3+ = select the whole paragraph.

**Clipboard** (⌘C/⌘X/⌘V) is native: cut/paste land as input events through the
typing-lane commit.

**Vertical motion** is answered from layout: same caret x, one line up or
down, shift extending from the anchor. Past the first/last line
`verticalForSource` returns null and chrome applies the policy:

- Whole-box targets (textboxes, labels) land on text start/end.
- Item targets cross into the sibling item, entering its nearest row at the
  same x.

←/→ at an item's ends cross the same boundary, caret at the neighbor's
end/start. Crossing moves the caret only; a shift-extension stays clamped
inside its item.

Consecutive steps keep a **sticky goal column**: the x the run started at
(`verticalForSource`'s `goalX`). Any other key, click, or edit ends the run.

**Home/End** (and mac ⌘←/⌘→) land on the rendered row's boundaries
(`rowEdgesForSource` reads the displayed caret's row): a wrapped or forced
line bounds them, not the `\n`-paragraph. Blank lines are bounded by their
source separators. Shift extends.

## 5. Plain text: char-cell geometry (`src/plaintext.ts`)

`RenderHost.charGeometry(node)` returns the rendered text plus per-char cells
(`getExtentOfChar`) in the node's text frame (§7). It covers the node's output
element, or every `<text>` inside it in document order (a paragraph textbox
emits one per `<x:p>`). It serves plain `<text>`, stair textpaths, connector
labels, table cells, list items, and whole paragraph textboxes.

An item's keyed `<text>` holds only its own wrapped source text: bullets are
drawn shapes and number markers live in a separate untagged `<text>`.

Pure math over the cells: `caretFromCharBoxes`, `offsetFromCharBoxes` (rows
dominate, then nearest edge), `rangeRects` (row-merged selection),
`verticalFromCharBoxes`.

**Index mapping** runs through `charAlign`. Rendered text is the source with
whitespace rewritten: wrap points remove the inter-word space entirely, runs
collapse, and edges trim. `charAlign` aligns on the non-whitespace character
stream, compared up to the case a `text-transform` renders it in (upstream
§6.18 maps one character to one; the line layout's `lines` and `words` arrive
in that case too, and `style.textTransform` says which). Whitespace carets
canonicalize to before-the-next-character.

**Line-boundary affinity.** At a line boundary (wrap point, paragraph join, or
forced break) the end of line k and the start of line k+1 share a rendered
index:

- An offset glued to the previous character, or in trailing whitespace before
  the separating `\n` or `\v`, displays at the end of the previous line, with
  spaces advancing a space width each.
- Offsets past the newline, or past a soft wrap's removed space, display at
  the next line's start.
- A click at a line's right edge lands after its last character, never at the
  next line's start.
- `verticalForSource` departs from the displayed line and lands edge-aware.
  Like `verticalFromCharBoxes`, it returns null when no row exists in that
  direction; chrome turns that into a clamp or an item crossing (§4).

**Styled runs use this tier.** A textbox with `<tspan>` runs (or a passthrough
`<text>` with styled tspans) is one caret stream. `<tbreak/>` contributes only
whitespace.

**Clipped overflow still aligns.** When a box drops a suffix of lines, the
rendered stream is a non-empty prefix of the source's; `charAlign` accepts it
and reports the `clip` point (the first source char with no rendered image).
Carets at or past it clamp to the last rendered glyph (`caretForSource`); the
box keeps this tier.

When the streams diverge (outlined warp, ellipsis output, nothing rendered)
chrome falls back to **blind editing**: typing and undo work; the caret parks
on the bbox.

**Right-to-left paragraphs** (`direction="rtl"` on a textbox or `<x:p>`,
upstream §6.4) use this tier, never the layout tier. The host reports the
rendered direction with the geometry (`charGeometry(...).rtl`, from the
`<text>`'s computed `direction`), and every cell verb takes it:

- "Before cell i" is the cell's start edge: its right side under rtl.
- Collapsed and pending whitespace advance leftward.
- A click's right edge is before the cell; vertical motion lands the same way.
- Home/End stay logical: the row's first and last cells in index order.
- The arrows keep the textarea's logical motion (← is backward in the text).
- Inside a mixed-direction line the caret sides follow the paragraph, not the
  embedded run.

## 6. Run structure: inline styling from the caret

**Status: normative design** for the styling verbs.

The vocabulary is the run attributes upstream emits on `<tspan>` (xsvg §6.11
`EmitAttrs`): `fill`, `font-weight`, `font-style`, `font-family`,
`text-decoration`, `font-size`, `baseline-shift`, `href`, and `x:highlight`.

- **Link** (`href`): upstream lowers a linked run to an SVG `<a href>` around
  its text, nesting the paint overrides inside; an authored `<a>` child reads
  the same. Linking is `styleTextRange(box, s, e, "href", url | null)`,
  `textRuns` reports links, and the clipboard carries them as `<a href>` both
  ways.
- **Highlight** (`x:highlight`, a colour): upstream bakes a `<rect>` per run
  per line behind the `<text>`. Set through `styleTextRange`; the clipboard
  maps it to CSS `background-color` both ways.
- **Mixed sizes** (upstream). A line steps by its largest run (its size × the
  paragraph's line-height), the block band runs cap-to-descent at the first
  and last lines' own sizes, and shrink-fit scales run sizes with the base. A
  run's `font-size` is a length or a `%`/`em` of the paragraph size (never of
  an enclosing run).
- `baseline-shift` (`super`/`sub`/a length) raises or lowers a run without
  touching the line's metrics. Superscript is the pair
  `baseline-shift="super"` + `font-size="58%"`.

The demo's typography controls (family, size, colour) style the selection's
runs while editing (a collapsed caret arms a pending style); outside editing
they set the selected text object's own attribute. Alignment (`align`) is
always the box's or the item's, never a run's.

**Shrink-to-fit is the default for text in a shape** (Editing.md §13): that
textbox carries `fit="shrink" fit-min="8"`, so `font-size` is a ceiling. A new
free text box does not shrink: it is one line tall (cap height plus descent,
≈ 0.95 em) and grows. Every box the editor creates carries
`text-overflow="ellipsis"` (upstream §6.5). The text bar's Shrink toggle sets
or clears it per box; the size controls edit the ceiling.

Chrome's bold is `font-weight` set/cleared, italic is `font-style`, and color
is `fill`. Underline and strikethrough are tokens of one `text-decoration`
list (`"underline line-through"` is legal): their toggles rewrite the token
list per run segment: one `styleTextRange` per segment of the selection's run
partition, under one coalesce key (one undo step). Upstream keeps an
inter-word space inside a run only when both neighbouring words share the run.

**Leaves.** Textboxes, paragraphs, bullets, and table cells are run leaves
upstream. A plain SVG `<text>` leaf (a passthrough label) takes the verbs too,
rendering the SVG-native subset (weight, style, family, size, fill,
decoration, baseline-shift); `href` and `x:highlight` need an xsvg box. Chrome
must never take a run (`<tspan>`, `<a>`) as an edit target nor count one as an
item: the leaf that owns it stays the caret stream (the demo's `editableWhole`
/ `isContainer`).

**`doc.styleTextRange(box, start, end, name, value)`** applies (`value`) or
clears (`null`) one run attribute over `[start, end)` of the box's editable
value. `\n` and `\v` are structural and are skipped, never styled. One commit.
The range routes to the leaves it crosses (each paragraph or item
independently), and within a leaf:

- **Boundary runs split**: a text node partially covered splits at the range
  edge (the covered half moves into the new/changed run). A `<tspan>`
  partially covered splits into two tspans carrying the same attributes, and
  the covered one takes the change.
- **Covered content restyles in place**: a fully-covered `<tspan>` gets
  `set_attr`; a fully-covered plain text node wraps in a fresh `<tspan>`
  carrying the attribute. `<tbreak/>`s pass through untouched.
- **Clearing normalizes**: removing a tspan's last override attribute unwraps
  it (children move out, the element is removed). Adjacent runs left with
  identical attribute sets merge (the second's children move into the first).
  Text nodes emptied by earlier edits are dropped during the pass. Normal
  form: no empty runs, no equal-attr neighbors, no attribute-less tspans.
- **Nesting flattens**: v0 keeps runs one level deep under the leaf. Upstream
  composes nested tspans inner-wins; a nested source run splits into its
  effective flat runs the first time a verb touches it.

**`doc.textRuns(box)`** returns the box's editable value decomposed into
`[{ start, end, attrs }]` (offsets in value space, attrs the effective run
overrides). Toggle state derives from it: ⌘B sets bold when any of the
selection is unbold, clears it when the whole range is bold.

Chrome policy (demo reference):

- ⌘B / ⌘I toggle weight/style over the selection.
- ⌘U toggles underline and ⌘⇧X strikethrough. Plain ⌘X stays cut.
- ⌘. toggles superscript and ⌘, subscript (each a toggle of the
  `baseline-shift` + `font-size="58%"` pair).
- ⌘⇧. / ⌘⇧, grow / shrink the font size one step along the ladder (6 … 12, 14,
  16, 18, 20, 24, 30, 36, 48, 60, 72, 96). The step applies per run segment,
  from each segment's current size (an explicit run size, `%` resolved against
  the box's base, else the base). The result is written as an absolute size
  and cleared when it lands back on the base.
- ⌘K links the selection. The field is prefilled when the selection carries
  exactly one link, emptying it unlinks, and it is a no-op at a collapsed
  caret.
- ⌘⇧H toggles the highlighter.

Styling commits are single undo steps labelled by the verb ("Bold", "Italic",
"Underline", "Strikethrough", "Superscript", "Subscript", "Grow", "Shrink",
"Link", "Unlink", "Highlight", "Color"). The demo's text toolbar mirrors every
binding (including line break and the table verbs of §4) through the same verb
functions. A toolbar must not take focus from the IME input. Pressed state is
"what a toggle would clear": the pending style at a collapsed caret, else the
run the caret would extend, else coverage of the range; refreshed with every
caret draw.

**Pending style at a collapsed caret.** The kit is stateless: the mechanism is
`styleTextRange` with a coalesce key, and chrome holds the state:

- A toggle at a collapsed caret arms the attribute. It flips against the run
  the caret would extend: the character before the caret, or the one after it
  at a line start. A second press disarms; several attributes may be armed at
  once.
- `beforeinput` pins where the next insert starts. After the typing commit (or
  the landed composition) chrome styles `[start, caret)` with every armed
  attribute under the same coalesce key as the typing run (one undo step).
- Then it disarms. Deletions keep the arming. Caret motion (arrows, Home/End,
  a click), entering or leaving a target, and an external change to the text
  drop it.

**Styled clipboard.** The kit ships the pure conversions
(`../Stylus/frontend/host/src/clipboard.ts`, no DOM, no document):

- `runsToHtml(text, runs)` emits one `<p>` per `\n` paragraph when there are
  several (a single line stays inline), `<br>` for `\v`, and every run as a
  `<span style>`.
- `htmlToRuns(html)` tolerantly maps blocks to `\n`, `<br>` to `\v`, and
  semantic tags (`b/strong`, `i/em`, `u`, `s/strike/del`) and `style=`
  declarations (`font-weight` incl. numeric ≥600, `font-style`,
  `text-decoration[-line]`, `color` with `rgb()` normalized to hex,
  `font-family` unquoted) onto the §6 vocabulary. It composes nested styles
  (decoration tokens union), collapses inter-tag whitespace like a browser,
  skips `<style>/<script>/<head>`, and never executes or fetches anything.
- `sliceRuns` clips and rebases.

Chrome (demo reference) writes three flavors on copy/cut: `text/plain`,
`text/html`, and the lossless `application/x-xsvg-runs+json` (`{text, runs}`).
On paste it prefers them in reverse: its own flavor, then HTML with runs, else
the native plain paste (which a pending style still governs). A styled paste
inserts the text through the typing commit, then re-applies the runs with
`styleTextRange` under the same coalesce key (one undo step). A multi-line
paste into a bullet fans out through the item split, each line's runs landing
in the item that took it. A paste into a single-line plain target (label,
table cell) flattens breaks to spaces.

### 6.x Markdown in (`src/markdown.ts`, pure)

`markdownToBlocks(md, {size})` reads Markdown with a CommonMark parser
(micromark via mdast, plus the GFM table and strikethrough extensions) and
writes:

- `<x:p>` paragraphs (headings bold, sized ×2 / 1.5 / 1.25 / 1.1 of the base);
- `<tspan>` runs for strong, emphasis, strikethrough, code (monospace) and
  links (`href`);
- `<tbreak/>` for hard breaks;
- lists flattened into one `<x:list>` by `indent` (an item under a list of the
  other kind carries its own `list`);
- a GFM table as its own block, an `<x:table>` body with `<x:th>` headers and
  `<x:col align>`; chrome places the blocks.

Inline HTML counts only for `<u>`, `<b>`, `<i>`, `<s>` and `<br>`; other tags
drop, their text kept. `looksLikeMarkdown(text)` is the paste test: a heading,
list item, quote, fence, table with its separator row, or paired inline
markup; never a lone `*` or `_` in prose.

## 7. Limits (v1, mirrors upstream §6)

- **Justified lines.** Chrome never uses the layout tier for a box with a
  justified line: it reads the char-cell tier. `caretX` still interpolates
  linearly. Wrap-boundary affinity holds on both tiers.
- Typing never changes run structure. Deleting across a run leaves the emptied
  run in place until a styling verb's normalization pass (§6) drops it;
  `<tbreak/>` elements survive deletions of the text around them.
- `glyph-x-scale ≠ 1` is not a caret target. Outlined text, warped or on a
  path, is one: the stops tier, §8. Curved region flow reports geometry but
  should be treated as read-only.
- Paragraph direction covers textboxes and paragraphs (§5). Lists and tables
  stay left-to-right upstream.
- **The text frame.** Both tiers report in the edited node's own frame: the
  layout tier its authored local coordinates, the char-cell tier the glyph
  cells relative to the node's own rendered matrix. `setCaret` /
  `setTextSelection` take the frame (`RenderHost.textFrame(node)`, §1) and
  draw under it. The caret's stroke is divided by the frame's scale. Text on a
  path is read-only.
- **Lists inside a textbox.** Upstream flows a `<x:list>` among a box's
  paragraphs as a block of the same stack (Specification §6.16). The box's
  editable value is its **block leaves** in document order, one line each
  (`block_leaves`): each `<x:p>`, and each `<x:li>` of a list block. The
  paragraph reconciliation maps lines onto leaves. Enter after an item makes
  an item in its list; Enter after a paragraph makes a paragraph; a list
  emptied of items is removed.

  The text bar's **• List** toggles the caret's line (`text.listify` /
  `text.unlistify {node, line}`). A paragraph joins the list beside it or
  becomes a new one-item list in its place. An item becomes a paragraph after
  its list, the items behind it in a new list. Inline runs are moved, never
  retyped.

  The toolbar's list buttons use `text.setList {node, from, to, kind}`: a
  range of lines in one commit, a plain box paragraphized first. A paragraph
  joins the list beside it only when that list is of the kind; otherwise it
  starts its own. An item of the other kind is re-marked by its own `list`
  (§6.14's per-item override), which is folded into the list's attribute when
  every item agrees. A forced `marker` on the item or its list is removed with
  it (2026-10-27). A null kind turns the lines back into paragraphs.

  The chars tier reads the keyed paragraph and item `<text>`s only.
- **Table cells.** ← at a cell's start and → at its end cross to the previous
  / next cell in the row-major order (the last cell of the row above, the
  first of the row below), caret at that cell's end / start. ↑ / ↓ at a cell's
  first or last line cross into the cell above or below in the same column at
  the goal column; a multi-line cell's own lines are walked first. A selection
  never spans cells.
- List (`<x:li>`) editing uses the char-cell tier per item (§4).
- An empty paragraph or blank forced line ("\v\v") owns a blank row upstream
  but renders no cells. Its caret is an estimate projected from the nearest
  content line above (row pitch measured from the rendered rows) until a
  character is typed. Navigation treats it as a full row: the line model
  (`lineSpans` over `\n`/`\v`) is applied over the row geometry, so ↑/↓ stop
  on blank lines, both between rendered rows and past the first/last row. A
  click inside a blank line's projected band lands on it.
- An all-whitespace item emits no rendered `<text>`; its marker still renders
  on its own line. A click in the gap its row leaves between its rendered
  neighbours reaches it (chrome resolves the list's empty items by band), as
  do arrows and Enter-splitting into it. While empty, the caret is an estimate
  projected from the neighboring item's geometry.
- **Clipped text is editable but not addressable.** Characters beyond the
  box's visible lines stay in the source and the textarea (arrow keys,
  Home/End, typing work on them); their caret clamps to the last visible glyph
  and clicks cannot reach them.
- **Emptied text leaves stay enterable, statelessly.** An element that still
  owns a direct text node is a text leaf, and entry is allowed with an empty
  value (containers still descend to items). While empty, click-in-place
  cannot find it (zero bbox at the origin). It stays selected after exiting
  (Enter re-enters), and undo recovers it.

## 8. Upstream ask: caret stops on outlined text (drafted and landed 2026-10-12)

Outlined text compiles to path data with no `<text>`: a textbox with
`outline`, text inside an `<x:warp>`, and an `<x:textpath>` with
`effect="rainbow" | "skew" | "ribbon"`. `xsvg_core::caret_stops_impl` supplies
their caret geometry, taking the same arguments and seams as
`text_layout_impl`:

```rust
pub fn caret_stops_impl(
    input: &str,
    offset: usize,            // the node's source byte offset, as text_layout_impl
    quality: &str,
    m: &dyn Measurer,
    shaper: &dyn Shaper,
    outliner: &dyn GlyphOutliner,
) -> Option<CaretStops>;

pub struct CaretStops {
    pub runs: Vec<StopRun>,   // in output order: a textbox's lines, a textpath's one run
}
pub struct StopRun {
    pub text: String,         // the characters this run outlined (a line's text, the textpath's)
    pub stops: Vec<CaretStop>, // text.chars().count() + 1 entries: stop i sits before char i
}
pub struct CaretStop {
    pub bottom: Point,        // the caret's foot: (x_i, baseline + descent) mapped
    pub top: Point,           // its head: (x_i, baseline − ascent) mapped
}
```

**`None`** when the node renders no outline: it is not a textbox or textpath,
`outline` is off, or the outliner declined (`""` / `NaN`) and the compile fell
back to live text (`charGeometry`'s case; the host's tier test keys on it).
Text inside a scratch serialization that harvests geometry (a referenced `x:`
target, a boolean operand, a plugin's children, a linked file) also answers
`None`, so a textbox inside an `<x:boolean>` does. Blank lines (a `<tbreak/>`
run with no text) are omitted.

**Coordinates.** The same user space as the `d` the compile emitted for that
run. The host maps them to the screen with the CTM of the rendered element
carrying the node's `data-xsvg-node`.

**Stop positions** (xsvg `docs/Incremental.md` §7). Stops are mapped through
the same `Field` that bakes the `d`s. `x_i` advances by the **outliner's**
cumulative advances (`GlyphOutliner::advances`, one shaping pass per run); the
measurer only places the line start. Ascent and descent are the paragraph's
`metrics`. A caret head above the ink bbox maps to a finite point.

**Invariants pinned upstream.**
- With `bend="0"` and no taper, a warped box's stops equal the unwarped box's;
  an identity outer warp around a bent inner one changes nothing.
- An outlined line's stop 0 is the **pen origin** its path was traced from
  (the emitted `d`'s `M`), not the first glyph's ink edge. Consecutive stops
  differ by the outline font's advances.
- Stops advance monotonically along the run and every coordinate is finite.
- `stops.len() == text.chars().count() + 1`.
- Two calls on the same input give the same answer.
- Two boxes sharing one warp answer separately.

**Character units.** Stops are per Unicode scalar. The host aligns `text` with
the source through `charAlign`. A ligature's interior stops sit at the prefix
advances.

**Kit surface** (`src/stops.ts`). `xsvg-kit-wasm` exports
`caretStops(nodeId, …seams)` beside `textLayout`; `RenderHost` has
`caretStops(id)`. The overlay
draws a **slanted caret** (`setCaret` taking a foot and a head) and **quad
selections** (`setTextSelection` taking the four-point cell between stops i
and i+1). A fourth tier, `stops`, sits between `chars` and `blind`:
- caret at stop i;
- selection as the run of cells;
- a click lands on the stop nearest the pointer;
- ←/→ stay native over the hidden textarea.
