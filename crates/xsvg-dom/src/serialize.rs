//! DOM → `.xsvg` text — `docs/Dom.md` §5.
//!
//! `Verbatim` emits stored text nodes exactly (imported documents keep their
//! formatting) and records, as byproducts, the byte span of every top-level
//! fragment unit and the start byte of **every** element — the tables that
//! drive the v1 incremental compiler and its `NodeKeys` seam. `Pretty`
//! (export formatting) lands in M8 and currently falls back to `Verbatim`.

use std::collections::HashMap;
use std::ops::Range;

use crate::id::{NodeId, DOC_NODE};
use crate::tree::{Dom, RawNode};

#[derive(Copy, Clone, PartialEq, Eq, Debug)]
pub enum WhitespaceMode {
    /// Stored text nodes emitted exactly; no synthetic whitespace anywhere.
    Verbatim,
    /// Export formatting (M8). Currently identical to `Verbatim`.
    Pretty,
}

pub struct Serialized {
    pub text: String,
    /// Byte span of each direct element child of the root element, in document
    /// order — the fragment units of incremental compilation.
    pub top_level: Vec<(NodeId, Range<usize>)>,
    /// Element start byte → id, for EVERY element (root included) — the
    /// `NodeKeys` provider's table (nested elements get tagged by emitters too).
    pub starts: HashMap<usize, NodeId>,
    /// Byte end of the root element's open tag (just past its `>` — or past
    /// `/>` for a childless root). The render layer slices `text[..end]` to
    /// build the root-open-tag mini-document (`docs/Rendering.md` §4).
    pub root_open_end: Option<usize>,
}

/// Attributes to render differently from the document (xsvg-kit
/// docs/Rendering.md §3.2): per element, a rendered attribute name
/// (`"overflow"`, `"x:font"`) with the value to write in place of the
/// document's, or `None` to leave it out. Never written to the document;
/// only the text handed to the compiler changes.
pub type AttrOverrides = HashMap<NodeId, Vec<(String, Option<String>)>>;

pub fn serialize(dom: &Dom, mode: WhitespaceMode) -> Serialized {
    serialize_with(dom, mode, &AttrOverrides::new())
}

/// [`serialize`] with render-only attribute overrides applied.
pub fn serialize_with(dom: &Dom, _mode: WhitespaceMode, ov: &AttrOverrides) -> Serialized {
    serialize_branches(dom, ov, None, &mut None)
}

/// Retain complete subtrees and their exact ancestor tags and sibling order.
/// Build once against a tree topology. Text splices preserve the projection.
pub struct SubtreeProjection {
    children: HashMap<NodeId, Vec<NodeId>>,
}

impl SubtreeProjection {
    pub fn new(dom: &Dom, roots: &[NodeId]) -> Self {
        let mut children: HashMap<NodeId, Vec<NodeId>> = HashMap::new();
        let complete: std::collections::HashSet<_> = roots.iter().copied().collect();
        for &id in roots {
            if std::iter::successors(dom.parent_of(id), |p| dom.parent_of(*p))
                .any(|p| complete.contains(&p))
            {
                continue;
            }
            let mut n = id;
            while let Some(p) = dom.parent_of(n) {
                let siblings = children.entry(p).or_default();
                if siblings.contains(&n) {
                    break;
                }
                siblings.push(n);
                n = p;
            }
        }
        for (parent, keep) in &mut children {
            if keep.len() > 1 {
                *keep = dom
                    .child_ids(*parent)
                    .filter(|c| keep.contains(c))
                    .collect();
            }
        }
        for id in roots {
            children.remove(id);
        }
        Self { children }
    }

    pub fn serialize(&self, dom: &Dom, ov: &AttrOverrides) -> Serialized {
        serialize_branches(dom, ov, Some(self), &mut None)
    }
}

/// Emit the exact bytes surrounding the root's element children, in order.
/// A workspace can reuse an unchanged child's serialized subtree. Each call
/// receives the literal prefix before the named child; the return is the tail.
pub fn serialize_fragment_shell(dom: &Dom, mut fragment: impl FnMut(String, NodeId)) -> String {
    serialize_branches(dom, &AttrOverrides::new(), None, &mut Some(&mut fragment)).text
}

type FragmentSink<'a> = Option<&'a mut dyn FnMut(String, NodeId)>;

fn serialize_branches(
    dom: &Dom,
    ov: &AttrOverrides,
    projection: Option<&SubtreeProjection>,
    fragments: &mut FragmentSink<'_>,
) -> Serialized {
    let mut s = Serialized {
        text: String::new(),
        top_level: Vec::new(),
        starts: HashMap::new(),
        root_open_end: None,
    };
    // Document level: comments/PIs and the root element, verbatim order.
    let doc_children = children_of(dom, DOC_NODE, projection);
    let root = doc_children.iter().copied().find(|&c| dom.is_element(c));
    for child in doc_children {
        emit(
            dom,
            child,
            &mut s,
            Some(child) == root,
            ov,
            projection,
            fragments,
        );
    }
    s
}

/// One node's subtree as text — the same emitter as [`serialize`], so a
/// copied object is byte-for-byte the fragment the export would carry
/// (`docs/Editing.md` §10). The document node has no text of its own.
pub fn serialize_subtree(dom: &Dom, id: NodeId) -> String {
    serialize_node(dom, id, &mut None)
}

/// Verbatim bytes between the element children of a nested container.
pub fn serialize_subtree_shell(
    dom: &Dom,
    id: NodeId,
    mut child: impl FnMut(String, NodeId),
) -> String {
    serialize_node(dom, id, &mut Some(&mut child))
}

fn serialize_node(dom: &Dom, id: NodeId, fragments: &mut FragmentSink<'_>) -> String {
    let mut s = Serialized {
        text: String::new(),
        top_level: Vec::new(),
        starts: HashMap::new(),
        root_open_end: None,
    };
    if id != DOC_NODE && dom.exists(id) {
        emit(
            dom,
            id,
            &mut s,
            fragments.is_some(),
            &AttrOverrides::new(),
            None,
            fragments,
        );
    }
    s.text
}

fn children_of(dom: &Dom, id: NodeId, projection: Option<&SubtreeProjection>) -> Vec<NodeId> {
    match projection.and_then(|p| p.children.get(&id)) {
        Some(children) => children.clone(),
        None => dom.children(id),
    }
}

fn emit(
    dom: &Dom,
    id: NodeId,
    s: &mut Serialized,
    is_root: bool,
    ov: &AttrOverrides,
    projection: Option<&SubtreeProjection>,
    fragments: &mut FragmentSink<'_>,
) {
    match dom.payload_of(id).expect("non-document node") {
        RawNode::Element { name, attrs } => {
            let start = s.text.len();
            s.starts.insert(start, id);
            s.text.push('<');
            let qname_start = s.text.len();
            if let Some(p) = &name.prefix {
                s.text.push_str(p);
                s.text.push(':');
            }
            s.text.push_str(&name.local);
            let qname = s.text[qname_start..].to_owned();
            let over = ov.get(&id);
            for (an, av) in &attrs {
                let rendered = match &an.prefix {
                    Some(p) => format!("{p}:{}", an.local),
                    None => an.local.clone(),
                };
                if over.is_some_and(|o| o.iter().any(|(n, _)| *n == rendered)) {
                    continue; // overridden: written below, or left out
                }
                s.text.push(' ');
                s.text.push_str(&rendered);
                s.text.push_str("=\"");
                escape_attr(&mut s.text, av);
                s.text.push('"');
            }
            for (n, v) in over.into_iter().flatten() {
                if let Some(v) = v {
                    s.text.push(' ');
                    s.text.push_str(n);
                    s.text.push_str("=\"");
                    escape_attr(&mut s.text, v);
                    s.text.push('"');
                }
            }
            let children = children_of(dom, id, projection);
            if children.is_empty() {
                s.text.push_str("/>");
                if is_root {
                    s.root_open_end = Some(s.text.len());
                }
            } else {
                s.text.push('>');
                if is_root {
                    s.root_open_end = Some(s.text.len());
                }
                for c in children {
                    if is_root && dom.is_element(c) {
                        if let Some(sink) = fragments {
                            sink(std::mem::take(&mut s.text), c);
                            continue;
                        }
                    }
                    emit(dom, c, s, false, ov, projection, fragments);
                }
                s.text.push_str("</");
                s.text.push_str(&qname);
                s.text.push('>');
            }
            let end = s.text.len();
            if !is_root
                && dom
                    .parent_of(id)
                    .is_some_and(|p| p != DOC_NODE && dom.parent_of(p) == Some(DOC_NODE))
            {
                // direct element child of the root element = fragment unit
                s.top_level.push((id, start..end));
            }
        }
        RawNode::Text(t) => escape_text(&mut s.text, &t),
        RawNode::Comment(c) => {
            s.text.push_str("<!--");
            s.text.push_str(&c);
            s.text.push_str("-->");
        }
        RawNode::Pi { target, data } => {
            s.text.push_str("<?");
            s.text.push_str(&target);
            if !data.is_empty() {
                s.text.push(' ');
                s.text.push_str(&data);
            }
            s.text.push_str("?>");
        }
    }
}

fn escape_text(out: &mut String, t: &str) {
    for ch in t.chars() {
        match ch {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            // A literal CR must go out as a char ref or the reparse normalizes
            // it to LF (XML §2.11) — found by the xml_import fuzzer, via a
            // roxmltree quirk where `\r` right before a char ref survives.
            '\r' => out.push_str("&#13;"),
            _ => out.push(ch),
        }
    }
}

fn escape_attr(out: &mut String, t: &str) {
    for ch in t.chars() {
        match ch {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            // Attribute-value normalization (XML §3.3.3) folds raw whitespace
            // to spaces — stored values round-trip only as char refs.
            '\t' => out.push_str("&#9;"),
            '\n' => out.push_str("&#10;"),
            '\r' => out.push_str("&#13;"),
            _ => out.push(ch),
        }
    }
}
