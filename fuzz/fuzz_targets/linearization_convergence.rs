//! Fuzz target `linearization_convergence` — docs/Testing.md §2.4.
//!
//! Contract: one commit set, any arrival order → identical state after
//! canonical linearization + total apply (docs/Format.md §9).

#![no_main]

use arbitrary::Arbitrary;
use libfuzzer_sys::fuzz_target;
use xsvg_dom::{Dom, NodeId, RawName, RawNode};
use xsvg_edit::{apply, linearize, Anchor, Op};

#[derive(Arbitrary, Debug)]
enum MiniOp {
    Insert { id: (u8, u8), parent: (u8, u8), prev: Option<(u8, u8)> },
    Remove { id: (u8, u8) },
    Move { id: (u8, u8), to_parent: (u8, u8) },
    SetAttr { id: (u8, u8), v: u8 },
}

#[derive(Arbitrary, Debug)]
struct Input {
    blocks: Vec<(u8, u8, Vec<MiniOp>)>, // (site_r, parent_r, ops)
    shuffle_seed: u64,
}

fn mid(t: (u8, u8)) -> NodeId {
    NodeId::new((t.0 % 3) as u32, (t.1 % 24) as u32)
}

fn build(op: &MiniOp) -> Op {
    match op {
        MiniOp::Insert { id, parent, prev } => Op::InsertNode {
            id: mid(*id),
            parent: mid(*parent),
            prev: prev.map(mid),
            payload: RawNode::Element { name: RawName::local("e"), attrs: vec![] },
        },
        MiniOp::Remove { id } => Op::RemoveNode {
            id: mid(*id),
            parent: xsvg_dom::DOC_NODE,
            prev: None,
            payload: RawNode::Comment(String::new()),
        },
        MiniOp::Move { id, to_parent } => Op::MoveNode {
            id: mid(*id),
            from: Anchor { parent: xsvg_dom::DOC_NODE, prev: None },
            to: Anchor { parent: mid(*to_parent), prev: None },
        },
        MiniOp::SetAttr { id, v } => Op::SetAttr {
            id: mid(*id),
            name: RawName::local("v"),
            new: Some(v.to_string()),
            old: None,
        },
    }
}

fuzz_target!(|input: Input| {
    if input.blocks.len() > 24 {
        return;
    }
    // Block ids unique by construction (seq = index+1); parents among earlier blocks.
    let items: Vec<(NodeId, Vec<NodeId>, Vec<Op>)> = input
        .blocks
        .iter()
        .enumerate()
        .map(|(i, (site_r, parent_r, ops))| {
            let id = NodeId::new((site_r % 3) as u32, (i as u32) + 1);
            let mut parents = Vec::new();
            if i > 0 {
                let p = *parent_r as usize % i;
                parents.push(NodeId::new((input.blocks[p].0 % 3) as u32, (p as u32) + 1));
            }
            (id, parents, ops.iter().map(build).collect())
        })
        .collect();

    let replay = |order: &[usize]| -> u64 {
        let causal: Vec<(NodeId, Vec<NodeId>)> =
            order.iter().map(|&i| (items[i].0, items[i].1.clone())).collect();
        let canon = linearize(&causal);
        let mut dom = Dom::new();
        for &ci in &canon {
            for op in &items[order[ci]].2 {
                apply(&mut dom, op);
            }
        }
        dom.structural_hash(true)
    };

    let natural: Vec<usize> = (0..items.len()).collect();
    let mut shuffled = natural.clone();
    let mut s = input.shuffle_seed;
    for i in (1..shuffled.len()).rev() {
        s = s.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
        shuffled.swap(i, (s >> 33) as usize % (i + 1));
    }
    assert_eq!(replay(&natural), replay(&shuffled), "arrival order must not matter");
});
