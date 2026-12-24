# The xsvg-kit Document Store

**Status: normative.** Defines the **physical persistence format** for one document:
how commits, snapshots, and working state are laid out as files, encoded, shared,
and recovered. Supersedes the SQLite container of earlier [Format.md](Format.md) §1
revisions. [Format.md](Format.md) remains normative for the **logical** model: ids,
ops, commits, the DAG, refs semantics, canonical linearization, and total apply.

**Scope: exactly one document.** Workspace concerns belong to the embedding
application (stylus `docs/VersionControl.md`). Two physical representations (§2):

- the **packed document file** (`.xsvgproj`), a single file;
- the **exploded store directory**, which a workspace embeds.

MUST, MUST NOT, SHOULD, MAY are per RFC 2119.

---

## 1. Design invariants

- **I1: Immutable or private.** Every shared file is immutable once written and
  named by its content hash. Everything mutable lives in the private working set.
- **I2: Union is total and deterministic.** The union of any two valid commit sets,
  canonically linearized ([Format.md](Format.md) §9.1) and applied totally
  ([Format.md](Format.md) §9.2), replays to one deterministic state.
- **I3: The store is semantically dumb** ([Vision.md](Vision.md)): no graphics
  knowledge.
- **I4: Acceleration is disposable.** Snapshots, indexes, and every private file
  except the pending log and refs can be deleted without losing information.

## 2. Representations

The store is a **set of immutable pieces**: commit segments (§4) and baselines
(§6), identified by their grammar names (Appendix A). All rules on pieces are
independent of representation.

### 2.1 Packed: the document file (`.xsvgproj`)

One file: a **USTAR/PAX tar archive** of the piece set.

Entries, in order:

- The manifest entry is named `xsvgdoc` and MUST be first. Its payload is
  `byte 0: manifest codec version (current: 1)`, then
  `postcard(Manifest { doc: u128, store_version: u32 })`.
- Optional `origin-<document-id hex32>.json` per member (under its `docs/<id>/`
  prefix for an island); it also travels with an exploded store. Write-once
  document provenance, independent of refs and artwork: `kind` is
  `created`, `opened` or `imported`; `filename` (basename only) and `format`
  (`svg` or `xsvg`) may be absent or null. Absent record: unknown. Save As and edits preserve
  the record.
- Pieces under their exact grammar names (`<site>-<segseq>-<hash>.seg`,
  `base-<hash>.seg`).
- `refs` (optional): a `refs.bin` payload (§7.3) as an **advisory seed**: adopted only when
  the opener has no local refs for this document.
- `assets/<blake3-hex>` (optional): embedded asset bytes (the Bundle variant of
  [Format.md](Format.md) §12). Assets are **bundle-level**: islands carry none.
- `docs/<doc-id hex32>/…` (optional): an **island** ([Islands.md](Islands.md)
  §6), the complete piece set of a linked document under its own prefix:
  segments and baselines by grammar name and an optional advisory `refs` seed.
  A file with no islands is byte-identical to the pre-bundle form.

Rules:

- The tar layer is not compressed.
- Rewrite via temp file + fsync + atomic rename MUST be supported and is the
  default. **In-place append** MAY be used: overwrite the trailing zero
  blocks, append entries, write a new trailer, fsync.
- Readers MUST stop scanning at the first invalid header. A torn tail is
  recoverable truncation, never fatal.
- A prefix-only reader (`ArchiveReader`: the manifest, an application's small
  metadata entry) walks headers and seeks past payloads, with the same stopping
  rule.
- Duplicate entry names denote the same immutable piece. Readers treat them as
  one and MAY report them.
- **A writer keeps what it cannot read.** Entries outside the grammar it
  understands (another document's `docs/<id>/…`, a future entry family, a
  hostile name) are carried verbatim through every rewrite and never
  materialized as files. A single-document reader edits a bundle's root and
  leaves the islands byte-intact.
- The packed file is **mutable and carries no content hash**, and never
  contains the private working set (§2.4).
- A sync conflict copy is recovered by opening both, union (I2), repack.

### 2.2 Exploded: the store directory

A directory (suggested extension: `.xsvgstore`) of the same pieces as loose
files, the form a **workspace** embeds.

```
<name>.xsvgstore/
  <site>-<segseq>-<hash>.seg     commit segments      — shared, immutable  (§4)
  base-<hash>.seg                baselines            — shared, immutable  (§6)
  cache/                         private working set  — never shared       (§7)
    pending.log                  unpublished commits, crash-durable
    refs.bin                     refs + HEAD + site claim + counters
    snap-<commitid>.bin          local acceleration snapshots
  assets/<blake3-hex>            bundle-level asset bytes (§9)
  docs/<doc-id hex32>/           an island: a complete store directory of
    …                            its own, cache included (Islands.md §6)
```

- The host decides where the directory lives and how `cache/` is excluded from
  sharing (e.g. `.gitignore`); see §7.1.
- Files not matching the grammar MUST be ignored (e.g. `.DS_Store`,
  sync-conflict copies).

### 2.3 Equivalence and conversion

`pack(explode(D))` and `explode(pack(S))` preserve the piece set exactly. A load
(§8) MAY draw pieces from a directory, an archive, or both. Conversion is a host operation; the kit ships pack, unpack, and
cross-representation union.

### 2.4 Private working set placement

- Exploded: `cache/` inside the directory (§7).
- Packed: MUST live **outside the file**, in host-designated per-application
  storage keyed by document id (§3.1), in the formats of §7.

## 3. Identity

### 3.1 Document id

A 128-bit random value minted at document creation and recorded in every segment
and baseline. Readers MUST verify that all files agree on it; a mismatched file is ignored
with a diagnostic. The id never appears in exported
`.xsvg` text ([Format.md](Format.md) §2).

### 3.2 Sites

Identity is the packed `(site: u32, seq: u32)` Lamport pair of
[Format.md](Format.md) §2. Site allocation:

- A working copy claims a **uniformly random u32 site** on first write, excluding
  site 0 (reserved for the document-creation import). It records the site in
  `cache/refs.bin` with a random 128-bit **install id**, and SHOULD avoid any
  site already present in shared filenames.
- **Duplication detection** (a directory copied with its cache): before
  publishing a segment, a writer MUST scan its own site's segments on disk. A
  segment at or beyond its next `segseq`, or one it has no record of writing,
  means the site is shared. The writer MUST then claim a fresh
  site, re-mint its unpublished commits under it (rewriting intra-batch id
  references), and never write under the old site again. Published segments stay valid.
- **Random collision** (two copies drawing the same u32): two same-site segments
  with different install ids (§4.2) identify it at union. A writer observing a
  foreign install id on its own site MUST re-roll as above.
- On every load the local counter is bumped past the maximum `seq` across all
  loaded commits (Lamport rule, [Format.md](Format.md) §2).

## 4. Commit segments

One segment is one immutable file carrying a batch of **commits** from one site.

### 4.1 Naming

```
<site>-<segseq>-<hash>.seg
```

- `site`: 8 lowercase hex digits (the u32).
- `segseq`: this site's segment sequence number, 8-digit zero-padded decimal,
  strictly increasing per site. Gaps are allowed.
- `hash`: the first 16 lowercase hex digits of the BLAKE3-256 hash of the complete
  file bytes, computed after encoding. No hash is stored inside the file.

### 4.2 Encoding

Kit codec convention ([Format.md](Format.md) §3.1): one version byte, then postcard.

```
byte 0:   segment codec version (current: 1)
byte 1..: postcard(Segment)
```

```rust
struct Segment {
    doc: u128,                 // document id (§3.1)
    site: u32,                 // must match filename
    segseq: u32,               // must match filename
    install: u128,             // writer's install id (§3.2 collision detection)
    commits: Vec<CommitRecord>,// ascending seq, contiguous for this site
    meta: BTreeMap<String, String>, // display-only (app version, author label…)
}

struct CommitRecord {          // the durable form of Format.md §4
    id: u64,                   // packed (site, seq) of first op
    parent: Option<u64>,
    commit_parents: Vec<u64>,  // empty until merge ships
    label: String,
    origin: Origin,
    coalesce_key: Option<u64>,
    created_at: i64,           // unix millis, display-only
    state_hash: [u8; 20],      // Format.md §4.1 fidelity pin
    ops: Vec<u8>,              // op codec stream (Format.md §3.1), one entry per op
}
```

Rules:

- All commits in a segment MUST be authored by `site`, in ascending `seq`, and
  **contiguous** with the site's previously published segments.
- Publishing writes one segment per flush/checkpoint, never one per commit. The
  store adds no coalescing.
- Unknown `meta` keys MUST be ignored. Decoders MUST reject unknown codec versions
  with a typed error and MUST NOT panic on arbitrary bytes (fuzz target,
  [Testing.md](Testing.md)).
- Writers MUST write via temp file (`.tmp-` prefix, excluded by the name grammar) +
  fsync + atomic rename.
- A placed segment MUST NOT be modified. A content/name hash mismatch is
  corruption: quarantine the file (ignore and report); do not silently delete it.

## 5. Frontiers and coverage

A **frontier** is a map `site → seq`. It **covers** an op or commit id `(site, seq)`
iff `seq ≤ F[site]`. Frontiers are partially ordered pointwise; union is pointwise
max. A frontier MUST fall on commit boundaries.

Any commit covered by the chosen baseline (§6) is skipped at load.

## 6. Baselines and compaction

### 6.1 Baseline files

`base-<hash>.seg` (hash rule as §4.1):

```
byte 0:   baseline codec version (current: 1)
byte 1..: postcard(Baseline)
```

```rust
struct Baseline {
    doc: u128,
    frontier: BTreeMap<u32, u32>,  // exactly the commits folded into `state`
    state: Vec<u8>,                // snapshot codec (Format.md §6): id-preserving
                                   // SnapshotDom of the covered set's replay
    state_hash: [u8; 20],          // ids-included hash of `state` (Format.md §4.1)
    meta: BTreeMap<String, String>,
}
```

`state` is the replay of **all commits covered by `frontier`, in canonical
linearization order**, not of any single branch. Loading a baseline MUST verify
`state_hash`; a mismatch is a `FidelityError`.

### 6.2 Compaction

Compaction discards history. The host triggers it and owns the policy; it MUST
NOT run implicitly.

1. Choose a frontier *F* over locally known commits (SHOULD be the full local set).
2. Write the baseline (temp + rename).
3. Delete segments **fully** covered by *F*. Partially covered segments MUST be
   left intact; their covered commits are skipped at load (§5).
4. Delete any older baseline whose frontier ≤ *F* pointwise.

### 6.3 Concurrent compaction

Independent copies may compact concurrently, producing baselines with
incomparable frontiers. Readers MUST handle this:

1. Deterministically select a **winner**: greatest total coverage (sum of frontier
   values); ties broken by full BLAKE3 of the file, lexicographically greater wins.
   Non-winning incomparable baselines MUST be retained until rule 3 discharges them.
2. Load = winner's state + all uncovered commits on disk.
3. **Re-emission**: on every publish, a working copy MUST emit as fresh segments any
   local commits not covered by (winner frontier ∪ commits present on disk).

Implementations SHOULD surface a diagnostic when incomparable baselines are
detected.

*When* to publish, ingest, and re-emit is the host's obligation (stylus: its sync
driver, `docs/VersionControl.md` §7.1).

## 7. The private working set (`cache/`)

Holds everything mutable. Location is host-configurable. Contents are normative
but **never** shared, with no cross-machine compatibility promise.

### 7.1 Foreign caches

A `cache/` received with a store directory MUST NOT be read; treat it as absent.

### 7.2 `pending.log`: unpublished commits

The crash-durability boundary: an append-only frame stream wrapping the
`PersistBatch` encoding verbatim ([Format.md](Format.md) §10; commits + ref
updates + head + optional snapshot):

```
frame   = len:u32le  crc32c:u32le  payload
payload = the persist-batch encoding (its own codec version byte leads)
```

- **One batch = one appended frame + fsync**, acked by highest durable commit
  id. Ref/head updates in the batch are folded into `refs.bin` (§7.3) as
  frames become durable, and re-folded from the log on recovery.
- **Recovery**: on open, read frames until the first bad length/CRC/decode,
  truncate there, and continue. If whole frames
  followed the damage, acked commits were discarded and the implementation MUST
  report that.
- **Publish**: commits in `pending.log` that nothing covers are written as a new
  segment (§4). On rename the log is truncated to the
  still-unpublished suffix. Cadence is host policy.
- **A commit that cannot be published MUST be retained**, not dropped with the
  log: a local commit whose id is already taken by a *different* published
  commit (§3.2: another working copy minting from this site). Rewrite the log to
  hold it, report it (§11), and re-roll the site. Re-minting it under the new
  site needs the kit layer and is the host's decision.

### 7.3 `refs.bin`: refs, HEAD, identity claim

```
byte 0:   refs codec version (current: 1)
byte 1..: postcard(Refs)
```

Holds:

- the refs table and HEAD in exactly [Format.md](Format.md) §5's semantics
  (`ref:` / `refat:` / `detached:`, reserved names unchanged);
- the epoch ([Format.md](Format.md) §3.2);
- the site claim + install id + next `seq`/`segseq` (§3.2);
- `app.*` free-form metadata.

Updated by temp + rename, never appended.

**Refs are private.** Branch names, undo positions, and tags do not travel;
dangling tips are discoverable as DAG leaves. *Shared* named points belong to
the application layer (e.g. stylus journal checkpoints).

### 7.4 `snap-<commitid>.bin`: local snapshots

Per-commit acceleration snapshots in the snapshot codec of [Format.md](Format.md)
§6: deletable at will (I4), advisory cadence ~500 ops or idle. Baselines are *not*
snapshots: they are shared, frontier-scoped, and discard history; snapshots are
private, commit-scoped, and lossless.

## 8. Load

1. Enumerate grammar-matching pieces from directory files, archive entries, or both
   (§2.3). Verify content hashes (MAY be lazy, memoized by `(name, size, mtime)`
   in private state).
2. Verify document ids (§3.1); select the baseline winner (§6.3) if any.
3. Collect uncovered commits from segments, discarding exact duplicates by commit id.
   Two records with one id but different content is corruption: reject the
   later-hashed segment, report.
4. Append commits recovered from `pending.log` (§7.2).
5. Canonically linearize and apply ([Format.md](Format.md) §9); bump the Lamport
   counter (§3.2); materialize HEAD per `refs.bin`, falling back to "tip of the
   canonical order, on `main`" when refs are absent (fresh clone).
6. Verify the head commit's `state_hash` where available (fidelity, §4.1 of
   Format.md).

Load MUST be order-independent (any enumeration order, same state) and idempotent.
Property-test targets ([Testing.md](Testing.md)) are those two plus:

- `load(A ∪ B) == load(B ∪ A)`;
- `load(compact(S)) == load(S)`;
- concurrent-compaction convergence under re-emission (§6.3);
- crash-at-any-syscall leaving a loadable store.

## 9. Assets

Normative design: [Assets.md](Assets.md). The store records only
`xsvg-asset://<blake3-hex>` references inside the tree ([Format.md](Format.md)
§8). The host resolves and persists the bytes behind the `AssetStore` trait
(Assets.md §2). `LogStore` implements it for the standalone single document: `assets/<hex>` beside the pieces in the exploded
form, `assets/<hex>` entries in the packed file (§2.1). Every path that
materializes an asset from outside re-derives its name from its content.
`import_archive` unions assets like pieces.

The store reports liveness through `referenced_assets()` /
`unreferenced_assets()`, computed over every op in every segment plus every
baseline tree. Collecting is the application's decision. Compaction that folds
away the only ops mentioning an asset makes it a candidate.

### Tiled raster asset versions

Project journal asset entries identify their payload by its BLAKE3 hash. An
ordinary imported image or whole-image replacement stores the original file.
A brush version stores a UTF-8 JSON record with MIME type
`application/vnd.xsvg.raster-tiles+json`. Its hash identifies the record bytes.
The version's image MIME in the raster family describes its portable image view.

    {"version":1,"parent":"<hash>","width":160,"height":128,"tiles":[{"index":2,"hash":"<hash>"}]}

The parent is another record or a whole image with the same pixel dimensions.
Indices are unique, strictly increasing and row-major on a 64 × 64 grid. Each
tile is a complete replacement, clipped at the right and bottom image edges.
Its hash identifies the exact bytes of an ordinary lossless PNG or lossless
WebP image. Tile-only entries use MIME `application/vnd.xsvg.raster-tile` in
the journal so asset browsers can omit them. A tile that is also an ordinary
asset may keep its ordinary image MIME. All records and tiles occupy the usual
`assets/<hash>` entries. Identical bytes share one entry across versions.
Project-level collection must also retain each recorded version and its
transitive parent and tile hashes. The tree reference queries above inspect
document operations and baselines only.

To read a version, take the newest replacement for each index on its own
parent chain and fill the remaining pixels from the base image. A consumer
may encode those pixels for display or standalone export. The resulting file's
bytes have no role in the identity of the version.

Packed projects containing these records use manifest codec 3. Codec 2 was an unreleased prototype.

## 10. Versioning & migration

- Codec version bytes gate every file kind (segment, baseline, refs, packed
  manifest). The pending log carries the persist-batch codec's own version (§7.2);
  the op codec and epoch are governed by [Format.md](Format.md) §3.
- Readers MUST refuse versions/epochs above what they implement, with a typed error
  naming the required version. **Any** structural change bumps the codec version;
  there are no forward-compatible fields or silent extensions.
- Migration is by rewrite: a newer kit MAY republish old-version segments at the new
  version during compaction (contents re-encoded, names change with the bytes).
  It MUST NOT rewrite shared files in place.
- The name grammar, invariants I1–I4, and the coverage rule are frozen across
  versions. Under a future version an old reader must be *safely inert*, never
  wrong.

## 11. Salvage

See also [Format.md](Format.md) §11. Damage is per-file. Undecodable segments
and baselines are quarantined and reported, and the document opens read-only to
the union of everything decodable (I2). Repair: delete private state, re-load,
re-publish from another copy holding the missing commits (§6.3 rule 3).

- **Corrupt private state costs names, never commits.** An undecodable
  `refs.bin` MUST be discarded and rebuilt, not treated as fatal: branch names
  and the undo position are lost, and the pending log re-folds what it still
  reaches. Exception: a *future* codec/epoch MUST still be refused (§10).
- **An unreadable piece degrades the document, never refuses it.** A commit the
  refs name but no readable piece supplies (quarantined, undelivered, or
  compacted away by another copy) stops the ancestry walk and is reported; it
  MUST NOT fail the load.
- **Diagnostics accumulate.** Findings from a publish MUST survive a subsequent
  read. The host clears them once surfaced.

---

## Appendix A: filename grammar

```
segment   = site "-" segseq "-" hash ".seg"
baseline  = "base-" hash ".seg"
site      = 8 * lhex           ; u32, lowercase hex
segseq    = 8 * DIGIT          ; zero-padded decimal
hash      = 16 * lhex          ; BLAKE3-256 prefix of file bytes
lhex      = %x30-39 / %x61-66
```

Names are directory filenames in the exploded form and tar entry names in the
packed form (§2). Anything else is ignored, except the exploded `cache/` (§7) and
the packed `xsvgdoc`/`refs`/`assets/*` entries (§2.1).

## Appendix B: differences from the SQLite container

| Was (SQLite) | Now (store) |
|---|---|
| one SQLite database file | one piece set, packed (`.xsvgproj` tar) or exploded (`.xsvgstore` directory), plus a private working set |
| WAL + transactions | `pending.log` frames (CRC, truncate-on-recovery) + atomic renames |
| `site_next` allocation in `meta` | random u32 site claim + re-roll (§3.2) |
| `snapshots` table | private `snap-*.bin` + shared baselines |
| `refs`/`meta` tables | private `refs.bin`; refs never shared |
| `assets` table | host `AssetStore` seam (§9) |
| sea-orm migration chain | codec version bytes + rewrite-on-compaction (§10) |
| single file, single writer | union of segment sets (I2, §6.3) |
