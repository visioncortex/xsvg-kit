//! Content-addressed state hashes — `docs/Format.md` §4.1.
//!
//! Git's trick, applied to the DOM: every node's hash is SHA-1 over a
//! canonical, length-framed encoding of its own content plus its children's
//! hashes (a Merkle tree). The document hash is the document node's hash.
//!
//! This is the **fidelity pin** for time travel: every commit records the
//! document hash of the state it produced; every checkout/undo/redo verifies
//! the materialized state against it. Unlike `structural_hash` (a fast
//! in-process test aid), this encoding is canonical and durable — it must
//! never change without a format epoch bump.
//!
//! Object format (deliberately git-shaped):
//!
//! ```text
//! hash(node) = SHA1( "xsvgnode " + decimal(len(body)) + "\0" + body )
//! body       = kind:u8
//!              [ id:u64le ]                     — iff ids are included
//!              fields…                          — per kind, see below
//!              [ count:u32le  child-hash*20B… ] — container kinds only
//! string     = len:u32le + utf8-bytes
//! name       = has_prefix:u8 + [prefix:string] + local:string
//! kinds      : 0=document  1=element(name, attr-count:u32le, (name,value)…)
//!              2=text(string)  3=comment(string)  4=pi(target, data)
//! ```
//!
//! Attribute **order participates** (source order is part of document
//! fidelity, `docs/Dom.md` §1.2).

use sha1::{Digest, Sha1};

use crate::id::NodeId;
use crate::tree::{Dom, RawName};

pub type ContentHash = [u8; 20];

pub fn hex(h: &ContentHash) -> String {
    h.iter().map(|b| format!("{b:02x}")).collect()
}

impl Dom {
    /// The document's content hash. `include_ids = true` pins *identity*
    /// fidelity too (replay must reproduce NodeIds exactly) — this is what
    /// commits record. `false` hashes pure content (export-equivalence).
    pub fn content_hash(&self, include_ids: bool) -> ContentHash {
        self.hash_subtree(self.doc_node(), include_ids, include_ids)
    }

    /// Identity-sensitive subtree digest, shared by history and publication.
    pub fn subtree_digest(&self, id: NodeId) -> Option<ContentHash> {
        self.exists(id).then(|| self.hash_subtree(id, true, true))
    }

    fn hash_subtree(&self, id: NodeId, include_ids: bool, cached: bool) -> ContentHash {
        if cached {
            *self
                .state_digest(id)
                .get_or_init(|| self.encode_digest(id, true, true))
        } else {
            self.encode_digest(id, include_ids, false)
        }
    }

    fn encode_digest(&self, id: NodeId, include_ids: bool, cached: bool) -> ContentHash {
        let mut body = Vec::new();
        let kind_tag: u8;
        let mut container = false;

        // Kind + own fields. Uses public reads only — the encoding is
        // reproducible by any implementation of the format.
        if id == self.doc_node() {
            kind_tag = 0;
            container = true;
            body.push(kind_tag);
            push_id(&mut body, id, include_ids);
        } else if let Some(name) = self.name_of(id) {
            kind_tag = 1;
            container = true;
            body.push(kind_tag);
            push_id(&mut body, id, include_ids);
            push_name(&mut body, &name);
            let attrs = self.attrs_of(id);
            body.extend((attrs.len() as u32).to_le_bytes());
            for (n, v) in &attrs {
                push_name(&mut body, n);
                push_str(&mut body, v);
            }
        } else if let Some(t) = self.text_of(id) {
            kind_tag = 2;
            body.push(kind_tag);
            push_id(&mut body, id, include_ids);
            push_str(&mut body, t);
        } else {
            match self.payload_of(id) {
                Some(crate::tree::RawNode::Comment(c)) => {
                    kind_tag = 3;
                    body.push(kind_tag);
                    push_id(&mut body, id, include_ids);
                    push_str(&mut body, &c);
                }
                Some(crate::tree::RawNode::Pi { target, data }) => {
                    kind_tag = 4;
                    body.push(kind_tag);
                    push_id(&mut body, id, include_ids);
                    push_str(&mut body, &target);
                    push_str(&mut body, &data);
                }
                _ => unreachable!("every node kind is covered"),
            }
        }

        if container {
            let children = self.children(id);
            body.extend((children.len() as u32).to_le_bytes());
            for c in children {
                body.extend(self.hash_subtree(c, include_ids, cached));
            }
        }

        let mut hasher = Sha1::new();
        hasher.update(b"xsvgnode ");
        hasher.update(body.len().to_string().as_bytes());
        hasher.update([0u8]);
        hasher.update(&body);
        hasher.finalize().into()
    }
}

fn push_id(body: &mut Vec<u8>, id: NodeId, include: bool) {
    if include {
        body.extend(id.pack().to_le_bytes());
    }
}

fn push_str(body: &mut Vec<u8>, s: &str) {
    body.extend((s.len() as u32).to_le_bytes());
    body.extend(s.as_bytes());
}

fn push_name(body: &mut Vec<u8>, n: &RawName) {
    match &n.prefix {
        Some(p) => {
            body.push(1);
            push_str(body, p);
        }
        None => body.push(0),
    }
    push_str(body, &n.local);
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::id::DOC_NODE;
    use crate::tree::{RawName, RawNode};

    fn build() -> Dom {
        let mut d = Dom::new();
        let id = |s| NodeId::new(1, s);
        d.raw_create(
            id(1),
            &RawNode::Element {
                name: RawName::local("svg"),
                attrs: vec![(RawName::local("viewBox"), "0 0 10 10".into())],
            },
        );
        d.raw_attach(id(1), DOC_NODE, None);
        d.raw_create(
            id(2),
            &RawNode::Element {
                name: RawName::prefixed("x", "textbox"),
                attrs: vec![],
            },
        );
        d.raw_attach(id(2), id(1), None);
        d.raw_create(id(3), &RawNode::Text("héllo 🎈".into()));
        d.raw_attach(id(3), id(2), None);
        d
    }

    /// GOLDEN: pins the canonical encoding. If this changes, the on-disk
    /// `state_hash` of every existing document breaks — that is a format
    /// epoch event, never a refactor (docs/Format.md §4.1).
    #[test]
    fn golden_digest_is_stable() {
        assert_eq!(
            hex(&build().content_hash(true)),
            "41e8d6593918175ead1424cbc039df3e900b16e9"
        );
        assert_eq!(
            hex(&build().content_hash(false)),
            "961b112589a2e351a1ce4031080bfd241d65e934"
        );
    }

    #[test]
    fn sensitive_to_everything_it_should_be() {
        let base = build().content_hash(true);

        // attr value
        let mut d = build();
        d.raw_set_attr(
            NodeId::new(1, 1),
            &RawName::local("viewBox"),
            Some("0 0 20 20"),
        );
        assert_ne!(d.content_hash(true), base);

        // attr order (two attrs, swapped by remove+re-add)
        let mut d = build();
        d.raw_set_attr(NodeId::new(1, 1), &RawName::local("width"), Some("5"));
        let a = d.content_hash(true);
        let mut d2 = build();
        d2.raw_set_attr(NodeId::new(1, 1), &RawName::local("viewBox"), None);
        d2.raw_set_attr(NodeId::new(1, 1), &RawName::local("width"), Some("5"));
        d2.raw_set_attr(
            NodeId::new(1, 1),
            &RawName::local("viewBox"),
            Some("0 0 10 10"),
        );
        assert_ne!(
            d2.content_hash(true),
            a,
            "attribute order is part of fidelity"
        );

        // text content
        let mut d = build();
        d.raw_splice_text(NodeId::new(1, 3), 0, 1, "H");
        assert_ne!(d.content_hash(true), base);

        // identity: same content, different id
        let mut d = Dom::new();
        d.raw_create(
            NodeId::new(2, 9),
            &RawNode::Element {
                name: RawName::local("svg"),
                attrs: vec![],
            },
        );
        d.raw_attach(NodeId::new(2, 9), DOC_NODE, None);
        let mut d2 = Dom::new();
        d2.raw_create(
            NodeId::new(3, 4),
            &RawNode::Element {
                name: RawName::local("svg"),
                attrs: vec![],
            },
        );
        d2.raw_attach(NodeId::new(3, 4), DOC_NODE, None);
        assert_ne!(d.content_hash(true), d2.content_hash(true));
        assert_eq!(
            d.content_hash(false),
            d2.content_hash(false),
            "content-only hash ignores ids"
        );
    }

    #[test]
    fn digest_cache_tracks_both_sides_of_moves_and_reused_ids() {
        let mut d = build();
        let id = |s| NodeId::new(1, s);
        let verify =
            |d: &Dom| assert_eq!(d.content_hash(true), d.hash_subtree(DOC_NODE, true, false));
        d.raw_create(
            id(4),
            &RawNode::Element {
                name: RawName::local("g"),
                attrs: vec![],
            },
        );
        d.raw_attach(id(4), id(1), Some(id(2)));
        verify(&d);
        let snapshot = d.clone();
        d.raw_splice_text(id(3), 0, 1, "H");
        assert!(d.state_digest(id(4)).get().is_some());
        assert!(d.state_digest(id(2)).get().is_none());
        verify(&d);
        d.raw_detach(id(3));
        verify(&d);
        d.raw_attach(id(3), id(4), None);
        verify(&d);
        d.raw_set_name(id(4), &RawName::local("text"));
        d.raw_set_attr(id(2), &RawName::local("width"), Some("100"));
        verify(&d);
        d.raw_remove_subtree(id(4));
        d.raw_create(id(3), &RawNode::Comment("reused".into()));
        d.raw_attach(id(3), id(1), None);
        verify(&d);
        verify(&snapshot);
        assert_ne!(snapshot.content_hash(true), d.content_hash(true));
    }

    #[test]
    fn hex_form() {
        assert_eq!(hex(&[0u8; 20]).len(), 40);
    }
}

#[cfg(test)]
mod more_sensitivity {
    use super::*;
    use crate::id::DOC_NODE;
    use crate::tree::{Dom, RawName, RawNode};

    fn two(payload_a: RawNode, payload_b: RawNode) -> (ContentHash, ContentHash) {
        let build = |p: &RawNode| {
            let mut d = Dom::new();
            d.raw_create(
                NodeId::new(1, 1),
                &RawNode::Element {
                    name: RawName::local("svg"),
                    attrs: vec![],
                },
            );
            d.raw_attach(NodeId::new(1, 1), DOC_NODE, None);
            d.raw_create(NodeId::new(1, 2), p);
            d.raw_attach(NodeId::new(1, 2), NodeId::new(1, 1), None);
            d.content_hash(false)
        };
        (build(&payload_a), build(&payload_b))
    }

    #[test]
    fn comments_pis_prefixes_and_child_order_participate() {
        let (a, b) = two(RawNode::Comment("x".into()), RawNode::Comment("y".into()));
        assert_ne!(a, b, "comment content");
        let (a, b) = two(
            RawNode::Pi {
                target: "t".into(),
                data: "1".into(),
            },
            RawNode::Pi {
                target: "t".into(),
                data: "2".into(),
            },
        );
        assert_ne!(a, b, "pi data");
        let (a, b) = two(
            RawNode::Comment("x".into()),
            RawNode::Pi {
                target: "x".into(),
                data: String::new(),
            },
        );
        assert_ne!(a, b, "kind tag disambiguates identical bytes");
        let (a, b) = two(
            RawNode::Element {
                name: RawName::local("thing"),
                attrs: vec![],
            },
            RawNode::Element {
                name: RawName::prefixed("x", "thing"),
                attrs: vec![],
            },
        );
        assert_ne!(a, b, "prefix participates");

        // child order
        let build = |order: [u32; 2]| {
            let mut d = Dom::new();
            d.raw_create(
                NodeId::new(1, 1),
                &RawNode::Element {
                    name: RawName::local("svg"),
                    attrs: vec![],
                },
            );
            d.raw_attach(NodeId::new(1, 1), DOC_NODE, None);
            for seq in order {
                d.raw_create(NodeId::new(1, seq), &RawNode::Text(seq.to_string()));
                let prev = d.children(NodeId::new(1, 1)).last().copied();
                d.raw_attach(NodeId::new(1, seq), NodeId::new(1, 1), prev);
            }
            d.content_hash(false)
        };
        assert_ne!(build([2, 3]), build([3, 2]), "sibling order participates");
    }
}
