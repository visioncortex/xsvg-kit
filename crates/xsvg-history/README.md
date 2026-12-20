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

[xsvg](https://github.com/visioncortex/xsvg) compiles a superset of SVG to
plain SVG. xsvg-kit turns xsvg documents into projects with full history.

Think of a `.xsvgproj` as a git repository for vector graphics, where every
action is a commit. It is one tar file holding:

- **Documents**: a root document and linked drawings, with stable node ids.
- **History**: an append-only log of content-addressed commits. Undo, redo,
  branches and checkouts replay it; nothing is overwritten.
- **Assets**: images and fonts, stored once by hash. Raster edits store only
  the tiles they change.
- **Checkpoints**: restore points across every document in the project.

Copies combine by the union of their commits, so they never conflict.

xsvg-kit powers [Stylus](https://github.com/visioncortex/stylus) but needs no
editor. Open a project, query it, edit it in transactions, move through its
history, render it to SVG and save it: batch edits, generated artwork, CI
checks, or agents whose every change is recorded and reversible.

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
| `xsvg-dom-query` | crate · lib | Read-only XPath queries over a document |
| `xsvg-kit-wasm` | wasm | All of the above as one WebAssembly module for JavaScript hosts |
| `xsvg-pathops-wasm` | wasm | The boolean path engine as a separate module, run in a worker |

Only `xsvg-render` depends on the compiler. The libraries are on crates.io;
the wasm modules are attached to each
[GitHub release](https://github.com/visioncortex/xsvg-kit/releases).

All crates share one version. The 0.3 series builds on xsvg 0.3; patch
numbers are independent.

## Development

The compiler comes from crates.io. The corpus tests use a copy of its
dataset in `fixtures/dataset` (refresh with `scripts/import-fixtures.mjs`).

| Command | What it does |
|---|---|
| `cargo test --workspace` | the Rust test suite, including corpus parity against the compiler |
| `npm run test:bridge --prefix packages/wasm` | build the Node bindings, edit, save, reopen in the Rust store and compare |
| `npm run wasm:dev --prefix packages/wasm` | the web document bindings |
| `npm run wasm:pathops --prefix packages/wasm` | the web worker bindings for boolean operations |
| `cargo +nightly fuzz run <target>` | fuzz a decoder or the edit pipeline (run from `fuzz/`) |

[CI](.github/workflows/ci.yml) runs formatting, clippy, the tests, both wasm
targets, the bridge round trip and a minute of fuzzing.

## Documentation

The design documents in [`docs/`](docs) are normative and change with the code.

- [Architecture.md](docs/Architecture.md): what belongs in xsvg-kit and what belongs in an editor
- [Format.md](docs/Format.md) · [Store.md](docs/Store.md): the logical and the physical file format
- [History.md](docs/History.md): undo, redo, branches and checkouts
- [Rendering.md](docs/Rendering.md): the incremental pipeline

## License

[GPL-3.0](LICENSE) © 2026 Seafire Software Limited.

The xsvg format and compiler are MIT. If the GPL doesn't fit your use, get in
touch. See [CONTRIBUTING.md](CONTRIBUTING.md) to contribute.
