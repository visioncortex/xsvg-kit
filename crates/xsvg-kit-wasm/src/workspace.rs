//! The workspace at the wasm boundary (`docs/Islands.md` §7): the registry
//! that lets one document's compile read another's current state, and the
//! `Resolver` the compiler calls for `<use href="xsvg-doc://…">`.
//!
//! A `KitDoc` cannot hand out a reference to its live repo while it is
//! being compiled (it is the borrowed handle), so the registry holds each
//! member's **serialized tree at its HEAD position** — exactly what the
//! resolver must return, refreshed by the host after every change
//! (`publish`). Edges are computed from those texts, not from renders, so
//! the cycle check is exact for documents that have never been drawn.

use std::cell::RefCell;
use std::collections::{BTreeMap, BTreeSet};
use std::rc::Rc;

use wasm_bindgen::prelude::*;
use xsvg_core::Resolver;
use xsvg_dom::refs::{doc_hex, doc_refs_in, parse_doc_hex, parse_doc_ref};
use xsvg_dom::{
    serialize_fragment_shell, serialize_subtree, serialize_subtree_shell, ContentHash, Dom, NodeId,
    DOC_NODE,
};

/// Published groups keep their children separately. Editing text beside a large
/// path then replaces only the text and the small shells along its ancestor chain.
#[derive(Default)]
struct PublishedFragment {
    revision: Option<ContentHash>,
    children: Vec<(NodeId, String, PublishedFragment)>,
    tail: String,
}

impl PublishedFragment {
    fn update(&mut self, dom: &Dom, node: NodeId) -> bool {
        let digest = dom.subtree_digest(node).expect("published node exists");
        if self.revision == Some(digest) {
            return false;
        }
        self.revision = Some(digest);
        let container = node == DOC_NODE
            || dom
                .name_of(node)
                .is_some_and(|n| matches!(n.local.as_str(), "g" | "svg" | "defs"));
        if container {
            let mut old: BTreeMap<_, _> = self
                .children
                .drain(..)
                .map(|(id, _, fragment)| (id, fragment))
                .collect();
            let mut child = |prefix, id| {
                let mut fragment = old.remove(&id).unwrap_or_default();
                fragment.update(dom, id);
                self.children.push((id, prefix, fragment));
            };
            self.tail = if node == DOC_NODE {
                serialize_fragment_shell(dom, &mut child)
            } else {
                serialize_subtree_shell(dom, node, &mut child)
            };
        } else {
            self.children.clear();
            self.tail = serialize_subtree(dom, node);
        }
        true
    }

    fn visit(&self, f: &mut impl FnMut(&str)) {
        for (_, prefix, child) in &self.children {
            f(prefix);
            child.visit(f);
        }
        f(&self.tail);
    }
}

#[derive(Default)]
struct PublishedSource {
    root: PublishedFragment,
    links: std::cell::OnceCell<BTreeSet<u128>>,
}

impl PublishedSource {
    fn update(&mut self, dom: &Dom) {
        if self.root.update(dom, DOC_NODE) {
            self.links.take();
        }
    }

    fn text(&self) -> String {
        let mut text = String::new();
        self.root.visit(&mut |part| text.push_str(part));
        text
    }

    fn links(&self) -> &BTreeSet<u128> {
        // Parts split only at tag boundaries, so a reference cannot straddle two.
        self.links.get_or_init(|| {
            let mut links = BTreeSet::new();
            self.root.visit(&mut |part| links.extend(doc_refs_in(part)));
            links
        })
    }
}

#[derive(Default)]
pub(crate) struct Registry {
    /// document id → its current source text (serialized at HEAD position).
    sources: BTreeMap<u128, PublishedSource>,
}

impl Registry {
    fn links_of(&self, id: u128) -> BTreeSet<u128> {
        self.sources
            .get(&id)
            .map(|s| s.links().clone())
            .unwrap_or_default()
    }

    /// Does `from` reach `to` through links, transitively? (`from == to` is a
    /// reach of length zero: inserting a document into itself is a cycle.)
    fn reaches(&self, from: u128, to: u128) -> bool {
        let mut seen = BTreeSet::new();
        let mut work = vec![from];
        while let Some(id) = work.pop() {
            if id == to {
                return true;
            }
            if seen.insert(id) {
                work.extend(self.links_of(id));
            }
        }
        false
    }
}

/// The resolver a member's compile uses: an island reference resolves to the
/// registry's text under the reference itself as the canonical key (so the
/// compiler's cycle guard compares ids). Everything else is not ours —
/// `None`, and upstream degrades the `<use>` with its marker.
pub(crate) struct WorkspaceResolver(pub(crate) Rc<RefCell<Registry>>);

impl Resolver for WorkspaceResolver {
    fn resolve(&self, _base: &str, href: &str) -> Option<(String, String)> {
        let (id, _) = parse_doc_ref(href)?;
        let text = self.0.borrow().sources.get(&id)?.text();
        Some((xsvg_store::doc_ref(id), text))
    }
}

/// Several documents that may link one another (`docs/Islands.md` §7). The
/// host `publish`es every member's state after each change and asks
/// `dependentsOf` whom to invalidate; `KitDoc.attachWorkspace` makes a
/// document compile through it.
#[wasm_bindgen]
pub struct Workspace {
    pub(crate) registry: Rc<RefCell<Registry>>,
}

fn id_of(hex: &str) -> Result<u128, JsError> {
    parse_doc_hex(hex).ok_or_else(|| JsError::new(&format!("bad document id: {hex}")))
}

#[wasm_bindgen]
impl Workspace {
    #[wasm_bindgen(constructor)]
    pub fn new() -> Workspace {
        Workspace {
            registry: Rc::new(RefCell::new(Registry::default())),
        }
    }

    /// Record `doc`'s current state under `id` (32 lowercase hex). Call after
    /// every change to the document — commit, undo, redo, checkout — so
    /// referrers bake what its editor shows (`docs/Islands.md` §3).
    pub fn publish(&self, id: &str, doc: &crate::KitDoc) -> Result<(), JsError> {
        let id = id_of(id)?;
        self.registry
            .borrow_mut()
            .sources
            .entry(id)
            .or_default()
            .update(&doc.repo.dom);
        Ok(())
    }

    /// Forget a member (it is closed, or was deleted by the app).
    pub fn remove(&self, id: &str) -> Result<(), JsError> {
        self.registry.borrow_mut().sources.remove(&id_of(id)?);
        Ok(())
    }

    pub fn has(&self, id: &str) -> bool {
        parse_doc_hex(id).is_some_and(|id| self.registry.borrow().sources.contains_key(&id))
    }

    /// Member ids, sorted. JSON array of hex.
    pub fn members(&self) -> JsValue {
        let ids: Vec<String> = self
            .registry
            .borrow()
            .sources
            .keys()
            .map(|id| doc_hex(*id))
            .collect();
        JsValue::from_str(&serde_json::json!(ids).to_string())
    }

    /// Islands `id`'s current tree links directly. JSON array of hex.
    #[wasm_bindgen(js_name = linksOf)]
    pub fn links_of(&self, id: &str) -> Result<JsValue, JsError> {
        let ids: Vec<String> = self
            .registry
            .borrow()
            .links_of(id_of(id)?)
            .into_iter()
            .map(doc_hex)
            .collect();
        Ok(JsValue::from_str(&serde_json::json!(ids).to_string()))
    }

    /// Members whose current tree reaches `island`, directly or through other
    /// islands — everyone whose render bakes it. JSON array of hex.
    #[wasm_bindgen(js_name = dependentsOf)]
    pub fn dependents_of(&self, island: &str) -> Result<JsValue, JsError> {
        let island = id_of(island)?;
        let reg = self.registry.borrow();
        let ids: Vec<String> = reg
            .sources
            .keys()
            .filter(|&&id| id != island && reg.reaches(id, island))
            .map(|id| doc_hex(*id))
            .collect();
        Ok(JsValue::from_str(&serde_json::json!(ids).to_string()))
    }

    /// Would placing `island` inside `into` create a cycle? True when
    /// `island` already reaches `into` (or is `into`). The insert verb's
    /// guard (`docs/Islands.md` §5).
    #[wasm_bindgen(js_name = wouldCycle)]
    pub fn would_cycle(&self, into: &str, island: &str) -> Result<bool, JsError> {
        let (into, island) = (id_of(into)?, id_of(island)?);
        Ok(self.registry.borrow().reaches(island, into))
    }
}

impl Default for Workspace {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use xsvg_dom::{serialize, RawName, WhitespaceMode, DOC_NODE};
    use xsvg_edit::{import_xml, SiteClock};

    #[test]
    fn published_source_reuses_unchanged_artboards_and_round_trips() {
        let xml = r#"<?before x?><svg xmlns="http://www.w3.org/2000/svg"> before <g id="group"><g id="a">original</g><path d="M1 2L3 4"/></g><!--gap--><g id="b">xsvg-doc://00000000000000000000000000000001</g> after </svg><!--end-->"#;
        let (mut dom, _) = import_xml(xml, &mut SiteClock::new(1)).unwrap();
        let mut source = PublishedSource::default();
        let check = |dom: &Dom, source: &mut PublishedSource| {
            source.update(dom);
            assert_eq!(source.text(), serialize(dom, WhitespaceMode::Verbatim).text);
        };
        let a = dom.attr_id("a").unwrap();
        let b = dom.attr_id("b").unwrap();
        let root = dom.parent_of(b).unwrap();
        check(&dom, &mut source);
        // The sibling path within the edited group retains its actual allocation.
        let path_bytes = |s: &PublishedSource| s.root.children[0].2.children[1].2.tail.as_ptr();
        let untouched = path_bytes(&source);
        dom.raw_splice_text(dom.children(a)[0], 0, 8, "<&é>");
        check(&dom, &mut source);
        assert_eq!(untouched, path_bytes(&source));
        assert!(source.links().contains(&1));
        dom.raw_set_attr(root, &RawName::local("width"), Some("42"));
        dom.raw_detach(b);
        dom.raw_attach(b, root, None);
        check(&dom, &mut source);
        dom.raw_remove_subtree(b);
        check(&dom, &mut source);
        assert!(source.links().is_empty());
        for id in dom.children(DOC_NODE) {
            dom.raw_remove_subtree(id);
        }
        check(&dom, &mut source);
    }
}
