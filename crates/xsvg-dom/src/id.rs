//! Stable node identity — `docs/Format.md` §2.
//!
//! One id space: nodes, ops, and commits all draw from the same per-site counter.
//! `seq` is a Lamport clock; `(seq, site)` is the canonical tiebreak order.

use serde::{Deserialize, Serialize};

/// A stable identity: `(site, seq)`. Packs to a single `u64` for storage / JS BigInt.
///
/// The derived `Ord` compares `(site, seq)` (useful for maps); **canonical Lamport
/// order is [`NodeId::lamport_cmp`]**, which compares `(seq, site)` — the tiebreak
/// rule of the canonical linearization (`docs/Format.md` §9.1).
#[derive(Copy, Clone, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[cfg_attr(feature = "fuzzing", derive(arbitrary::Arbitrary))]
pub struct NodeId {
    pub site: u32,
    pub seq: u32,
}

/// The document node: always exists, never created/removed/moved by ops.
/// Reserved per `docs/Format.md` §2 (site 0 is the import site; seq 0 is never
/// allocated by a clock).
pub const DOC_NODE: NodeId = NodeId { site: 0, seq: 0 };

impl NodeId {
    pub const fn new(site: u32, seq: u32) -> Self {
        Self { site, seq }
    }

    /// Pack to `site << 32 | seq` (`docs/Format.md` §2).
    pub const fn pack(self) -> u64 {
        (self.site as u64) << 32 | self.seq as u64
    }

    pub const fn unpack(packed: u64) -> Self {
        Self {
            site: (packed >> 32) as u32,
            seq: packed as u32,
        }
    }

    /// Canonical Lamport order: ascending `(seq, site)`.
    pub fn lamport_cmp(self, other: Self) -> core::cmp::Ordering {
        (self.seq, self.site).cmp(&(other.seq, other.site))
    }

    /// Parse the wire form back (`n<base36>`); `None` on anything else.
    pub fn from_wire(s: &str) -> Option<Self> {
        let digits = s.strip_prefix('n')?;
        if digits.is_empty() || digits.len() > 13 {
            return None;
        }
        let mut n: u64 = 0;
        for b in digits.bytes() {
            let v = match b {
                b'0'..=b'9' => (b - b'0') as u64,
                b'a'..=b'z' => (b - b'a') as u64 + 10,
                _ => return None,
            };
            n = n.checked_mul(36)?.checked_add(v)?;
        }
        Some(Self::unpack(n))
    }

    /// Wire form for markup and the JS host: `n<base36(packed)>`
    /// (`docs/Rendering.md` §4).
    pub fn wire(self) -> String {
        let mut n = self.pack();
        if n == 0 {
            return "n0".into();
        }
        let mut buf = [0u8; 14]; // "n" + up to 13 base36 digits for u64
        let mut i = buf.len();
        while n > 0 {
            i -= 1;
            buf[i] = b"0123456789abcdefghijklmnopqrstuvwxyz"[(n % 36) as usize];
            n /= 36;
        }
        i -= 1;
        buf[i] = b'n';
        core::str::from_utf8(&buf[i..]).unwrap().to_owned()
    }
}

impl core::fmt::Debug for NodeId {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        write!(f, "{}.{}", self.site, self.seq)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pack_round_trips() {
        for id in [
            DOC_NODE,
            NodeId::new(1, 1),
            NodeId::new(u32::MAX, u32::MAX),
            NodeId::new(7, 0),
        ] {
            assert_eq!(NodeId::unpack(id.pack()), id);
        }
    }

    #[test]
    fn lamport_order_is_seq_major() {
        // seq dominates…
        assert!(NodeId::new(9, 1).lamport_cmp(NodeId::new(1, 2)).is_lt());
        // …site breaks ties.
        assert!(NodeId::new(1, 5).lamport_cmp(NodeId::new(2, 5)).is_lt());
    }

    #[test]
    fn wire_form() {
        assert_eq!(DOC_NODE.wire(), "n0");
        assert_eq!(NodeId::new(0, 35).wire(), "nz");
        assert_eq!(NodeId::new(0, 36).wire(), "n10");
    }

    #[test]
    fn wire_round_trips_and_rejects_junk() {
        for id in [
            DOC_NODE,
            NodeId::new(1, 1),
            NodeId::new(7, 12345),
            NodeId::new(u32::MAX, u32::MAX),
        ] {
            assert_eq!(NodeId::from_wire(&id.wire()), Some(id));
        }
        for junk in ["", "n", "x12", "n-3", "nZZ!", "n11111111111111111111"] {
            assert_eq!(NodeId::from_wire(junk), None, "{junk:?}");
        }
    }
}
