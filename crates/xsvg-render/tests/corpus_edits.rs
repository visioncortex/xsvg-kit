//! The incremental path against the whole corpus (docs/Rendering.md §6): every
//! sibling-checkout dataset document takes a sweep of edits — typing, attribute
//! nudges, restacks, hides, removals, duplicates, moves, undo and redo, then a
//! keystroke into every text run — and
//! after EVERY flush `verify()` demands the delta-maintained cache equal a
//! from-scratch compile byte for byte. The targeted tests in `delta.rs` pin the
//! classification; this pins that no real document drifts under real edits.

use std::cell::RefCell;
use std::rc::Rc;
use xsvg_core::test_doubles::{BoxOutliner, Mono, NoShaper};
use xsvg_dom::{NodeId, DOC_NODE};
use xsvg_edit::{ChangeSet, Pos, TxnMeta};
use xsvg_history::{Origin, Repo};
use xsvg_render::{RenderState, Seams};

/// Edits per document: spread over its elements, so a deck's nested content is
/// reached and the sweep stays a few seconds in debug.
const EDITS_PER_DOC: usize = 14;

struct Doc {
    repo: Repo,
    st: RenderState,
    pending: Rc<RefCell<Vec<ChangeSet>>>,
    name: String,
    takes: usize,
}

impl Doc {
    fn import(name: &str, text: &str) -> Option<Self> {
        let mut repo = Repo::new(1);
        let text = text.to_owned();
        let mut ok = true;
        repo.commit_with(
            "Import",
            Origin::Import,
            None,
            |_, clock| match xsvg_edit::import_xml(&text, clock) {
                Ok((_, ops)) => ops,
                Err(_) => {
                    ok = false;
                    Vec::new()
                }
            },
        );
        if !ok {
            return None;
        }
        let pending = Rc::new(RefCell::new(Vec::new()));
        let sink = pending.clone();
        repo.observe(move |cs: &ChangeSet| sink.borrow_mut().push(cs.clone()));
        let mut doc = Doc {
            repo,
            st: RenderState::new(),
            pending,
            name: name.to_owned(),
            takes: 0,
        };
        doc.flush("import");
        Some(doc)
    }

    /// Note what changed, take the delta, and verify the cache against a fresh
    /// full compile.
    fn flush(&mut self, what: &str) {
        for cs in self.pending.borrow_mut().drain(..) {
            self.st.note(&self.repo.dom, &cs);
        }
        let (m, sh, o) = (Mono, NoShaper, BoxOutliner);
        let s = Seams {
            measurer: &m,
            shaper: &sh,
            outliner: &o,
            resolver: None,
        };
        self.st
            .take_delta(&self.repo.dom, "fast", &s)
            .unwrap_or_else(|e| panic!("{}: take after {what}: {e}", self.name));
        self.st
            .verify(&self.repo.dom, "fast", &s)
            .unwrap_or_else(|e| panic!("{}: verify after {what}: {e}", self.name));
        self.takes += 1;
    }

    fn edit(
        &mut self,
        what: &str,
        f: impl FnOnce(&mut xsvg_edit::Txn<'_>) -> Result<(), xsvg_edit::EditError>,
    ) {
        if self.repo.transact(TxnMeta::user("Edit"), f).is_ok() {
            self.flush(what);
        }
    }

    fn undo_redo(&mut self, what: &str) {
        if matches!(self.repo.undo(), Ok(Some(_))) {
            self.flush(&format!("undo {what}"));
            if matches!(self.repo.redo(), Ok(Some(_))) {
                self.flush(&format!("redo {what}"));
            }
        }
    }

    /// Every element below the root, document order.
    fn elements(&self) -> Vec<NodeId> {
        let dom = &self.repo.dom;
        let mut out = Vec::new();
        let mut stack: Vec<NodeId> = dom.children(DOC_NODE).into_iter().rev().collect();
        let mut root_seen = false;
        while let Some(n) = stack.pop() {
            if dom.is_element(n) {
                if root_seen {
                    out.push(n);
                }
                root_seen = true;
                stack.extend(dom.children(n).into_iter().rev());
            }
        }
        out
    }

    fn describe(&self, n: NodeId) -> String {
        self.repo
            .dom
            .name_of(n)
            .map(|nm| match nm.prefix {
                Some(p) => format!("{p}:{}", nm.local),
                None => nm.local,
            })
            .unwrap_or_default()
    }
}

fn attr<'a>(attrs: &'a [(xsvg_dom::RawName, String)], name: &str) -> Option<&'a str> {
    attrs
        .iter()
        .find(|(n, _)| n.prefix.is_none() && n.local == name)
        .map(|(_, v)| v.as_str())
}

/// One deterministic edit of `el`, chosen by `k`, then (for some) its undo and redo.
fn sweep_one(doc: &mut Doc, el: NodeId, k: usize) {
    let dom = &doc.repo.dom;
    let what = format!("edit {k} on <{}>", doc.describe(el));
    let attrs = dom.attrs_of(el);
    let text = dom
        .children(el)
        .into_iter()
        .find(|&c| dom.is_text(c) && dom.text_of(c).is_some_and(|t| !t.trim().is_empty()));
    let parent = dom.parent_of(el);
    match k % 7 {
        // typing into a text run, a keystroke at a time
        0 if text.is_some() => {
            let t = text.unwrap();
            let base = dom.text_of(t).unwrap_or("").to_owned();
            for i in 1..=3 {
                let next = format!("{base}{}", &"Qx "[..i]);
                doc.edit(&format!("{what} (type {i})"), |tx| tx.set_text(t, &next));
            }
            doc.undo_redo(&what);
        }
        // nudge geometry, or repaint
        0 | 1 => {
            let (name, value) = ["x", "cx", "x1", "width", "font-size"]
                .iter()
                .find_map(|a| {
                    attr(&attrs, a)
                        .and_then(|v| v.parse::<f64>().ok())
                        .map(|v| (*a, (v + 3.0).to_string()))
                })
                .unwrap_or(("fill", "#3366aa".to_owned()));
            doc.edit(&what, |tx| tx.set_attr(el, name, Some(&value)));
            doc.undo_redo(&what);
        }
        // restack among siblings (§5.1) and back
        2 => {
            doc.edit(&what, |tx| tx.set_attr(el, "x:order", Some("-1")));
            doc.edit(&what, |tx| tx.set_attr(el, "x:order", None));
        }
        // hide and show
        3 => {
            doc.edit(&what, |tx| tx.set_attr(el, "x:hidden", Some("true")));
            doc.undo_redo(&what);
            doc.edit(&what, |tx| tx.set_attr(el, "x:hidden", None));
        }
        // remove, then bring it back
        4 => {
            doc.edit(&what, |tx| tx.remove(el));
            doc.undo_redo(&what);
            let _ = doc.repo.undo();
            doc.flush(&format!("restore {what}"));
        }
        // duplicate (ids remapped)
        5 => {
            doc.edit(&what, |tx| tx.duplicate_with_id_remap(el).map(|_| ()));
            doc.undo_redo(&what);
        }
        // move to the front of its parent
        _ => {
            if let Some(p) = parent {
                doc.edit(&what, |tx| tx.move_node(el, p, Pos::First));
                doc.undo_redo(&what);
            }
        }
    }
}

#[test]
fn every_corpus_document_stays_byte_identical_under_edits() {
    let dir = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../../xsvg/dataset");
    let mut paths: Vec<_> = std::fs::read_dir(&dir)
        .expect("dataset present (sibling checkout)")
        .filter_map(|e| e.ok().map(|e| e.path()))
        .filter(|p| p.extension().and_then(|e| e.to_str()) == Some("xsvg"))
        .collect();
    paths.sort();
    let (mut docs, mut takes) = (0, 0);
    for path in paths {
        let name = path.file_name().unwrap().to_string_lossy().into_owned();
        let text = std::fs::read_to_string(&path).unwrap();
        let Some(mut doc) = Doc::import(&name, &text) else {
            continue;
        };
        let els = doc.elements();
        if els.is_empty() {
            continue;
        }
        let stride = els.len().div_ceil(EDITS_PER_DOC).max(1);
        for (k, i) in (0..els.len()).step_by(stride).enumerate() {
            // an earlier removal or move may have detached it; skip the stale handle
            if doc.repo.dom.name_of(els[i]).is_none() || doc.repo.dom.parent_of(els[i]).is_none() {
                continue;
            }
            sweep_one(&mut doc, els[i], k + i);
        }
        // then a keystroke into every text run still in the document — typing is
        // the edit an editor makes most, and the one whose dependents (an offset
        // around a warped word, a connector to a label) sit nearest the edit
        for el in doc.elements() {
            let dom = &doc.repo.dom;
            let Some(t) = dom
                .children(el)
                .into_iter()
                .find(|&c| dom.is_text(c) && dom.text_of(c).is_some_and(|t| !t.trim().is_empty()))
            else {
                continue;
            };
            let next = format!("{}Q", dom.text_of(t).unwrap_or(""));
            let what = format!("typing into <{}>", doc.describe(el));
            doc.edit(&what, |tx| tx.set_text(t, &next));
        }
        docs += 1;
        takes += doc.takes;
    }
    assert!(docs >= 40, "the corpus is present ({docs} documents)");
    eprintln!("corpus sweep: {docs} documents, {takes} verified flushes");
}
