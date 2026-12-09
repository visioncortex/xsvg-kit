//! Op wire codec — `docs/Format.md` §3.1.
//!
//! `[version byte][postcard(Op)]`. Decoders never panic on any input (fuzzed:
//! `op_decode`); unknown versions and trailing bytes are typed errors.

use crate::op::Op;

pub const OP_CODEC_VERSION: u8 = 1;

#[derive(Debug, PartialEq, Eq)]
pub enum CodecError {
    Empty,
    UnsupportedVersion(u8),
    Malformed,
    TrailingBytes(usize),
}

impl core::fmt::Display for CodecError {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        match self {
            CodecError::Empty => write!(f, "empty payload"),
            CodecError::UnsupportedVersion(v) => write!(f, "unsupported op codec version {v}"),
            CodecError::Malformed => write!(f, "malformed op payload"),
            CodecError::TrailingBytes(n) => write!(f, "{n} trailing bytes after op"),
        }
    }
}

impl std::error::Error for CodecError {}

pub fn encode_op(op: &Op) -> Vec<u8> {
    let out = vec![OP_CODEC_VERSION];
    // The expect holds because Op contains no floats/maps and no serializer
    // state; pinned by the encode-total property test.
    postcard::to_extend(op, out).expect("postcard encode of Op cannot fail")
}

pub fn decode_op(bytes: &[u8]) -> Result<Op, CodecError> {
    let (&version, rest) = bytes.split_first().ok_or(CodecError::Empty)?;
    if version != OP_CODEC_VERSION {
        return Err(CodecError::UnsupportedVersion(version));
    }
    let (op, remaining) =
        postcard::take_from_bytes::<Op>(rest).map_err(|_| CodecError::Malformed)?;
    if !remaining.is_empty() {
        return Err(CodecError::TrailingBytes(remaining.len()));
    }
    Ok(op)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::op::Anchor;
    use xsvg_dom::{NodeId, RawName, RawNode, DOC_NODE};

    fn sample_ops() -> Vec<Op> {
        vec![
            Op::InsertNode {
                id: NodeId::new(3, 7),
                parent: DOC_NODE,
                prev: Some(NodeId::new(3, 6)),
                payload: RawNode::Element {
                    name: RawName::prefixed("x", "textbox"),
                    attrs: vec![(RawName::local("width"), "120".into())],
                },
            },
            Op::MoveNode {
                id: NodeId::new(1, 2),
                from: Anchor {
                    parent: DOC_NODE,
                    prev: None,
                },
                to: Anchor {
                    parent: NodeId::new(1, 1),
                    prev: Some(NodeId::new(2, 9)),
                },
            },
            Op::SpliceText {
                id: NodeId::new(9, 9),
                at: 4,
                removed: "🎈".into(),
                inserted: "".into(),
            },
        ]
    }

    #[test]
    fn round_trip() {
        for op in sample_ops() {
            assert_eq!(decode_op(&encode_op(&op)).unwrap(), op);
        }
    }

    #[test]
    fn typed_errors() {
        assert_eq!(decode_op(&[]), Err(CodecError::Empty));
        assert_eq!(
            decode_op(&[99, 0, 0]),
            Err(CodecError::UnsupportedVersion(99))
        );
        assert!(matches!(
            decode_op(&[OP_CODEC_VERSION]),
            Err(CodecError::Malformed)
        ));
        let mut bytes = encode_op(&sample_ops()[0]);
        bytes.push(0xAB);
        assert_eq!(decode_op(&bytes), Err(CodecError::TrailingBytes(1)));
    }
}

#[cfg(test)]
mod display_tests {
    use super::*;

    #[test]
    fn errors_display() {
        for e in [
            CodecError::Empty,
            CodecError::UnsupportedVersion(9),
            CodecError::Malformed,
            CodecError::TrailingBytes(3),
        ] {
            assert!(!e.to_string().is_empty());
        }
    }
}
