//! Per-site Lamport allocator — `docs/Format.md` §2.
//!
//! One counter per site mints ids for nodes, ops, and commits alike. Importing
//! foreign commits must [`SiteClock::observe`] their ids first (Lamport
//! discipline: local seq always exceeds everything observed).

use xsvg_dom::NodeId;

#[derive(Debug, Clone)]
pub struct SiteClock {
    site: u32,
    next_seq: u32,
}

impl SiteClock {
    /// `site` 0 is reserved for document-creation import (`docs/Format.md` §2);
    /// interactive sessions use sites ≥ 1 allocated by the store.
    pub fn new(site: u32) -> Self {
        Self { site, next_seq: 1 } // seq 0 is never minted (DOC_NODE is (0,0))
    }

    pub fn site(&self) -> u32 {
        self.site
    }

    pub fn mint(&mut self) -> NodeId {
        let id = NodeId::new(self.site, self.next_seq);
        self.next_seq = self.next_seq.checked_add(1).expect("site clock exhausted");
        id
    }

    /// Lamport bump: ensure everything minted later is causally after `seen`.
    pub fn observe(&mut self, seen: NodeId) {
        if seen.seq >= self.next_seq {
            self.next_seq = seen.seq.checked_add(1).expect("site clock exhausted");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mints_monotonic_and_observes() {
        let mut c = SiteClock::new(2);
        let a = c.mint();
        let b = c.mint();
        assert!(a.lamport_cmp(b).is_lt());
        c.observe(NodeId::new(7, 100));
        let d = c.mint();
        assert_eq!(d, NodeId::new(2, 101));
        assert!(NodeId::new(7, 100).lamport_cmp(d).is_lt());
    }
}
