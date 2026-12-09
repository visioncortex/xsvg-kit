//! Frontiers and coverage — `docs/Store.md` §5.
//!
//! A frontier maps `site → seq`. It **covers** `(site, seq)` iff `seq ≤ F[site]`.
//! Coverage is the discard rule that makes deletion idempotent: a piece
//! resurrected by a sloppy transport re-unions to the same state.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

#[derive(Clone, Default, PartialEq, Eq, Debug, Serialize, Deserialize)]
pub struct Frontier(pub BTreeMap<u32, u32>);

/// Unpack a packed commit/op id (`docs/Format.md` §2) without pulling in
/// `xsvg-dom`: the store is deliberately id-agnostic beyond `(site, seq)`.
pub fn split_id(packed: u64) -> (u32, u32) {
    ((packed >> 32) as u32, packed as u32)
}

impl Frontier {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn covers(&self, packed_id: u64) -> bool {
        let (site, seq) = split_id(packed_id);
        self.0.get(&site).is_some_and(|&max| seq <= max)
    }

    /// Raise the entry for this id (idempotent, monotone).
    pub fn observe(&mut self, packed_id: u64) {
        let (site, seq) = split_id(packed_id);
        let slot = self.0.entry(site).or_insert(0);
        *slot = (*slot).max(seq);
    }

    /// Pointwise max — the union of what two frontiers cover.
    pub fn union(&self, other: &Frontier) -> Frontier {
        let mut out = self.0.clone();
        for (&site, &seq) in &other.0 {
            let slot = out.entry(site).or_insert(0);
            *slot = (*slot).max(seq);
        }
        Frontier(out)
    }

    /// `true` when `self` covers everything `other` does (pointwise ≥).
    pub fn dominates(&self, other: &Frontier) -> bool {
        other
            .0
            .iter()
            .all(|(site, seq)| self.0.get(site).is_some_and(|s| s >= seq))
    }

    /// Total coverage — the deterministic ranking key for concurrent baselines
    /// (`docs/Store.md` §6.3 rule 1).
    pub fn total(&self) -> u64 {
        self.0.values().map(|&s| s as u64).sum()
    }

    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn id(site: u32, seq: u32) -> u64 {
        (site as u64) << 32 | seq as u64
    }

    #[test]
    fn coverage_is_inclusive_and_site_local() {
        let mut f = Frontier::new();
        f.observe(id(1, 5));
        assert!(f.covers(id(1, 5)), "inclusive at the boundary");
        assert!(f.covers(id(1, 1)));
        assert!(!f.covers(id(1, 6)));
        assert!(!f.covers(id(2, 1)), "unknown site covers nothing");
    }

    #[test]
    fn observe_is_monotone_and_union_is_pointwise_max() {
        let mut a = Frontier::new();
        a.observe(id(1, 9));
        a.observe(id(1, 3));
        assert!(a.covers(id(1, 9)), "observe never lowers");

        let mut b = Frontier::new();
        b.observe(id(1, 4));
        b.observe(id(2, 7));
        let u = a.union(&b);
        assert_eq!(u.0[&1], 9);
        assert_eq!(u.0[&2], 7);
        assert_eq!(u, b.union(&a), "union commutes");
        assert!(u.dominates(&a) && u.dominates(&b));
        assert!(!a.dominates(&b), "incomparable frontiers");
        assert_eq!(u.total(), 16);
    }
}
