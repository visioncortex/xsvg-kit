//! Incremental byte-identity fuzz — docs/Testing.md §6.
//!
//! Seeded random transaction streams (attr perturbation, x:layer/x:order/
//! x:hidden flips, insert/delete top-level, text edits, theme edits, root
//! attrs, undo/redo) against the delta pipeline. After EVERY flush the
//! verifier asserts the delta-maintained cache equals a from-scratch keyed
//! compile — order, per-fragment bytes, subsequence-of-full, root tag.

#![no_main]

use std::cell::RefCell;
use std::rc::Rc;

use arbitrary::Arbitrary;
use libfuzzer_sys::fuzz_target;
use xsvg_core::test_doubles::{BoxOutliner, Mono, NoShaper};
use xsvg_edit::{ChangeSet, Pos, TxnMeta};
use xsvg_history::{Origin, Repo};
use xsvg_render::{RenderState, Seams};

const DOC: &str = r##"<svg xmlns="http://www.w3.org/2000/svg" xmlns:x="https://xsvg.visioncortex.org" viewBox="0 0 400 300">
<rect id="a" x="20" y="20" width="60" height="40" fill="#eef"/>
<rect id="b" x="200" y="120" width="60" height="40" fill="#efe"/>
<x:connector from="#a" to="#b" route="straight"/>
<x:theme name="t"><x:token name="accent" value="#f00"/></x:theme>
<g x:layer="background"><rect x="0" y="0" width="400" height="300" fill="#fff"/></g>
<text x="20" y="200">label</text>
</svg>"##;

#[derive(Arbitrary, Debug)]
enum Action {
    SetAttr { frag: u8, attr: u8, val: u16 },
    SetText { frag: u8, text: String },
    InsertRect { after: u8, x: u16 },
    RemoveFrag { frag: u8 },
    RootViewBox { w: u16 },
    Undo,
    Redo,
    Flush,
}

#[derive(Arbitrary, Debug)]
struct Script {
    actions: Vec<Action>,
}

fuzz_target!(|script: Script| {
    if script.actions.len() > 48 {
        return;
    }
    let mut repo = Repo::new(1);
    let text = DOC.to_owned();
    repo.commit_with("Import", Origin::Import, None, move |_, clock| {
        xsvg_edit::import_xml(&text, clock).expect("import").1
    });
    let pending: Rc<RefCell<Vec<ChangeSet>>> = Rc::default();
    let sink = pending.clone();
    repo.observe(move |cs: &ChangeSet| sink.borrow_mut().push(cs.clone()));

    let (m, sh, o) = (Mono, NoShaper, BoxOutliner);
    let seams = Seams { measurer: &m, shaper: &sh, outliner: &o };
    let mut st = RenderState::new();

    let mut flush = |st: &mut RenderState, repo: &Repo| {
        for cs in pending.borrow_mut().drain(..) {
            st.note(&repo.dom, &cs);
        }
        st.take_delta(&repo.dom, "fast", &seams).expect("take_delta total");
        st.verify(&repo.dom, "fast", &seams).expect("verifier");
    };
    flush(&mut st, &repo);

    let frag_at = |repo: &Repo, i: u8| {
        let root = repo.dom.children(xsvg_dom::DOC_NODE).into_iter().find(|&c| repo.dom.is_element(c))?;
        let kids: Vec<_> =
            repo.dom.children(root).into_iter().filter(|&c| repo.dom.is_element(c)).collect();
        kids.get(i as usize % kids.len().max(1)).copied()
    };
    const ATTRS: [(&str, bool); 6] =
        [("x", true), ("y", true), ("fill", false), ("x:order", true), ("x:hidden", false), ("x:layer", false)];

    for a in script.actions {
        match a {
            Action::SetAttr { frag, attr, val } => {
                if let Some(id) = frag_at(&repo, frag) {
                    let (name, numeric) = ATTRS[attr as usize % ATTRS.len()];
                    let v = if numeric {
                        val.to_string()
                    } else {
                        ["#4f8ef7", "true", "false", "background", "foreground"]
                            [val as usize % 5]
                            .to_string()
                    };
                    let _ = repo.transact(TxnMeta::user("fuzz"), |tx| tx.set_attr(id, name, Some(&v)));
                }
            }
            Action::SetText { frag, text } => {
                if let Some(id) = frag_at(&repo, frag) {
                    if let Some(t) = repo.dom.children(id).into_iter().find(|&c| repo.dom.is_text(c)) {
                        let _ = repo.transact(TxnMeta::user("fuzz"), |tx| tx.set_text(t, &text));
                    }
                }
            }
            Action::InsertRect { after, x } => {
                if let Some(anchor) = frag_at(&repo, after) {
                    let root = repo.dom.parent_of(anchor).unwrap();
                    let xml = format!(r#"<rect x="{x}" y="10" width="10" height="10"/>"#);
                    let _ = repo
                        .transact(TxnMeta::user("fuzz"), |tx| tx.insert_fragment(&xml, root, Pos::After(anchor)));
                }
            }
            Action::RemoveFrag { frag } => {
                if let Some(id) = frag_at(&repo, frag) {
                    let _ = repo.transact(TxnMeta::user("fuzz"), |tx| tx.remove(id));
                }
            }
            Action::RootViewBox { w } => {
                if let Some(root) =
                    repo.dom.children(xsvg_dom::DOC_NODE).into_iter().find(|&c| repo.dom.is_element(c))
                {
                    let vb = format!("0 0 {} 300", (w as u32).max(1));
                    let _ = repo.transact(TxnMeta::user("fuzz"), |tx| tx.set_attr(root, "viewBox", Some(&vb)));
                }
            }
            Action::Undo => {
                let _ = repo.undo();
            }
            Action::Redo => {
                let _ = repo.redo();
            }
            Action::Flush => flush(&mut st, &repo),
        }
    }
    flush(&mut st, &repo);
});
