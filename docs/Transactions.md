# Transactions

**Status: normative** for mutation semantics, validation, coalescing, and the change
events every other layer consumes. Crate: `xsvg-edit`.

Every mutation goes through a transaction and lowers to the six
primitive ops of [Format.md](Format.md) §3. The DOM's `apply` is crate-gated
([Dom.md](Dom.md) §4), so there is no other write path.

## 1. The transaction lifecycle

```rust
impl Repo {   // the Document role: Dom + History + SiteClock + observers
    pub fn transact<R>(&mut self, meta: TxnMeta,
        f: impl FnOnce(&mut Txn<'_>) -> Result<R, EditError>,
    ) -> Result<(R, Option<CommitId>, ChangeSet), EditError>;
    // undo/redo/checkout apply pre-built ops (total-apply), verify the SHA-1
    // pin on arrival, and notify observers with the effective ChangeSet.
}

pub struct TxnMeta { pub label: String, pub origin: Origin,
                     pub coalesce_key: Option<u64>, pub at_ms: i64 }
pub enum Pos { First, Last, Before(NodeId), After(NodeId) }
```

An **empty transaction** (every builder call was a no-op) commits nothing and
returns `None`.

- **Eager apply**: builder calls mutate the DOM immediately. `create_element` nodes are *pending* until inserted: attribute
  writes edit the payload, which the single `InsertNode` op carries. A pending
  node never inserted leaves no op.
- **Atomic**: on `Err`, buffered ops are inverted and applied in reverse, leaving
  the document bit-identical to its pre-transaction state.
- **Commit**: op buffer + meta become a commit handed to the `CommitSink`; a `ChangeSet` (§4) goes to observers.
- **From JS**, explicit handles:
  - `begin()` opens a buffer on the document handle.
  - `txnSetAttr`/`txnSetText`/`txnRemove`/`txnMoveNode` validate + apply eagerly.
    A failed call rolls back only itself; the txn stays open.
  - `commit(label)` seals everything as one commit (empty → no commit).
  - `rollback()` inverts the applied ops bit-exactly.

  Single-txn edit methods, history travel, and delta pulls are **refused while a
  transaction is open**. Node creation inside an open txn (create/insert) is not
  yet available.

### Builder surface (lowers to primitive ops)

- `create_element`, `insert`, `move_node`, `set_attr`, `set_name`, `splice_text`.
- `insert_fragment(xml, parent, pos)`: parses, emits per-node
  `InsertNode`s.
- `remove`: emits post-order `RemoveNode`s.
- `set_text`: takes the full string and diffs to the **minimal** splice; equal
  content emits nothing.
- `wrap`, `unwrap`, `replace`, `duplicate_with_id_remap`: sequences of the six
  primitives within one transaction. `duplicate_with_id_remap` clones a subtree
  with fresh `id` *attributes* and remaps intra-subtree references.

Text and attribute values reject characters XML 1.0 cannot carry even as char
refs (controls beyond TAB/LF/CR, surrogates, U+FFFE/FFFF) with `InvalidChar`.

## 2. Validation: build-time strict, apply-time total

- **Build-time (Txn builder)**: errors surface at the call site.
  - the parent must be an element, attached or created in this txn;
  - a move must not create a cycle;
  - the root element cannot be removed/moved;
  - text/comment/PI nodes take no children;
  - QNames must be well-formed;
  - splice offsets must fall on char boundaries.

  *Schema* validity (`x:li` outside `x:list`) is **not** enforced.
- **Apply-time (replay/merge path)**: **total**, per the degradation table in
  [Format.md](Format.md) §9.2.

## 3. Granularity policy: commits are completed actions

- **Pointer gestures (drag, resize, marquee)**: **one open transaction**, rendered
  live by the gesture lane ([Rendering.md](Rendering.md) §6) and committed
  **once, on release**. The keyless commit is flushed immediately under the
  hybrid persistence policy. A crash mid-gesture loses only the incomplete
  gesture.
- **Typing**: one commit **per keystroke**. Consecutive keystroke commits share a
  `CoalesceKey` and form one **undo group** ([History.md](History.md) §1). Any
  tool emitting rapid *completed* micro-actions does the same.
- Ops, commits, and keys do not record which policy produced them.

Peephole merges within a transaction:

- adjacent-offset `SpliceText` fusion;
- **same-`(node, attr)` `SetAttr` fusion** (`first.old → latest.new`, dropped
  when they agree).

## 4. ChangeSet: what observers see

```rust
pub struct ChangeSet {
    pub changes: Vec<(NodeId, NodeChange)>, // net per-node effect; facets combine:
                                            // added/removed/moved/renamed/text_changed + attrs_changed[]
    pub dirty_top_level: Vec<NodeId>,       // fragment units needing re-emit (post-state)
    pub structure_dirty: bool,              // root/doc-level effect → renderer full path
}
pub trait DocObserver { fn on_change(&mut self, cs: &ChangeSet); } // impl'd by FnMut too
```

- `changes` is computed from the op buffer at commit, never by diffing trees.
  Repeated writes to one attribute give one attrs_changed entry; a node added
  and removed in the same transaction gives none.
- `dirty_top_level` maps each changed node to its top-level ancestor
  ([Dom.md](Dom.md) §3). Baked-ref dependents are resolved by the render layer
  ([Rendering.md](Rendering.md) §3), not here.
- Events fire on commit and on replay, never mid-transaction.

## 5. Facades

Typed accessors ([Dom.md](Dom.md) §6) take `&mut Txn` for writes. They generate
plain ops; the op layer never learns the vocabulary.
