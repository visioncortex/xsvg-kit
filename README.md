# xsvg-kit

**The editor core for [xsvg](https://github.com/visioncortex/xsvg) — what WebKit is for HTML.**

xsvg v1 is the language and compiler (`.xsvg` → plain SVG). xsvg-kit adds:

- a retained **DOM**, the source of truth; text is derived.
- a **transaction-based editing API** that records every mutation.
- a **durable file format** holding the full editing history, with git-like
  branches: **packed** as a single `.xsvgdoc` file (a tar) or **exploded** as
  a store directory inside a workspace. Both forms merge by union.
- **incremental compilation and rendering**: editing a node re-lowers one
  fragment and patches the browser DOM through a JS host.

## Design documents

| Doc | Covers |
|---|---|
| [docs/Vision.md](docs/Vision.md) | mission, principles, relationship to xsvg v1 |
| [docs/Architecture.md](docs/Architecture.md) | the line between the kit and an editor built on it: headless, primitives not features |
| [docs/Format.md](docs/Format.md) | **the logical format** (normative): ids, ops, DAG, refs, linearization |
| [docs/Store.md](docs/Store.md) | **the physical format** (normative): segments, baselines, pending log, sharing |
| [docs/Dom.md](docs/Dom.md) | node model, identity, serialization + span tables |
| [docs/Transactions.md](docs/Transactions.md) | op semantics, validation, coalescing, change events |
| [docs/History.md](docs/History.md) | undo/redo/branches, time travel, snapshots |
| [docs/Rendering.md](docs/Rendering.md) | incremental pipeline, RenderDelta, JS host, the scene index |
| [docs/Commands.md](docs/Commands.md) | the single write path: the command registry, gestures, agents and conflicts |
| [docs/Editing.md](docs/Editing.md) | the editing verbs above raw transactions: move, resize, snap, paths |
| [docs/Queries.md](docs/Queries.md) | document reads and the read cache |
| [docs/Query.md](docs/Query.md) | scene queries: boxes, hit-testing, marquee |
| [docs/Text.md](docs/Text.md) | text layout geometry and caret math |
| [docs/Assets.md](docs/Assets.md) | images and fonts: references, storage, resolution |
| [docs/Islands.md](docs/Islands.md) | linked drawings with their own history |
| [docs/Artboards.md](docs/Artboards.md) | the artboard model and artboard-shaped editing |
| [docs/Testing.md](docs/Testing.md) | fuzz targets, property suites, corpus parity, the headless suite |
| [docs/Roadmap.md](docs/Roadmap.md) | milestone report and parity ledger (dated, informative) |

## The crates

Ten Rust crates. Each crate depends only on those
above it. The two `-wasm` crates expose separate WebAssembly modules.

### The document

**`xsvg-dom`**: the document in memory, an arena XML tree whose nodes have
stable ids that survive edits, undo and reloads. It parses xsvg source and
serializes it back, with a table of where each fragment landed in the text.
Its mutators do not restrict who calls them; the write path is `xsvg-edit`.
See [Dom.md](docs/Dom.md).

**`xsvg-edit`**: the op vocabulary (insert, remove, move, set attribute, edit
text), how an op applies and is encoded, and the canonical order for
concurrent histories. A transaction is a list of ops that applies whole
or not at all and reports what it touched as a change set. See
[Transactions.md](docs/Transactions.md) and [Format.md](docs/Format.md).

**`xsvg-history`**: the commit graph, named refs (branches), undo and redo as
groups of commits, and the plan for travel between two points in history. Pure data, no I/O: it says what to replay; other layers replay and
save. See [History.md](docs/History.md).

### On disk

**`xsvg-store`**: the stored bytes, without touching the disk: wire types and
codecs for commits, snapshots and save batches, and the debouncer that
decides when to write pending work. The browser and the desktop shell
exchange these bytes. See [Format.md](docs/Format.md) §6, §10.

**`xsvg-store-log`**: the file format. An append-only set of
content-addressed commit segments plus a private working set, stored as one
packed `.xsvgdoc` file or an exploded directory. Two copies of a document
merge by the union of their segments. It knows nothing about graphics. See
[Store.md](docs/Store.md).

### On screen

**`xsvg-render`**: classifies what each change set dirtied, recompiles only
those fragments (and whatever borrows from them) through the xsvg compiler,
and assembles a `RenderDelta` for the host to patch into the live SVG. A
verifier can check any delta against a full compile. See
[Rendering.md](docs/Rendering.md).

**`xsvg-path`**: path geometry, `d` in and `d` out, with no dependency on the
document. It parses path data, addresses anchors by ordinal, exposes their
curve handles, and performs pen and direct-select edits: move, smooth,
retract, reshape a segment, carry a part through a transform. See
[Editing.md](docs/Editing.md) §8.

### The boundary

**`xsvg-kit-wasm`**: all of the above as one wasm module. JavaScript holds a
`KitDoc` handle and passes node ids as strings. It can transact, undo,
pull a render delta and export a save batch. The
document never leaves Rust memory.

**`xsvg-pathops-wasm`**: the curve-keeping boolean engine (upstream
`xsvg-path-ops`) as a *separate* wasm module, never linked into the module
that holds the document, because the engine can panic or grow without bound.
The host runs it in a Worker with a memory cap and a timeout, and falls back
to the compiler's flattened path. See [Editing.md](docs/Editing.md) §15.

### Browser host

Stylus owns the handwritten TypeScript host in its `frontend/host` package. It mounts SVG render deltas, indexes the live scene, supplies browser measurement callbacks and runs editor commands. Other clients can use the Rust crates or supply their own host for the generated WASM bindings.

## Running it

The compiler is a sibling checkout of [xsvg](https://github.com/visioncortex/xsvg). From the kit root:

```sh
cargo test --workspace
npm run test:bridge --prefix packages/wasm    # build Node bindings, edit, save, reopen and check against the Rust store
npm run wasm:dev --prefix packages/wasm       # web document bindings
npm run wasm:pathops --prefix packages/wasm   # web worker bindings
```

## License

xsvg-kit is [GPL-3.0](LICENSE). The [xsvg](https://github.com/visioncortex/xsvg) format and compiler are MIT.

Viewers, converters, renderers, and any tool that *reads* documents can build
on the MIT core. If the GPL doesn't fit what you're building, get in touch;
other arrangements are possible. To contribute, see
[CONTRIBUTING.md](CONTRIBUTING.md).
