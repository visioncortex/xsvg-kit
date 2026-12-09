# Architecture

xsvg-kit owns the project format and the operations another application needs to open, manipulate and restore that project. Stylus owns the editing experience for people and agents. Running a command headlessly has no bearing on its ownership.

| xsvg-kit | Stylus |
|---|---|
| XML tree, queries, paths and transactions | Selection, tool gestures and named editing commands |
| Document compilation and incremental render output | Browser scene, hit testing, text interaction, overlays and camera |
| Project storage, document histories and checkpoint frontiers | Save cadence, history panel, grouping and navigation policy |
| Asset identity, immutable blobs, raster versions and reference resolution | Asset browser, placement, background removal and image generation |
| Rust APIs and generated WASM bindings | Handwritten browser host, its workers and headless interaction tests |

## Reopening a project

Native readers can pass `ProjectRecords` from `xsvg_store::project` to `xsvg_store_log::read_project_journal` to read the checkpoint and raster records in an existing `.xsvgproj`. The on-disk journal entry is `stylus.json`. A writer must carry through any additional host fields.

A project checkpoint records the commit and content hash of each member. Restore the complete frontier with `xsvg_store::project::restore_project`. A drawing absent at that revision goes back to its pre-creation state. The optional line tips preserve redo on the branch the caller chose. Validation precedes replay across any member. The caller refreshes views after the operation.

Raster placements address a stable family. Its library entry selects a version and an immutable blob. The journal retains the version records and their parent indices, including edits made from an older version. Restoring a version changes the binding shared by the placements. The original `stylus-raster://` spelling remains part of the stored format. The native API lives in `xsvg_store::raster`.

## Editing through Stylus

The host under `Stylus/frontend/host` mounts the compiled SVG, integrates browser layout and exposes the same registered editing commands to the UI and headless callers. Stylus decides what a gesture means, which commands an agent can run and how to present the result. A format operation can be used by another application without loading this host.

For the underlying contracts see [Format](Format.md), [Store](Store.md), [History](History.md) and [Assets](Assets.md).
