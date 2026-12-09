//! `.xsvg` text → document — `docs/Dom.md` §2 (import is a transaction).
//!
//! roxmltree underneath, same nesting guard as v1. Returns the built [`Dom`]
//! plus the pre-order `InsertNode` stream — the document's first commit
//! (`docs/Format.md` §12). Known roxmltree normalizations (entities resolved,
//! CDATA merged, doctype/xml-decl dropped) are accepted: the contract is
//! model-lossless + compile parity, not byte-lossless (`docs/Dom.md` §5.2).

use xsvg_dom::{Dom, NodeId, RawName, RawNode, DOC_NODE};

use crate::apply::apply;
use crate::clock::SiteClock;
use crate::op::Op;

/// Mirrors v1's `MAX_NESTING_DEPTH` (compile/mod.rs) — protects every
/// downstream recursive walk (serializer, content hash, snapshot codec).
pub const MAX_NESTING_DEPTH: usize = 512;

#[derive(Debug)]
pub enum ImportError {
    Xml(roxmltree::Error),
    TooDeep(usize),
}

impl core::fmt::Display for ImportError {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        match self {
            ImportError::Xml(e) => write!(f, "xsvg parse error: {e}"),
            ImportError::TooDeep(d) => write!(f, "element nesting deeper than {d}"),
        }
    }
}

impl std::error::Error for ImportError {}

/// Text-level nesting scan, mirroring v1's `check_nesting_depth` semantics:
/// comments/CDATA/PI/doctype skipped, self-closing tags don't nest.
fn check_nesting_depth(input: &str, max: usize) -> Result<(), ImportError> {
    let mut rest = input;
    let mut depth = 0usize;
    while let Some(lt) = rest.find('<') {
        rest = &rest[lt + 1..];
        if let Some(after) = rest.strip_prefix("!--") {
            rest = after.find("-->").map(|j| &after[j + 3..]).unwrap_or("");
        } else if let Some(after) = rest.strip_prefix("![CDATA[") {
            rest = after.find("]]>").map(|j| &after[j + 3..]).unwrap_or("");
        } else if rest.starts_with('!') || rest.starts_with('?') {
            rest = rest.find('>').map(|j| &rest[j + 1..]).unwrap_or("");
        } else if let Some(after) = rest.strip_prefix('/') {
            depth = depth.saturating_sub(1);
            rest = after.find('>').map(|j| &after[j + 1..]).unwrap_or("");
        } else {
            let end = rest.find('>').unwrap_or(rest.len());
            if !rest[..end].ends_with('/') {
                depth += 1;
                if depth > max {
                    return Err(ImportError::TooDeep(max));
                }
            }
            rest = &rest[end.min(rest.len())..];
        }
    }
    Ok(())
}

pub fn import_xml(xml: &str, clock: &mut SiteClock) -> Result<(Dom, Vec<Op>), ImportError> {
    // BEFORE parsing: roxmltree's parser recurses, so pathological nesting must
    // be rejected on the raw text (v1 does the same — compile/mod.rs
    // check_nesting_depth). Found by the depth-guard test as a stack overflow.
    check_nesting_depth(xml, MAX_NESTING_DEPTH)?;
    let doc = roxmltree::Document::parse(xml).map_err(ImportError::Xml)?;
    let mut dom = Dom::new();
    let mut ops = Vec::new();
    let root = doc.root();
    let mut prev: Option<NodeId> = None;
    for child in root.children() {
        prev = walk(child, DOC_NODE, prev, 0, &mut dom, &mut ops, clock)?;
    }
    Ok((dom, ops))
}

/// Emit + apply the `InsertNode` for `node` (and descendants); returns the id
/// it got (the sibling anchor for whatever follows), or `prev` unchanged for
/// node kinds we do not model.
fn walk(
    node: roxmltree::Node,
    parent: NodeId,
    prev: Option<NodeId>,
    depth: usize,
    dom: &mut Dom,
    ops: &mut Vec<Op>,
    clock: &mut SiteClock,
) -> Result<Option<NodeId>, ImportError> {
    if depth > MAX_NESTING_DEPTH {
        return Err(ImportError::TooDeep(MAX_NESTING_DEPTH));
    }
    let payload = if node.is_element() {
        element_payload(node)
    } else if node.is_text() {
        RawNode::Text(node.text().unwrap_or_default().to_owned())
    } else if node.is_comment() {
        RawNode::Comment(node.text().unwrap_or_default().to_owned())
    } else if node.is_pi() {
        let pi = node.pi().expect("pi node");
        RawNode::Pi {
            target: pi.target.to_owned(),
            data: pi.value.unwrap_or_default().to_owned(),
        }
    } else {
        return Ok(prev); // document node kinds we never see as children
    };

    let id = clock.mint();
    let op = Op::InsertNode {
        id,
        parent,
        prev,
        payload,
    };
    apply(dom, &op);
    ops.push(op);

    let mut child_prev: Option<NodeId> = None;
    for child in node.children() {
        child_prev = walk(child, id, child_prev, depth + 1, dom, ops, clock)?;
    }
    Ok(Some(id))
}

/// Decode element names, attributes and local namespace declarations identically
/// for whole-document imports and transactional fragment inserts.
pub(crate) fn element_payload(node: roxmltree::Node) -> RawNode {
    RawNode::Element {
        name: element_name(node),
        attrs: element_attrs(node),
    }
}

fn element_name(node: roxmltree::Node) -> RawName {
    let tag = node.tag_name();
    let prefix = tag
        .namespace()
        .and_then(|uri| node.lookup_prefix(uri))
        .filter(|p| !p.is_empty())
        .map(str::to_owned);
    RawName {
        prefix,
        local: tag.name().to_owned(),
    }
}

/// Attributes in source order, with namespace declarations reconstructed
/// (roxmltree strips `xmlns`/`xmlns:*` from `attributes()`). Declarations are
/// emitted first — invisible to the compiler (it reads namespaces, not the
/// declaration attributes), and matching the near-universal authoring order.
fn element_attrs(node: roxmltree::Node) -> Vec<(RawName, String)> {
    let mut out = Vec::new();
    let parent_ns: Vec<(Option<&str>, &str)> = node
        .parent_element()
        .map(|p| p.namespaces().map(|n| (n.name(), n.uri())).collect())
        .unwrap_or_default();
    for ns in node.namespaces() {
        let entry = (ns.name(), ns.uri());
        if parent_ns.contains(&entry) {
            continue; // inherited, not declared here
        }
        let name = match ns.name() {
            Some(p) => RawName::prefixed("xmlns", p),
            None => RawName::local("xmlns"),
        };
        out.push((name, ns.uri().to_owned()));
    }
    for a in node.attributes() {
        let prefix = a
            .namespace()
            .and_then(|uri| node.lookup_prefix(uri))
            .filter(|p| !p.is_empty())
            .map(str::to_owned);
        out.push((
            RawName {
                prefix,
                local: a.name().to_owned(),
            },
            a.value().to_owned(),
        ));
    }
    out
}
