//! The arena tree — `docs/Dom.md` §1.
//!
//! Doubly-linked parent/sibling/child links over a slotmap arena; O(1) structural
//! ops. The mutators in the [`raw`] section are the **only** write path and exist
//! solely for `xsvg-edit`'s op application — nothing else may call them
//! (`docs/Dom.md` §4; enforcement is by convention + `#[doc(hidden)]`).

use std::collections::HashMap;
use std::hash::{Hash, Hasher};

use serde::{Deserialize, Serialize};
use slotmap::{new_key_type, SecondaryMap, SlotMap};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::OnceLock;

// A cloned snapshot keeps its stamps. Edits to divergent copies must never
// get identical stamps merely because they are the same number of edits old.
fn next_revision() -> u64 {
    static CLOCK: AtomicU64 = AtomicU64::new(1);
    CLOCK.fetch_add(1, Ordering::Relaxed)
}

use crate::ContentHash;

use crate::atom::{Atom, Interner};
use crate::id::{NodeId, DOC_NODE};

new_key_type! {
    /// Ephemeral per-process handle. Never crosses a durable or wasm boundary.
    pub struct NodeKey;
}

/// Interned qualified name. Namespace resolution arrives with XML parsing (M4);
/// until then `ns` is always `None`.
#[derive(Copy, Clone, PartialEq, Eq, Debug)]
pub struct QName {
    pub ns: Option<Atom>,
    pub prefix: Option<Atom>,
    pub local: Atom,
}

#[derive(Clone, PartialEq, Eq, Debug)]
pub struct Attr {
    pub name: QName,
    pub value: String,
}

/// String form of a qualified name — the boundary/serde representation
/// (`docs/Format.md` §3: ops carry strings, never atoms).
#[derive(Clone, PartialEq, Eq, Hash, Debug, Serialize, Deserialize)]
#[cfg_attr(feature = "fuzzing", derive(arbitrary::Arbitrary))]
pub struct RawName {
    pub prefix: Option<String>,
    pub local: String,
}

impl RawName {
    pub fn local(s: &str) -> Self {
        Self {
            prefix: None,
            local: s.into(),
        }
    }
    pub fn prefixed(prefix: &str, local: &str) -> Self {
        Self {
            prefix: Some(prefix.into()),
            local: local.into(),
        }
    }
}

/// String form of one node — the op payload shape (`docs/Format.md` §3:
/// exactly one node, no subtree).
#[derive(Clone, PartialEq, Eq, Debug, Serialize, Deserialize)]
#[cfg_attr(feature = "fuzzing", derive(arbitrary::Arbitrary))]
pub enum RawNode {
    Element {
        name: RawName,
        attrs: Vec<(RawName, String)>,
    },
    Text(String),
    Comment(String),
    Pi {
        target: String,
        data: String,
    },
}

#[derive(Debug, Clone)]
pub enum NodeKind {
    /// The synthetic document node (`docs/Dom.md` §1.1): id [`DOC_NODE`], always
    /// exists, holds the prolog and the root element as children.
    Document,
    Element {
        name: QName,
        attrs: Vec<Attr>,
    },
    Text(String),
    Comment(String),
    Pi {
        target: String,
        data: String,
    },
}

#[derive(Debug, Clone)]
pub struct NodeData {
    pub id: NodeId,
    pub parent: Option<NodeKey>,
    pub prev: Option<NodeKey>,
    pub next: Option<NodeKey>,
    pub first_child: Option<NodeKey>,
    pub last_child: Option<NodeKey>,
    pub kind: NodeKind,
}

/// `Clone` is deliberate: an in-memory snapshot is a `Dom` clone
/// (`docs/History.md` §4); the durable snapshot codec arrives with the store.
#[derive(Clone)]
pub struct Dom {
    nodes: SlotMap<NodeKey, NodeData>,
    hashes: SecondaryMap<NodeKey, OnceLock<ContentHash>>,
    by_id: HashMap<NodeId, NodeKey>,
    doc: NodeKey,
    interner: Interner,
    structure_revision: u64,
    attribute_revisions: HashMap<(Option<Atom>, Atom), u64>,
}

impl Default for Dom {
    fn default() -> Self {
        Self::new()
    }
}

impl Dom {
    /// An empty document: just the document node.
    pub fn new() -> Self {
        crate::touch();
        let mut nodes = SlotMap::with_key();
        let doc = nodes.insert(NodeData {
            id: DOC_NODE,
            parent: None,
            prev: None,
            next: None,
            first_child: None,
            last_child: None,
            kind: NodeKind::Document,
        });
        let mut by_id = HashMap::new();
        by_id.insert(DOC_NODE, doc);
        let mut hashes = SecondaryMap::new();
        hashes.insert(doc, OnceLock::new());
        Self {
            hashes,
            nodes,
            by_id,
            doc,
            interner: Interner::default(),
            structure_revision: next_revision(),
            attribute_revisions: HashMap::new(),
        }
    }

    // ------------------------------------------------------------------ reads

    /// Revision for queries that depend on the element hierarchy and a set of
    /// qualified attribute names. Includes pending edits. Text is independent.
    pub fn hierarchy_revision(&self, attributes: &str) -> u64 {
        attributes
            .split_ascii_whitespace()
            .filter_map(|name| {
                let (prefix, local) = match name.split_once(':') {
                    Some((p, n)) => (Some(self.interner.get(p)?), n),
                    None => (None, name),
                };
                self.attribute_revisions
                    .get(&(prefix, self.interner.get(local)?))
                    .copied()
            })
            .fold(self.structure_revision, u64::max)
    }

    pub fn doc_node(&self) -> NodeId {
        DOC_NODE
    }

    pub fn exists(&self, id: NodeId) -> bool {
        self.by_id.contains_key(&id)
    }

    pub fn is_element(&self, id: NodeId) -> bool {
        matches!(self.kind(id), Some(NodeKind::Element { .. }))
    }

    /// May this node take children? (document node or element)
    pub fn is_container(&self, id: NodeId) -> bool {
        matches!(
            self.kind(id),
            Some(NodeKind::Document | NodeKind::Element { .. })
        )
    }

    pub fn is_text(&self, id: NodeId) -> bool {
        matches!(self.kind(id), Some(NodeKind::Text(_)))
    }

    fn key(&self, id: NodeId) -> Option<NodeKey> {
        self.by_id.get(&id).copied()
    }

    /// Borrow a node payload without cloning its name, attributes or text.
    pub fn kind(&self, id: NodeId) -> Option<&NodeKind> {
        self.key(id).map(|k| &self.nodes[k].kind)
    }

    pub fn parent_of(&self, id: NodeId) -> Option<NodeId> {
        let k = self.key(id)?;
        self.nodes[k].parent.map(|p| self.nodes[p].id)
    }

    /// `ancestor` is `node` itself or a strict ancestor of it.
    pub fn is_self_or_ancestor(&self, ancestor: NodeId, node: NodeId) -> bool {
        let mut cur = Some(node);
        while let Some(id) = cur {
            if id == ancestor {
                return true;
            }
            cur = self.parent_of(id);
        }
        false
    }

    pub fn resolve_atom(&self, atom: Atom) -> &str {
        self.interner.resolve(atom)
    }

    pub fn child_ids(&self, id: NodeId) -> impl Iterator<Item = NodeId> + '_ {
        let first = self.key(id).and_then(|k| self.nodes[k].first_child);
        std::iter::successors(first, |&k| self.nodes[k].next).map(|k| self.nodes[k].id)
    }

    pub fn children(&self, id: NodeId) -> Vec<NodeId> {
        self.child_ids(id).collect()
    }

    pub fn text_of(&self, id: NodeId) -> Option<&str> {
        match self.kind(id)? {
            NodeKind::Text(s) => Some(s),
            _ => None,
        }
    }

    /// Attached elements with this qualified name, in document order. A name
    /// never interned by this document rules out matches without walking it.
    pub fn elements_by_name(&self, qualified: &str) -> Vec<NodeId> {
        let (prefix, local) = match qualified.split_once(':') {
            Some((p, n)) => {
                let Some(prefix) = self.interner.get(p) else {
                    return Vec::new();
                };
                (Some(prefix), n)
            }
            None => (None, qualified),
        };
        let Some(local) = self.interner.get(local) else {
            return Vec::new();
        };
        let mut matches = Vec::new();
        let mut stack = vec![self.doc];
        while let Some(k) = stack.pop() {
            let node = &self.nodes[k];
            if matches!(&node.kind, NodeKind::Element { name, .. } if name.local == local && name.prefix == prefix)
            {
                matches.push(node.id);
            }
            let mut child = node.last_child;
            while let Some(key) = child {
                stack.push(key);
                child = self.nodes[key].prev;
            }
        }
        matches
    }

    pub fn name_of(&self, id: NodeId) -> Option<RawName> {
        match self.kind(id)? {
            NodeKind::Element { name, .. } => Some(self.raw_name(name)),
            _ => None,
        }
    }

    pub fn attr(&self, id: NodeId, name: &RawName) -> Option<&str> {
        match self.kind(id)? {
            NodeKind::Element { attrs, .. } => attrs
                .iter()
                .find(|a| self.qname_matches(&a.name, name))
                .map(|a| a.value.as_str()),
            _ => None,
        }
    }

    pub fn attrs_of(&self, id: NodeId) -> Vec<(RawName, String)> {
        match self.kind(id) {
            Some(NodeKind::Element { attrs, .. }) => attrs
                .iter()
                .map(|a| (self.raw_name(&a.name), a.value.clone()))
                .collect(),
            _ => Vec::new(),
        }
    }

    pub fn node_count(&self) -> usize {
        self.nodes.len()
    }

    /// First element in document order whose `id` attribute equals `value` —
    /// mirrors the compiler's `resolve_ref` rule (first in document order wins,
    /// including under moves; `docs/Dom.md` §1.1). Document-order scan; an
    /// index can replace it if profiling ever demands.
    pub fn attr_id(&self, value: &str) -> Option<NodeId> {
        let id_name = RawName::local("id");
        let mut stack = vec![crate::id::DOC_NODE];
        // depth-first, children pushed reversed = document order
        while let Some(n) = stack.pop() {
            if self.attr(n, &id_name) == Some(value) {
                return Some(n);
            }
            let mut kids = self.children(n);
            kids.reverse();
            stack.extend(kids);
        }
        None
    }

    /// The node's content as an op payload (`None` for the document node).
    /// Feeds the snapshot codec: a snapshot is the pre-order `InsertNode`
    /// record stream (`docs/Format.md` §6).
    pub fn payload_of(&self, id: NodeId) -> Option<RawNode> {
        match self.kind(id)? {
            NodeKind::Document => None,
            NodeKind::Element { name, attrs } => Some(RawNode::Element {
                name: self.raw_name(name),
                attrs: attrs
                    .iter()
                    .map(|a| (self.raw_name(&a.name), a.value.clone()))
                    .collect(),
            }),
            NodeKind::Text(s) => Some(RawNode::Text(s.clone())),
            NodeKind::Comment(s) => Some(RawNode::Comment(s.clone())),
            NodeKind::Pi { target, data } => Some(RawNode::Pi {
                target: target.clone(),
                data: data.clone(),
            }),
        }
    }

    fn raw_name(&self, q: &QName) -> RawName {
        RawName {
            prefix: q.prefix.map(|p| self.interner.resolve(p).to_owned()),
            local: self.interner.resolve(q.local).to_owned(),
        }
    }

    fn qname_matches(&self, q: &QName, raw: &RawName) -> bool {
        self.interner.resolve(q.local) == raw.local
            && match (q.prefix, &raw.prefix) {
                (None, None) => true,
                (Some(a), Some(b)) => self.interner.resolve(a) == b,
                _ => false,
            }
    }

    /// Deterministic in-process structural hash: pre-order walk over kinds, names,
    /// attrs (in order), text, and (optionally) ids. Test/verification aid — not a
    /// durable format.
    pub fn structural_hash(&self, include_ids: bool) -> u64 {
        let mut h = std::collections::hash_map::DefaultHasher::new();
        self.hash_node(self.doc, include_ids, &mut h);
        h.finish()
    }

    fn hash_node(&self, k: NodeKey, include_ids: bool, h: &mut impl Hasher) {
        let n = &self.nodes[k];
        if include_ids {
            n.id.pack().hash(h);
        }
        match &n.kind {
            NodeKind::Document => 0u8.hash(h),
            NodeKind::Element { name, attrs } => {
                1u8.hash(h);
                self.raw_name(name).hash(h);
                for a in attrs {
                    self.raw_name(&a.name).hash(h);
                    a.value.hash(h);
                }
            }
            NodeKind::Text(s) => {
                2u8.hash(h);
                s.hash(h);
            }
            NodeKind::Comment(s) => {
                3u8.hash(h);
                s.hash(h);
            }
            NodeKind::Pi { target, data } => {
                4u8.hash(h);
                target.hash(h);
                data.hash(h);
            }
        }
        0xffu8.hash(h); // children delimiter
        let mut cur = n.first_child;
        while let Some(c) = cur {
            self.hash_node(c, include_ids, h);
            cur = self.nodes[c].next;
        }
        0xfeu8.hash(h);
    }

    // ------------------------------------------------------- raw mutators (edit-only)

    pub(crate) fn state_digest(&self, id: NodeId) -> &OnceLock<ContentHash> {
        &self.hashes[self.by_id[&id]]
    }

    // A populated ancestor implies that every descendant has a digest.
    // Stop at the first already-dirty node, including during bulk import.
    fn invalidate_digest(&mut self, mut k: NodeKey) {
        while self.hashes[k].take().is_some() {
            let Some(parent) = self.nodes[k].parent else {
                break;
            };
            k = parent;
        }
    }

    /// Create a detached node. Returns `false` (no-op) if the id already exists.
    /// **Write path is `xsvg-edit` only** (`docs/Dom.md` §4).
    #[doc(hidden)]
    pub fn raw_create(&mut self, id: NodeId, payload: &RawNode) -> bool {
        crate::touch();
        if self.by_id.contains_key(&id) {
            return false;
        }
        let kind = self.kind_from_raw(payload);
        let k = self.nodes.insert(NodeData {
            id,
            parent: None,
            prev: None,
            next: None,
            first_child: None,
            last_child: None,
            kind,
        });
        self.hashes.insert(k, OnceLock::new());
        self.by_id.insert(id, k);
        true
    }

    fn kind_from_raw(&mut self, payload: &RawNode) -> NodeKind {
        match payload {
            RawNode::Element { name, attrs } => NodeKind::Element {
                name: self.intern_name(name),
                attrs: attrs
                    .iter()
                    .map(|(n, v)| Attr {
                        name: self.intern_name(n),
                        value: v.clone(),
                    })
                    .collect(),
            },
            RawNode::Text(s) => NodeKind::Text(s.clone()),
            RawNode::Comment(s) => NodeKind::Comment(s.clone()),
            RawNode::Pi { target, data } => NodeKind::Pi {
                target: target.clone(),
                data: data.clone(),
            },
        }
    }

    fn intern_name(&mut self, raw: &RawName) -> QName {
        QName {
            ns: None,
            prefix: raw.prefix.as_deref().map(|p| self.interner.intern(p)),
            local: self.interner.intern(&raw.local),
        }
    }

    /// Attach a detached node under `parent` after sibling `prev` (`None` = first).
    /// Caller has validated: node exists & detached, parent is a container,
    /// `prev` (if given) is a child of `parent`.
    #[doc(hidden)]
    pub fn raw_attach(&mut self, id: NodeId, parent: NodeId, prev: Option<NodeId>) {
        crate::touch();
        let k = self.key(id).expect("attach: node");
        let pk = self.key(parent).expect("attach: parent");
        debug_assert!(
            self.nodes[k].parent.is_none(),
            "attach: node must be detached"
        );
        let prev_k = prev.map(|p| self.key(p).expect("attach: prev"));
        let next_k = match prev_k {
            Some(p) => {
                debug_assert_eq!(self.nodes[p].parent, Some(pk), "attach: prev under parent");
                self.nodes[p].next
            }
            None => self.nodes[pk].first_child,
        };
        if self.is_element(id) {
            self.structure_revision = next_revision();
        }
        self.invalidate_digest(pk);
        self.nodes[k].parent = Some(pk);
        self.nodes[k].prev = prev_k;
        self.nodes[k].next = next_k;
        match prev_k {
            Some(p) => self.nodes[p].next = Some(k),
            None => self.nodes[pk].first_child = Some(k),
        }
        match next_k {
            Some(n) => self.nodes[n].prev = Some(k),
            None => self.nodes[pk].last_child = Some(k),
        }
    }

    /// Unlink from its parent (node survives, detached).
    #[doc(hidden)]
    pub fn raw_detach(&mut self, id: NodeId) {
        crate::touch();
        let k = self.key(id).expect("detach: node");
        let Some(pk) = self.nodes[k].parent else {
            return;
        };
        if self.is_element(id) {
            self.structure_revision = next_revision();
        }
        self.invalidate_digest(pk);
        let (prev, next) = (self.nodes[k].prev, self.nodes[k].next);
        match prev {
            Some(p) => self.nodes[p].next = next,
            None => self.nodes[pk].first_child = next,
        }
        match next {
            Some(n) => self.nodes[n].prev = prev,
            None => self.nodes[pk].last_child = prev,
        }
        let n = &mut self.nodes[k];
        n.parent = None;
        n.prev = None;
        n.next = None;
    }

    /// Detach `id` and drop it **and its remaining subtree** from the arena
    /// (`docs/Format.md` §9.2: RemoveNode removes the remaining subtree; in
    /// validated single-user streams the node is already childless).
    #[doc(hidden)]
    pub fn raw_remove_subtree(&mut self, id: NodeId) {
        crate::touch();
        self.raw_detach(id);
        let root = self.key(id).expect("remove: node");
        let mut stack = vec![root];
        let mut order = Vec::new();
        while let Some(k) = stack.pop() {
            order.push(k);
            let mut cur = self.nodes[k].first_child;
            while let Some(c) = cur {
                stack.push(c);
                cur = self.nodes[c].next;
            }
        }
        for k in order {
            let nid = self.nodes[k].id;
            self.by_id.remove(&nid);
            self.nodes.remove(k);
            self.hashes.remove(k);
        }
    }

    #[doc(hidden)]
    pub fn raw_set_name(&mut self, id: NodeId, new: &RawName) {
        crate::touch();
        let q = self.intern_name(new);
        let k = self.key(id).expect("set_name: node");
        self.invalidate_digest(k);
        if let NodeKind::Element { name, .. } = &mut self.nodes[k].kind {
            *name = q;
            self.structure_revision = next_revision();
        }
    }

    /// Set (`Some`) or remove (`None`) an attribute. Setting an existing attribute
    /// preserves its position; a new attribute appends (`docs/Dom.md` §1.2).
    #[doc(hidden)]
    pub fn raw_set_attr(&mut self, id: NodeId, name: &RawName, value: Option<&str>) {
        crate::touch();
        // Two-phase to satisfy the borrow checker: find, then mutate.
        let k = self.key(id).expect("set_attr: node");
        let idx = match &self.nodes[k].kind {
            NodeKind::Element { attrs, .. } => {
                attrs.iter().position(|a| self.qname_matches(&a.name, name))
            }
            _ => return,
        };
        if idx.is_none() && value.is_none() {
            return;
        }
        let q = self.intern_name(name);
        self.attribute_revisions
            .insert((q.prefix, q.local), next_revision());
        self.invalidate_digest(k);
        match (idx, value) {
            (Some(i), Some(v)) => {
                if let NodeKind::Element { attrs, .. } = &mut self.nodes[k].kind {
                    attrs[i].value = v.to_owned();
                }
            }
            (Some(i), None) => {
                if let NodeKind::Element { attrs, .. } = &mut self.nodes[k].kind {
                    attrs.remove(i);
                }
            }
            (None, Some(v)) => {
                if let NodeKind::Element { attrs, .. } = &mut self.nodes[k].kind {
                    attrs.push(Attr {
                        name: q,
                        value: v.to_owned(),
                    });
                }
            }
            (None, None) => {}
        }
    }

    /// Byte-splice text with the clamping rules of `docs/Format.md` §9.2:
    /// `start` and `end = start + remove_len` clamp to the nearest char boundary
    /// at or below, within bounds. Returns what was actually removed.
    #[doc(hidden)]
    pub fn raw_splice_text(
        &mut self,
        id: NodeId,
        at: usize,
        remove_len: usize,
        insert: &str,
    ) -> String {
        crate::touch_text();
        let k = self.key(id).expect("splice: node");
        self.invalidate_digest(k);
        let NodeKind::Text(s) = &mut self.nodes[k].kind else {
            return String::new();
        };
        let start = clamp_boundary(s, at);
        let end = clamp_boundary(s, start.saturating_add(remove_len));
        let removed = s[start..end].to_owned();
        s.replace_range(start..end, insert);
        removed
    }
}

/// Largest char boundary `<= min(i, s.len())`.
fn clamp_boundary(s: &str, i: usize) -> usize {
    let mut i = i.min(s.len());
    while !s.is_char_boundary(i) {
        i -= 1;
    }
    i
}

#[cfg(test)]
mod tests {
    use super::*;

    fn elem(name: &str) -> RawNode {
        RawNode::Element {
            name: RawName::local(name),
            attrs: vec![],
        }
    }

    fn id(seq: u32) -> NodeId {
        NodeId::new(1, seq)
    }

    #[test]
    fn build_and_link() {
        let mut d = Dom::new();
        assert!(d.raw_create(id(1), &elem("svg")));
        d.raw_attach(id(1), DOC_NODE, None);
        assert!(d.raw_create(id(2), &elem("rect")));
        d.raw_attach(id(2), id(1), None);
        assert!(d.raw_create(id(3), &elem("circle")));
        d.raw_attach(id(3), id(1), Some(id(2)));
        assert!(d.raw_create(id(4), &elem("path")));
        d.raw_attach(id(4), id(1), None); // first
        assert_eq!(d.children(id(1)), vec![id(4), id(2), id(3)]);
        assert_eq!(d.parent_of(id(3)), Some(id(1)));
        assert!(d.is_self_or_ancestor(id(1), id(3)));
        assert!(!d.is_self_or_ancestor(id(3), id(1)));
    }

    #[test]
    fn duplicate_create_is_noop() {
        let mut d = Dom::new();
        assert!(d.raw_create(id(1), &elem("svg")));
        assert!(!d.raw_create(id(1), &elem("g")));
    }

    #[test]
    fn detach_and_reattach() {
        let mut d = Dom::new();
        d.raw_create(id(1), &elem("svg"));
        d.raw_attach(id(1), DOC_NODE, None);
        for s in 2..5 {
            d.raw_create(id(s), &elem("g"));
            let prev = if s == 2 { None } else { Some(id(s - 1)) };
            d.raw_attach(id(s), id(1), prev);
        }
        d.raw_detach(id(3));
        assert_eq!(d.children(id(1)), vec![id(2), id(4)]);
        d.raw_attach(id(3), id(1), Some(id(4)));
        assert_eq!(d.children(id(1)), vec![id(2), id(4), id(3)]);
    }

    #[test]
    fn remove_subtree_drops_descendants() {
        let mut d = Dom::new();
        d.raw_create(id(1), &elem("svg"));
        d.raw_attach(id(1), DOC_NODE, None);
        d.raw_create(id(2), &elem("g"));
        d.raw_attach(id(2), id(1), None);
        d.raw_create(id(3), &elem("rect"));
        d.raw_attach(id(3), id(2), None);
        d.raw_remove_subtree(id(2));
        assert!(!d.exists(id(2)));
        assert!(!d.exists(id(3)));
        assert_eq!(d.node_count(), 2); // doc + svg
    }

    #[test]
    fn hierarchy_revisions_track_only_requested_names_and_structure_across_snapshots() {
        let mut d = Dom::new();
        let revision = |d: &Dom| d.hierarchy_revision("x:layer x:label");
        d.raw_create(id(1), &elem("g"));
        let empty = revision(&d);
        d.raw_attach(id(1), DOC_NODE, None);
        let initial = revision(&d);
        assert_ne!(empty, initial);
        d.raw_set_attr(id(1), &RawName::local("label"), Some("ignored namespace"));
        d.raw_create(id(2), &RawNode::Text("hi".into()));
        d.raw_attach(id(2), id(1), None);
        d.raw_remove_subtree(id(2));
        assert_eq!(revision(&d), initial);
        let label = RawName::prefixed("x", "label");
        let mut branch = d.clone();
        d.raw_set_attr(id(1), &label, Some("A"));
        branch.raw_set_attr(id(1), &label, Some("B"));
        assert_ne!(revision(&d), revision(&branch));
        let saved = revision(&d);
        d.raw_set_attr(id(1), &label, None);
        assert_ne!(saved, revision(&d));
        let before = revision(&d);
        d.raw_set_name(id(1), &RawName::local("svg"));
        assert_ne!(revision(&d), before);
        let before = revision(&d);
        d.raw_detach(id(1));
        assert_ne!(revision(&d), before);
    }

    #[test]
    fn name_lookup_respects_prefix_document_order_and_detach() {
        let mut d = Dom::new();
        for i in 1..=3 {
            d.raw_create(id(i), &elem("boolean"));
            d.raw_attach(id(i), DOC_NODE, None);
        }
        assert!(d.elements_by_name("x:boolean").is_empty());
        for i in [1, 3] {
            d.raw_set_name(id(i), &RawName::prefixed("x", "boolean"));
        }
        assert_eq!(d.elements_by_name("x:boolean"), vec![id(3), id(1)]);
        d.raw_detach(id(3));
        assert_eq!(d.elements_by_name("x:boolean"), vec![id(1)]);
        assert_eq!(d.elements_by_name("boolean"), vec![id(2)]);
    }

    #[test]
    fn attr_position_preserved() {
        let mut d = Dom::new();
        d.raw_create(
            id(1),
            &RawNode::Element {
                name: RawName::local("rect"),
                attrs: vec![
                    (RawName::local("x"), "1".into()),
                    (RawName::local("y"), "2".into()),
                ],
            },
        );
        d.raw_attach(id(1), DOC_NODE, None);
        d.raw_set_attr(id(1), &RawName::local("x"), Some("9"));
        d.raw_set_attr(id(1), &RawName::local("fill"), Some("red"));
        let attrs = d.attrs_of(id(1));
        let names: Vec<_> = attrs.iter().map(|(n, _)| n.local.as_str()).collect();
        assert_eq!(names, vec!["x", "y", "fill"]);
        assert_eq!(d.attr(id(1), &RawName::local("x")), Some("9"));
        d.raw_set_attr(id(1), &RawName::local("y"), None);
        assert_eq!(d.attr(id(1), &RawName::local("y")), None);
    }

    #[test]
    fn splice_clamps_to_char_boundaries() {
        let mut d = Dom::new();
        d.raw_create(id(1), &RawNode::Text("aé🎈z".into())); // 1+2+4+1 bytes
        d.raw_attach(id(1), DOC_NODE, None);
        // at=2 is inside 'é' → clamps to 1; remove_len=3 → end=5 clamps to 3 ('é' removed)
        let removed = d.raw_splice_text(id(1), 2, 3, "X");
        assert_eq!(removed, "é");
        assert_eq!(d.text_of(id(1)), Some("aX🎈z"));
        // far out of bounds: start clamps to len, nothing removed, appends
        let removed = d.raw_splice_text(id(1), 999, 5, "!");
        assert_eq!(removed, "");
        assert_eq!(d.text_of(id(1)), Some("aX🎈z!"));
    }

    #[test]
    fn structural_hash_distinguishes_and_matches() {
        let build = |names: [&str; 2]| {
            let mut d = Dom::new();
            d.raw_create(id(1), &elem("svg"));
            d.raw_attach(id(1), DOC_NODE, None);
            d.raw_create(id(2), &elem(names[0]));
            d.raw_attach(id(2), id(1), None);
            d.raw_create(id(3), &elem(names[1]));
            d.raw_attach(id(3), id(1), Some(id(2)));
            d
        };
        assert_eq!(
            build(["a", "b"]).structural_hash(true),
            build(["a", "b"]).structural_hash(true)
        );
        assert_ne!(
            build(["a", "b"]).structural_hash(true),
            build(["b", "a"]).structural_hash(true)
        );
    }
}

#[cfg(test)]
mod attr_id_tests {
    use super::*;
    use crate::id::DOC_NODE;

    fn id(seq: u32) -> NodeId {
        NodeId::new(1, seq)
    }

    fn elem_with_id(idv: &str) -> RawNode {
        RawNode::Element {
            name: RawName::local("g"),
            attrs: vec![(RawName::local("id"), idv.into())],
        }
    }

    #[test]
    fn first_in_document_order_wins_including_under_moves() {
        let mut d = Dom::new();
        d.raw_create(
            id(1),
            &RawNode::Element {
                name: RawName::local("svg"),
                attrs: vec![],
            },
        );
        d.raw_attach(id(1), DOC_NODE, None);
        d.raw_create(id(2), &elem_with_id("dup"));
        d.raw_attach(id(2), id(1), None);
        d.raw_create(id(3), &elem_with_id("dup"));
        d.raw_attach(id(3), id(1), Some(id(2)));

        assert_eq!(d.attr_id("dup"), Some(id(2)), "first in document order");
        assert_eq!(d.attr_id("missing"), None);

        // move the second duplicate to the front — the winner changes,
        // mirroring the compiler's resolve_ref under restructuring
        d.raw_detach(id(3));
        d.raw_attach(id(3), id(1), None);
        assert_eq!(d.attr_id("dup"), Some(id(3)));
    }
}
