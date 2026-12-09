//! The transaction builder — `docs/Transactions.md`.
//!
//! Build-time strict: every builder call validates against the CURRENT
//! document state and errors at the call site; ops apply eagerly so the
//! closure reads its own writes; on error the buffered ops are inverted and
//! applied in reverse — the document is bit-identical to pre-transaction
//! (property-tested). Apply-time totality (`docs/Format.md` §9.2) is the
//! replay/merge path's contract, not this one's.

use xsvg_dom::{Dom, NodeId, RawName, RawNode, DOC_NODE};

use crate::apply::{apply, apply_inverse};
use crate::clock::SiteClock;
use crate::op::{Anchor, Op};

/// Transaction origin — who caused it (`docs/Format.md` §4).
#[derive(Copy, Clone, PartialEq, Eq, Debug, serde::Serialize, serde::Deserialize)]
pub enum Origin {
    User,
    Gesture,
    Import,
    Programmatic,
    Replay,
}

#[derive(Clone, Debug)]
pub struct TxnMeta {
    pub label: String,
    pub origin: Origin,
    /// Consecutive commits sharing a non-null key form one undo group.
    pub coalesce_key: Option<u64>,
    /// Unix millis, supplied by the app layer (never read from a clock here —
    /// replay determinism).
    pub at_ms: i64,
}

impl TxnMeta {
    pub fn user(label: &str) -> Self {
        Self {
            label: label.into(),
            origin: Origin::User,
            coalesce_key: None,
            at_ms: 0,
        }
    }

    pub fn gesture(label: &str, coalesce_key: u64) -> Self {
        Self {
            label: label.into(),
            origin: Origin::Gesture,
            coalesce_key: Some(coalesce_key),
            at_ms: 0,
        }
    }
}

#[derive(Copy, Clone, PartialEq, Eq, Debug)]
pub enum Pos {
    First,
    Last,
    Before(NodeId),
    After(NodeId),
}

#[derive(Clone, PartialEq, Eq, Debug)]
pub enum EditError {
    UnknownNode(NodeId),
    /// Target parent is not an element (or the document node for prolog edits).
    NotAContainer(NodeId),
    NotAnElement(NodeId),
    NotAText(NodeId),
    /// Insert/move anchor is not a child of the stated parent.
    BadAnchor {
        parent: NodeId,
        anchor: NodeId,
    },
    /// Moving a node under itself or a descendant.
    WouldCycle {
        node: NodeId,
        into: NodeId,
    },
    /// The root element (or document node) cannot be removed or moved.
    RootProtected(NodeId),
    /// Text/attribute content contained a character XML 1.0 cannot carry even
    /// as a char ref (controls outside \t \n \r, surrogates, U+FFFE/FFFF) —
    /// admitting it would make the document unserializable (render_incremental
    /// fuzzer find).
    InvalidChar(char),
    /// Splice offsets must lie on char boundaries within the text.
    BadSplice {
        node: NodeId,
        at: u32,
        remove: u32,
        len: usize,
    },
    /// Element/attribute names must be XML-name-shaped.
    BadName(String),
    /// `create_element` node used after the transaction that made it, or
    /// inserted twice.
    NotPending(NodeId),
    /// Fragment XML failed to parse.
    BadFragment(String),
    /// Application-supplied closure error (carried through `transact`).
    Custom(String),
}

impl core::fmt::Display for EditError {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        match self {
            EditError::UnknownNode(n) => write!(f, "unknown node {n:?}"),
            EditError::NotAContainer(n) => write!(f, "{n:?} cannot take children"),
            EditError::NotAnElement(n) => write!(f, "{n:?} is not an element"),
            EditError::NotAText(n) => write!(f, "{n:?} is not a text node"),
            EditError::BadAnchor { parent, anchor } => {
                write!(f, "{anchor:?} is not a child of {parent:?}")
            }
            EditError::WouldCycle { node, into } => {
                write!(f, "moving {node:?} under {into:?} would create a cycle")
            }
            EditError::RootProtected(n) => write!(f, "{n:?} is root-protected"),
            EditError::InvalidChar(c) => write!(f, "character {c:?} is not legal in XML"),
            EditError::BadSplice {
                node,
                at,
                remove,
                len,
            } => {
                write!(f, "splice {at}+{remove} invalid for {node:?} (len {len})")
            }
            EditError::BadName(n) => write!(f, "invalid name {n:?}"),
            EditError::NotPending(n) => write!(f, "{n:?} is not a pending created node"),
            EditError::BadFragment(e) => write!(f, "fragment parse error: {e}"),
            EditError::Custom(e) => write!(f, "{e}"),
        }
    }
}

impl std::error::Error for EditError {}

pub struct Txn<'a> {
    dom: &'a mut Dom,
    clock: &'a mut SiteClock,
    ops: Vec<Op>,
    /// Nodes created this transaction but not yet inserted: id → payload under
    /// construction. Creation is atomic — the `InsertNode` op carries the
    /// payload as it stands at insertion (`docs/Format.md` §3).
    pending: std::collections::HashMap<NodeId, RawNode>,
}

impl<'a> Txn<'a> {
    fn new(dom: &'a mut Dom, clock: &'a mut SiteClock) -> Self {
        Self {
            dom,
            clock,
            ops: Vec::new(),
            pending: std::collections::HashMap::new(),
        }
    }

    /// Run `f` as a transaction over `dom`: eager apply, total rollback on
    /// error. Returns the closure result and the validated op list.
    pub fn execute<R>(
        dom: &'a mut Dom,
        clock: &'a mut SiteClock,
        f: impl FnOnce(&mut Txn<'_>) -> Result<R, EditError>,
    ) -> Result<(R, Vec<Op>), EditError> {
        let mut txn = Txn::new(dom, clock);
        match f(&mut txn) {
            Ok(r) => Ok((r, txn.ops)),
            Err(e) => {
                apply_inverse(txn.dom, &txn.ops);
                Err(e)
            }
        }
    }

    // ------------------------------------------------------------------ reads

    pub fn dom(&self) -> &Dom {
        self.dom
    }

    // ------------------------------------------------------------------ edits

    /// Create a detached element; readable/attributable via this txn only
    /// until inserted. Dropped silently if never inserted.
    pub fn create_element(&mut self, name: &str) -> Result<NodeId, EditError> {
        let name = parse_qname(name)?;
        let id = self.clock.mint();
        self.pending.insert(
            id,
            RawNode::Element {
                name,
                attrs: Vec::new(),
            },
        );
        Ok(id)
    }

    pub fn create_text(&mut self, text: &str) -> Result<NodeId, EditError> {
        Self::check_xml_chars(text)?;
        let id = self.clock.mint();
        self.pending.insert(id, RawNode::Text(text.to_owned()));
        Ok(id)
    }

    /// Insert a pending node (from `create_*`) under `parent` at `pos`.
    pub fn insert(&mut self, node: NodeId, parent: NodeId, pos: Pos) -> Result<(), EditError> {
        let payload = self
            .pending
            .remove(&node)
            .ok_or(EditError::NotPending(node))?;
        let prev = self.resolve_pos(parent, pos, None)?;
        self.push(Op::InsertNode {
            id: node,
            parent,
            prev,
            payload,
        });
        Ok(())
    }

    /// Parse `xml` (one or more sibling nodes wrapped internally) and insert
    /// the parsed nodes under `parent` at `pos` — the paste path. Returns the
    /// ids of the top-level inserted nodes.
    pub fn insert_fragment(
        &mut self,
        xml: &str,
        parent: NodeId,
        pos: Pos,
    ) -> Result<Vec<NodeId>, EditError> {
        fn walk(
            txn: &mut Txn<'_>,
            node: roxmltree::Node,
            parent: NodeId,
            prev: Option<NodeId>,
        ) -> Option<NodeId> {
            let payload = payload_of(node)?;
            let id = txn.clock.mint();
            txn.push(Op::InsertNode {
                id,
                parent,
                prev,
                payload,
            });
            let mut child_prev = None;
            for c in node.children() {
                if let Some(cid) = walk(txn, c, id, child_prev) {
                    child_prev = Some(cid);
                }
            }
            Some(id)
        }

        // The wrapper binds the svg default namespace and the x: prefix, so
        // pasted fragments may use them without declaring them — they resolve
        // to prefix strings in payloads, never to leaked xmlns attributes.
        let wrapped = format!(
            "<x-fragment-wrap xmlns=\"http://www.w3.org/2000/svg\" \
             xmlns:x=\"https://xsvg.visioncortex.org\">{xml}</x-fragment-wrap>"
        );
        let doc = roxmltree::Document::parse(&wrapped)
            .map_err(|e| EditError::BadFragment(e.to_string()))?;
        let mut prev = self.resolve_pos(parent, pos, None)?;
        let mut roots = Vec::new();
        for child in doc.root_element().children() {
            if let Some(id) = walk(self, child, parent, prev) {
                roots.push(id);
                prev = Some(id);
            }
        }
        Ok(roots)
    }

    /// Remove an attached node and its subtree (post-order fat removes).
    pub fn remove(&mut self, node: NodeId) -> Result<(), EditError> {
        self.check_mutable_target(node)?;
        for id in self.post_order(node) {
            let op = self.remove_op(id);
            self.push(op);
        }
        Ok(())
    }

    pub fn move_node(&mut self, node: NodeId, parent: NodeId, pos: Pos) -> Result<(), EditError> {
        self.check_mutable_target(node)?;
        if !self.dom.exists(parent) || !self.dom.is_element(parent) {
            return Err(EditError::NotAnElement(parent));
        }
        if self.dom.is_self_or_ancestor(node, parent) {
            return Err(EditError::WouldCycle { node, into: parent });
        }
        let prev = self.resolve_pos(parent, pos, Some(node))?;
        let from = self.current_anchor(node);
        self.push(Op::MoveNode {
            id: node,
            from,
            to: Anchor { parent, prev },
        });
        Ok(())
    }

    /// Set (`Some`) or remove (`None`) an attribute. Works on pending created
    /// elements too (edits the payload — creation stays atomic).
    pub fn set_attr(
        &mut self,
        node: NodeId,
        name: &str,
        value: Option<&str>,
    ) -> Result<(), EditError> {
        let name = parse_qname(name)?;
        if let Some(v) = value {
            Self::check_xml_chars(v)?;
        }
        if let Some(RawNode::Element { attrs, .. }) = self.pending.get_mut(&node) {
            match (attrs.iter().position(|(n, _)| n == &name), value) {
                (Some(i), Some(v)) => attrs[i].1 = v.to_owned(),
                (Some(i), None) => {
                    attrs.remove(i);
                }
                (None, Some(v)) => attrs.push((name, v.to_owned())),
                (None, None) => {}
            }
            return Ok(());
        }
        if !self.dom.is_element(node) {
            return Err(EditError::NotAnElement(node));
        }
        let old = self.dom.attr(node, &name).map(str::to_owned);
        let new = value.map(str::to_owned);
        if old == new {
            return Ok(()); // no-op edit: no op minted
        }
        if new.is_none() {
            // SetAttr restores a missing attribute by appending it. Remove
            // the tail backwards, then restore its surviving attributes so
            // inversion also restores the authored order, without changing
            // the operation format or the element's identity.
            let attrs = self.dom.attrs_of(node);
            let at = attrs.iter().position(|(n, _)| n == &name).unwrap();
            for (n, v) in attrs[at..].iter().rev() {
                self.push(Op::SetAttr {
                    id: node,
                    name: n.clone(),
                    new: None,
                    old: Some(v.clone()),
                });
            }
            for (n, v) in &attrs[at + 1..] {
                self.push(Op::SetAttr {
                    id: node,
                    name: n.clone(),
                    new: Some(v.clone()),
                    old: None,
                });
            }
        } else {
            self.push(Op::SetAttr {
                id: node,
                name,
                new,
                old,
            });
        }
        Ok(())
    }

    pub fn set_name(&mut self, node: NodeId, name: &str) -> Result<(), EditError> {
        let new = parse_qname(name)?;
        if !self.dom.is_element(node) {
            return Err(EditError::NotAnElement(node));
        }
        let old = self.dom.name_of(node).expect("element has a name");
        if old == new {
            return Ok(());
        }
        self.push(Op::SetName { id: node, new, old });
        Ok(())
    }

    /// Byte-splice `range` out and `insert` in. Offsets must be char
    /// boundaries within bounds (strict here; replay clamps).
    pub fn splice_text(
        &mut self,
        node: NodeId,
        at: u32,
        remove: u32,
        insert: &str,
    ) -> Result<(), EditError> {
        Self::check_xml_chars(insert)?;
        let Some(text) = self.dom.text_of(node) else {
            return Err(EditError::NotAText(node));
        };
        let (a, r) = (at as usize, remove as usize);
        let end = a.checked_add(r).filter(|&e| e <= text.len());
        let valid = end
            .map(|e| text.is_char_boundary(a) && text.is_char_boundary(e))
            .unwrap_or(false);
        if !valid {
            return Err(EditError::BadSplice {
                node,
                at,
                remove,
                len: text.len(),
            });
        }
        let removed = text[a..a + r].to_owned();
        if removed.is_empty() && insert.is_empty() {
            return Ok(());
        }
        self.push(Op::SpliceText {
            id: node,
            at,
            removed,
            inserted: insert.to_owned(),
        });
        Ok(())
    }

    /// Sugar: make a text node's content equal `text`, emitting the **minimal**
    /// splice — common prefix and suffix (char-boundary aligned) are left
    /// untouched, equal content emits nothing. Callers hand over full strings
    /// (a keystroke's new value); char-grade history falls out of the diff, and
    /// byte-offset arithmetic never crosses the API boundary.
    pub fn set_text(&mut self, node: NodeId, text: &str) -> Result<(), EditError> {
        let Some(cur) = self.dom.text_of(node) else {
            return Err(EditError::NotAText(node));
        };
        let cur = cur.to_owned();
        let prefix = cur
            .char_indices()
            .zip(text.char_indices())
            .take_while(|((_, a), (_, b))| a == b)
            .last()
            .map(|((i, a), _)| i + a.len_utf8())
            .unwrap_or(0);
        let suffix = cur[prefix..]
            .chars()
            .rev()
            .zip(text[prefix..].chars().rev())
            .take_while(|(a, b)| a == b)
            .map(|(a, _)| a.len_utf8())
            .sum::<usize>();
        let remove = cur.len() - prefix - suffix;
        self.splice_text(
            node,
            prefix as u32,
            remove as u32,
            &text[prefix..text.len() - suffix],
        )
    }

    /// Multi-node sibling of [`Txn::set_text`] (docs/Text.md §4): make the
    /// CONCATENATION of `element`'s descendant text nodes (document order)
    /// equal `text`, as one minimal diff routed to the node(s) owning the
    /// changed span — styled-run editing, where visible text crosses `<tspan>`
    /// children. Element structure is untouched: a run emptied by a deletion
    /// keeps its (now empty) text node so the formatting survives for future
    /// typing. A PURE insertion at a run boundary extends the EARLIER run
    /// (the platform convention); a replacement's insertion joins the first
    /// run its deletion touches, so replacing a whole styled run keeps the
    /// new text in that run's styling. Degenerates to [`Txn::set_text`] when
    /// `element` is itself a text node. Errors when there is no text node to
    /// carry an insertion (an element with no text descendants at all).
    pub fn set_text_content(&mut self, element: NodeId, text: &str) -> Result<(), EditError> {
        // descendant text nodes, pre-order = document order
        let mut nodes: Vec<(NodeId, String)> = Vec::new();
        let mut stack = vec![element];
        while let Some(n) = stack.pop() {
            if self.dom.is_text(n) {
                if let Some(t) = self.dom.text_of(n) {
                    nodes.push((n, t.to_owned()));
                }
            } else {
                let mut kids = self.dom.children(n);
                kids.reverse();
                stack.extend(kids);
            }
        }
        if nodes.is_empty() && !self.dom.is_text(element) && !self.dom.is_element(element) {
            return Err(EditError::UnknownNode(element));
        }
        let old: String = nodes.iter().map(|(_, t)| t.as_str()).collect();

        // minimal changed span of the concatenation, same walk as set_text
        let prefix = old
            .char_indices()
            .zip(text.char_indices())
            .take_while(|((_, a), (_, b))| a == b)
            .last()
            .map(|((i, a), _)| i + a.len_utf8())
            .unwrap_or(0);
        let suffix = old[prefix..]
            .chars()
            .rev()
            .zip(text[prefix..].chars().rev())
            .take_while(|(a, b)| a == b)
            .map(|(a, _)| a.len_utf8())
            .sum::<usize>();
        let del_end = old.len() - suffix;
        let inserted = &text[prefix..text.len() - suffix];

        // route: each node splices its own slice of the deletion. The insertion
        // owner: replacing → the first node the deletion touches (prefix < end,
        // strict — new text stays in the replaced run's styling); pure insert →
        // the first node whose span reaches `prefix` (prefix <= end, inclusive —
        // a boundary insert extends the EARLIER run)
        let mut start = 0usize;
        let mut inserted_done = inserted.is_empty();
        for (id, t) in &nodes {
            let end = start + t.len();
            let remove = del_end.min(end).saturating_sub(prefix.max(start));
            let owns = prefix >= start
                && if del_end > prefix {
                    prefix < end
                } else {
                    prefix <= end
                };
            let ins = if !inserted_done && owns {
                inserted_done = true;
                inserted
            } else {
                ""
            };
            if remove > 0 || !ins.is_empty() {
                let at = if ins.is_empty() {
                    prefix.max(start) - start
                } else {
                    prefix - start
                };
                self.splice_text(*id, at as u32, remove as u32, ins)?;
            }
            start = end;
        }
        if !inserted_done {
            return Err(EditError::NotAText(element));
        }
        Ok(())
    }

    /// Clone `node`'s subtree immediately after it, with every `id` attribute
    /// inside the clone freshened (`<old>-<n>`, smallest free `n ≥ 2`,
    /// doc-wide unique) and every intra-clone reference (`#old` occurrences,
    /// boundary-checked — covers `from`/`to`/`in`/`href` and `url(#…)`)
    /// rewritten to the fresh names. References to ids OUTSIDE the clone are
    /// untouched. One transaction; returns the clone's root id.
    /// `docs/Artboards.md` §3 — the artboard-duplicate primitive.
    pub fn duplicate_with_id_remap(&mut self, node: NodeId) -> Result<NodeId, EditError> {
        self.check_mutable_target(node)?;
        let parent = self
            .dom
            .parent_of(node)
            .ok_or(EditError::UnknownNode(node))?;

        // every id value in use anywhere (uniqueness pool)…
        let mut used = std::collections::HashSet::new();
        collect_ids(self.dom, DOC_NODE, &mut |v| {
            used.insert(v.to_owned());
        });
        // …and the rename set: ids defined inside the subtree being cloned
        let mut renames = std::collections::HashMap::new();
        collect_ids_from(self.dom, node, &mut |v| {
            if !renames.contains_key(v) {
                let mut n = 2usize;
                let fresh = loop {
                    let cand = format!("{v}-{n}");
                    if !used.contains(&cand) {
                        break cand;
                    }
                    n += 1;
                };
                used.insert(fresh.clone());
                renames.insert(v.to_owned(), fresh);
            }
        });

        Ok(self.clone_subtree(node, parent, Some(node), &renames))
    }

    fn clone_subtree(
        &mut self,
        orig: NodeId,
        parent: NodeId,
        prev: Option<NodeId>,
        renames: &std::collections::HashMap<String, String>,
    ) -> NodeId {
        let payload = remap_payload(
            self.dom.payload_of(orig).expect("attached subtree node"),
            renames,
        );
        let id = self.clock.mint();
        self.push(Op::InsertNode {
            id,
            parent,
            prev,
            payload,
        });
        let mut prev_child = None;
        for c in self.dom.children(orig) {
            prev_child = Some(self.clone_subtree(c, id, prev_child, renames));
        }
        id
    }

    // -------------------------------------------------------------- internals

    /// XML 1.0 Char production: everything else can never serialize.
    fn check_xml_chars(s: &str) -> Result<(), EditError> {
        for c in s.chars() {
            let ok = matches!(c, '\t' | '\n' | '\r' | '\u{20}'..='\u{D7FF}' | '\u{E000}'..='\u{FFFD}' | '\u{10000}'..='\u{10FFFF}');
            if !ok {
                return Err(EditError::InvalidChar(c));
            }
        }
        Ok(())
    }

    fn push(&mut self, op: Op) {
        apply(self.dom, &op);
        self.ops.push(op);
    }

    /// Attached, not the document node, not the root element.
    fn check_mutable_target(&self, node: NodeId) -> Result<(), EditError> {
        if !self.dom.exists(node) {
            return Err(EditError::UnknownNode(node));
        }
        if node == DOC_NODE || self.dom.parent_of(node) == Some(DOC_NODE) {
            return Err(EditError::RootProtected(node));
        }
        Ok(())
    }

    fn resolve_pos(
        &self,
        parent: NodeId,
        pos: Pos,
        moving: Option<NodeId>,
    ) -> Result<Option<NodeId>, EditError> {
        if !self.dom.exists(parent) || !self.dom.is_container(parent) {
            return Err(EditError::NotAContainer(parent));
        }
        let children: Vec<NodeId> = self
            .dom
            .children(parent)
            .into_iter()
            .filter(|c| Some(*c) != moving)
            .collect();
        match pos {
            Pos::First => Ok(None),
            Pos::Last => Ok(children.last().copied()),
            Pos::Before(x) => {
                let i = children
                    .iter()
                    .position(|&c| c == x)
                    .ok_or(EditError::BadAnchor { parent, anchor: x })?;
                Ok(if i == 0 { None } else { Some(children[i - 1]) })
            }
            Pos::After(x) => {
                if !children.contains(&x) {
                    return Err(EditError::BadAnchor { parent, anchor: x });
                }
                Ok(Some(x))
            }
        }
    }

    fn current_anchor(&self, node: NodeId) -> Anchor {
        let parent = self.dom.parent_of(node).expect("attached");
        let siblings = self.dom.children(parent);
        let idx = siblings.iter().position(|&c| c == node).expect("in parent");
        Anchor {
            parent,
            prev: if idx == 0 {
                None
            } else {
                Some(siblings[idx - 1])
            },
        }
    }

    fn post_order(&self, root: NodeId) -> Vec<NodeId> {
        let mut out = Vec::new();
        for c in self.dom.children(root) {
            out.extend(self.post_order(c));
        }
        out.push(root);
        out
    }

    fn remove_op(&self, id: NodeId) -> Op {
        let anchor = self.current_anchor(id);
        let payload = self.dom.payload_of(id).expect("non-document node");
        Op::RemoveNode {
            id,
            parent: anchor.parent,
            prev: anchor.prev,
            payload,
        }
    }
}

fn payload_of(node: roxmltree::Node) -> Option<RawNode> {
    if node.is_element() {
        Some(crate::import::element_payload(node))
    } else if node.is_text() {
        Some(RawNode::Text(node.text().unwrap_or_default().to_owned()))
    } else if node.is_comment() {
        Some(RawNode::Comment(node.text().unwrap_or_default().to_owned()))
    } else {
        None
    }
}

/// XML-name-shaped: optional single prefix, non-empty parts, sane characters.
fn parse_qname(name: &str) -> Result<RawName, EditError> {
    let ok = |s: &str| {
        !s.is_empty()
            && !s.starts_with(|c: char| c.is_ascii_digit() || c == '-' || c == '.')
            && s.chars()
                .all(|c| c.is_alphanumeric() || matches!(c, '-' | '_' | '.'))
    };
    match name.split_once(':') {
        None if ok(name) => Ok(RawName::local(name)),
        Some((p, l)) if ok(p) && ok(l) => Ok(RawName::prefixed(p, l)),
        _ => Err(EditError::BadName(name.to_owned())),
    }
}

// ------------------------------------------------- duplicate-with-id-remap
// helpers (docs/Artboards.md §3)

/// Visit every plain `id` attribute value under `from` (subtree, inclusive).
fn collect_ids_from(dom: &Dom, from: NodeId, f: &mut impl FnMut(&str)) {
    if let Some(RawNode::Element { attrs, .. }) = dom.payload_of(from) {
        for (an, av) in &attrs {
            if an.prefix.is_none() && an.local == "id" {
                f(av);
            }
        }
    }
    for c in dom.children(from) {
        collect_ids_from(dom, c, f);
    }
}

/// Visit every id in the whole document (uniqueness pool).
fn collect_ids(dom: &Dom, root: NodeId, f: &mut impl FnMut(&str)) {
    for c in dom.children(root) {
        collect_ids_from(dom, c, f);
    }
}

/// Rewrite `#<old>` occurrences whose token is in the rename set. The token
/// after `#` is the maximal run of id-ish chars (alphanumeric, `-`, `_`, `.`),
/// so `#ab` never matches a rename of `abc` and vice versa — this one rule
/// covers `from="#a"`, `href="#a"`, and `url(#a)` paints alike.
fn remap_refs(value: &str, renames: &std::collections::HashMap<String, String>) -> String {
    if !value.contains('#') {
        return value.to_owned();
    }
    let mut out = String::with_capacity(value.len());
    let mut rest = value;
    while let Some(pos) = rest.find('#') {
        out.push_str(&rest[..=pos]);
        rest = &rest[pos + 1..];
        let end = rest
            .find(|c: char| !(c.is_alphanumeric() || c == '-' || c == '_' || c == '.'))
            .unwrap_or(rest.len());
        let token = &rest[..end];
        match renames.get(token) {
            Some(fresh) => out.push_str(fresh),
            None => out.push_str(token),
        }
        rest = &rest[end..];
    }
    out.push_str(rest);
    out
}

/// Payload for a cloned node: fresh `id` values, remapped references. Text is
/// rewritten too (`<style>` bodies carry `url(#…)`); comments/PIs pass through.
fn remap_payload(payload: RawNode, renames: &std::collections::HashMap<String, String>) -> RawNode {
    match payload {
        RawNode::Element { name, attrs } => RawNode::Element {
            name,
            attrs: attrs
                .into_iter()
                .map(|(an, av)| {
                    let v = if an.prefix.is_none() && an.local == "id" {
                        renames.get(&av).cloned().unwrap_or(av)
                    } else {
                        remap_refs(&av, renames)
                    };
                    (an, v)
                })
                .collect(),
        },
        RawNode::Text(t) => RawNode::Text(remap_refs(&t, renames)),
        other => other,
    }
}
