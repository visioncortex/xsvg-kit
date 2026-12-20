<div align="center">

  <img src="https://raw.githubusercontent.com/visioncortex/xsvg/main/assets/readme/visioncortex-banner.png">
  <h1>xsvg-kit</h1>

  <p>
    <strong>Read, write and edit <code>.xsvgproj</code> projects: vector graphics that carry their whole history</strong>
  </p>

  <p>The git repository for vector graphics, built on <a href="https://github.com/visioncortex/xsvg">xsvg</a>. It powers <a href="https://github.com/visioncortex/stylus">Stylus</a>.</p>

[![xsvg-store-log on crates.io](https://img.shields.io/crates/v/xsvg-store-log.svg?label=crates.io&color=blue)](https://crates.io/crates/xsvg-store-log)
[![GPL-3.0 license](https://img.shields.io/badge/license-GPL--3.0-blue.svg)](LICENSE)

</div>

## What is xsvg-kit?

[xsvg](https://github.com/visioncortex/xsvg) is a superset of SVG and a
compiler that lowers it to plain SVG. xsvg-kit turns xsvg documents into
projects: stored with every edit ever made, able to branch and travel back
in time, and carrying their own assets.

A `.xsvgproj` is a single file (a tar archive). Inside:

- **Documents.** One root document and any number of linked drawings, each
  an xsvg tree with stable node ids.
- **History.** Every change is an operation in an append-only log of
  content-addressed commits. Undo, redo, branches and checkouts are replays
  of that log. Nothing is ever overwritten.
- **Assets.** Images and fonts stored once by content hash. A raster image
  keeps every version: a painted edit stores only the 64 × 64 pixel tiles it
  changed, losslessly, on top of its parent version, and identical tiles are
  stored once.
- **Checkpoints.** Saved points across all documents of the project, so a
  whole project can be restored to one moment.

Two copies of a project combine by taking the union of their commits, so
copies made on different machines never conflict at the storage level and
both histories are kept. Merging two diverged branches into one result is
designed for in the format but not built yet.

xsvg-kit has no user interface. It is the engine that powers
[Stylus](https://github.com/visioncortex/stylus), and it works just as well
without an editor: open a project, query and edit it in
transactions, move through its history, render any state to plain SVG, and
write it back. That makes it suitable for automation, such as batch edits
across projects, artwork generated from data, CI checks on design files, or
agents editing a document headlessly with every change recorded and
reversible.

The building blocks are all in place; a single "open, edit, save" call is
not yet. Today a native program opens a project through `xsvg-store-log`,
loads a document into an `xsvg-history` repository and commits through
`xsvg-edit`.

## Packages & crates

| Name | Kind | What it is |
|---|---|---|
| `xsvg-dom` | crate · lib | The document tree: stable node ids, parse and serialize, the asset and document reference grammar |
| `xsvg-edit` | crate · lib | Operations and transactions: the only write path |
| `xsvg-history` | crate · lib | Commit graph, branches, undo groups, replay planning |
| `xsvg-store` | crate · lib | Wire types and codecs for commits, snapshots, project checkpoints and raster versions |
| `xsvg-store-log` | crate · lib | The on-disk format: content-addressed commit segments, packed or as a directory |
| `xsvg-render` | crate · lib | Incremental compilation: recompiles only what an edit touched |
| `xsvg-path` | crate · lib | Path geometry and editing, path data in and out |
| `xsvg-dom-query` | crate · lib | Read-only XPath queries over a document (not yet on crates.io) |
| `xsvg-kit-wasm` | wasm | All of the above as one WebAssembly module for JavaScript hosts |
| `xsvg-pathops-wasm` | wasm | The boolean path engine as a separate module, run in a worker |

The format crates (`xsvg-dom` through `xsvg-store-log`) do not depend on
the compiler; only rendering does. The library crates are on crates.io;
the two WebAssembly modules, with their JavaScript bindings, are attached to
each [GitHub release](https://github.com/visioncortex/xsvg-kit/releases).
Every crate shares one version, whose major and minor match the xsvg
release it builds on.

## Development

The compiler comes from crates.io (`xsvg-core` 0.3.2); the corpus tests
read a copy of its dataset in `fixtures/dataset`.

| Command | What it does |
|---|---|
| `cargo test --workspace` | the Rust test suite, including corpus parity against the compiler |
| `npm run test:bridge --prefix packages/wasm` | build the Node bindings, edit, save, reopen in the Rust store and compare |
| `npm run wasm:dev --prefix packages/wasm` | the web document bindings |
| `npm run wasm:pathops --prefix packages/wasm` | the web worker bindings for boolean operations |
| `cargo +nightly fuzz run <target>` | fuzz a decoder or the edit pipeline (run from `fuzz/`) |

CI ([.github/workflows/ci.yml](.github/workflows/ci.yml)) runs
`cargo fmt --check`, `cargo clippy -D warnings`, the Rust tests, both wasm
targets, the bridge round trip and a minute of fuzzing on each push and
pull request.

## Documentation

The design documents in [`docs/`](docs) are normative: a change to an
interface or to the format updates its document in the same commit.

- [Architecture.md](docs/Architecture.md): what belongs in xsvg-kit and what belongs in an editor
- [Format.md](docs/Format.md) · [Store.md](docs/Store.md): the logical and the physical file format
- [History.md](docs/History.md): undo, redo, branches and checkouts
- [Rendering.md](docs/Rendering.md): the incremental pipeline

## License

[GPL-3.0](LICENSE) © 2026 Seafire Software Limited.

The xsvg format and compiler are MIT, so tools that only read documents can
build on them freely. If the GPL does not fit what you are building, get in
touch; other arrangements are possible. To contribute, see
[CONTRIBUTING.md](CONTRIBUTING.md).
