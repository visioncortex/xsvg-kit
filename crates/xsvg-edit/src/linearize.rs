//! Canonical linearization — `docs/Format.md` §9.1.
//!
//! Replay order of any commit set: topological order of the DAG, ties broken by
//! ascending Lamport `(seq, site)` of the item id. Two replicas holding the same
//! set replay identically — this plus total apply is the convergence contract.

use std::cmp::Reverse;
use std::collections::{BinaryHeap, HashMap};

use xsvg_dom::NodeId;

/// Lamport-ordered key for the ready heap.
#[derive(Copy, Clone, PartialEq, Eq)]
struct LamportKey(NodeId);

impl Ord for LamportKey {
    fn cmp(&self, other: &Self) -> std::cmp::Ordering {
        self.0.lamport_cmp(other.0)
    }
}
impl PartialOrd for LamportKey {
    fn partial_cmp(&self, other: &Self) -> Option<std::cmp::Ordering> {
        Some(self.cmp(other))
    }
}

/// Canonical order of `items`, returned as indices into the input slice.
///
/// - Parents not present in the set are treated as satisfied (external history —
///   e.g. linearizing a suffix of commits above a snapshot).
/// - Duplicate ids: first occurrence wins; later duplicates are appended at the
///   end in input order (defined for totality; real commit sets have unique ids).
/// - Cycles cannot occur in real commit DAGs (ids are causal); if malformed input
///   contains one, its members are appended at the end in Lamport order —
///   deterministic, never a panic (fuzzed: `linearization_convergence`).
pub fn linearize(items: &[(NodeId, Vec<NodeId>)]) -> Vec<usize> {
    let mut index_of: HashMap<NodeId, usize> = HashMap::with_capacity(items.len());
    let mut duplicates = Vec::new();
    for (i, (id, _)) in items.iter().enumerate() {
        if index_of.contains_key(id) {
            duplicates.push(i);
        } else {
            index_of.insert(*id, i);
        }
    }

    let mut indegree: Vec<usize> = vec![0; items.len()];
    let mut dependents: HashMap<usize, Vec<usize>> = HashMap::new();
    for (i, (id, parents)) in items.iter().enumerate() {
        if index_of.get(id) != Some(&i) {
            continue; // duplicate — handled at the end
        }
        for p in parents {
            if let Some(&pi) = index_of.get(p) {
                if pi != i {
                    indegree[i] += 1;
                    dependents.entry(pi).or_default().push(i);
                }
            }
        }
    }

    let mut ready: BinaryHeap<Reverse<(LamportKey, usize)>> = BinaryHeap::new();
    for (i, (id, _)) in items.iter().enumerate() {
        if index_of.get(id) == Some(&i) && indegree[i] == 0 {
            ready.push(Reverse((LamportKey(*id), i)));
        }
    }

    let mut out = Vec::with_capacity(items.len());
    let mut emitted = vec![false; items.len()];
    while let Some(Reverse((_, i))) = ready.pop() {
        out.push(i);
        emitted[i] = true;
        if let Some(deps) = dependents.get(&i) {
            for &d in deps {
                indegree[d] -= 1;
                if indegree[d] == 0 {
                    ready.push(Reverse((LamportKey(items[d].0), d)));
                }
            }
        }
    }

    // Cycle members (malformed input): append deterministically in Lamport order.
    let mut leftover: Vec<usize> = (0..items.len())
        .filter(|&i| !emitted[i] && index_of.get(&items[i].0) == Some(&i))
        .collect();
    leftover.sort_by(|&a, &b| items[a].0.lamport_cmp(items[b].0));
    out.extend(leftover);
    out.extend(duplicates);
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn id(site: u32, seq: u32) -> NodeId {
        NodeId::new(site, seq)
    }

    #[test]
    fn respects_causality_then_lamport() {
        // DAG: a1 ← b2, a1 ← c2 (fork), b2 ← d3
        let items = vec![
            (id(1, 1), vec![]),         // a
            (id(2, 2), vec![id(1, 1)]), // b (site 2)
            (id(1, 2), vec![id(1, 1)]), // c (site 1) — same seq as b, lower site
            (id(2, 3), vec![id(2, 2)]), // d
        ];
        let order = linearize(&items);
        let ids: Vec<NodeId> = order.iter().map(|&i| items[i].0).collect();
        // c before b (seq tie 2, site 1 < 2); d after b.
        assert_eq!(ids, vec![id(1, 1), id(1, 2), id(2, 2), id(2, 3)]);
    }

    #[test]
    fn shuffled_input_same_order() {
        let items = vec![
            (id(1, 1), vec![]),
            (id(2, 2), vec![id(1, 1)]),
            (id(1, 2), vec![id(1, 1)]),
            (id(2, 3), vec![id(2, 2)]),
            (id(1, 3), vec![id(1, 2), id(2, 2)]), // merge-shaped
        ];
        let canon: Vec<NodeId> = linearize(&items).iter().map(|&i| items[i].0).collect();
        let mut shuffled = items.clone();
        shuffled.reverse();
        shuffled.swap(0, 2);
        let again: Vec<NodeId> = linearize(&shuffled)
            .iter()
            .map(|&i| shuffled[i].0)
            .collect();
        assert_eq!(canon, again);
    }

    #[test]
    fn missing_parents_and_cycles_are_total() {
        // parent 9.9 absent (external); x↔y cycle (malformed) — no panic, deterministic.
        let items = vec![
            (id(1, 5), vec![id(9, 9)]),
            (id(1, 7), vec![id(1, 8)]), // cycle x→y
            (id(1, 8), vec![id(1, 7)]), // cycle y→x
        ];
        let a = linearize(&items);
        let b = linearize(&items);
        assert_eq!(a, b);
        assert_eq!(a.len(), 3);
        assert_eq!(items[a[0]].0, id(1, 5));
    }
}
