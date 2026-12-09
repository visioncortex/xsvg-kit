//! Snapshot codec — `docs/Format.md` §6.
//!
//! A snapshot is the pre-order `InsertNode` record stream of the whole
//! document: `(id, parent, prev, payload)` per node. Decoding replays it
//! through total-apply, so a snapshot can never disagree with op semantics.
//! Snapshots are disposable acceleration — state is always re-derivable.

use serde::{Deserialize, Serialize};
use xsvg_dom::{Dom, NodeId, RawNode, DOC_NODE};
use xsvg_edit::{apply, Op};

pub const SNAPSHOT_CODEC_VERSION: u8 = 1;

#[derive(Serialize, Deserialize)]
struct SnapNode {
    id: u64,
    parent: u64,
    prev: Option<u64>,
    payload: RawNode,
}

#[derive(Debug, PartialEq, Eq)]
pub enum SnapshotError {
    Empty,
    UnsupportedVersion(u8),
    Malformed,
    TrailingBytes(usize),
}

impl core::fmt::Display for SnapshotError {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        match self {
            SnapshotError::Empty => write!(f, "empty snapshot payload"),
            SnapshotError::UnsupportedVersion(v) => {
                write!(f, "unsupported snapshot codec version {v}")
            }
            SnapshotError::Malformed => write!(f, "malformed snapshot payload"),
            SnapshotError::TrailingBytes(n) => write!(f, "{n} trailing bytes after snapshot"),
        }
    }
}

impl std::error::Error for SnapshotError {}

pub fn encode_snapshot(dom: &Dom) -> Vec<u8> {
    let mut records = Vec::with_capacity(dom.node_count().saturating_sub(1));
    walk(dom, DOC_NODE, &mut records);
    let out = vec![SNAPSHOT_CODEC_VERSION];
    postcard::to_extend(&records, out).expect("postcard encode of snapshot cannot fail")
}

fn walk(dom: &Dom, parent: NodeId, out: &mut Vec<SnapNode>) {
    let mut prev: Option<NodeId> = None;
    for child in dom.children(parent) {
        let payload = dom
            .payload_of(child)
            .expect("non-document node has a payload");
        out.push(SnapNode {
            id: child.pack(),
            parent: parent.pack(),
            prev: prev.map(NodeId::pack),
            payload,
        });
        walk(dom, child, out);
        prev = Some(child);
    }
}

pub fn decode_snapshot(bytes: &[u8]) -> Result<Dom, SnapshotError> {
    let (&version, rest) = bytes.split_first().ok_or(SnapshotError::Empty)?;
    if version != SNAPSHOT_CODEC_VERSION {
        return Err(SnapshotError::UnsupportedVersion(version));
    }
    let (records, remaining) =
        postcard::take_from_bytes::<Vec<SnapNode>>(rest).map_err(|_| SnapshotError::Malformed)?;
    if !remaining.is_empty() {
        return Err(SnapshotError::TrailingBytes(remaining.len()));
    }
    let mut dom = Dom::new();
    for r in &records {
        apply(
            &mut dom,
            &Op::InsertNode {
                id: NodeId::unpack(r.id),
                parent: NodeId::unpack(r.parent),
                prev: r.prev.map(NodeId::unpack),
                payload: r.payload.clone(),
            },
        );
    }
    Ok(dom)
}

#[cfg(test)]
mod tests {
    use super::*;
    use xsvg_dom::RawName;

    #[test]
    fn snapshot_round_trips_structure_and_ids() {
        let mut dom = Dom::new();
        let mk = |seq: u32| NodeId::new(1, seq);
        let ins = |dom: &mut Dom, seq: u32, parent: NodeId, prev: Option<NodeId>, p: RawNode| {
            apply(
                dom,
                &Op::InsertNode {
                    id: mk(seq),
                    parent,
                    prev,
                    payload: p,
                },
            );
        };
        ins(
            &mut dom,
            1,
            DOC_NODE,
            None,
            RawNode::Element {
                name: RawName::local("svg"),
                attrs: vec![(RawName::local("viewBox"), "0 0 10 10".into())],
            },
        );
        ins(
            &mut dom,
            2,
            mk(1),
            None,
            RawNode::Element {
                name: RawName::prefixed("x", "textbox"),
                attrs: vec![],
            },
        );
        ins(&mut dom, 3, mk(2), None, RawNode::Text("héllo 🎈".into()));
        ins(
            &mut dom,
            4,
            mk(1),
            Some(mk(2)),
            RawNode::Comment("c".into()),
        );
        ins(
            &mut dom,
            5,
            mk(1),
            None,
            RawNode::Pi {
                target: "t".into(),
                data: "d".into(),
            },
        );

        let restored = decode_snapshot(&encode_snapshot(&dom)).unwrap();
        assert_eq!(restored.structural_hash(true), dom.structural_hash(true));
    }

    #[test]
    fn typed_errors() {
        assert!(matches!(decode_snapshot(&[]), Err(SnapshotError::Empty)));
        assert!(matches!(
            decode_snapshot(&[7, 1]),
            Err(SnapshotError::UnsupportedVersion(7))
        ));
        assert!(matches!(
            decode_snapshot(&[SNAPSHOT_CODEC_VERSION, 0xFF, 0xFF]),
            Err(SnapshotError::Malformed)
        ));
    }
}
