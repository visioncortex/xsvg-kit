//! The shared, immutable pieces — commit segments (`docs/Store.md` §4) and
//! baselines (§6.1). Kit codec convention: one version byte, then postcard.
//!
//! Pieces are named by the BLAKE3 prefix of their complete bytes
//! ([`crate::name`]), so the name *is* the integrity check and a piece can
//! never be edited in place.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};
use xsvg_store::CommitRecord;

use crate::error::StoreError;
use crate::frontier::Frontier;

pub const SEGMENT_CODEC_VERSION: u8 = 1;
pub const BASELINE_CODEC_VERSION: u8 = 1;

/// A batch of commits from one site — the shared unit of history.
#[derive(Clone, PartialEq, Eq, Debug, Serialize, Deserialize)]
pub struct Segment {
    pub doc: u128,
    pub site: u32,
    pub segseq: u32,
    /// The writing working copy's install id — lets two copies that drew the
    /// same random site detect the collision at union (`docs/Store.md` §3.2).
    pub install: u128,
    /// Ascending `seq`, contiguous with this site's earlier segments.
    pub commits: Vec<CommitRecord>,
    /// Display-only (app version, author label). Never semantic.
    pub meta: BTreeMap<String, String>,
}

/// A snapshot plus the frontier it folds in — the product of compaction.
#[derive(Clone, PartialEq, Eq, Debug, Serialize, Deserialize)]
pub struct Baseline {
    pub doc: u128,
    pub frontier: Frontier,
    /// Snapshot-codec bytes (`docs/Format.md` §6) of the covered set's replay.
    pub state: Vec<u8>,
    /// Ids-included SHA-1 of `state` (`docs/Format.md` §4.1) — verified on load.
    pub state_hash: [u8; 20],
    pub meta: BTreeMap<String, String>,
}

pub fn encode_segment(seg: &Segment) -> Vec<u8> {
    let out = vec![SEGMENT_CODEC_VERSION];
    postcard::to_extend(seg, out).expect("postcard encode of Segment cannot fail")
}

pub fn decode_segment(bytes: &[u8]) -> Result<Segment, StoreError> {
    decode_versioned(bytes, SEGMENT_CODEC_VERSION, "segment")
}

pub fn encode_baseline(base: &Baseline) -> Vec<u8> {
    let out = vec![BASELINE_CODEC_VERSION];
    postcard::to_extend(base, out).expect("postcard encode of Baseline cannot fail")
}

pub fn decode_baseline(bytes: &[u8]) -> Result<Baseline, StoreError> {
    decode_versioned(bytes, BASELINE_CODEC_VERSION, "baseline")
}

fn decode_versioned<T: for<'de> Deserialize<'de>>(
    bytes: &[u8],
    current: u8,
    kind: &'static str,
) -> Result<T, StoreError> {
    let (&version, rest) = bytes
        .split_first()
        .ok_or_else(|| StoreError::Corrupt(format!("empty {kind}")))?;
    if version > current {
        return Err(StoreError::FutureCodec { kind, version });
    }
    if version != current {
        return Err(StoreError::Corrupt(format!(
            "unknown {kind} codec version {version}"
        )));
    }
    let (value, remaining) = postcard::take_from_bytes::<T>(rest)
        .map_err(|_| StoreError::Corrupt(format!("malformed {kind}")))?;
    if !remaining.is_empty() {
        return Err(StoreError::Corrupt(format!(
            "{} trailing bytes after {kind}",
            remaining.len()
        )));
    }
    Ok(value)
}

impl Segment {
    /// The frontier this segment's commits contribute.
    pub fn frontier(&self) -> Frontier {
        let mut f = Frontier::new();
        for c in &self.commits {
            f.observe(c.id);
        }
        f
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn commit(id: u64) -> CommitRecord {
        CommitRecord {
            id,
            parent: None,
            extra_parents: vec![],
            label: "c".into(),
            origin: 0,
            coalesce_key: None,
            created_at_ms: 0,
            ops: vec![],
            state_hash: None,
        }
    }

    fn segment() -> Segment {
        Segment {
            doc: 7,
            site: 3,
            segseq: 1,
            install: 9,
            commits: vec![commit(1 << 32 | 1), commit(1 << 32 | 2)],
            meta: BTreeMap::new(),
        }
    }

    #[test]
    fn segment_round_trips_and_reports_its_frontier() {
        let seg = segment();
        let bytes = encode_segment(&seg);
        assert_eq!(decode_segment(&bytes).unwrap(), seg);
        assert_eq!(seg.frontier().0[&1], 2);
    }

    #[test]
    fn baseline_round_trips() {
        let mut frontier = Frontier::new();
        frontier.observe(1 << 32 | 4);
        let base = Baseline {
            doc: 7,
            frontier,
            state: vec![1, 2, 3],
            state_hash: [4u8; 20],
            meta: BTreeMap::new(),
        };
        assert_eq!(decode_baseline(&encode_baseline(&base)).unwrap(), base);
    }

    #[test]
    fn decoders_are_typed_on_junk_and_refuse_the_future() {
        assert!(matches!(decode_segment(&[]), Err(StoreError::Corrupt(_))));
        assert!(matches!(
            decode_segment(&[SEGMENT_CODEC_VERSION + 1, 0, 0]),
            Err(StoreError::FutureCodec {
                kind: "segment",
                ..
            })
        ));
        assert!(matches!(
            decode_segment(&[SEGMENT_CODEC_VERSION, 0xff]),
            Err(StoreError::Corrupt(_))
        ));

        let mut trailing = encode_segment(&segment());
        trailing.push(0);
        assert!(matches!(
            decode_segment(&trailing),
            Err(StoreError::Corrupt(_))
        ));
    }

    #[test]
    fn arbitrary_bytes_never_panic() {
        // The cheap in-tree stand-in for the `segment_decode` fuzz target
        // (docs/Testing.md §2).
        let mut seed = 0x1234_5678_9abc_def0u64;
        for len in 0..64usize {
            let bytes: Vec<u8> = (0..len)
                .map(|_| {
                    seed = seed
                        .wrapping_mul(6364136223846793005)
                        .wrapping_add(1442695040888963407);
                    (seed >> 33) as u8
                })
                .collect();
            let _ = decode_segment(&bytes);
            let _ = decode_baseline(&bytes);
        }
    }
}
