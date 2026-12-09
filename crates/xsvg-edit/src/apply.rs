//! Total apply — the convergence contract of `docs/Format.md` §9.2.
//!
//! `apply` NEVER errors: on any causally-consistent op stream it either performs
//! the op or degrades deterministically per the normative table. Build-time
//! validation (`Txn`, M5) prevents single-user streams from ever hitting the
//! degradation paths; fuzzing exercises them continuously (`op_stream_apply`).

use xsvg_dom::{Dom, NodeId, DOC_NODE};

use crate::op::Op;

/// What happened — useful for tests and (later) ChangeSet accounting.
/// Degradations are not errors; they are defined outcomes.
#[derive(Copy, Clone, PartialEq, Eq, Debug)]
pub enum Applied {
    Done,
    /// Op was a defined no-op (degradation rule or idempotent duplicate).
    Noop,
    /// Done, but the anchor fell back to first-child (`prev` missing).
    DoneAnchorFallback,
}

pub fn apply(dom: &mut Dom, op: &Op) -> Applied {
    match op {
        Op::InsertNode {
            id,
            parent,
            prev,
            payload,
        } => {
            if dom.exists(*id) {
                return Applied::Noop; // duplicate insert: idempotent
            }
            if !dom.exists(*parent) || !dom.is_container(*parent) {
                return Applied::Noop; // parent deleted / not a container
            }
            let (prev, fell_back) = resolve_prev(dom, *parent, *prev);
            let created = dom.raw_create(*id, payload);
            debug_assert!(created);
            dom.raw_attach(*id, *parent, prev);
            if fell_back {
                Applied::DoneAnchorFallback
            } else {
                Applied::Done
            }
        }
        Op::RemoveNode { id, .. } => {
            if *id == DOC_NODE || !dom.exists(*id) {
                return Applied::Noop;
            }
            dom.raw_remove_subtree(*id);
            Applied::Done
        }
        Op::MoveNode { id, to, .. } => {
            if *id == DOC_NODE || !dom.exists(*id) {
                return Applied::Noop;
            }
            if !dom.exists(to.parent) || !dom.is_container(to.parent) {
                return Applied::Noop;
            }
            if dom.is_self_or_ancestor(*id, to.parent) {
                return Applied::Noop; // would create a cycle
            }
            dom.raw_detach(*id);
            let (prev, fell_back) = resolve_prev(dom, to.parent, to.prev);
            dom.raw_attach(*id, to.parent, prev);
            if fell_back {
                Applied::DoneAnchorFallback
            } else {
                Applied::Done
            }
        }
        Op::SetName { id, new, .. } => {
            if !dom.is_element(*id) {
                return Applied::Noop;
            }
            dom.raw_set_name(*id, new);
            Applied::Done
        }
        Op::SetAttr { id, name, new, .. } => {
            if !dom.is_element(*id) {
                return Applied::Noop;
            }
            dom.raw_set_attr(*id, name, new.as_deref());
            Applied::Done
        }
        Op::SpliceText {
            id,
            at,
            removed,
            inserted,
        } => {
            if !dom.is_text(*id) {
                return Applied::Noop;
            }
            dom.raw_splice_text(*id, *at as usize, removed.len(), inserted);
            Applied::Done
        }
    }
}

/// Resolve a sibling anchor: keep `prev` iff it is currently a child of `parent`
/// (and not the node being placed — impossible after detach, checked by parent).
/// Otherwise fall back to first-child (`docs/Format.md` §9.2).
fn resolve_prev(dom: &Dom, parent: NodeId, prev: Option<NodeId>) -> (Option<NodeId>, bool) {
    match prev {
        None => (None, false),
        Some(p) => {
            if dom.exists(p) && dom.parent_of(p) == Some(parent) {
                (Some(p), false)
            } else {
                (None, true)
            }
        }
    }
}

/// Apply a validated op sequence forward (transaction commit / redo / forward
/// replay).
pub fn apply_all(dom: &mut Dom, ops: &[Op]) {
    for op in ops {
        apply(dom, op);
    }
}

/// Apply the inverse of each op in reverse order (rollback / undo / backward
/// replay).
pub fn apply_inverse(dom: &mut Dom, ops: &[Op]) {
    for op in ops.iter().rev() {
        apply(dom, &op.invert());
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::op::Anchor;
    use xsvg_dom::{RawName, RawNode};

    fn id(seq: u32) -> NodeId {
        NodeId::new(1, seq)
    }
    fn elem(name: &str) -> RawNode {
        RawNode::Element {
            name: RawName::local(name),
            attrs: vec![],
        }
    }
    fn insert(seq: u32, parent: NodeId, prev: Option<NodeId>, payload: RawNode) -> Op {
        Op::InsertNode {
            id: id(seq),
            parent,
            prev,
            payload,
        }
    }

    fn base() -> Dom {
        let mut d = Dom::new();
        apply(&mut d, &insert(1, DOC_NODE, None, elem("svg")));
        apply(&mut d, &insert(2, id(1), None, elem("g")));
        apply(&mut d, &insert(3, id(1), Some(id(2)), elem("rect")));
        d
    }

    #[test]
    fn happy_path_builds() {
        let d = base();
        assert_eq!(d.children(id(1)), vec![id(2), id(3)]);
    }

    // — degradation table rows (docs/Format.md §9.2) —

    #[test]
    fn insert_under_missing_parent_is_noop() {
        let mut d = base();
        let before = d.structural_hash(true);
        assert_eq!(
            apply(&mut d, &insert(9, id(99), None, elem("x"))),
            Applied::Noop
        );
        assert_eq!(d.structural_hash(true), before);
    }

    #[test]
    fn insert_under_non_container_is_noop() {
        let mut d = base();
        apply(&mut d, &insert(4, id(2), None, RawNode::Text("t".into())));
        assert_eq!(
            apply(&mut d, &insert(9, id(4), None, elem("x"))),
            Applied::Noop
        );
    }

    #[test]
    fn missing_prev_falls_back_to_first_child() {
        let mut d = base();
        let r = apply(&mut d, &insert(9, id(1), Some(id(77)), elem("x")));
        assert_eq!(r, Applied::DoneAnchorFallback);
        assert_eq!(d.children(id(1)), vec![id(9), id(2), id(3)]);
    }

    #[test]
    fn prev_under_other_parent_falls_back() {
        let mut d = base();
        // id(2) is a child of id(1), not of DOC — anchor invalid at DOC level.
        let r = apply(&mut d, &insert(9, DOC_NODE, Some(id(2)), elem("x")));
        assert_eq!(r, Applied::DoneAnchorFallback);
        assert_eq!(d.parent_of(id(9)), Some(DOC_NODE));
    }

    #[test]
    fn duplicate_insert_is_noop() {
        let mut d = base();
        let before = d.structural_hash(true);
        assert_eq!(
            apply(&mut d, &insert(2, id(1), None, elem("other"))),
            Applied::Noop
        );
        assert_eq!(d.structural_hash(true), before);
    }

    #[test]
    fn move_cycle_is_noop() {
        let mut d = base();
        apply(&mut d, &insert(4, id(2), None, elem("inner")));
        let op = Op::MoveNode {
            id: id(2),
            from: Anchor {
                parent: id(1),
                prev: None,
            },
            to: Anchor {
                parent: id(4),
                prev: None,
            }, // own descendant
        };
        assert_eq!(apply(&mut d, &op), Applied::Noop);
        // moving onto itself is also a cycle
        let op = Op::MoveNode {
            id: id(2),
            from: Anchor {
                parent: id(1),
                prev: None,
            },
            to: Anchor {
                parent: id(2),
                prev: None,
            },
        };
        assert_eq!(apply(&mut d, &op), Applied::Noop);
    }

    #[test]
    fn ops_on_missing_or_wrong_kind_nodes_are_noops() {
        let mut d = base();
        let before = d.structural_hash(true);
        assert_eq!(
            apply(
                &mut d,
                &Op::SetName {
                    id: id(99),
                    new: RawName::local("a"),
                    old: RawName::local("b")
                }
            ),
            Applied::Noop
        );
        assert_eq!(
            apply(
                &mut d,
                &Op::SetAttr {
                    id: id(99),
                    name: RawName::local("x"),
                    new: Some("1".into()),
                    old: None
                }
            ),
            Applied::Noop
        );
        // SpliceText on an element: no-op
        assert_eq!(
            apply(
                &mut d,
                &Op::SpliceText {
                    id: id(2),
                    at: 0,
                    removed: String::new(),
                    inserted: "x".into()
                }
            ),
            Applied::Noop
        );
        // Remove of the document node: no-op
        assert_eq!(
            apply(
                &mut d,
                &Op::RemoveNode {
                    id: DOC_NODE,
                    parent: DOC_NODE,
                    prev: None,
                    payload: elem("x")
                }
            ),
            Applied::Noop
        );
        assert_eq!(d.structural_hash(true), before);
    }

    #[test]
    fn remove_takes_remaining_subtree() {
        let mut d = base();
        apply(&mut d, &insert(4, id(2), None, elem("stray")));
        apply(
            &mut d,
            &Op::RemoveNode {
                id: id(2),
                parent: id(1),
                prev: None,
                payload: elem("g"),
            },
        );
        assert!(!d.exists(id(2)));
        assert!(!d.exists(id(4)));
    }

    #[test]
    fn inverse_rollback_restores_exactly() {
        let mut d = base();
        let before = d.structural_hash(true);
        let ops = vec![
            insert(4, id(1), Some(id(3)), elem("circle")),
            Op::SetAttr {
                id: id(4),
                name: RawName::local("r"),
                new: Some("5".into()),
                old: None,
            },
            Op::MoveNode {
                id: id(4),
                from: Anchor {
                    parent: id(1),
                    prev: Some(id(3)),
                },
                to: Anchor {
                    parent: id(2),
                    prev: None,
                },
            },
            Op::SetName {
                id: id(3),
                new: RawName::local("ellipse"),
                old: RawName::local("rect"),
            },
        ];
        apply_all(&mut d, &ops);
        assert_ne!(d.structural_hash(true), before);
        apply_inverse(&mut d, &ops);
        assert_eq!(d.structural_hash(true), before);
    }
}
