# Changelog

All notable changes, one sentence each with the commit that introduced it. The format follows
[Keep a Changelog](https://keepachangelog.com/en/1.1.0/). One version covers every crate and the
WebAssembly modules, and releases together via `scripts/publish.sh`. A 0.x series builds on the
same series of [xsvg](https://github.com/visioncortex/xsvg) (0.3 on 0.3); patch numbers are independent.

## [Unreleased]

## [0.3.0] - 2026-12-20

The first release: the `.xsvgproj` project format with full edit history, transactions, branches
and checkouts, content-addressed and versioned assets, and incremental rendering on xsvg 0.3.

### Added

- **The project file.** A project is an append-only set of content-addressed commit segments, packed into one `.xsvgproj` tar or kept as a directory, and two copies combine by the union of their commits.
- **Operations and transactions.** Every change is one of a small set of invertible operations, applied whole or not at all in a transaction that reports what it touched.
- **History.** A commit graph with undo and redo groups, branches, checkout of any earlier state, and a fork instead of a lost redo when editing after an undo.
- **Linked drawings.** A project holds drawings with their own histories, placed by reference in the root document and in each other.
- **Assets.** Images and fonts are stored once by content hash, and a raster image keeps every version, storing a painted edit as the lossless tiles it changed.
- **Project checkpoints.** A checkpoint records every document's commit, and restoring it returns the whole project to that moment.
- **Incremental rendering.** An edit recompiles only the fragments it touched through xsvg-core 0.3.2, and a verifier checks any render delta against a full compile.
- **Path geometry.** Path data is addressed by anchor ordinal, with curve handles and the edits a pen or direct-select tool performs.
- **XPath queries.** `xsvg-dom-query` answers read-only XPath queries over a document; it is not on crates.io yet because it depends on a patched copy of `xpath-eval`.
- **WebAssembly modules.** `xsvg-kit-wasm` exposes documents, transactions, history, rendering and save batches to JavaScript, and `xsvg-pathops-wasm` runs the curve-keeping boolean engine in a worker.
