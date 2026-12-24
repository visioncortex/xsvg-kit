# Assets

**Status: normative** for how binary assets are referenced from a document,
stored beside its history, resolved for rendering, and inserted by verbs.
Assets are images; embedded fonts use the same seam. Crates/packages:
`xsvg-store` (the reference grammar, I/O-free), `xsvg-store-log` (the store
seam and the `.xsvgproj` entries), `xsvg-kit-wasm` (hashing at the boundary),
`../Stylus/frontend/host` (`src/assets.ts`, the resolver in `src/host.ts`, the
verb in `src/editing.ts`). Expands [Format.md](Format.md) §8 and
[Store.md](Store.md) §9.

## 1. The model: a reference is a hash, nothing else

An **asset** is an immutable byte string identified by its **BLAKE3-256
hash**. The document references it as

```
xsvg-asset://<64 lowercase hex digits>
```

in an `href` (or `xlink:href`) attribute. v1 emits it on `<image>`; the
grammar is attribute-agnostic. The reference carries **no bytes, no MIME
type, no filename, no size** (§4).

- Grammar (normative): the scheme `xsvg-asset://` followed by 64 lowercase
  hex digits and nothing else. Producers emit lowercase. Anything that does
  not match is **not an asset reference**: a plain URL the kit leaves alone
  (remote images, `data:` URIs).
- The compiler passes the attribute through verbatim ([Format.md](Format.md)
  §8).
- The **document never contains a resolved URL**: the kit writes no `blob:`
  and no `data:` into the tree. Resolution is a view-layer rewrite (§3).

## 2. The seam: `AssetStore`

Storage is a **host seam**: the embedder decides where bytes live
([Store.md](Store.md) §9).

```rust
pub trait AssetStore {
    fn put(&mut self, bytes: &[u8]) -> Result<[u8; 32], StoreError>; // idempotent
    fn get(&self, hash: &[u8; 32]) -> Result<Option<Vec<u8>>, StoreError>;
    fn has(&self, hash: &[u8; 32]) -> Result<bool, StoreError>;
}
```

- `put` **returns the hash and is idempotent**.
- A store **never trusts a name**. Every path that materializes an asset from
  outside (`unpack_to`, `import_archive`, a directory scan) stores the bytes
  under their own hash and reports a disagreeing entry name as a diagnostic.
- `LogStore` implements the trait as the **standalone single-document
  convention**: `<store>/assets/<hex>` in the exploded form, `assets/<hex>`
  entries in the packed `.xsvgproj` ([Store.md](Store.md) §2.1). Packing
  carries every asset the store holds. `import_archive` unions assets the way
  it unions pieces.

The TypeScript side has the same shape (`AssetStore` in `src/assets.ts`,
async): `put(bytes) → hex`, `get(hex) → bytes | null`, `has(hex)`. The kit
ships `MemoryAssetStore`; a persistent store is the app's.

### 2.1 Referenced assets and garbage collection

An asset is *live* while **any** commit mentions it. The kit reports
liveness and never deletes:

- `referenced_assets()` on a `LogStore`: the set of hashes mentioned in any
  attribute value of any op payload in any segment, plus any baseline state,
  plus the pending log. A hash counts if the value contains a well-formed
  reference anywhere (an `href`, or a `url(xsvg-asset://…)` inside `style`).
  Only history the store still holds counts: an asset mentioned only by ops
  that compaction ([Store.md](Store.md) §6.2) folded into a baseline is no
  longer live.
- `unreferenced_assets()` = held − referenced: the GC **candidates**, which
  the app collects.
- `KitDoc.referencedAssets()`: the same over the in-memory history DAG.

## 3. Rendering: host-side resolution

### 3.1 The rewrite

The host owns an **`AssetUrls`** map from hash to a loadable URL (an object
URL over a `Blob` on the web, a Tauri custom protocol URL on desktop), read
through `url(hash)`. Where compiled fragments become DOM (`parseFragment`,
every view), the host:

1. finds every element whose `href` / `xlink:href` parses as an asset
   reference;
2. stamps `data-xsvg-asset="<hex>"` on it (DOM only);
3. if the map knows the hash, replaces the attribute value with the URL;
   otherwise leaves the reference verbatim: a broken image, not an exception
   (render totality, [Rendering.md](Rendering.md) §5.0).

The rewrite is a pure function of `(fragment, map)`, run on every patch of
the fragment. All views share one map.

### 3.2 Late arrival

`RenderHost.resolveAssets()` applies the rewrite to every
`[data-xsvg-asset]` element, in every view, whose `href` is still a
reference. It is **stateless** and idempotent; call it after any
`AssetUrls.add`.

Object URLs are owned by the map: `AssetUrls.revoke(hash)` /
`revokeAll()` release them. Revoking while an element still shows the asset
blanks it; the map does not track users.

### 3.3 Export

`exportXsvg` keeps references. `inlineAssets(svgText, get)` produces a
**self-contained SVG**: every `xsvg-asset://` reference in an attribute value
becomes a `data:<mime>;base64,…` URI, with the MIME sniffed from the bytes
(§4). References whose bytes `get` cannot supply stay verbatim.

## 4. Sniffing: what the bytes say about themselves

`sniffAsset(bytes)` in `src/assets.ts` is pure and needs no DOM:

| Kind | Detection | Intrinsic size |
|---|---|---|
| PNG | 8-byte signature | IHDR width/height |
| JPEG | `FF D8` | first SOF0–SOF15 frame header (progressive included) |
| GIF | `GIF87a`/`GIF89a` | logical screen descriptor |
| WebP | `RIFF…WEBP` | `VP8 ` / `VP8L` / `VP8X` chunk |
| BMP | `BM` | DIB header (height sign-normalized) |
| SVG | leading `<svg` / `<?xml` + `<svg` | `width`/`height` attributes, else `viewBox` |
| WOFF/WOFF2/TrueType/OpenType | 4-byte tag | none (fonts have no frame) |

Unknown bytes yield `application/octet-stream` and no size; the caller of a
verb that needs one supplies it. Sizes are **CSS pixels as
declared**: a PNG's pHYs chunk and JPEG's density are ignored.

## 5. Verbs

- **`insertImage(doc, {parent, hash, frame, label?})`**: one owned
  transaction ([Editing.md](Editing.md) §1) inserting
  `<image x y width height href="xsvg-asset://hash"/>` as the last child of
  `parent`. Returns the new node's id. The frame is in the **parent's local
  coordinates**; the verb does not translate through ancestor transforms.
  The element exposes numeric `x`/`y`, so every placement verb applies.
- **`fitInto(size, box, fraction = 1)`**: pure. Returns the largest rect
  with `size`'s aspect ratio that fits inside `box × fraction`, centred in
  `box`. Zero or missing dimensions fall back to a square of the box's
  shorter side.
- `assetHash(bytes) → hex` (wasm, BLAKE3). `assetRef(hex)` /
  `parseAssetRef(value)` are the grammar in TypeScript.

## 6. Territory

| Kit (mechanism) | App (policy & chrome) |
|---|---|
| reference grammar, hashing, sniffing, fit maths | file pickers, drop targets, paste policy |
| `AssetStore` trait + `LogStore` impl; `.xsvgproj` `assets/*`; referenced/unreferenced answers | where bytes live (project dir, IndexedDB, CDN); when to collect |
| `AssetUrls` + the reconcile rewrite + `resolveAssets()` | URL scheme choice (blob vs custom protocol), lifecycle/revocation timing |
| `insertImage`, `inlineAssets` | which export flavour to offer, size limits, format allow-lists |

## 7. Deferred

- **Linked drawings**: `<use href="xsvg-doc://<id>">`, specified in
  [Islands.md](Islands.md). Pictures and drawings share the frame, placement,
  hit-target and `filter` semantics.

- **Embedded fonts**: the reference grammar and the store carry them;
  emitting `@font-face` is an upstream format question (there is no
  `<x:font src>` yet).
- **Tauri protocol resolver**: an `AssetUrls` populated with
  `asset://` URLs; app territory.
- **Fetching remote images into the store** ("paste a URL"): app policy.

## 8. Image verbs: crop and replace

**A crop is a view.** `cropImage(doc, id, view)` wraps a bare `<image>` in
a nested `<svg>` that takes its frame, transform and presentation
attributes and its place in the stack. Inside, the image becomes the
**unit picture** (`x=0 y=0 width=1 height=1`, `preserveAspectRatio=
"none"`), and the wrapper's `viewBox`, in fractions of the picture, is
the visible part. The wrapper is a nested viewport with
`preserveAspectRatio="none"`: a solid box to the scene
([Rendering.md](Rendering.md) §5.2) and box-native to the planners. Wrapping
changes the node id, which the verb returns. A wrapper's crop is one `SetAttr` on
`viewBox`, and the full view `0 0 1 1` is "reset crop". A drawing's `<use>`
(Islands.md) wraps the same way, as the unit leaf (2026-10-18), and the leaf
keeps its own `x:label`.

**Crop mode shows two boxes.** The **window** (the wrapper's frame) draws
with heavy black handles and no knob. The **picture** under it draws with
the ordinary blue handles (`RenderHost.setCropBoxes`). The picture's box is
`pictureBox`: the extent P recovered from the frame F and the view V, where
F shows fraction V of P (`pictureOf`). Two plans, both pure in
`src/crop.ts`:

- The window's handles: `planCrop` / `cropTo`. The window's edges move and
  the picture stays. The new view is the target in P's fractions, clamped
  to the picture edge by edge; the window is re-derived from the clamped
  view. Corners are free by default (Shift locks).
- The picture's handles, or a press inside it: `planSubstrate` /
  `substrateTo`. The picture moves or resizes under a fixed window and the
  view follows. A picture dragged out from under the window shrinks the
  window to what it still covers. Corners keep the aspect by default.

The picture cannot rotate independently of the window. Every crop-mode
gesture commits as "Crop".

**Replace** (`replaceImage(doc, id, hash)`) sets the `href` of the image,
or of a wrapper's inner image, to the new asset. The frame and the crop
stay. Commands `image.crop {id, view}` → the (possibly new) node id,
`image.replace {id, hash}`.
