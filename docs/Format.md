# The xsvg-kit Document Format

**Status: normative.** Defines the **logical** document format: identity, the op
vocabulary, commits and the DAG, refs semantics, state hashing, and the
convergence contract. The **physical** persistence format is [Store.md](Store.md),
which supersedes the SQLite container earlier revisions specified here. The
reference implementation is `xsvg-store-log`. Any change to either spec requires a
codec version bump, and vice versa.

The container is **semantically dumb** ([Vision.md](Vision.md)): generic tree
ops, a commit DAG, snapshots, and assets, with no graphics knowledge.

## 1. Container

One document is **one set of immutable pieces**: commit segments and baselines,
each named by its content hash, in either of two representations
([Store.md](Store.md) §2):

- **packed**: a single `.xsvgproj` tar archive;
- **exploded**: a store directory of loose piece files.

The private working set (pending commits, refs/HEAD, local snapshots) never
travels: it lives in the exploded `cache/` or, for packed documents, per-app
storage keyed by document id. The in-webview core reaches the store through the
persist bridge (§10); native hosts write it directly. Copies merge by union
([Store.md](Store.md) §5–6, §9 below).

## 2. Identity: one id space

```
Id = (site: u32, seq: u32)     packed big-half site:   (site as u64) << 32 | seq
```

- Stored and transmitted as the packed `u64`; rendered to JS as `BigInt` and
  into markup as `n<base36(packed)>`.
- **Nodes, ops, and commits draw from the same per-site counter**: a node's id *is* the
  op id of the `InsertNode` that created it, and a commit's id is the op id of its first
  op.
- `seq` is a **Lamport clock**: it only increases, and on importing foreign commits
  the local counter must first be bumped past the maximum `seq` observed,
  regardless of site.
- `site` values are **claimed, not allocated**: a working copy draws a random u32 and
  records the claim in its private working set (detection and re-roll rules:
  [Store.md](Store.md) §3.2). Site 0 is reserved for the document-creation import.
- `(0, 0)` is the **document node**: the synthetic root container that always
  exists and is never created, removed, or moved by ops (clocks mint `seq ≥ 1`).
- Ids are **never** written into exported `.xsvg` text. Re-importing an export
  creates a new document with fresh identity.

## 3. Op vocabulary

Every mutation lowers to a sequence of six primitive ops. An op is **fat**: it
carries enough pre-state to be inverted without context.

| Op | Fields | Inverse |
|---|---|---|
| `InsertNode` | `id, parent, prev, payload` | `RemoveNode` (same fields) |
| `RemoveNode` | `id, parent, prev, payload` | `InsertNode` (same fields) |
| `MoveNode`   | `id, from: Anchor, to: Anchor` | `MoveNode` (anchors swapped) |
| `SetName`    | `id, new, old` | swap `new`/`old` |
| `SetAttr`    | `id, name, new: Option<String>, old: Option<String>` | swap (`None` = absent) |
| `SpliceText` | `id, at, removed, inserted` | swap `removed`/`inserted` |

- `Anchor { parent: Id, prev: Option<Id> }`. Positions are **sibling anchors, never
  indices** (`prev = None` ⇒ first child).
- `payload` describes exactly **one** node (element with initial attrs / text / comment /
  PI). Subtree insertion is one `InsertNode` per node in pre-order; subtree removal is
  a sequence of `RemoveNode`s in post-order.
- `SpliceText` offsets are **UTF-8 byte offsets on char boundaries**.
- **Field roles** (normative for future merge): `id`, anchors, `name`, `new`,
  `at`/`inserted` are *convergence-relevant*; `old`, `removed`, and `RemoveNode.payload`
  are *local-undo payload*, which a merge rule MUST ignore.

### 3.1 Encoding

```
byte 0:   op codec version (current: 1)
byte 1..: postcard(Op)       — serde-derived, self-describing enough via the version byte
```

Decoders MUST reject unknown versions with a typed error and never panic (fuzzed,
[Testing.md](Testing.md) §2). This op stream is embedded verbatim in the store's
commit records ([Store.md](Store.md) §4.2), which are authoritative. Any derived
index (op kind, node → ops) is disposable.

### 3.2 Document epoch

`meta.epoch` (integer, current: 1) gates **vocabulary upgrades** (planned:
offset-based `SpliceText` to id-anchored text ops). Epoch N+1 documents may
contain both: old ops remain replayable, and new-epoch ops may only appear after
the upgrade commit. Readers
MUST refuse epochs they don't know.

## 4. Commits and the DAG

A **commit** is one committed editor transaction: an ordered list of ops plus metadata.

- `id`: packed Id (§2) of the commit's first op.
- `parent`: the commit this one causally follows (`NULL` only for the root commit).
  The first-parent chain within a branch is the timeline the UI shows.
- `commit_parents`: additional parents, **empty until merge ships**.
- `label`: human-readable ("Move rectangle").
- `origin`: enum
  (`User | Gesture | Import | Programmatic | Replay-materialized`).
- `coalesce_key`: nullable u64. Consecutive commits on the same branch sharing a
  non-null key form one **undo group** ([History.md](History.md) §2).
- `created_at`: unix millis.

State at commit C ≡ replay of ops along root→C ([History.md](History.md) §3).

### 4.1 State hashes: the fidelity pin

Every commit records `state_hash`: the **SHA-1 content hash** of the document state its
ops produced, ids included. Every checkout / undo / redo re-derives and compares it; a mismatch fails with
`FidelityError`.

The hash is a Merkle tree over the DOM:

```text
hash(node) = SHA1( "xsvgnode " + decimal(len(body)) + "\0" + body )
body       = kind:u8
             [ id:u64le ]                     — iff ids are included
             fields…                          — per kind, see below
             [ count:u32le  child-hash*20B… ] — container kinds only
string     = len:u32le + utf8-bytes
name       = has_prefix:u8 + [prefix:string] + local:string
kinds      : 0=document  1=element(name, attr-count:u32le, (name,value)…)
             2=text(string)  3=comment(string)  4=pi(target, data)
```

Attribute **order participates** ([Dom.md](Dom.md) §1.2). The document hash is the
document node's hash. The encoding is pinned by a golden-digest test; changing it
invalidates every stored `state_hash` and is an **epoch event**. SHA-1 is a content
address and integrity check here, not a defense against adversarial collision.

## 5. Refs and HEAD

Refs are **private working-copy state** in `cache/refs.bin`
([Store.md](Store.md) §7.3) and never travel.

- `refs: name → (commit_id, kind)`, where `kind ∈ {branch, tag}`. Branch refs move;
  tags don't.
- HEAD lives in `meta` as one of three forms:
  - `ref:<name>`: on the branch, at its tip.
  - `refat:<commit_id>:<name>`: on the branch, **behind its tip**: the undo
    position ([History.md](History.md) §2.1). The commit id comes first because ref names may contain any
    character. An empty id (`refat::<name>`) is the pre-history position:
    undone past the first commit, state the empty document.
  - `detached:<commit_id>`: off-branch. It forks differently from `refat` on
    the next edit ([History.md](History.md) §2.2/§2.3).
- Reserved ref names: `main` (created at document creation), prefix `auto/` for
  fork-preserved undo tips ([History.md](History.md) §2.2).

## 6. Snapshots

The full materialized DOM at one commit, encoded as:

```
byte 0:   snapshot codec version (current: 1)
byte 1..: postcard(SnapshotDom)   — id-preserving flat node table, pre-order,
                                    (id, parent, prev, kind-payload) per node
```

Snapshots are private (`snap-<commitid>.bin`, [Store.md](Store.md) §7.4).
Deleting any or all of them MUST NOT lose information. Cadence (advisory): every ~500 ops or on idle. The same
codec is the `state` payload of shared **baselines** ([Store.md](Store.md) §6),
which are not snapshots.

## 7. Working-copy metadata

The `meta` table's keys survive as fields of the private `cache/refs.bin`
([Store.md](Store.md) §7.3):

| field | value |
|---|---|
| `epoch` | op-vocabulary epoch (§3.2) |
| `head` | `ref:<name>`, `refat:<id>:<name>`, or `detached:<id>` (§5) |
| site claim | this working copy's random u32 site + install id ([Store.md](Store.md) §3.2) |
| counters | next op `seq`, next `segseq` |
| `app.*` | free-form application metadata (never semantic) |

`schema_version`/migrations are replaced by per-file codec version bytes
([Store.md](Store.md) §10); `site.<uuid>`/`site_next` allocation by the
random-claim scheme (§2).

## 8. Assets

Normative design: [Assets.md](Assets.md). Assets are content-addressed (BLAKE3-256)
blobs for images and embedded fonts, referenced from the tree as
`xsvg-asset://<64 lowercase hex>` in ordinary `href` attributes. The reference
carries no type, name or size. The compiler passes the attribute through; the
host resolves it at render time, and the document never contains a resolved URL. **Storage is a host seam** (`AssetStore`,
[Store.md](Store.md) §9). The kit reports which assets are referenced anywhere
in history and never collects; garbage collection is an *application* concern.

## 9. Canonical linearization & total apply (the convergence contract)

Any two replicas holding the same commit set reach the same state.

### 9.1 Canonical linearization

The replay order of any commit set is: **topological order of the DAG; ties broken by
ascending `(seq, site)` of the commit id.** Merge (future) inserts the foreign
commits into this order and replays.

### 9.2 Total apply

`apply` over a causally-consistent op stream MUST be total: it never errors, it
degrades deterministically:

| Situation | Rule |
|---|---|
| `InsertNode`/`MoveNode` whose target `parent` does not exist (deleted) **or is not a container** (not the document node / an element) | op is a **no-op**; the node (and, for inserts, its subsequent subtree ops) do not materialize |
| anchor `prev` is not currently a child of `parent` (deleted, moved away, or self) | insert/move to **first child** position |
| `MoveNode` that would create a cycle (target is the node itself or a descendant) | **no-op** |
| `RemoveNode` on a node that still has children (concurrent inserts) | removes the node **and its remaining subtree** |
| `RemoveNode`/`MoveNode` targeting the document node `(0,0)` | **no-op** |
| `SetName`/`SetAttr` on a nonexistent node or a non-element | **no-op** |
| `SpliceText` on a nonexistent node or a non-text node | **no-op** |
| `SpliceText` range out of bounds / off char boundary | `start` and `end = start + removed.len` each clamp to the nearest char boundary at or below, within bounds |
| duplicate `InsertNode` id | **no-op** (idempotent) |

Validation keeps single-user editing off these paths
([Transactions.md](Transactions.md) §3); fuzzing exercises them
([Testing.md](Testing.md) §2). Any change to this table is a format change.

## 10. Durability & the persist bridge

The persist batch retains its v1 encoding when origin metadata is absent.
Version 2 appends the document origin (kind, optional filename and optional
format) to the v1 body. A store keeps it per document through publish,
pack and unpack ([Store.md](Store.md) §2.1), independently of undo and
the content hash.

The in-memory DAG (webview wasm) is authoritative between flushes; the store is a
write-behind follower:

- The core emits **batches**: `(commits+ops, ref updates, head, snapshot?)`, postcard-
  encoded, debounced (~100 ms or N commits), in commit order. The app forwards
  each over `tauri::invoke`. **One batch = one appended, CRC-framed, fsynced
  record in `pending.log`**, acked with the highest durable commit id, from
  which the app surfaces saved-state; ref/head updates land in `refs.bin`
  ([Store.md](Store.md) §7.2–7.3). A crash loses at most the debounce window.
- Document open: native fetches `(meta, refs, nearest snapshot ≤ HEAD,
  commits since snapshot)` and hands the bytes to the core before the `Document` is
  constructed. When HEAD is `refat` (§5) the commit walk starts at the **branch
  tip** (the redo tail loads too), the snapshot cut applies only at or below the
  head position, and consumers materialize the head state by replaying up to it.
- The store exposes a **frontier helper** returning all commits not covered by a
  frontier F ([Store.md](Store.md) §5), used for publishing pending commits as
  segments, incremental backup, and re-emission after concurrent compaction.

## 11. Integrity, corruption, migration

- Open sequence: [Store.md](Store.md) §8 (enumerate, hash-verify, union, recover the
  pending tail). Content hashes in filenames replace `application_id` sniffing and
  `integrity_check`.
- All decoders (op, snapshot, segment, baseline, pending frame, refs) MUST fail typed
  on any input: arbitrary bytes never panic and never UB (fuzz target,
  [Testing.md](Testing.md) §2).
- Damage is per-file; salvage is [Store.md](Store.md) §11.
- Downgrade policy: readers refuse codec versions/`epoch` above what they know
  (typed error naming the required version). Migration is rewrite-on-compaction,
  never in-place ([Store.md](Store.md) §10).

## 12. Export / import

- **Export**: serialize current DOM state to `.xsvg` text ([Dom.md](Dom.md) §5;
  `Pretty` mode). History, ids, branches do not leak into exports.
- **Import**: parse `.xsvg` text into a fresh document: one `Import`-origin commit
  containing the pre-order `InsertNode` stream, site 0.
- **Bundle**: an export variant that inlines `xsvg-asset://` references as data URIs
  (interchange) is an application feature over the same serializer.
