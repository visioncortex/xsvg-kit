//! The six primitive ops — `docs/Format.md` §3.
//!
//! Fat and self-inverse: every op carries its pre-state, so [`Op::invert`] is a
//! total, stateless function. Field roles (normative): `id`, anchors, `name`,
//! `new`, `at`/`inserted` are convergence-relevant; `old`, `removed`, and
//! `RemoveNode`'s payload are local-undo payload a merge rule must ignore.

use serde::{Deserialize, Serialize};
use xsvg_dom::{NodeId, RawName, RawNode};

/// A position: after sibling `prev` under `parent` (`None` = first child).
/// Never an index (`docs/Format.md` §3).
#[derive(Copy, Clone, PartialEq, Eq, Debug, Serialize, Deserialize)]
#[cfg_attr(feature = "fuzzing", derive(arbitrary::Arbitrary))]
pub struct Anchor {
    pub parent: NodeId,
    pub prev: Option<NodeId>,
}

#[derive(Clone, PartialEq, Eq, Debug, Serialize, Deserialize)]
#[cfg_attr(feature = "fuzzing", derive(arbitrary::Arbitrary))]
pub enum Op {
    InsertNode {
        id: NodeId,
        parent: NodeId,
        prev: Option<NodeId>,
        payload: RawNode,
    },
    RemoveNode {
        id: NodeId,
        parent: NodeId,
        prev: Option<NodeId>,
        payload: RawNode,
    },
    MoveNode {
        id: NodeId,
        from: Anchor,
        to: Anchor,
    },
    SetName {
        id: NodeId,
        new: RawName,
        old: RawName,
    },
    SetAttr {
        id: NodeId,
        name: RawName,
        new: Option<String>,
        old: Option<String>,
    },
    SpliceText {
        id: NodeId,
        at: u32,
        removed: String,
        inserted: String,
    },
}

impl Op {
    /// The exact inverse. `invert(invert(op)) == op` for every op.
    pub fn invert(&self) -> Op {
        match self.clone() {
            Op::InsertNode {
                id,
                parent,
                prev,
                payload,
            } => Op::RemoveNode {
                id,
                parent,
                prev,
                payload,
            },
            Op::RemoveNode {
                id,
                parent,
                prev,
                payload,
            } => Op::InsertNode {
                id,
                parent,
                prev,
                payload,
            },
            Op::MoveNode { id, from, to } => Op::MoveNode {
                id,
                from: to,
                to: from,
            },
            Op::SetName { id, new, old } => Op::SetName {
                id,
                new: old,
                old: new,
            },
            Op::SetAttr { id, name, new, old } => Op::SetAttr {
                id,
                name,
                new: old,
                old: new,
            },
            Op::SpliceText {
                id,
                at,
                removed,
                inserted,
            } => Op::SpliceText {
                id,
                at,
                removed: inserted,
                inserted: removed,
            },
        }
    }

    /// The node this op targets.
    pub fn target(&self) -> NodeId {
        match self {
            Op::InsertNode { id, .. }
            | Op::RemoveNode { id, .. }
            | Op::MoveNode { id, .. }
            | Op::SetName { id, .. }
            | Op::SetAttr { id, .. }
            | Op::SpliceText { id, .. } => *id,
        }
    }

    /// Stable discriminant for the store's `kind` column (`docs/Format.md` §3.1).
    pub fn kind(&self) -> u8 {
        match self {
            Op::InsertNode { .. } => 1,
            Op::RemoveNode { .. } => 2,
            Op::MoveNode { .. } => 3,
            Op::SetName { .. } => 4,
            Op::SetAttr { .. } => 5,
            Op::SpliceText { .. } => 6,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn double_invert_is_identity() {
        let ops = vec![
            Op::InsertNode {
                id: NodeId::new(1, 1),
                parent: xsvg_dom::DOC_NODE,
                prev: None,
                payload: RawNode::Text("hi".into()),
            },
            Op::MoveNode {
                id: NodeId::new(1, 1),
                from: Anchor {
                    parent: NodeId::new(1, 2),
                    prev: None,
                },
                to: Anchor {
                    parent: NodeId::new(1, 3),
                    prev: Some(NodeId::new(1, 4)),
                },
            },
            Op::SetAttr {
                id: NodeId::new(1, 1),
                name: RawName::local("x"),
                new: Some("10".into()),
                old: None,
            },
            Op::SpliceText {
                id: NodeId::new(1, 1),
                at: 3,
                removed: "abc".into(),
                inserted: "d".into(),
            },
        ];
        for op in ops {
            assert_eq!(op.invert().invert(), op);
        }
    }
}
