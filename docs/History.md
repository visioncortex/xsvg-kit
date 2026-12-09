# History: Undo, Branches, Time Travel

**Status: normative** for user-visible history semantics. Crate: `xsvg-history`
(a pure in-memory DAG plus replay planning, with no I/O; the store follows it,
[Format.md](Format.md) §10).

History is a DAG of commits with named refs and HEAD. It versions ops, and
**nothing is ever discarded**.

## 1. Two tiers

- **Commit** = one editor transaction ([Transactions.md](Transactions.md)); the
  storage granularity.
- **Undo group** = maximal run of consecutive commits on the same branch sharing a
  `coalesce_key`; the *stepping* granularity for undo/redo.
  Groups are metadata; their commits stay individually recoverable.

### 1.1 Folding for display is chrome's (2026-11-17)

History is
never rewritten for display; a history panel folds the log itself, using:

- `created_at` (wall-clock, unix millis) on every commit made through the
  editor. It is display-only: never part of an id, a hash or replay.
- `log()`, which returns it as `at` beside `label` and `coalesce`. `at` is 0
  where no time is known.

Which commits fold together, and within what time window, is app policy.

## 2. Undo / redo / fork

### 2.1 Within a branch

- **Undo** = move HEAD back one undo group along the first-parent chain, applying the
  group's ops **inverted, in reverse order**.
- **Redo** = the opposite walk forward, possible while HEAD is behind the
  branch tip and no new edit has intervened.
- The undo position **survives save/reopen** as `refat:<id>:<name>`
  ([Format.md](Format.md) §5), keeping the branch association and the redo
  tail. Undo past the first commit is a legal position (the empty document,
  `refat::<name>`); rendering is total over it
  ([Rendering.md](Rendering.md) §5.0).

### 2.2 Edit after undo = fork (the git bonus)

When a new transaction commits while HEAD ≠ branch tip:

1. The old tip is preserved under an auto ref `auto/<short-id>`, which the user
   can promote or rename. It is pruned only explicitly.
2. The current branch ref moves to the new commit, whose `parent` is HEAD's commit.

### 2.3 Branch primitives

- `branch(name, at)`.
- `checkout(ref_or_commit)`. Detached HEAD is allowed; an edit in detached
  state forks per §2.2 with the new branch unnamed.
- `tag(name, at)`.
- `log(ref)`: a first-parent walk with labels/origins/groups.
- `diff(a, b)`: the op streams between two commits. For a state-level diff,
  materialize both.

**Merge is deferred**; the planned form is `commit_parents` +
canonical-linearization replay ([Format.md](Format.md) §9).

## 3. Time travel mechanics

State at commit C ≡ replay root→C ([Format.md](Format.md) §4). Checkout picks the
cheaper of:

- **Inverse walk** from the current state: inverted ops backward, or forward
  ops toward a descendant. Cost O(op distance).
- **Snapshot + replay**: nearest snapshot ≤ C on C's ancestry, then forward ops.
  Cost is bounded by the store's snapshot cadence (~500 ops).

Both go through `apply_replay`, which emits `ChangeSet`s, so history
travel renders through the same incremental pipeline as editing
([Rendering.md](Rendering.md)).

Replay is deterministic: stable ids + sibling anchors + total apply ⇒ the same
commit set reproduces the same tree (property-tested,
[Testing.md](Testing.md) §3).

Every commit records the SHA-1 content hash of the state it produced
([Format.md](Format.md) §4.1). Every checkout/undo/redo compares the
materialized state against the target commit's pin and fails loudly on mismatch.

## 4. Snapshot policy

The history layer owns the policy and the store executes it: request a snapshot
when `ops_since_snapshot > ~500` or on idle. Snapshots are disposable
([Format.md](Format.md) §6); the materializer never *requires* one.

## 5. Boundary with the store

`xsvg-history` holds the DAG, refs, HEAD and undo groups, and produces:

- `PersistBatch`es for the write-behind bridge;
- replay plans (op ranges) that the `Document` executes.

On open, history is
reconstructed from `(refs, head, commits-since-snapshot)`; full op history is
hydrated lazily, by commit range, when a deep checkout demands it.
