//! Retained XML DOM for xsvg documents.
//!
//! Normative design: `docs/Dom.md`. M1 scope: identity + arena tree + raw
//! mutators (write path is `xsvg-edit` only). XML parse/serialize arrive in M4.

mod atom;
mod hash;
mod id;
pub mod refs;
mod serialize;
#[cfg(test)]
mod serialize_tests;
mod tree;

pub use atom::{Atom, Interner};
pub use hash::{hex, ContentHash};
pub use id::{NodeId, DOC_NODE};
pub use serialize::{
    serialize, serialize_fragment_shell, serialize_subtree, serialize_subtree_shell,
    serialize_with, AttrOverrides, Serialized, SubtreeProjection, WhitespaceMode,
};
pub use tree::{Attr, Dom, NodeData, NodeKey, NodeKind, QName, RawName, RawNode};

use std::sync::atomic::{AtomicU32, Ordering};

/// The mutation counter (xsvg-kit docs/Queries.md §3): moves on every
/// mutation of any `Dom` in the process — each raw mutator calls `touch`,
/// and so must anything that swaps a whole `Dom` in (a snapshot restore).
/// A host caches answers to document queries until it moves; it never says
/// WHAT changed (that is the ChangeSet), only THAT something did. A static,
/// so its address is fixed: the wasm host reads it straight from linear
/// memory, no call across the boundary. Wraps; equality is all that matters.
pub static MUTATIONS: AtomicU32 = AtomicU32::new(0);

// A layer or object hierarchy can survive a splice into an existing text node.
static ELEMENT_MUTATIONS: AtomicU32 = AtomicU32::new(0);

pub fn element_mutations() -> u32 {
    ELEMENT_MUTATIONS.load(Ordering::Relaxed)
}

fn touch_text() {
    MUTATIONS.fetch_add(1, Ordering::Relaxed);
}

/// Record an element/structure change, including a wholesale DOM replacement.
#[inline]
pub fn touch() {
    ELEMENT_MUTATIONS.fetch_add(1, Ordering::Relaxed);
    touch_text();
}

/// The counter's current value.
pub fn mutations() -> u32 {
    MUTATIONS.load(Ordering::Relaxed)
}
