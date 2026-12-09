//! The history-wide reference scan (`docs/Assets.md` §2.1, `docs/Islands.md`
//! §6): every external reference any op in history mentions. The grammar
//! and the tree scan are the format's, in `xsvg-dom` (`xsvg_dom::refs`),
//! re-exported here. I/O-free and wasm-safe.

use std::collections::BTreeSet;

use xsvg_dom::RawNode;
use xsvg_edit::Op;

pub use xsvg_dom::refs::*;

fn scan_payload(payload: &RawNode, out: &mut Refs) {
    if let RawNode::Element { attrs, .. } = payload {
        for (_, v) in attrs {
            out.scan(v);
        }
    }
}

/// References an op mentions — BOTH sides of a `SetAttr` and the payload of
/// a remove as well as an insert: every value is a state some position in
/// history shows, and undo reaches all of them (`docs/Assets.md` §2.1).
pub fn op_refs(op: &Op, out: &mut Refs) {
    match op {
        Op::InsertNode { payload, .. } | Op::RemoveNode { payload, .. } => {
            scan_payload(payload, out)
        }
        Op::SetAttr { new, old, .. } => {
            if let Some(v) = new {
                out.scan(v);
            }
            if let Some(v) = old {
                out.scan(v);
            }
        }
        _ => {}
    }
}

/// Asset-only view of [`op_refs`].
pub fn op_asset_refs(op: &Op, out: &mut BTreeSet<[u8; 32]>) {
    let mut r = Refs::default();
    op_refs(op, &mut r);
    out.extend(r.assets);
}

#[cfg(test)]
mod tests {
    use super::*;
    use xsvg_dom::{Dom, NodeId, RawName, DOC_NODE};

    fn h(b: u8) -> [u8; 32] {
        [b; 32]
    }

    #[test]
    fn ops_are_scanned_on_every_side_for_both_kinds() {
        let mut out = Refs::default();
        let el = |v: &str| RawNode::Element {
            name: RawName::local("image"),
            attrs: vec![(RawName::local("href"), v.to_string())],
        };
        let id = NodeId::unpack(7);
        op_refs(
            &Op::InsertNode {
                id,
                parent: DOC_NODE,
                prev: None,
                payload: el(&asset_ref(&h(1))),
            },
            &mut out,
        );
        op_refs(
            &Op::RemoveNode {
                id,
                parent: DOC_NODE,
                prev: None,
                payload: el(&doc_ref(42)),
            },
            &mut out,
        );
        op_refs(
            &Op::SetAttr {
                id,
                name: RawName::local("href"),
                new: Some(asset_ref(&h(3))),
                old: Some(doc_ref(43)),
            },
            &mut out,
        );
        assert_eq!(out.assets, [h(1), h(3)].into_iter().collect());
        assert_eq!(out.docs, [42, 43].into_iter().collect());
    }

    #[test]
    fn a_tree_is_scanned_to_every_depth() {
        let mut dom = Dom::new();
        let mut clock = xsvg_edit::SiteClock::new(1);
        let root = clock.mint();
        let leaf = clock.mint();
        xsvg_edit::apply_all(
            &mut dom,
            &[
                Op::InsertNode {
                    id: root,
                    parent: DOC_NODE,
                    prev: None,
                    payload: RawNode::Element {
                        name: RawName::local("svg"),
                        attrs: vec![],
                    },
                },
                Op::InsertNode {
                    id: leaf,
                    parent: root,
                    prev: None,
                    payload: RawNode::Element {
                        name: RawName::local("use"),
                        attrs: vec![(RawName::local("href"), doc_ref(9))],
                    },
                },
            ],
        );
        let mut out = Refs::default();
        dom_refs(&dom, &mut out);
        assert_eq!(out.docs, [9].into_iter().collect());
        assert!(out.assets.is_empty());
    }
}
