//! Property suites — docs/Testing.md §3.
//!
//! - invert round-trip: valid op streams undo to the exact starting state
//! - replay determinism: one stream, two fresh docs, identical results
//! - totality: adversarial ops never panic (mirrors the `op_stream_apply` fuzz target)
//! - convergence: same block DAG, shuffled arrival → identical canonical replay
//! - codec: encode/decode round-trips; decode never panics

use proptest::prelude::*;
use xsvg_dom::{Dom, NodeId, RawName, RawNode, DOC_NODE};
use xsvg_edit::{apply, apply_inverse, decode_op, encode_op, linearize, Anchor, Op, SiteClock};

// ---------------------------------------------------------------- generators

/// One decision of the model-based stream generator.
#[derive(Clone, Debug)]
struct Decision {
    kind: u8,
    a: u32,
    b: u32,
    text: String,
}

fn decision() -> impl Strategy<Value = Decision> {
    (0u8..7, any::<u32>(), any::<u32>(), "[a-zé🎈]{0,8}").prop_map(|(kind, a, b, text)| Decision {
        kind,
        a,
        b,
        text,
    })
}

fn pick(list: &[NodeId], r: u32) -> Option<NodeId> {
    if list.is_empty() {
        None
    } else {
        Some(list[r as usize % list.len()])
    }
}

/// Walk decisions against a live model (the Dom itself), emitting only *valid*
/// fat ops — exactly what a Txn builder produces. Returns the ops applied.
fn drive(dom: &mut Dom, clock: &mut SiteClock, decisions: &[Decision]) -> Vec<Op> {
    let mut ops = Vec::new();
    let root = clock.mint();
    let op = Op::InsertNode {
        id: root,
        parent: DOC_NODE,
        prev: None,
        payload: RawNode::Element {
            name: RawName::local("svg"),
            attrs: vec![],
        },
    };
    apply(dom, &op);
    ops.push(op);

    for d in decisions {
        let elements = all_of(dom, &|dom, id| dom.is_element(id));
        let texts = all_of(dom, &|dom, id| dom.is_text(id));
        let removable: Vec<NodeId> = elements
            .iter()
            .chain(texts.iter())
            .copied()
            .filter(|&n| n != root)
            .collect();

        let op = match d.kind {
            0 => {
                // insert element under a random container
                let parent = pick(&elements, d.a).unwrap_or(root);
                let prev = pick(&dom.children(parent), d.b);
                Op::InsertNode {
                    id: clock.mint(),
                    parent,
                    prev,
                    payload: RawNode::Element {
                        name: RawName::local(if d.b % 2 == 0 { "g" } else { "rect" }),
                        attrs: vec![(RawName::local("x"), format!("{}", d.a % 100))],
                    },
                }
            }
            1 => {
                let parent = pick(&elements, d.a).unwrap_or(root);
                Op::InsertNode {
                    id: clock.mint(),
                    parent,
                    prev: pick(&dom.children(parent), d.b),
                    payload: RawNode::Text(d.text.clone()),
                }
            }
            2 => {
                // remove a random node: post-order removes of its whole subtree
                let Some(target) = pick(&removable, d.a) else {
                    continue;
                };
                for id in post_order(dom, target) {
                    let op = remove_op(dom, id);
                    apply(dom, &op);
                    ops.push(op);
                }
                continue;
            }
            3 => {
                // move: skip decisions that would cycle or self-anchor
                let Some(node) = pick(&removable, d.a) else {
                    continue;
                };
                let Some(parent) = pick(&elements, d.b) else {
                    continue;
                };
                if dom.is_self_or_ancestor(node, parent) {
                    continue;
                }
                let siblings: Vec<NodeId> = dom
                    .children(parent)
                    .into_iter()
                    .filter(|&c| c != node)
                    .collect();
                let to_prev = pick(&siblings, d.a ^ d.b);
                Op::MoveNode {
                    id: node,
                    from: current_anchor(dom, node),
                    to: Anchor {
                        parent,
                        prev: to_prev,
                    },
                }
            }
            4 => {
                let Some(el) = pick(&elements, d.a) else {
                    continue;
                };
                let name = RawName::local(if d.b % 3 == 0 { "x" } else { "fill" });
                let old = dom.attr(el, &name).map(str::to_owned);
                let new = if d.b % 5 == 0 {
                    None
                } else {
                    Some(d.text.clone())
                };
                if old == new {
                    continue;
                }
                Op::SetAttr {
                    id: el,
                    name,
                    new,
                    old,
                }
            }
            5 => {
                let Some(el) = pick(&elements, d.a) else {
                    continue;
                };
                if el == root {
                    continue; // root rename is forbidden at build time
                }
                let old = dom.name_of(el).unwrap();
                Op::SetName {
                    id: el,
                    new: RawName::local("path"),
                    old,
                }
            }
            _ => {
                let Some(t) = pick(&texts, d.a) else { continue };
                let s = dom.text_of(t).unwrap();
                let at = clamp_boundary(s, d.b as usize % (s.len() + 1));
                let end = clamp_boundary(s, at + (d.a as usize % 4));
                Op::SpliceText {
                    id: t,
                    at: at as u32,
                    removed: s[at..end].to_owned(),
                    inserted: d.text.clone(),
                }
            }
        };
        apply(dom, &op);
        ops.push(op);
    }
    ops
}

fn all_of(dom: &Dom, pred: &dyn Fn(&Dom, NodeId) -> bool) -> Vec<NodeId> {
    let mut out = Vec::new();
    let mut stack = vec![DOC_NODE];
    while let Some(n) = stack.pop() {
        if n != DOC_NODE && pred(dom, n) {
            out.push(n);
        }
        let mut kids = dom.children(n);
        kids.reverse();
        stack.extend(kids);
    }
    out
}

fn post_order(dom: &Dom, root: NodeId) -> Vec<NodeId> {
    let mut out = Vec::new();
    for c in dom.children(root) {
        out.extend(post_order(dom, c));
    }
    out.push(root);
    out
}

fn current_anchor(dom: &Dom, node: NodeId) -> Anchor {
    let parent = dom.parent_of(node).unwrap();
    let siblings = dom.children(parent);
    let idx = siblings.iter().position(|&c| c == node).unwrap();
    Anchor {
        parent,
        prev: if idx == 0 {
            None
        } else {
            Some(siblings[idx - 1])
        },
    }
}

fn remove_op(dom: &Dom, id: NodeId) -> Op {
    let anchor = current_anchor(dom, id);
    let payload = if let Some(name) = dom.name_of(id) {
        RawNode::Element {
            name,
            attrs: dom.attrs_of(id),
        }
    } else if let Some(t) = dom.text_of(id) {
        RawNode::Text(t.to_owned())
    } else {
        RawNode::Comment(String::new())
    };
    Op::RemoveNode {
        id,
        parent: anchor.parent,
        prev: anchor.prev,
        payload,
    }
}

fn clamp_boundary(s: &str, mut i: usize) -> usize {
    i = i.min(s.len());
    while !s.is_char_boundary(i) {
        i -= 1;
    }
    i
}

// ------------------------------------------------------ adversarial op strategy

fn small_id() -> impl Strategy<Value = NodeId> {
    (0u32..3, 0u32..12).prop_map(|(site, seq)| NodeId::new(site, seq))
}

fn raw_name() -> impl Strategy<Value = RawName> {
    ("[a-z]{1,4}", proptest::option::of("[a-z]{1}"))
        .prop_map(|(local, prefix)| RawName { prefix, local })
}

fn raw_node() -> impl Strategy<Value = RawNode> {
    prop_oneof![
        (
            raw_name(),
            proptest::collection::vec((raw_name(), "[a-z0-9]{0,4}"), 0..3)
        )
            .prop_map(|(name, attrs)| RawNode::Element { name, attrs }),
        "[a-zé🎈]{0,6}".prop_map(RawNode::Text),
        "[a-z]{0,6}".prop_map(RawNode::Comment),
    ]
}

fn anchor_strat() -> impl Strategy<Value = Anchor> {
    (small_id(), proptest::option::of(small_id()))
        .prop_map(|(parent, prev)| Anchor { parent, prev })
}

fn adversarial_op() -> impl Strategy<Value = Op> {
    prop_oneof![
        (
            small_id(),
            small_id(),
            proptest::option::of(small_id()),
            raw_node()
        )
            .prop_map(|(id, parent, prev, payload)| Op::InsertNode {
                id,
                parent,
                prev,
                payload
            }),
        (
            small_id(),
            small_id(),
            proptest::option::of(small_id()),
            raw_node()
        )
            .prop_map(|(id, parent, prev, payload)| Op::RemoveNode {
                id,
                parent,
                prev,
                payload
            }),
        (small_id(), anchor_strat(), anchor_strat()).prop_map(|(id, from, to)| Op::MoveNode {
            id,
            from,
            to
        }),
        (small_id(), raw_name(), raw_name()).prop_map(|(id, new, old)| Op::SetName {
            id,
            new,
            old
        }),
        (
            small_id(),
            raw_name(),
            proptest::option::of("[a-z]{0,4}"),
            proptest::option::of("[a-z]{0,4}")
        )
            .prop_map(|(id, name, new, old)| Op::SetAttr { id, name, new, old }),
        (small_id(), any::<u32>(), "[a-zé]{0,4}", "[a-zé]{0,4}").prop_map(
            |(id, at, removed, inserted)| Op::SpliceText {
                id,
                at,
                removed,
                inserted
            }
        ),
    ]
}

// ------------------------------------------------------------------ properties

proptest! {
    /// Valid stream applied then inverse-applied → bit-identical starting state.
    #[test]
    fn invert_round_trip(decisions in proptest::collection::vec(decision(), 0..40)) {
        let mut dom = Dom::new();
        let h0 = dom.structural_hash(true);
        let mut clock = SiteClock::new(1);
        let ops = drive(&mut dom, &mut clock, &decisions);
        apply_inverse(&mut dom, &ops);
        prop_assert_eq!(dom.structural_hash(true), h0);
        prop_assert_eq!(dom.node_count(), 1); // just the document node
    }

    /// Same stream replayed onto two fresh documents → identical trees (ids included).
    #[test]
    fn replay_determinism(decisions in proptest::collection::vec(decision(), 0..40)) {
        let mut a = Dom::new();
        let ops = drive(&mut a, &mut SiteClock::new(1), &decisions);
        let mut b = Dom::new();
        for op in &ops {
            apply(&mut b, op);
        }
        prop_assert_eq!(a.structural_hash(true), b.structural_hash(true));
    }

    /// Adversarial ops (dangling anchors, cycles, duplicates, wrong kinds) never
    /// panic, replay of the same adversarial stream is deterministic, AND every
    /// op's outcome + postconditions match the Format.md §9.2 table via the
    /// independent oracle (xsvg_edit::oracle) — per-rule conformance on stable CI.
    #[test]
    fn adversarial_ops_conform_to_the_degradation_table(
        ops in proptest::collection::vec(adversarial_op(), 0..60)
    ) {
        let mut a = Dom::new();
        let mut b = Dom::new();
        for op in &ops {
            xsvg_edit::oracle::verify_apply(&mut a, op);
        }
        for op in &ops {
            apply(&mut b, op);
        }
        prop_assert_eq!(a.structural_hash(true), b.structural_hash(true));
    }

    /// Valid streams conform too (the oracle must agree on the happy path).
    #[test]
    fn valid_streams_conform_to_the_table(
        decisions in proptest::collection::vec(decision(), 0..30)
    ) {
        let mut dom = Dom::new();
        let ops = drive(&mut dom, &mut SiteClock::new(1), &decisions);
        let mut replayed = Dom::new();
        for op in &ops {
            let got = xsvg_edit::oracle::verify_apply(&mut replayed, op);
            prop_assert_eq!(got, xsvg_edit::Applied::Done, "valid streams never degrade: {:?}", op);
        }
        prop_assert_eq!(replayed.structural_hash(true), dom.structural_hash(true));
    }

    /// Blocks with a random DAG, delivered in any order, replay to the same state
    /// under canonical linearization (docs/Format.md §9.1).
    #[test]
    fn convergence_under_shuffled_arrival(
        blocks in proptest::collection::vec(
            (proptest::collection::vec(adversarial_op(), 0..6), any::<u32>(), any::<u32>()),
            1..12
        ),
        shuffle_seed in any::<u64>(),
    ) {
        // Assign block ids (unique, mixed sites) and parents among earlier blocks.
        let items: Vec<(NodeId, Vec<NodeId>, Vec<Op>)> = blocks
            .iter()
            .enumerate()
            .map(|(i, (ops, site_r, parent_r))| {
                let id = NodeId::new(site_r % 3, (i as u32) + 1);
                let mut parents = Vec::new();
                if i > 0 {
                    let p = *parent_r as usize % i;
                    parents.push(NodeId::new(blocks[p].1 % 3, (p as u32) + 1));
                }
                (id, parents, ops.clone())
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
        // Cheap deterministic shuffle from the seed.
        let mut shuffled = natural.clone();
        let mut s = shuffle_seed;
        for i in (1..shuffled.len()).rev() {
            s = s.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
            shuffled.swap(i, (s >> 33) as usize % (i + 1));
        }
        prop_assert_eq!(replay(&natural), replay(&shuffled));
    }

    /// Codec: encode is total, decode(encode(op)) == op.
    #[test]
    fn codec_round_trip(op in adversarial_op()) {
        let bytes = encode_op(&op);
        prop_assert_eq!(decode_op(&bytes).unwrap(), op);
    }

    /// Codec: decode never panics on arbitrary bytes (mirrors the fuzz target).
    #[test]
    fn decode_is_total(bytes in proptest::collection::vec(any::<u8>(), 0..256)) {
        let _ = decode_op(&bytes);
    }
}
