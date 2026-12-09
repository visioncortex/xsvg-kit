//! Fuzz target `op_stream_apply` — docs/Testing.md §2.3.
//!
//! Contract: total apply never panics on any op stream (dangling anchors,
//! deleted parents, cycles, duplicate inserts, wrong node kinds), replay of
//! the same stream is deterministic, and — via the parallel oracle — every op's
//! outcome and postconditions match the Format.md §9.2 table rule by rule.
//! Ids are folded into a small space to maximize collisions.

#![no_main]

use arbitrary::Arbitrary;
use libfuzzer_sys::fuzz_target;
use xsvg_dom::{Dom, NodeId, RawName, RawNode};
use xsvg_edit::{apply, oracle::verify_apply, Anchor, Op};

#[derive(Arbitrary, Debug)]
struct MiniName {
    prefixed: bool,
    local: u8,
}

impl MiniName {
    fn build(&self) -> RawName {
        let local = format!("e{}", self.local % 8);
        if self.prefixed {
            RawName::prefixed("x", &local)
        } else {
            RawName::local(&local)
        }
    }
}

#[derive(Arbitrary, Debug)]
enum MiniPayload {
    Element { name: MiniName, attr: Option<(MiniName, u8)> },
    Text(String),
    Comment(u8),
}

impl MiniPayload {
    fn build(&self) -> RawNode {
        match self {
            MiniPayload::Element { name, attr } => RawNode::Element {
                name: name.build(),
                attrs: attr
                    .as_ref()
                    .map(|(n, v)| vec![(n.build(), v.to_string())])
                    .unwrap_or_default(),
            },
            MiniPayload::Text(s) => RawNode::Text(s.clone()),
            MiniPayload::Comment(v) => RawNode::Comment(v.to_string()),
        }
    }
}

#[derive(Arbitrary, Debug)]
enum MiniOp {
    Insert { id: (u8, u8), parent: (u8, u8), prev: Option<(u8, u8)>, payload: MiniPayload },
    Remove { id: (u8, u8) },
    Move { id: (u8, u8), to_parent: (u8, u8), to_prev: Option<(u8, u8)> },
    SetName { id: (u8, u8), new: MiniName },
    SetAttr { id: (u8, u8), name: MiniName, new: Option<u8> },
    Splice { id: (u8, u8), at: u8, remove: String, insert: String },
}

fn mid(t: (u8, u8)) -> NodeId {
    NodeId::new((t.0 % 3) as u32, (t.1 % 24) as u32)
}

impl MiniOp {
    fn build(&self) -> Op {
        match self {
            MiniOp::Insert { id, parent, prev, payload } => Op::InsertNode {
                id: mid(*id),
                parent: mid(*parent),
                prev: prev.map(mid),
                payload: payload.build(),
            },
            MiniOp::Remove { id } => Op::RemoveNode {
                id: mid(*id),
                parent: xsvg_dom::DOC_NODE,
                prev: None,
                payload: RawNode::Comment(String::new()),
            },
            MiniOp::Move { id, to_parent, to_prev } => Op::MoveNode {
                id: mid(*id),
                from: Anchor { parent: xsvg_dom::DOC_NODE, prev: None },
                to: Anchor { parent: mid(*to_parent), prev: to_prev.map(mid) },
            },
            MiniOp::SetName { id, new } => Op::SetName {
                id: mid(*id),
                new: new.build(),
                old: RawName::local("old"),
            },
            MiniOp::SetAttr { id, name, new } => Op::SetAttr {
                id: mid(*id),
                name: name.build(),
                new: new.map(|v| v.to_string()),
                old: None,
            },
            MiniOp::Splice { id, at, remove, insert } => Op::SpliceText {
                id: mid(*id),
                at: *at as u32,
                removed: remove.clone(),
                inserted: insert.clone(),
            },
        }
    }
}

fuzz_target!(|stream: Vec<MiniOp>| {
    let ops: Vec<Op> = stream.iter().map(MiniOp::build).collect();
    let mut a = Dom::new();
    for op in &ops {
        // Oracle-checked: outcome must match the Format.md §9.2 table and the
        // per-rule postconditions, for every single op.
        verify_apply(&mut a, op);
    }
    let mut b = Dom::new();
    for op in &ops {
        apply(&mut b, op);
    }
    assert_eq!(
        a.structural_hash(true),
        b.structural_hash(true),
        "adversarial replay must be deterministic"
    );
});
