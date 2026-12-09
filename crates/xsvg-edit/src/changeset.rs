//! ChangeSets — what observers (the render layer, above all) see per commit
//! and per replay step. `docs/Transactions.md` §4.
//!
//! Computed from the op buffer, never by tree diffing: a 40-splice drag
//! transaction collapses to one `text_changed` entry.

use std::collections::HashMap;

use xsvg_dom::{Dom, NodeId, RawName, DOC_NODE};

use crate::op::Op;

/// Net per-node effect of a transaction (facets can combine: a node can be
/// moved AND recolored in one transaction).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct NodeChange {
    pub added: bool,
    pub removed: bool,
    pub moved: bool,
    pub renamed: bool,
    pub text_changed: bool,
    pub attrs_changed: Vec<RawName>,
}

#[derive(Clone, Debug, Default)]
pub struct ChangeSet {
    /// Net effects, one entry per touched node. A node both added and removed
    /// within the transaction nets out to no entry.
    pub changes: Vec<(NodeId, NodeChange)>,
    /// Fragment units (direct element children of the root element, resolved
    /// against the post-transaction document) needing re-emit. Deduped,
    /// document-order not guaranteed.
    pub dirty_top_level: Vec<NodeId>,
    /// A change hit the root element itself, the document level, or a node
    /// whose fragment can no longer be resolved — the renderer takes its
    /// full-recompile/rootOpenTag path (`docs/Rendering.md` §3).
    pub structure_dirty: bool,
    /// The parents an insert, remove or move touched, deduped, as they were
    /// recorded (some may be gone). A removed node cannot be located in the
    /// post-state; its parent can, so a renderer finer than the top level
    /// (units, `docs/Rendering.md` §3) finds the unit it left.
    pub parents: Vec<NodeId>,
}

impl ChangeSet {
    pub fn is_empty(&self) -> bool {
        self.changes.is_empty() && self.dirty_top_level.is_empty() && !self.structure_dirty
    }

    /// Net effects of `ops` (in application order), resolved against the
    /// post-application document.
    pub fn from_ops(dom_after: &Dom, ops: &[Op]) -> Self {
        let mut acc: HashMap<NodeId, NodeChange> = HashMap::new();
        let mut affected_parents: Vec<NodeId> = Vec::new();

        for op in ops {
            let entry = acc.entry(op.target()).or_default();
            match op {
                Op::InsertNode { parent, .. } => {
                    entry.added = true;
                    affected_parents.push(*parent);
                }
                Op::RemoveNode { parent, .. } => {
                    entry.removed = true;
                    affected_parents.push(*parent);
                }
                Op::MoveNode { from, to, .. } => {
                    entry.moved = true;
                    affected_parents.push(from.parent);
                    affected_parents.push(to.parent);
                }
                Op::SetName { .. } => entry.renamed = true,
                Op::SetAttr { name, .. } => {
                    if !entry.attrs_changed.contains(name) {
                        entry.attrs_changed.push(name.clone());
                    }
                }
                Op::SpliceText { .. } => entry.text_changed = true,
            }
        }

        // Net out add+remove churn (a pasted-then-deleted subtree is nothing).
        let mut changes: Vec<(NodeId, NodeChange)> = acc
            .into_iter()
            .filter(|(_, c)| !(c.added && c.removed))
            .collect();
        changes.sort_by(|a, b| a.0.lamport_cmp(b.0));

        // Fragment mapping: every touched node and every touched parent maps to
        // its top-level ancestor in the post-state; unresolvable (node gone and
        // parent gone too) or root/doc-level effects flip structure_dirty.
        let mut parents: Vec<NodeId> = Vec::new();
        for p in &affected_parents {
            if !parents.contains(p) {
                parents.push(*p);
            }
        }
        let mut cs = ChangeSet {
            changes,
            dirty_top_level: Vec::new(),
            structure_dirty: false,
            parents,
        };
        let root = dom_after
            .children(DOC_NODE)
            .into_iter()
            .find(|&c| dom_after.is_element(c));
        let candidates: Vec<NodeId> = cs
            .changes
            .iter()
            .map(|(id, _)| *id)
            .chain(affected_parents)
            .collect();
        for id in candidates {
            match top_level_of(dom_after, root, id) {
                Resolution::Fragment(tl) => {
                    if !cs.dirty_top_level.contains(&tl) {
                        cs.dirty_top_level.push(tl);
                    }
                }
                Resolution::Structure => cs.structure_dirty = true,
                Resolution::Gone => {
                    // the node vanished; its recorded parent (also in
                    // `candidates`) covers the fragment — nothing to do here
                }
            }
        }
        cs
    }
}

enum Resolution {
    Fragment(NodeId),
    Structure,
    Gone,
}

fn top_level_of(dom: &Dom, root: Option<NodeId>, id: NodeId) -> Resolution {
    let Some(root) = root else {
        return Resolution::Structure;
    };
    if !dom.exists(id) {
        return Resolution::Gone;
    }
    if id == DOC_NODE || id == root {
        return Resolution::Structure;
    }
    let mut cur = id;
    loop {
        match dom.parent_of(cur) {
            Some(p) if p == root => return Resolution::Fragment(cur),
            Some(DOC_NODE) => return Resolution::Structure, // prolog sibling of root
            Some(p) => cur = p,
            None => return Resolution::Gone, // detached
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::apply::apply;
    use crate::op::{Anchor, Op};
    use xsvg_dom::RawNode;

    fn nid(seq: u32) -> NodeId {
        NodeId::new(1, seq)
    }

    /// doc → svg(1) → { g(2) → rect(3), g(4) }
    fn base() -> Dom {
        let mut d = Dom::new();
        let ins = |d: &mut Dom, seq: u32, parent: NodeId, prev: Option<NodeId>| {
            apply(
                d,
                &Op::InsertNode {
                    id: nid(seq),
                    parent,
                    prev,
                    payload: RawNode::Element {
                        name: RawName::local("g"),
                        attrs: vec![],
                    },
                },
            );
        };
        ins(&mut d, 1, DOC_NODE, None);
        ins(&mut d, 2, nid(1), None);
        ins(&mut d, 3, nid(2), None);
        ins(&mut d, 4, nid(1), Some(nid(2)));
        d
    }

    #[test]
    fn move_dirties_both_fragments() {
        let mut d = base();
        let op = Op::MoveNode {
            id: nid(3),
            from: Anchor {
                parent: nid(2),
                prev: None,
            },
            to: Anchor {
                parent: nid(4),
                prev: None,
            },
        };
        apply(&mut d, &op);
        let cs = ChangeSet::from_ops(&d, &[op]);
        assert!(cs.changes[0].1.moved);
        let mut dirty = cs.dirty_top_level.clone();
        dirty.sort();
        assert_eq!(
            dirty,
            vec![nid(2), nid(4)],
            "source and destination fragments"
        );
        assert!(!cs.structure_dirty);
    }

    #[test]
    fn remove_dirties_the_parent_fragment() {
        let mut d = base();
        let op = Op::RemoveNode {
            id: nid(3),
            parent: nid(2),
            prev: None,
            payload: RawNode::Element {
                name: RawName::local("g"),
                attrs: vec![],
            },
        };
        apply(&mut d, &op);
        let cs = ChangeSet::from_ops(&d, &[op]);
        assert!(cs.changes[0].1.removed);
        assert_eq!(cs.dirty_top_level, vec![nid(2)]);
    }

    #[test]
    fn add_then_remove_nets_to_nothing() {
        let mut d = base();
        let ins = Op::InsertNode {
            id: nid(9),
            parent: nid(2),
            prev: None,
            payload: RawNode::Text("x".into()),
        };
        let rm = Op::RemoveNode {
            id: nid(9),
            parent: nid(2),
            prev: None,
            payload: RawNode::Text("x".into()),
        };
        apply(&mut d, &ins);
        apply(&mut d, &rm);
        let cs = ChangeSet::from_ops(&d, &[ins, rm]);
        assert!(cs.changes.is_empty(), "churn nets out");
        assert_eq!(
            cs.dirty_top_level,
            vec![nid(2)],
            "…but the fragment still repaints"
        );
    }

    #[test]
    fn root_and_doc_level_effects_are_structural() {
        let mut d = base();
        let root_attr = Op::SetAttr {
            id: nid(1),
            name: RawName::local("viewBox"),
            new: Some("0 0 1 1".into()),
            old: None,
        };
        apply(&mut d, &root_attr);
        let cs = ChangeSet::from_ops(&d, &[root_attr]);
        assert!(cs.structure_dirty);
        assert!(cs.dirty_top_level.is_empty());

        // prolog comment (sibling of root, under DOC)
        let prolog = Op::InsertNode {
            id: nid(10),
            parent: DOC_NODE,
            prev: None,
            payload: RawNode::Comment("c".into()),
        };
        apply(&mut d, &prolog);
        let cs = ChangeSet::from_ops(&d, &[prolog]);
        assert!(cs.structure_dirty);
    }

    #[test]
    fn text_and_rename_facets() {
        let mut d = base();
        let t = Op::InsertNode {
            id: nid(9),
            parent: nid(4),
            prev: None,
            payload: RawNode::Text("hi".into()),
        };
        apply(&mut d, &t);
        let splice = Op::SpliceText {
            id: nid(9),
            at: 0,
            removed: "h".into(),
            inserted: "H".into(),
        };
        let rename = Op::SetName {
            id: nid(4),
            new: RawName::local("rect"),
            old: RawName::local("g"),
        };
        apply(&mut d, &splice);
        apply(&mut d, &rename);
        let cs = ChangeSet::from_ops(&d, &[splice, rename]);
        let text_change = cs.changes.iter().find(|(id, _)| *id == nid(9)).unwrap();
        assert!(text_change.1.text_changed);
        let renamed = cs.changes.iter().find(|(id, _)| *id == nid(4)).unwrap();
        assert!(renamed.1.renamed);
        assert_eq!(cs.dirty_top_level, vec![nid(4)]);
    }
}
