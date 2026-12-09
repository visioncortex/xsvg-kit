//! Persist-bridge batch types + codec — `docs/Format.md` §10.
//!
//! One batch = one CRC-framed, fsynced frame in the store's pending log
//! (`docs/Store.md` §7.2) on the native side. Ids travel packed
//! (`u64`, `docs/Format.md` §2); ops travel individually pre-encoded with the
//! op codec so store rows drop straight in.

use serde::{Deserialize, Serialize};
use xsvg_history::{Commit, Origin};

pub const BATCH_CODEC_VERSION: u8 = 2;

/// Immutable source information for one document. Local paths belong to the host.
#[derive(Clone, PartialEq, Eq, Debug, Serialize, Deserialize)]
pub struct DocumentOrigin {
    pub kind: OriginKind,
    pub filename: Option<String>,
    pub format: Option<SourceFormat>,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum OriginKind {
    Created,
    Opened,
    Imported,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum SourceFormat {
    Svg,
    Xsvg,
}

impl DocumentOrigin {
    pub fn valid(&self) -> bool {
        self.filename
            .as_deref()
            .is_none_or(|s| !s.is_empty() && !s.contains(['/', '\\', '\0']))
    }
}

#[derive(Clone, PartialEq, Eq, Debug, Serialize, Deserialize)]
pub struct CommitRecord {
    pub id: u64,
    pub parent: Option<u64>,
    pub extra_parents: Vec<u64>,
    pub label: String,
    pub origin: u8,
    pub coalesce_key: Option<u64>,
    pub created_at_ms: i64,
    /// Each op encoded with the op codec (version byte included).
    #[serde(serialize_with = "serialize_ops")]
    pub ops: Vec<Vec<u8>>,
    /// SHA-1 content hash of the state this commit produced (`Format.md` §4.1).
    pub state_hash: Option<[u8; 20]>,
}

// Postcard represents bytes and Vec<u8> identically. Bulk-copy each already
// encoded op instead of dispatching one serializer call per byte.
fn serialize_ops<S: serde::Serializer>(ops: &[Vec<u8>], serializer: S) -> Result<S::Ok, S::Error> {
    struct Bytes<'a>(&'a [u8]);
    impl Serialize for Bytes<'_> {
        fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
            serializer.serialize_bytes(self.0)
        }
    }
    serializer.collect_seq(ops.iter().map(|op| Bytes(op)))
}

#[derive(Clone, PartialEq, Eq, Debug, Serialize, Deserialize)]
pub struct RefUpdate {
    pub name: String,
    /// 0 = branch, 1 = tag (`docs/Format.md` §5).
    pub kind: u8,
    /// `None` deletes the ref.
    pub commit: Option<u64>,
}

/// Persisted HEAD (`docs/Format.md` §5): at a branch tip, detached at a
/// commit, or **on a branch behind its tip** — the undo position. `RefAt`
/// keeps redo alive across reopen (`docs/History.md` §2.1) and is distinct
/// from `Detached` because the two fork differently on the next edit;
/// `commit: None` is the pre-history position (undone past the first commit).
#[derive(Clone, PartialEq, Eq, Debug, Serialize, Deserialize)]
pub enum HeadState {
    Ref(String),
    Detached(u64),
    RefAt { name: String, commit: Option<u64> },
}

impl HeadState {
    /// Canonical mapping from an in-memory head position. `branch_tip` is the
    /// current target of `branch` (if any). Returns `None` only for the
    /// unreachable no-branch/no-commit position.
    pub fn of(branch: Option<&str>, commit: Option<u64>, branch_tip: Option<u64>) -> Option<Self> {
        match (branch, commit) {
            (Some(b), Some(c)) if branch_tip == Some(c) => Some(HeadState::Ref(b.to_owned())),
            (Some(b), c) => Some(HeadState::RefAt {
                name: b.to_owned(),
                commit: c,
            }),
            (None, Some(c)) => Some(HeadState::Detached(c)),
            (None, None) => None,
        }
    }
}

#[derive(Clone, PartialEq, Eq, Debug, Serialize, Deserialize)]
pub struct SnapshotRecord {
    pub commit: u64,
    /// Snapshot-codec bytes (`docs/Format.md` §6).
    pub state: Vec<u8>,
}

#[derive(Clone, PartialEq, Eq, Debug, Default, Serialize, Deserialize)]
pub struct PersistBatch {
    pub commits: Vec<CommitRecord>,
    pub ref_updates: Vec<RefUpdate>,
    pub head: Option<HeadState>,
    pub snapshot: Option<SnapshotRecord>,
    pub document_origin: Option<DocumentOrigin>,
}

impl PersistBatch {
    pub fn is_empty(&self) -> bool {
        self.document_origin.is_none()
            && self.commits.is_empty()
            && self.ref_updates.is_empty()
            && self.head.is_none()
            && self.snapshot.is_none()
    }
}

#[derive(Debug, PartialEq, Eq)]
pub enum BatchError {
    Empty,
    UnsupportedVersion(u8),
    Malformed,
    TrailingBytes(usize),
}

impl core::fmt::Display for BatchError {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        match self {
            BatchError::Empty => write!(f, "empty batch payload"),
            BatchError::UnsupportedVersion(v) => write!(f, "unsupported batch codec version {v}"),
            BatchError::Malformed => write!(f, "malformed batch payload"),
            BatchError::TrailingBytes(n) => write!(f, "{n} trailing bytes after batch"),
        }
    }
}

impl std::error::Error for BatchError {}

pub fn encode_batch(batch: &PersistBatch) -> Vec<u8> {
    if batch.document_origin.is_some() {
        postcard::to_extend(batch, vec![BATCH_CODEC_VERSION])
    } else {
        let v1 = (
            &batch.commits,
            &batch.ref_updates,
            &batch.head,
            &batch.snapshot,
        );
        postcard::to_extend(&v1, vec![1])
    }
    .expect("postcard encode of PersistBatch cannot fail")
}

/// A live document's large, immutable history rows can be copied into each
/// autosave verbatim. References, origin and the checkout always come from
/// the current snapshot. One cache belongs to exactly one document.
#[derive(Default)]
pub struct BatchExportCache {
    rows: std::collections::HashMap<u64, Vec<u8>>,
    bytes: usize,
}

impl BatchExportCache {
    const MIN_ROW: usize = 4096;
    const CAPACITY: usize = 16 * 1024 * 1024;

    /// A reopened batch already contains encoded ops. Retain large immutable
    /// rows now, before the first autosave has to re-encode the import.
    pub fn prime(&mut self, records: &[CommitRecord]) {
        for record in records {
            let payload = record.label.len() + record.ops.iter().map(Vec::len).sum::<usize>();
            if !(Self::MIN_ROW..=Self::CAPACITY - self.bytes).contains(&payload)
                || self.rows.contains_key(&record.id)
            {
                continue;
            }
            let row = postcard::to_stdvec(record).expect("commit record");
            if row.len() <= Self::CAPACITY - self.bytes {
                self.bytes += row.len();
                self.rows.insert(record.id, row);
            }
        }
    }

    pub fn encode<'a>(
        &mut self,
        commits: impl ExactSizeIterator<Item = &'a Commit>,
        refs: &[RefUpdate],
        head: &Option<HeadState>,
        origin: &Option<DocumentOrigin>,
    ) -> Vec<u8> {
        // Postcard sequences are a length followed by the encoded values.
        let version = if origin.is_some() {
            BATCH_CODEC_VERSION
        } else {
            1
        };
        let mut out = Vec::with_capacity(self.bytes + 1);
        out.push(version);
        out = postcard::to_extend(&commits.len(), out).expect("commit count");
        for commit in commits {
            let id = commit.id.pack();
            if let Some(bytes) = self.rows.get(&id) {
                out.extend_from_slice(bytes);
            } else {
                let start = out.len();
                out = postcard::to_extend(&CommitRecord::from_commit(commit), out)
                    .expect("commit record");
                let len = out.len() - start;
                if len >= Self::MIN_ROW && self.bytes + len <= Self::CAPACITY {
                    self.rows.insert(id, out[start..].to_vec());
                    self.bytes += len;
                }
            }
        }
        let tail = (refs, head, None::<SnapshotRecord>);
        out = postcard::to_extend(&tail, out).expect("batch checkout");
        if origin.is_some() {
            out = postcard::to_extend(origin, out).expect("document origin");
        }
        out
    }
}

pub fn decode_batch(bytes: &[u8]) -> Result<PersistBatch, BatchError> {
    let (&version, rest) = bytes.split_first().ok_or(BatchError::Empty)?;
    let (batch, remaining) = match version {
        1 => {
            let ((commits, ref_updates, head, snapshot), tail) =
                postcard::take_from_bytes(rest).map_err(|_| BatchError::Malformed)?;
            (
                PersistBatch {
                    commits,
                    ref_updates,
                    head,
                    snapshot,
                    document_origin: None,
                },
                tail,
            )
        }
        BATCH_CODEC_VERSION => {
            let (batch, tail) = postcard::take_from_bytes::<PersistBatch>(rest)
                .map_err(|_| BatchError::Malformed)?;
            if !batch
                .document_origin
                .as_ref()
                .is_some_and(DocumentOrigin::valid)
            {
                return Err(BatchError::Malformed);
            }
            (batch, tail)
        }
        _ => return Err(BatchError::UnsupportedVersion(version)),
    };
    if !remaining.is_empty() {
        return Err(BatchError::TrailingBytes(remaining.len()));
    }
    Ok(batch)
}

// ------------------------------------------------ history ↔ wire conversion

pub fn origin_to_wire(o: Origin) -> u8 {
    match o {
        Origin::User => 0,
        Origin::Gesture => 1,
        Origin::Import => 2,
        Origin::Programmatic => 3,
        Origin::Replay => 4,
    }
}

pub fn origin_from_wire(v: u8) -> Origin {
    match v {
        1 => Origin::Gesture,
        2 => Origin::Import,
        3 => Origin::Programmatic,
        4 => Origin::Replay,
        _ => Origin::User,
    }
}

impl CommitRecord {
    pub fn from_commit(c: &Commit) -> Self {
        Self {
            id: c.id.pack(),
            parent: c.parent.map(|p| p.pack()),
            extra_parents: c.extra_parents.iter().map(|p| p.pack()).collect(),
            label: c.meta.label.clone(),
            origin: origin_to_wire(c.meta.origin),
            coalesce_key: c.meta.coalesce_key,
            created_at_ms: c.meta.created_at_ms,
            ops: c.ops.iter().map(xsvg_edit::encode_op).collect(),
            state_hash: c.state_hash,
        }
    }

    /// Decode back into a history commit. Fails typed on any bad op row.
    pub fn to_commit(&self) -> Result<Commit, BatchError> {
        use xsvg_dom::NodeId;
        let ops = self
            .ops
            .iter()
            .map(|bytes| xsvg_edit::decode_op(bytes).map_err(|_| BatchError::Malformed))
            .collect::<Result<Vec<_>, _>>()?;
        Ok(Commit {
            id: NodeId::unpack(self.id),
            parent: self.parent.map(NodeId::unpack),
            extra_parents: self
                .extra_parents
                .iter()
                .copied()
                .map(NodeId::unpack)
                .collect(),
            meta: xsvg_history::CommitMeta {
                label: self.label.clone(),
                origin: origin_from_wire(self.origin),
                coalesce_key: self.coalesce_key,
                created_at_ms: self.created_at_ms,
            },
            ops,
            state_hash: self.state_hash,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn batch_round_trip_and_errors() {
        let batch = PersistBatch {
            document_origin: None,
            commits: vec![CommitRecord {
                id: 42,
                parent: None,
                extra_parents: vec![],
                label: "root".into(),
                origin: 0,
                coalesce_key: Some(7),
                created_at_ms: 123,
                ops: vec![vec![1, 2, 3]],
                state_hash: Some([7u8; 20]),
            }],
            ref_updates: vec![RefUpdate {
                name: "main".into(),
                kind: 0,
                commit: Some(42),
            }],
            head: Some(HeadState::Ref("main".into())),
            snapshot: None,
        };
        assert_eq!(decode_batch(&encode_batch(&batch)).unwrap(), batch);
        assert_eq!(decode_batch(&[]), Err(BatchError::Empty));
        assert_eq!(decode_batch(&[9]), Err(BatchError::UnsupportedVersion(9)));
    }

    #[test]
    fn cached_exports_match_the_full_codec_across_edits_and_checkouts() {
        let mut cache = BatchExportCache::default();
        let row = |id, parent, label| CommitRecord {
            id,
            parent,
            extra_parents: vec![],
            label,
            origin: 0,
            coalesce_key: None,
            created_at_ms: 123,
            ops: vec![],
            state_hash: None,
        };
        let mut batch = PersistBatch::default();
        batch
            .commits
            .push(row(42, None, "large immutable row".repeat(300)));
        let mut reopened = BatchExportCache::default();
        reopened.prime(&batch.commits);
        assert_eq!(reopened.rows.len(), 1);
        for i in 0..3 {
            if i == 1 {
                batch.document_origin = Some(DocumentOrigin {
                    kind: OriginKind::Created,
                    filename: None,
                    format: None,
                });
                batch.commits.push(row(43, Some(42), "Type".into()));
                batch.ref_updates.push(RefUpdate {
                    name: "main".into(),
                    kind: 0,
                    commit: Some(43),
                });
                batch.head = Some(HeadState::Ref("main".into()));
            } else if i == 2 {
                batch.head = Some(HeadState::RefAt {
                    name: "main".into(),
                    commit: Some(42),
                });
            }
            let commits: Vec<_> = batch
                .commits
                .iter()
                .map(|r| r.to_commit().unwrap())
                .collect();
            assert_eq!(
                cache.encode(
                    commits.iter(),
                    &batch.ref_updates,
                    &batch.head,
                    &batch.document_origin
                ),
                encode_batch(&batch)
            );
            assert_eq!(cache.rows.len(), 1);
            assert_eq!(
                reopened.encode(
                    commits.iter(),
                    &batch.ref_updates,
                    &batch.head,
                    &batch.document_origin
                ),
                encode_batch(&batch)
            );
        }
    }

    #[test]
    fn every_head_state_round_trips() {
        for head in [
            HeadState::Ref("main".into()),
            HeadState::Detached(42),
            HeadState::RefAt {
                name: "main".into(),
                commit: Some(42),
            },
            HeadState::RefAt {
                name: "dev".into(),
                commit: None,
            },
        ] {
            let batch = PersistBatch {
                head: Some(head.clone()),
                ..Default::default()
            };
            assert_eq!(
                decode_batch(&encode_batch(&batch)).unwrap().head,
                Some(head)
            );
        }
    }

    #[test]
    fn head_state_of_maps_every_position() {
        use HeadState::*;
        assert_eq!(
            HeadState::of(Some("main"), Some(3), Some(3)),
            Some(Ref("main".into()))
        );
        assert_eq!(
            HeadState::of(Some("main"), Some(2), Some(3)),
            Some(RefAt {
                name: "main".into(),
                commit: Some(2)
            }),
            "undo position keeps its branch"
        );
        assert_eq!(
            HeadState::of(Some("dev"), None, Some(3)),
            Some(RefAt {
                name: "dev".into(),
                commit: None
            }),
            "pre-history keeps its branch"
        );
        assert_eq!(HeadState::of(None, Some(7), None), Some(Detached(7)));
        assert_eq!(HeadState::of(None, None, None), None);
    }
}

#[cfg(test)]
mod wire_tests {
    use super::*;

    #[test]
    fn origin_wire_round_trips_and_errors_display() {
        for o in [
            Origin::User,
            Origin::Gesture,
            Origin::Import,
            Origin::Programmatic,
            Origin::Replay,
        ] {
            assert_eq!(origin_from_wire(origin_to_wire(o)), o);
        }
        assert_eq!(
            origin_from_wire(200),
            Origin::User,
            "unknown wire value degrades to User"
        );
        for e in [
            BatchError::Empty,
            BatchError::UnsupportedVersion(2),
            BatchError::Malformed,
            BatchError::TrailingBytes(1),
        ] {
            assert!(!e.to_string().is_empty());
        }
    }

    #[test]
    fn commit_record_to_commit_round_trips_through_real_ops() {
        use xsvg_dom::{NodeId, RawName, RawNode};
        use xsvg_history::{Commit, CommitMeta};
        let commit = Commit {
            id: NodeId::new(2, 5),
            parent: Some(NodeId::new(2, 4)),
            extra_parents: vec![NodeId::new(3, 1)],
            meta: CommitMeta {
                label: "m".into(),
                origin: Origin::Gesture,
                coalesce_key: Some(4),
                created_at_ms: 77,
            },
            ops: vec![
                xsvg_edit::Op::SetAttr {
                    id: NodeId::new(2, 2),
                    name: RawName::local("x"),
                    new: Some("1".into()),
                    old: None,
                },
                xsvg_edit::Op::InsertNode {
                    id: NodeId::new(2, 3),
                    parent: NodeId::new(2, 2),
                    prev: None,
                    payload: RawNode::Text("t".into()),
                },
            ],
            state_hash: Some([3u8; 20]),
        };
        let rec = CommitRecord::from_commit(&commit);
        // Existing files use the ordinary Vec<Vec<u8>> serializer for ops.
        let original = (
            rec.id,
            rec.parent,
            &rec.extra_parents,
            &rec.label,
            rec.origin,
            rec.coalesce_key,
            rec.created_at_ms,
            &rec.ops,
            rec.state_hash,
        );
        assert_eq!(
            postcard::to_stdvec(&rec).unwrap(),
            postcard::to_stdvec(&original).unwrap()
        );
        let back = rec.to_commit().unwrap();
        assert_eq!(back.id, commit.id);
        assert_eq!(back.extra_parents, commit.extra_parents);
        assert_eq!(back.ops, commit.ops);
        assert_eq!(back.state_hash, commit.state_hash);
        assert_eq!(back.meta.coalesce_key, Some(4));
    }
}
