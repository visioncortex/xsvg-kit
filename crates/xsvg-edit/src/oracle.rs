//! The apply oracle — an independent, parallel implementation of the
//! `docs/Format.md` §9.2 degradation table, used to verify [`apply`]
//! (docs/Testing.md §2.3).
//!
//! [`verify_apply`] predicts the outcome of an op from **pre-state reads
//! only** (the table's rules, re-derived — deliberately not sharing logic with
//! `apply`), captures the relevant pre-state, applies, then asserts both the
//! reported [`Applied`] outcome and the rule-specific postconditions. Any
//! divergence between the table and the implementation panics with the rule
//! name — in fuzzing, that is a finding.

use xsvg_dom::{Dom, NodeId, RawNode, DOC_NODE};

use crate::apply::{apply, Applied};
use crate::op::Op;

/// Prediction straight from the table, evaluated before application.
pub fn predict(dom: &Dom, op: &Op) -> Applied {
    match op {
        Op::InsertNode {
            id, parent, prev, ..
        } => {
            if dom.exists(*id) {
                return Applied::Noop; // duplicate insert (idempotent)
            }
            if !dom.exists(*parent) || !dom.is_container(*parent) {
                return Applied::Noop; // parent deleted / not a container
            }
            match prev {
                None => Applied::Done,
                Some(p) if dom.exists(*p) && dom.parent_of(*p) == Some(*parent) => Applied::Done,
                Some(_) => Applied::DoneAnchorFallback, // prev not a child of parent
            }
        }
        Op::RemoveNode { id, .. } => {
            if *id == DOC_NODE || !dom.exists(*id) {
                Applied::Noop
            } else {
                Applied::Done
            }
        }
        Op::MoveNode { id, to, .. } => {
            if *id == DOC_NODE || !dom.exists(*id) {
                return Applied::Noop;
            }
            if !dom.exists(to.parent) || !dom.is_container(to.parent) {
                return Applied::Noop;
            }
            if dom.is_self_or_ancestor(*id, to.parent) {
                return Applied::Noop; // would create a cycle (incl. parent == id)
            }
            match to.prev {
                None => Applied::Done,
                Some(p) if p != *id && dom.exists(p) && dom.parent_of(p) == Some(to.parent) => {
                    Applied::Done
                }
                Some(_) => Applied::DoneAnchorFallback, // incl. prev == the moved node
            }
        }
        Op::SetName { id, .. } | Op::SetAttr { id, .. } => {
            if dom.is_element(*id) {
                Applied::Done
            } else {
                Applied::Noop // nonexistent node or non-element
            }
        }
        Op::SpliceText { id, .. } => {
            if dom.is_text(*id) {
                Applied::Done
            } else {
                Applied::Noop // nonexistent node or non-text
            }
        }
    }
}

/// The table's clamping rule, re-derived (`docs/Format.md` §9.2): `start` and
/// `end = start + removed_len` each clamp to the nearest char boundary at or
/// below, within bounds.
fn expected_splice(s: &str, at: usize, removed_len: usize, inserted: &str) -> String {
    let clamp = |mut i: usize| {
        i = i.min(s.len());
        while !s.is_char_boundary(i) {
            i -= 1;
        }
        i
    };
    let start = clamp(at);
    let end = clamp(start.saturating_add(removed_len));
    format!("{}{}{}", &s[..start], inserted, &s[end..])
}

fn subtree(dom: &Dom, id: NodeId) -> Vec<NodeId> {
    let mut out = vec![id];
    let mut i = 0;
    while i < out.len() {
        out.extend(dom.children(out[i]));
        i += 1;
    }
    out
}

/// Where the node must sit after a Done insert/move: `parent`'s child list
/// contains it at the position the (possibly fallen-back) anchor dictates.
fn assert_position(dom: &Dom, id: NodeId, parent: NodeId, effective_prev: Option<NodeId>) {
    let children = dom.children(parent);
    let idx = children
        .iter()
        .position(|&c| c == id)
        .unwrap_or_else(|| panic!("oracle: node {id:?} not under {parent:?}"));
    match effective_prev {
        None => assert_eq!(idx, 0, "oracle: fallback/None anchor must mean first child"),
        Some(p) => {
            assert!(idx > 0, "oracle: anchored node cannot be first");
            assert_eq!(
                children[idx - 1],
                p,
                "oracle: node must sit directly after its anchor"
            );
        }
    }
}

/// Apply `op` while checking prediction + postconditions. Panics (with the
/// violated rule) on any divergence from the table. Returns what `apply` did.
pub fn verify_apply(dom: &mut Dom, op: &Op) -> Applied {
    let predicted = predict(dom, op);

    // Pre-state capture for postconditions.
    let pre_hash = dom.structural_hash(true);
    let pre = match (predicted, op) {
        (Applied::Noop, _) => Pre::None,
        (_, Op::RemoveNode { id, .. }) => Pre::Doomed(subtree(dom, *id)),
        (_, Op::MoveNode { id, .. }) => Pre::Moving(dom.children(*id)),
        (_, Op::SetAttr { id, name, .. }) => {
            let attrs = dom.attrs_of(*id);
            let pos = attrs.iter().position(|(n, _)| n == name);
            Pre::Attrs(attrs, pos)
        }
        (_, Op::SetName { id, .. }) => Pre::Attrs(dom.attrs_of(*id), None),
        (
            _,
            Op::SpliceText {
                id,
                at,
                removed,
                inserted,
            },
        ) => Pre::Text(expected_splice(
            dom.text_of(*id).unwrap(),
            *at as usize,
            removed.len(),
            inserted,
        )),
        _ => Pre::None,
    };

    let got = apply(dom, op);
    assert_eq!(
        got, predicted,
        "oracle: outcome diverges from the §9.2 table for {op:?}"
    );

    match (got, op) {
        (Applied::Noop, _) => {
            assert_eq!(
                dom.structural_hash(true),
                pre_hash,
                "oracle: a no-op must not change state"
            );
        }
        (
            outcome,
            Op::InsertNode {
                id,
                parent,
                prev,
                payload,
            },
        ) => {
            assert!(dom.exists(*id), "oracle: inserted node must exist");
            assert_eq!(dom.parent_of(*id), Some(*parent));
            let effective = match outcome {
                Applied::DoneAnchorFallback => None,
                _ => *prev,
            };
            assert_position(dom, *id, *parent, effective);
            if let RawNode::Element { name, attrs } = payload {
                assert_eq!(dom.name_of(*id).as_ref(), Some(name));
                assert_eq!(&dom.attrs_of(*id), attrs, "oracle: initial attrs verbatim");
            }
        }
        (_, Op::RemoveNode { .. }) => {
            let Pre::Doomed(doomed) = &pre else {
                unreachable!()
            };
            for n in doomed {
                assert!(
                    !dom.exists(*n),
                    "oracle: remove takes the remaining subtree"
                );
            }
        }
        (outcome, Op::MoveNode { id, to, .. }) => {
            let Pre::Moving(kids) = &pre else {
                unreachable!()
            };
            assert_eq!(dom.parent_of(*id), Some(to.parent));
            let effective = match outcome {
                Applied::DoneAnchorFallback => None,
                _ => to.prev,
            };
            assert_position(dom, *id, to.parent, effective);
            assert_eq!(
                &dom.children(*id),
                kids,
                "oracle: a move carries the subtree intact"
            );
        }
        (_, Op::SetName { id, new, .. }) => {
            assert_eq!(dom.name_of(*id).as_ref(), Some(new));
            let Pre::Attrs(attrs, _) = &pre else {
                unreachable!()
            };
            assert_eq!(
                &dom.attrs_of(*id),
                attrs,
                "oracle: rename must not touch attrs"
            );
        }
        (_, Op::SetAttr { id, name, new, .. }) => {
            let Pre::Attrs(mut expected, pos) = pre else {
                unreachable!()
            };
            match (pos, new) {
                (Some(i), Some(v)) => expected[i].1 = v.clone(), // in place
                (Some(i), None) => {
                    expected.remove(i);
                }
                (None, Some(v)) => expected.push((name.clone(), v.clone())), // appended
                (None, None) => {}
            }
            assert_eq!(
                dom.attrs_of(*id),
                expected,
                "oracle: attr order/positions per Dom.md §1.2"
            );
        }
        (_, Op::SpliceText { id, .. }) => {
            let Pre::Text(expected) = &pre else {
                unreachable!()
            };
            assert_eq!(
                dom.text_of(*id),
                Some(expected.as_str()),
                "oracle: §9.2 clamping rule"
            );
        }
    }
    got
}

enum Pre {
    None,
    Doomed(Vec<NodeId>),
    Moving(Vec<NodeId>),
    Attrs(Vec<(xsvg_dom::RawName, String)>, Option<usize>),
    Text(String),
}
