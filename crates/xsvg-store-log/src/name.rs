//! The filename grammar — `docs/Store.md` Appendix A. Names are normative:
//! anything that does not match is ignored by readers (forward compatibility,
//! and tolerance for transport droppings like `.DS_Store` or sync-conflict
//! copies).
//!
//! ```text
//! segment   = site "-" segseq "-" hash ".seg"      site = 8 lhex
//! baseline  = "base-" hash ".seg"                  segseq = 8 digits
//!                                                  hash = 16 lhex
//! ```

/// Hash prefix length in a filename, in hex digits (`docs/Store.md` §4.1).
pub const NAME_HASH_HEX: usize = 16;

/// The temp prefix used for write-then-rename. Excluded by the grammar, so a
/// partially written piece is invisible to readers (`docs/Store.md` §4.2).
pub const TMP_PREFIX: &str = ".tmp-";

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum PieceName {
    Segment {
        site: u32,
        segseq: u32,
        hash: [u8; 8],
    },
    Baseline {
        hash: [u8; 8],
    },
}

impl PieceName {
    pub fn hash(&self) -> [u8; 8] {
        match self {
            PieceName::Segment { hash, .. } | PieceName::Baseline { hash } => *hash,
        }
    }

    pub fn is_baseline(&self) -> bool {
        matches!(self, PieceName::Baseline { .. })
    }

    pub fn to_filename(&self) -> String {
        match self {
            PieceName::Segment { site, segseq, hash } => {
                format!("{site:08x}-{segseq:08}-{}.seg", hex(hash))
            }
            PieceName::Baseline { hash } => format!("base-{}.seg", hex(hash)),
        }
    }

    /// Parse a filename. `None` = does not match the grammar ⇒ ignore the file.
    pub fn parse(name: &str) -> Option<Self> {
        let body = name.strip_suffix(".seg")?;
        if let Some(h) = body.strip_prefix("base-") {
            return Some(PieceName::Baseline {
                hash: parse_hash(h)?,
            });
        }
        // site "-" segseq "-" hash — split from the right so the fixed-width
        // fields are unambiguous even if a future field grows.
        let (rest, h) = body.rsplit_once('-')?;
        let (site, segseq) = rest.split_once('-')?;
        if site.len() != 8 || segseq.len() != 8 {
            return None;
        }
        if !site.bytes().all(is_lhex) || !segseq.bytes().all(|b| b.is_ascii_digit()) {
            return None;
        }
        Some(PieceName::Segment {
            site: u32::from_str_radix(site, 16).ok()?,
            segseq: segseq.parse().ok()?,
            hash: parse_hash(h)?,
        })
    }
}

/// The name's hash field for a piece's bytes: the BLAKE3-256 prefix
/// (`docs/Store.md` §4.1). The hash is never stored *inside* the file — the
/// name is the integrity check.
pub fn piece_hash(bytes: &[u8]) -> [u8; 8] {
    let full = blake3::hash(bytes);
    let mut out = [0u8; 8];
    out.copy_from_slice(&full.as_bytes()[..8]);
    out
}

/// Full BLAKE3-256, used for the deterministic baseline tie-break
/// (`docs/Store.md` §6.3) and for content-addressed assets (§9).
pub fn full_hash(bytes: &[u8]) -> [u8; 32] {
    *blake3::hash(bytes).as_bytes()
}

fn parse_hash(s: &str) -> Option<[u8; 8]> {
    if s.len() != NAME_HASH_HEX || !s.bytes().all(is_lhex) {
        return None;
    }
    let mut out = [0u8; 8];
    for (i, byte) in out.iter_mut().enumerate() {
        *byte = u8::from_str_radix(&s[i * 2..i * 2 + 2], 16).ok()?;
    }
    Some(out)
}

fn is_lhex(b: u8) -> bool {
    b.is_ascii_digit() || (b'a'..=b'f').contains(&b)
}

pub fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn segment_and_baseline_names_round_trip() {
        let seg = PieceName::Segment {
            site: 0xdead_beef,
            segseq: 42,
            hash: [1, 2, 3, 4, 5, 6, 7, 8],
        };
        let name = seg.to_filename();
        assert_eq!(name, "deadbeef-00000042-0102030405060708.seg");
        assert_eq!(PieceName::parse(&name), Some(seg));

        let base = PieceName::Baseline { hash: [0xff; 8] };
        let name = base.to_filename();
        assert_eq!(name, "base-ffffffffffffffff.seg");
        assert_eq!(PieceName::parse(&name), Some(base));
    }

    #[test]
    fn non_matching_names_are_ignored() {
        for bad in [
            ".DS_Store",
            "cache",
            "deadbeef-00000042-0102030405060708.seg.bak",
            "DEADBEEF-00000042-0102030405060708.seg", // uppercase hex
            "deadbee-00000042-0102030405060708.seg",  // short site
            "deadbeef-4200-0102030405060708.seg",     // short segseq
            "deadbeef-0000004x-0102030405060708.seg", // non-digit segseq
            "deadbeef-00000042-01020304050607.seg",   // short hash
            "base-0102030405060708 (conflicted copy).seg",
            "base.seg",
            ".tmp-deadbeef-00000042-0102030405060708.seg",
        ] {
            assert_eq!(PieceName::parse(bad), None, "{bad} must be ignored");
        }
    }

    #[test]
    fn piece_hash_is_the_blake3_prefix() {
        let h = piece_hash(b"abc");
        assert_eq!(h, blake3::hash(b"abc").as_bytes()[..8]);
        assert_eq!(hex(&h).len(), NAME_HASH_HEX);
    }
}
