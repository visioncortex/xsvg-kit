# Commands: the choke point

**Status: normative** (2026-10-05) for how anything writes to a document.
Package: `../Stylus/frontend/host` (`src/commands.ts`, `src/commands-builtin.ts`);
wasm support in `xsvg-kit-wasm` (`setActor`, `changedSince`). The read side is
[Query.md](Query.md); the verbs this layer names are [Editing.md](Editing.md),
[Text.md](Text.md) §6, [Artboards.md](Artboards.md), [Assets.md](Assets.md),
[Islands.md](Islands.md).

## 1. The premise

Every write, from every surface (toolbar button, keyboard binding, drag gesture,
agent tool call), is a named command with JSON-shaped parameters sent to
`Commands.dispatch`, which returns a structured result. An agent edits the same
open document as the user, in the same process; on conflict the agent's side is
rejected.

## 2. The gate, in the type system

`ReadDoc` is the wasm `KitDoc` with every write method removed (`Omit<KitDoc, WriteMethod>`): `begin`,
`commit`, `rollback`, every `txn*`, every single-edit verb, the text and table
verbs, `undo`/`redo`/`checkout`/`branch`, and `setActor`. The demo's `doc` is a
`ReadDoc`, so a direct edit from chrome is a compile error. The full `KitDoc`
lives inside the `CommandContext` and is handed only to a command's `run`.

Every new write method on the wasm surface must be added to `WriteMethod`.
`invalidateRender`, `attachWorkspace`, `islandChanged` and `setOnChange` stay
readable (render cache and wiring only). `nodeXml` is a read.

**Writing a command body.** `run` receives the context. `edit(label)` opens its
transaction and returns a `Gesture` (§3).

- The body commits the edit and returns the commit.
- An edit still open when `run` returns or throws is rolled back.
- A throw becomes an `invalid` result.
- At most one edit per run.
- A body either uses `edit` or calls a kit verb that owns its transaction, not
  both.

An editor registers its own features this way
([Architecture.md](Architecture.md) §3).

```ts
commands.define("clip.release", obj({ id: str }), {
  targets: (_, p) => [p.id],
  run: ({ doc, edit }, p) => {
    const e = edit("Release clipping mask");
    e.setAttrs(p.id, { "clip-path": null });
    // … move the shapes out, remove the definition …
    const done = e.commit();
    return { commit: done.ok ? done.commit : null, value: p.id };
  },
});
```

Each command declares a `Parser<P>` built from combinators (`str`, `num`,
`bool`, `nullableStr`, `opt`, `arr`, `obj`, `record`) that validates the wire
value and narrows it. Coalesce keys travel as decimal strings (`keyOf`).

A parser built from the combinators also carries what it accepts, as a JSON
Schema fragment (`Parser.shape`), and `Commands.describe()` answers every
command as data — `{name, params, userOnly}` — for a caller that writes
parameters without seeing the code (an agent listing the verbs). A
hand-written parser has no shape and describes as `{}`.

## 3. Actors and conflicts

```ts
type Actor =
  | { kind: "user" }
  | { kind: "agent"; name: string; expect: { head: string | null } };
```

- A user command carries no precondition and is never `stale`.
- An agent command MUST carry the head it planned against (`expect.head`).

`dispatch(actor, command)` never throws for a conflict; it returns:

| Result | Meaning |
|---|---|
| `{ok: true, commit, value}` | ran; `commit` is the commit id or null when nothing effective happened; `value` the verb's answer (new ids, counts) |
| `busy` | a gesture is in progress, or (agents only) the command targets a node the UI holds: an open gesture's selection, or the textbox under caret editing (`Commands.lock`) |
| `stale` | agents only: a commit since `expect.head` touched a node the command targets, or that head is no longer an ancestor of the position (a fork, checkout or undo moved the history), in which case *everything* counts as changed |
| `invalid` | parameters failed their parser, or the verb threw |
| `unknown` | no such command |
| `forbidden` | a user-only command (undo, redo) from an agent |

Every rejection carries the current head (`commands.head()`); on `stale` or
`busy` an agent re-reads and retries.

**The stale check is per node.** `KitDoc.changedSince(head)` walks the
first-parent log from the current position back to `head` and returns the nodes
any op in between touched. Only `null`, meaning the head is not an ancestor,
rejects regardless of targets.

**Gestures** (docs/Editing.md §8) obtain their open transaction from
`Commands.gesture(actor, label, ids)` and nowhere else. A gesture offers:

- `apply(plans)`, which carries a planner's frame;
- `insert(xml, parent)` for a draw gesture;
- `duplicate(ids)` for an ⌥-drag (the new ids join its targets);
- `replace(id, xml)` for a node that must change element mid-drag (the new id
  takes the old one's place);
- `move(id, parent, before)`;
- `setAttrs(id, attrs)`, the general attribute write, where a `null` value
  clears an attribute;
- `remove(ids)`;
- `preview()`;
- `reset()` to restart from the origin when the kind of write changes
  mid-drag;
- then one `commit()` or `rollback()`.

While a gesture is open every other command is `busy`, and its `ids` are busy
for agents.

No editor code holds the document's write handle
([Architecture.md](Architecture.md) §2, the reach test). A document with no
canvas (an export's scratch copy) is written through a `Commands` over it with
an empty `SceneIndex`.

## 4. Authorship

The command layer brackets each dispatch with `KitDoc.setActor`. Commits made
for an agent carry `Origin::Programmatic` and the user's carry `Origin::User` (a
coalesced run stays `Origin::Gesture`). The origin is existing commit metadata
([Transactions.md](Transactions.md) §1).

**Undo is shared and user-only.** There is one undo position per branch: ⌘Z
reverts the latest commit whoever made it. An agent's undo is `forbidden`.

## 5. The built-in commands

Registered by `registerBuiltins`. Names are dotted by family.

| Family | Commands |
|---|---|
| nodes | `node.setAttrs {ids, attrs, label?}`, `node.setEachAttrs {sets: [{id, attrs}], label?}` (per-node values, one commit), `text.restyle {sets: [{id, attrs, runs}], label?}` (text elements restyled whole: own attributes, and run attributes over the whole value, one commit), `node.remove {ids}`, `node.duplicate {id, offset?}`, `node.insertFragment {xml, parent}`, `node.move {id, parent, before?}`, `node.replace {id, xml}` (a fragment in the node's place, the node removed, one commit; returns the new id), `node.flattenTransform {ids}`, `shape.addText {id, text?}` ([Editing.md](Editing.md) §13) |
| transform box | `box.set {ids, box}`, `box.move {ids, dx, dy}`, `box.rotate {ids, deg, center}`, `box.flip {ids, axis}`, `box.resetTransform {ids}` |
| group | `group {ids}` → the new `<g>`, `ungroup {ids}` → the hoisted children ([Editing.md](Editing.md) §11) |
| stacking | `order.forward`, `order.backward`, `order.front`, `order.back {ids}`: tree moves within a stratum ([Editing.md](Editing.md) §9) |
| layout | `align {ids, edge, anchor?}`, `distribute.centers {ids, axis}`, `distribute.gutters {ids, axis}` |
| artboards | `artboards.add {label, frame?, fill?, before?, arrange?}`, `artboards.duplicate {artboard, arrange?}`, `artboards.delete {artboard, arrange?}`, `artboards.rename {artboard, label}`, `artboards.reorder {artboard, before?}`, `artboards.arrange {columns?, gap?}`; `artboards.settings`, `artboards.configure {width?, height?, fill?, columns?, gap?}` ([Artboards.md](Artboards.md) §6) |
| pictures, drawings | `image.insert {parent, hash, frame, name?}` (`name`, the file's, as `x:label`), `image.crop {id, view}`, `image.replace {id, hash}`, `drawing.create {into, parent, frame}`, `drawing.insert {into, parent, island, frame}`, `drawing.import {into, parent, frame, xsvg}`, `drawing.unlink {node}`, `drawing.carve {into, node}`, `drawing.flatten {node, hash}`, `drawing.embed {into, node, svg}` (an SVG picture becomes a drawing in place, Islands.md §9) |
| text | `text.style {node, start, end, name, value, label, key?}`, `text.setContent` / `text.setLine` / `text.setParagraphs {node, text, label, key?}`, `text.listify` / `text.unlistify {node, line}`, `text.setList {node, from, to, kind}` (lines `from..to` as a `bullet` / `number` list, or paragraphs again with a null kind; one commit), `text.splitItem`, `text.mergeItems {first, second}`, `text.spliceItems`, `text.replaceRange`, `text.fitBox {id, width?}` (the box sized to its content, xsvg `measure_textbox`) |
| tables | `table.setColumnWidth {table, at, width}`, `table.insertRow {row, after}`, `table.deleteRow {row}`, `table.insertColumn {table, at}`, `table.deleteColumn {table, at}` |
| history | `history.undo`, `history.redo` (user-only) |

Targets are declared per command (`targets(ctx, p)`): the nodes written, or
the parent for an insert. A command with no targets (undo) is checked only
for ancestry.

## 6. What stays chrome

- Which gesture or shortcut sends which command.
- The caret model that turns keystrokes into `text.*` calls.
- Selection.
- When to show a rejection to the user.
- The demo's agent button.

## 7. Limits

- **No browserless surface** ([Architecture.md](Architecture.md) §1). Geometry
  verbs (align, distribute, the transform box, artboard placement) read the
  live scene.
- **One document per `Commands`.** Islands are separate documents with their
  own `Commands`; the workspace propagates renders, not commands.
- **Locks are advisory to the user.** The user's own commands ignore busy
  nodes.
