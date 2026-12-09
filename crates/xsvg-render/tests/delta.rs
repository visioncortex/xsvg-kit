//! Delta assembly against the real compiler with deterministic seams
//! (docs/Testing.md §6, docs/Rendering.md §§3–6). Every take is followed by
//! `verify()` — the cache must always equal a from-scratch compile.

use xsvg_core::test_doubles::{BoxOutliner, Mono, NoShaper};
use xsvg_history::{Origin, Repo};
use xsvg_render::{DeltaKind, RenderDelta, RenderState, Seams};

const DOC: &str = r##"<svg xmlns="http://www.w3.org/2000/svg" xmlns:x="https://xsvg.visioncortex.org" viewBox="0 0 400 300">
<rect id="a" x="20" y="20" width="60" height="40" fill="#eef"/>
<rect id="b" x="200" y="120" width="60" height="40" fill="#efe"/>
<x:connector from="#a" to="#b" route="straight"/>
<text x="20" y="200">label</text>
</svg>"##;

fn seams() -> (Mono, NoShaper, BoxOutliner) {
    (Mono, NoShaper, BoxOutliner)
}

macro_rules! with_seams {
    ($m:ident, $sh:ident, $o:ident, $s:ident) => {
        let ($m, $sh, $o) = seams();
        let $s = Seams {
            measurer: &$m,
            shaper: &$sh,
            outliner: &$o,
            resolver: None,
        };
    };
}

fn repo_of(doc: &str) -> Repo {
    let mut repo = Repo::new(1);
    let text = doc.to_owned();
    repo.commit_with("Import", Origin::Import, None, move |_, clock| {
        let (_, ops) = xsvg_edit::import_xml(&text, clock).expect("import parses");
        ops
    });
    repo
}

/// Take + verify in one step; the verifier runs after EVERY flush.
fn take(st: &mut RenderState, repo: &Repo) -> RenderDelta {
    with_seams!(m, sh, o, s);
    let d = st.take_delta(&repo.dom, "fast", &s).expect("take_delta");
    st.verify(&repo.dom, "fast", &s).expect("verify after take");
    d
}

fn wire_of_source_id(repo: &Repo, ser_id: &str) -> String {
    // find the element carrying id="<ser_id>" by scanning the dom
    use xsvg_dom::DOC_NODE;
    let mut stack = vec![DOC_NODE];
    while let Some(n) = stack.pop() {
        if repo
            .dom
            .attrs_of(n)
            .iter()
            .any(|(a, v)| a.prefix.is_none() && a.local == "id" && v == ser_id)
        {
            return n.wire();
        }
        stack.extend(repo.dom.children(n));
    }
    panic!("no element with id={ser_id}");
}

#[test]
fn initial_take_is_full_and_complete() {
    let repo = repo_of(DOC);
    let mut st = RenderState::new();
    let d = take(&mut st, &repo);
    assert_eq!(d.kind, DeltaKind::Full);
    assert_eq!(d.order.len(), 4, "four fragments");
    assert_eq!(d.replaced.len(), 4, "full ships every fragment");
    assert!(d.root_open_tag.is_some());
    assert!(d.replaced.iter().all(|r| !r.markup.is_empty()));
    // keyed: every emitted fragment carries its own wire id
    for r in &d.replaced {
        assert!(
            r.markup
                .contains(&format!("data-xsvg-node=\"{}\"", r.node_id)),
            "fragment {} is keyed with its id",
            r.node_id
        );
    }
    // quiescent next take
    let d2 = take(&mut st, &repo);
    assert_eq!(d2.kind, DeltaKind::None);
    assert!(d2.replaced.is_empty());
}

#[test]
fn attr_edit_patches_the_fragment_and_its_dependents() {
    let mut repo = repo_of(DOC);
    let mut st = RenderState::new();
    take(&mut st, &repo);

    let a = wire_of_source_id(&repo, "a");
    let cs = edit_attr(&mut repo, "a", "x", "40");
    st.note(&repo.dom, &cs);
    let d = take(&mut st, &repo);
    assert_eq!(d.kind, DeltaKind::Patch);
    let ids: Vec<&str> = d.replaced.iter().map(|r| r.node_id.as_str()).collect();
    assert!(ids.contains(&a.as_str()), "the edited rect re-emits");
    assert_eq!(
        ids.len(),
        2,
        "exactly the rect + the connector that routes off it: {ids:?}"
    );
    assert!(d.root_open_tag.is_none());
}

#[test]
fn text_edit_patches_only_the_text_fragment() {
    let mut repo = repo_of(DOC);
    let mut st = RenderState::new();
    take(&mut st, &repo);

    // splice the label's text node
    use xsvg_dom::DOC_NODE;
    let mut text_el = None;
    let mut stack = vec![DOC_NODE];
    while let Some(n) = stack.pop() {
        if repo
            .dom
            .name_of(n)
            .is_some_and(|nm| nm.local == "text" && nm.prefix.is_none())
        {
            text_el = Some(n);
        }
        stack.extend(repo.dom.children(n));
    }
    let text_el = text_el.unwrap();
    let tnode = repo
        .dom
        .children(text_el)
        .into_iter()
        .find(|&c| repo.dom.is_text(c))
        .unwrap();
    let (_, _, cs) = repo
        .transact(xsvg_edit::TxnMeta::user("Type"), |tx| {
            tx.set_text(tnode, "relabeled")
        })
        .expect("txn");
    st.note(&repo.dom, &cs);
    let d = take(&mut st, &repo);
    assert_eq!(d.kind, DeltaKind::Patch);
    assert_eq!(d.replaced.len(), 1);
    assert!(d.replaced[0].markup.contains("relabeled"));
}

#[test]
fn reverting_an_edit_still_reemits_but_order_only_stays_none() {
    let mut repo = repo_of(DOC);
    let mut st = RenderState::new();
    take(&mut st, &repo);

    // no-change flush after an unnoted quiescent period
    let cs = edit_attr(&mut repo, "b", "x", "200"); // same value as before
    st.note(&repo.dom, &cs);
    let d = take(&mut st, &repo);
    // recompiled, byte-equal to cache → dropped from replaced → kind None
    assert_eq!(d.kind, DeltaKind::None, "byte-equal re-emit is dropped");
}

#[test]
fn order_flip_is_reorder_only() {
    let mut repo = repo_of(DOC);
    let mut st = RenderState::new();
    let d0 = take(&mut st, &repo);

    let cs = edit_attr(&mut repo, "a", "x:order", "5");
    st.note(&repo.dom, &cs);
    let d = take(&mut st, &repo);
    assert_eq!(d.kind, DeltaKind::Patch);
    assert_ne!(d.order, d0.order, "restack moved the fragment");
    assert!(
        d.replaced.is_empty(),
        "pure reorder re-emits nothing (keyed output is offset-independent): {:?}",
        d.replaced.iter().map(|r| &r.node_id).collect::<Vec<_>>()
    );
}

#[test]
fn hidden_toggle_reemits_to_empty_and_back() {
    let mut repo = repo_of(DOC);
    let mut st = RenderState::new();
    take(&mut st, &repo);

    let a = wire_of_source_id(&repo, "a");
    let cs = edit_attr(&mut repo, "a", "x:hidden", "true");
    st.note(&repo.dom, &cs);
    let d = take(&mut st, &repo);
    assert_eq!(d.kind, DeltaKind::Patch);
    let hidden = d
        .replaced
        .iter()
        .find(|r| r.node_id == a)
        .expect("hidden fragment re-emits");
    assert_eq!(
        hidden.markup, "",
        "hidden compiles to nothing; the anchor keeps the slot"
    );
    assert_eq!(d.order.len(), 4, "hidden fragments keep their order slot");

    let cs = edit_attr(&mut repo, "a", "x:hidden", "false");
    st.note(&repo.dom, &cs);
    let d = take(&mut st, &repo);
    let back = d
        .replaced
        .iter()
        .find(|r| r.node_id == a)
        .expect("unhidden re-emits");
    assert!(!back.markup.is_empty());
}

#[test]
fn root_attr_change_is_a_root_open_tag_patch() {
    let mut repo = repo_of(DOC);
    let mut st = RenderState::new();
    take(&mut st, &repo);

    let root = repo.dom.children(xsvg_dom::DOC_NODE)[0];
    let (_, _, cs) = repo
        .transact(xsvg_edit::TxnMeta::user("Resize"), |tx| {
            tx.set_attr(root, "viewBox", Some("0 0 800 600"))
        })
        .expect("txn");
    st.note(&repo.dom, &cs);
    let d = take(&mut st, &repo);
    assert_eq!(d.kind, DeltaKind::Patch);
    assert!(
        d.replaced.is_empty(),
        "no fragment recompiles for a root attr"
    );
    let tag = d.root_open_tag.expect("root open tag ships");
    assert!(tag.starts_with("<svg"), "{tag}");
    assert!(tag.contains("0 0 800 600"));
    assert!(!tag.contains("<g"), "probe child must be sliced off");
}

#[test]
fn theme_edit_falls_back_to_full() {
    let themed = DOC.replace(
        "<text x=\"20\" y=\"200\">label</text>",
        "<x:theme name=\"t\"><x:token name=\"accent\" value=\"#f00\"/></x:theme>",
    );
    let mut repo = repo_of(&themed);
    let mut st = RenderState::new();
    take(&mut st, &repo);

    // edit INSIDE the theme: its top-level ancestor is the theme element
    use xsvg_dom::DOC_NODE;
    let mut token = None;
    let mut stack = vec![DOC_NODE];
    while let Some(n) = stack.pop() {
        if repo.dom.name_of(n).is_some_and(|nm| nm.local == "token") {
            token = Some(n);
        }
        stack.extend(repo.dom.children(n));
    }
    let (_, _, cs) = repo
        .transact(xsvg_edit::TxnMeta::user("Retheme"), |tx| {
            tx.set_attr(token.unwrap(), "value", Some("#0f0"))
        })
        .expect("txn");
    st.note(&repo.dom, &cs);
    let d = take(&mut st, &repo);
    assert_eq!(
        d.kind,
        DeltaKind::Full,
        "theme edits poison token resolution everywhere"
    );
}

#[test]
fn theme_removal_falls_back_to_full() {
    let themed = DOC.replace(
        "<text x=\"20\" y=\"200\">label</text>",
        "<x:theme name=\"t\"><x:token name=\"accent\" value=\"#f00\"/></x:theme>",
    );
    let mut repo = repo_of(&themed);
    let mut st = RenderState::new();
    take(&mut st, &repo);

    use xsvg_dom::DOC_NODE;
    let root = repo.dom.children(DOC_NODE)[0];
    let theme = repo
        .dom
        .children(root)
        .into_iter()
        .find(|&c| repo.dom.name_of(c).is_some_and(|n| n.local == "theme"))
        .unwrap();
    let (_, _, cs) = repo
        .transact(xsvg_edit::TxnMeta::user("Delete"), |tx| tx.remove(theme))
        .expect("txn");
    st.note(&repo.dom, &cs);
    let d = take(&mut st, &repo);
    assert_eq!(
        d.kind,
        DeltaKind::Full,
        "removing a theme changes every token consumer"
    );
}

#[test]
fn fragment_insert_and_delete_flow_through_order() {
    // id-LESS fragments: nothing can newly resolve to them, so pure patch
    let mut repo = repo_of(DOC);
    let mut st = RenderState::new();
    let d0 = take(&mut st, &repo);

    let root = repo.dom.children(xsvg_dom::DOC_NODE)[0];
    let (new_ids, _, cs) = repo
        .transact(xsvg_edit::TxnMeta::user("Paste"), |tx| {
            tx.insert_fragment(
                r##"<rect x="300" y="20" width="20" height="20"/>"##,
                root,
                xsvg_edit::Pos::Last,
            )
        })
        .expect("txn");
    st.note(&repo.dom, &cs);
    let d = take(&mut st, &repo);
    assert_eq!(d.kind, DeltaKind::Patch);
    assert_eq!(d.order.len(), d0.order.len() + 1);
    let new_wire = new_ids[0].wire();
    assert!(
        d.replaced.iter().any(|r| r.node_id == new_wire),
        "new fragment ships markup"
    );

    let (_, _, cs) = repo
        .transact(xsvg_edit::TxnMeta::user("Delete"), |tx| {
            tx.remove(new_ids[0])
        })
        .expect("txn");
    st.note(&repo.dom, &cs);
    let d = take(&mut st, &repo);
    assert_eq!(d.kind, DeltaKind::Patch);
    assert_eq!(d.order.len(), d0.order.len());
    assert!(!d.order.contains(&new_wire));
    assert!(
        d.replaced.is_empty(),
        "a removed id-less fragment ships no markup"
    );
}

#[test]
fn id_bearing_add_remove_and_id_edits_are_full() {
    // reference capture/release (render_incremental fuzzer find): a fragment
    // carrying `id` attrs can retarget baked refs anywhere — full recompile
    let mut repo = repo_of(DOC);
    let mut st = RenderState::new();
    take(&mut st, &repo);

    let root = repo.dom.children(xsvg_dom::DOC_NODE)[0];
    let (new_ids, _, cs) = repo
        .transact(xsvg_edit::TxnMeta::user("Paste"), |tx| {
            tx.insert_fragment(
                r##"<rect id="c" x="300" y="20" width="20" height="20"/>"##,
                root,
                xsvg_edit::Pos::Last,
            )
        })
        .expect("txn");
    st.note(&repo.dom, &cs);
    assert_eq!(
        take(&mut st, &repo).kind,
        DeltaKind::Full,
        "id-bearing insert = full"
    );

    let (_, _, cs) = repo
        .transact(xsvg_edit::TxnMeta::user("Delete"), |tx| {
            tx.remove(new_ids[0])
        })
        .expect("txn");
    st.note(&repo.dom, &cs);
    assert_eq!(
        take(&mut st, &repo).kind,
        DeltaKind::Full,
        "id-bearing removal = full"
    );

    // deleting rect "a" (the connector's target) — THE fuzzer crash case
    let cs = {
        use xsvg_dom::DOC_NODE;
        let mut target = None;
        let mut stack = vec![DOC_NODE];
        while let Some(n) = stack.pop() {
            if repo
                .dom
                .attrs_of(n)
                .iter()
                .any(|(a, v)| a.prefix.is_none() && a.local == "id" && v == "a")
            {
                target = Some(n);
            }
            stack.extend(repo.dom.children(n));
        }
        let (_, _, cs) = repo
            .transact(xsvg_edit::TxnMeta::user("Delete"), |tx| {
                tx.remove(target.unwrap())
            })
            .expect("txn");
        cs
    };
    st.note(&repo.dom, &cs);
    assert_eq!(
        take(&mut st, &repo).kind,
        DeltaKind::Full,
        "deleting a ref target = full"
    );

    // id VALUE edit anywhere = full
    let cs = edit_attr(&mut repo, "b", "id", "renamed");
    st.note(&repo.dom, &cs);
    assert_eq!(take(&mut st, &repo).kind, DeltaKind::Full, "id edit = full");
}

#[test]
fn empty_document_takes_a_total_empty_full() {
    let repo = Repo::new(1); // no import: no root element
    let mut st = RenderState::new();
    let d = take(&mut st, &repo);
    assert_eq!(d.kind, DeltaKind::Full);
    assert!(d.order.is_empty() && d.replaced.is_empty() && d.root_open_tag.is_none());
}

#[test]
fn corpus_smoke_full_then_quiescent() {
    // a real dataset file through the full path + verifier
    let path = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../../../xsvg/dataset/connectors.xsvg");
    let text = std::fs::read_to_string(path).expect("dataset present (sibling checkout)");
    let repo = repo_of(&text);
    let mut st = RenderState::new();
    let d = take(&mut st, &repo);
    assert_eq!(d.kind, DeltaKind::Full);
    assert!(!d.order.is_empty());
    assert_eq!(take(&mut st, &repo).kind, DeltaKind::None);
}

// ---------------------------------------------------------------- helpers

/// One-attr transaction on the element with `id="<sid>"`; returns the ChangeSet.
fn edit_attr(repo: &mut Repo, sid: &str, attr: &str, value: &str) -> xsvg_edit::ChangeSet {
    use xsvg_dom::DOC_NODE;
    let mut target = None;
    let mut stack = vec![DOC_NODE];
    while let Some(n) = stack.pop() {
        if repo
            .dom
            .attrs_of(n)
            .iter()
            .any(|(a, v)| a.prefix.is_none() && a.local == "id" && v == sid)
        {
            target = Some(n);
        }
        stack.extend(repo.dom.children(n));
    }
    let target = target.expect("target");
    let (_, _, cs) = repo
        .transact(xsvg_edit::TxnMeta::user("Edit"), |tx| {
            tx.set_attr(target, attr, Some(value))
        })
        .expect("txn");
    cs
}

#[test]
fn an_asset_reference_passes_through_the_compiler_verbatim() {
    // docs/Assets.md §1: the compiler forwards `href="xsvg-asset://…"` as an
    // ordinary passthrough attribute (the host rewrites it at reconcile), and
    // the <image> is a keyed fragment like any other top-level element —
    // inside an artboard group it patches with its artboard.
    let hash = xsvg_store::asset_ref(&[0xab; 32]);
    let doc = format!(
        r##"<svg xmlns="http://www.w3.org/2000/svg" xmlns:x="https://xsvg.visioncortex.org" viewBox="0 0 400 300">
<image id="pic" x="10" y="10" width="100" height="50" href="{hash}"/>
<g x:artboard="S1" x:frame="0 0 400 300"><image x="0" y="0" width="40" height="40" href="{hash}"/></g>
</svg>"##
    );
    let repo = repo_of(&doc);
    let mut st = RenderState::new();
    let d = take(&mut st, &repo);
    assert_eq!(d.kind, DeltaKind::Full);
    let pic = wire_of_source_id(&repo, "pic");
    let frag = d
        .replaced
        .iter()
        .find(|r| r.node_id == pic)
        .expect("image fragment");
    assert!(
        frag.markup.contains(&format!("href=\"{hash}\"")),
        "reference verbatim: {}",
        frag.markup
    );
    assert!(
        frag.markup.contains(&format!("data-xsvg-node=\"{pic}\"")),
        "image is keyed"
    );
    let artboard = d
        .replaced
        .iter()
        .find(|r| r.node_id != pic)
        .expect("artboard fragment");
    assert!(
        artboard.markup.contains(&format!("href=\"{hash}\"")),
        "nested image too"
    );
    // liveness sees the reference through the imported ops
    let mut live = std::collections::BTreeSet::new();
    for id in repo.history.commit_ids() {
        for op in &repo.history.commit(id).unwrap().ops {
            xsvg_store::op_asset_refs(op, &mut live);
        }
    }
    assert_eq!(live.into_iter().collect::<Vec<_>>(), vec![[0xab; 32]]);
}

/// A resolver over a map of island texts — what the wasm Workspace does.
struct MapResolver(std::collections::HashMap<u128, String>);
impl xsvg_core::Resolver for MapResolver {
    fn resolve(&self, _base: &str, href: &str) -> Option<(String, String)> {
        let (id, _) = xsvg_store::parse_doc_ref(href)?;
        Some((xsvg_store::doc_ref(id), self.0.get(&id)?.clone()))
    }
}

#[test]
fn an_island_bakes_through_the_resolver_and_its_change_dirties_only_its_referrer() {
    // docs/Islands.md §7: the link is live — the compile reads the island's
    // current text; a later island change dirties exactly the fragments
    // whose bake resolved it; the recorder sees the nested level too.
    let leaf = 7u128;
    let mid = 8u128;
    let leaf_src = |fill: &str| {
        format!(
            r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 10 10"><rect width="10" height="10" fill="{fill}"/></svg>"##
        )
    };
    let mid_src = format!(
        r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 20 20"><use href="{}" x="5" y="5" width="10"/></svg>"##,
        xsvg_store::doc_ref(leaf)
    );
    let doc = format!(
        r##"<svg xmlns="http://www.w3.org/2000/svg" xmlns:x="https://xsvg.visioncortex.org" viewBox="0 0 400 300">
<rect id="plain" x="0" y="0" width="10" height="10"/>
<g id="artboard"><use href="{}" x="20" y="20" width="100"/></g>
</svg>"##,
        xsvg_store::doc_ref(mid)
    );
    let repo = repo_of(&doc);
    let mut st = RenderState::new();
    let mut islands = std::collections::HashMap::new();
    islands.insert(leaf, leaf_src("red"));
    islands.insert(mid, mid_src.clone());
    let (m, sh, o) = seams();

    let take = |st: &mut RenderState, res: &MapResolver| {
        let s = Seams {
            measurer: &m,
            shaper: &sh,
            outliner: &o,
            resolver: Some(res),
        };
        let d = st.take_delta(&repo.dom, "fast", &s).expect("take");
        st.verify(&repo.dom, "fast", &s).expect("verify");
        d
    };

    let res = MapResolver(islands.clone());
    let d = take(&mut st, &res);
    assert_eq!(d.kind, DeltaKind::Full);
    let artboard = wire_of_source_id(&repo, "artboard");
    let baked = &d
        .replaced
        .iter()
        .find(|r| r.node_id == artboard)
        .unwrap()
        .markup;
    assert!(
        baked.contains("fill=\"red\""),
        "the leaf bakes through the middle island: {baked}"
    );
    assert!(
        !baked.contains("xsvg-doc://"),
        "no unresolved reference remains"
    );
    assert_eq!(
        st.islands_used(),
        [leaf, mid].into_iter().collect(),
        "both levels recorded"
    );

    // quiescent
    assert_eq!(take(&mut st, &res).kind, DeltaKind::None);

    // the LEAF changes: only the artboard fragment re-emits, with the new fill
    islands.insert(leaf, leaf_src("blue"));
    st.island_changed(leaf);
    let res = MapResolver(islands.clone());
    let d = take(&mut st, &res);
    assert_eq!(d.kind, DeltaKind::Patch);
    assert_eq!(d.replaced.len(), 1);
    assert_eq!(d.replaced[0].node_id, artboard);
    assert!(d.replaced[0].markup.contains("fill=\"blue\""));

    // an unrelated island id is a no-op
    st.island_changed(99);
    assert_eq!(take(&mut st, &res).kind, DeltaKind::None);

    // without a resolver the link degrades with upstream's marker — total
    let mut cold = RenderState::new();
    let none = Seams {
        measurer: &m,
        shaper: &sh,
        outliner: &o,
        resolver: None,
    };
    let d = cold.take_delta(&repo.dom, "fast", &none).unwrap();
    let baked = &d
        .replaced
        .iter()
        .find(|r| r.node_id == artboard)
        .unwrap()
        .markup;
    assert!(baked.contains("not resolved"), "{baked}");
    // …but the ATTEMPT is recorded, so when the island arrives and the host
    // reports it changed, the fragment re-emits (late arrival, Islands.md §7)
    assert_eq!(cold.islands_used(), [mid].into_iter().collect());
}

#[test]
fn a_top_level_drawing_is_a_keyed_fragment_with_no_keys_inside() {
    // docs/Islands.md §7 hit-testing: the <use> wrapper carries the key, the
    // baked island carries none — a click anywhere in the drawing resolves
    // up to the <use>.
    let leaf = 5u128;
    let doc = format!(
        r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 100 100"><use id="pic" href="{}" x="1" y="1" width="50"/></svg>"##,
        xsvg_store::doc_ref(leaf)
    );
    let repo = repo_of(&doc);
    let mut islands = std::collections::HashMap::new();
    islands.insert(
        leaf,
        r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 10 10"><rect id="inner" width="10" height="10"/></svg>"##.to_string(),
    );
    let res = MapResolver(islands);
    let (m, sh, o) = seams();
    let s = Seams {
        measurer: &m,
        shaper: &sh,
        outliner: &o,
        resolver: Some(&res),
    };
    let mut st = RenderState::new();
    let d = st.take_delta(&repo.dom, "fast", &s).unwrap();
    let pic = wire_of_source_id(&repo, "pic");
    let frag = &d.replaced.iter().find(|r| r.node_id == pic).unwrap().markup;
    assert!(
        frag.contains(&format!("data-xsvg-node=\"{pic}\"")),
        "wrapper keyed: {frag}"
    );
    assert_eq!(
        frag.matches("data-xsvg-node").count(),
        1,
        "nothing inside the bake is keyed: {frag}"
    );
    assert!(
        frag.contains("id=\"inner\""),
        "the island's content is there"
    );
}

// ---------------------------------------------------------------- units
// (upstream docs/Incremental.md §9): an edit inside an artboard's child
// recompiles that child alone and splices it into the cached artboard; every
// take still verifies the whole cache against a fresh compile, spans included.

const DECK: &str = r##"<svg xmlns="http://www.w3.org/2000/svg" xmlns:x="https://xsvg.visioncortex.org" viewBox="0 0 900 300">
<g x:artboard="One" x:frame="0 0 400 300" x:fill="#ffffff">
  <rect x="10" y="10" width="80" height="40" fill="#eef"/>
  <text x="20" y="120">first</text>
  <text x="20" y="160">second</text>
  <x:warp id="w" field="arch" bend="30"><rect x="200" y="20" width="120" height="60"/></x:warp>
  <x:offset in="#w" offset="4" fill="none" stroke="#000"/>
</g>
<g x:artboard="Two" x:frame="500 0 400 300" transform="translate(500,0)"><text x="20" y="40">other</text></g>
</svg>"##;

/// The `n`-th element (document order) whose name is `local`.
fn nth(repo: &Repo, local: &str, n: usize) -> xsvg_dom::NodeId {
    use xsvg_dom::DOC_NODE;
    let mut out = Vec::new();
    let mut stack = vec![DOC_NODE];
    while let Some(id) = stack.pop() {
        if repo.dom.name_of(id).is_some_and(|nm| nm.local == local) {
            out.push(id);
        }
        let mut kids = repo.dom.children(id);
        kids.reverse();
        stack.extend(kids);
    }
    out[n]
}

fn retext_nth(repo: &mut Repo, n: usize, text: &str) -> xsvg_edit::ChangeSet {
    let el = nth(repo, "text", n);
    retext(repo, el, text)
}

fn retext(repo: &mut Repo, el: xsvg_dom::NodeId, text: &str) -> xsvg_edit::ChangeSet {
    let t = repo
        .dom
        .children(el)
        .into_iter()
        .find(|&c| repo.dom.is_text(c))
        .unwrap();
    let (_, _, cs) = repo
        .transact(xsvg_edit::TxnMeta::user("Type"), |tx| tx.set_text(t, text))
        .expect("txn");
    cs
}

#[test]
fn a_text_edit_inside_an_artboard_splices_one_unit() {
    let mut repo = repo_of(DECK);
    let mut st = RenderState::new();
    take(&mut st, &repo);
    let one = nth(&repo, "g", 0);
    let cs = retext_nth(&mut repo, 0, "edited");
    st.note(&repo.dom, &cs);
    let d = take(&mut st, &repo);
    assert_eq!(d.kind, DeltaKind::Patch);
    assert_eq!(st.last_spliced(), 1, "the one text, alone");
    assert!(
        d.replaced.is_empty(),
        "the host no longer receives the whole artboard"
    );
    assert_eq!(d.replaced_units.len(), 1);
    assert_eq!(d.replaced_units[0].fragment_id, one.wire());
    assert!(
        d.replaced_units[0].markup.contains("edited")
            && !d.replaced_units[0].markup.contains("second")
    );
}

#[test]
fn two_units_in_one_flush_both_splice_and_later_spans_shift() {
    let mut repo = repo_of(DECK);
    let mut st = RenderState::new();
    take(&mut st, &repo);
    let a = retext_nth(&mut repo, 0, "a much longer first line");
    st.note(&repo.dom, &a);
    let b = retext_nth(&mut repo, 1, "2");
    st.note(&repo.dom, &b);
    take(&mut st, &repo); // verify checks the shifted spans against a fresh compile
    assert_eq!(st.last_spliced(), 2);
}

#[test]
fn a_warp_edit_splices_the_offset_that_traces_it() {
    let mut repo = repo_of(DECK);
    let mut st = RenderState::new();
    take(&mut st, &repo);
    let inner = nth(&repo, "rect", 1); // the rect inside the warp
    let (_, _, cs) = repo
        .transact(xsvg_edit::TxnMeta::user("Edit"), |tx| {
            tx.set_attr(inner, "width", Some("140"))
        })
        .expect("txn");
    st.note(&repo.dom, &cs);
    take(&mut st, &repo);
    assert_eq!(
        st.last_spliced(),
        2,
        "the warp, and the <x:offset in=\"#w\"> beside it (unit_dependents)"
    );
}

#[test]
fn container_level_edits_reemit_the_artboard_whole() {
    let mut repo = repo_of(DECK);
    let mut st = RenderState::new();
    take(&mut st, &repo);
    let one = nth(&repo, "g", 0);
    // the artboard's own tag
    let (_, _, cs) = repo
        .transact(xsvg_edit::TxnMeta::user("Fill"), |tx| {
            tx.set_attr(one, "x:fill", Some("#000000"))
        })
        .expect("txn");
    st.note(&repo.dom, &cs);
    take(&mut st, &repo);
    assert_eq!(st.last_spliced(), 0);
    // a child restacked
    let t = nth(&repo, "text", 1);
    let (_, _, cs) = repo
        .transact(xsvg_edit::TxnMeta::user("Order"), |tx| {
            tx.set_attr(t, "x:order", Some("-1"))
        })
        .expect("txn");
    st.note(&repo.dom, &cs);
    take(&mut st, &repo);
    assert_eq!(st.last_spliced(), 0);
    // a child removed
    let r = nth(&repo, "rect", 0);
    let (_, _, cs) = repo
        .transact(xsvg_edit::TxnMeta::user("Delete"), |tx| tx.remove(r))
        .expect("txn");
    st.note(&repo.dom, &cs);
    take(&mut st, &repo);
    assert_eq!(st.last_spliced(), 0);
}

#[test]
fn a_text_edit_in_a_plain_top_level_element_is_still_a_fragment_patch() {
    let mut repo = repo_of(DOC);
    let mut st = RenderState::new();
    take(&mut st, &repo);
    let cs = retext_nth(&mut repo, 0, "relabeled");
    st.note(&repo.dom, &cs);
    let d = take(&mut st, &repo);
    assert_eq!(d.kind, DeltaKind::Patch);
    assert_eq!(st.last_spliced(), 0, "a <text> is its own unit");
}

#[test]
fn an_override_re_emits_its_fragment_only_and_clears_back() {
    let repo = repo_of(DOC);
    let mut st = RenderState::new();
    take(&mut st, &repo);
    let a = wire_of_source_id(&repo, "a");
    let a_id = repo
        .dom
        .children(repo.dom.children(xsvg_dom::DOC_NODE)[0])
        .into_iter()
        .find(|n| n.wire() == a)
        .unwrap();
    // render-only: the fragment re-emits with the override, verify agrees
    st.override_attr(&repo.dom, a_id, "fill", Some("#f00".into()));
    let d = take(&mut st, &repo);
    assert_eq!(d.kind, DeltaKind::Patch);
    assert_eq!(d.replaced.len(), 1, "only the overridden fragment");
    assert_eq!(d.replaced[0].node_id, a);
    assert!(
        d.replaced[0].markup.contains("#f00"),
        "{}",
        d.replaced[0].markup
    );
    // the document never saw it
    assert!(repo
        .dom
        .attrs_of(a_id)
        .iter()
        .any(|(n, v)| n.local == "fill" && v == "#eef"));
    // cleared: the document's value renders again
    st.clear_override(&repo.dom, a_id, "fill");
    let d = take(&mut st, &repo);
    assert_eq!(d.replaced.len(), 1);
    assert!(d.replaced[0].markup.contains("#eef"));
    // clearing what is not set is a no-op
    st.clear_override(&repo.dom, a_id, "fill");
    assert_eq!(take(&mut st, &repo).replaced.len(), 0);
}

#[test]
fn nested_layers_splice_only_changed_leaves_and_their_baked_dependents() {
    let source = r##"<svg xmlns="http://www.w3.org/2000/svg" xmlns:x="https://xsvg.visioncortex.org"><g x:artboard="A" x:frame="0 0 600 400"><g x:layer="foreground"><g transform="translate(30 20)"><rect id="a" x="10" y="10" width="80" height="50"/><x:textbox in="#a" font-size="16">Idea</x:textbox></g><g><rect id="b" x="200" y="10" width="80" height="50"/></g></g></g></svg>"##;
    let mut repo = repo_of(source);
    let mut st = RenderState::new();
    take(&mut st, &repo);
    for x in ["30", "80", "10"] {
        let cs = edit_attr(&mut repo, "a", "x", x);
        st.note(&repo.dom, &cs);
        take(&mut st, &repo);
        assert_eq!(
            st.last_spliced(),
            2,
            "only the rect and its bound text, not the layer"
        );
    }
    let cs = edit_attr(&mut repo, "b", "x", "230");
    st.note(&repo.dom, &cs);
    take(&mut st, &repo);
    assert_eq!(st.last_spliced(), 1, "a leaf inside another nested group");
    let group = nth(&repo, "g", 2);
    let (_, _, cs) = repo
        .transact(xsvg_edit::TxnMeta::user("Transform group"), |tx| {
            tx.set_attr(group, "transform", Some("rotate(15)"))
        })
        .unwrap();
    st.note(&repo.dom, &cs);
    let delta = take(&mut st, &repo);
    assert!(delta.replaced.is_empty());
    assert_eq!(st.last_spliced(), 1);
    assert!(delta.replaced_units[0].group_open);
}

#[test]
fn a_nested_filter_keeps_its_geometry_dependent_region_in_the_same_unit() {
    let source = r##"<svg xmlns="http://www.w3.org/2000/svg" xmlns:x="https://xsvg.visioncortex.org"><g><g x:layer="foreground"><g filter="drop-shadow(4 5 3 #0008)"><rect id="a" x="10" y="10" width="80" height="50"/></g><rect width="10" height="10"/></g></g></svg>"##;
    let mut repo = repo_of(source);
    let mut st = RenderState::new();
    take(&mut st, &repo);
    let cs = edit_attr(&mut repo, "a", "width", "300");
    st.note(&repo.dom, &cs);
    take(&mut st, &repo);
    assert_eq!(
        st.last_spliced(),
        1,
        "the filtered group, including its resized region"
    );
}

#[test]
fn passthrough_filter_children_are_independent_wire_units() {
    for filter in [r##"filter="url(#f)""##, r##"style="filter:blur(2px)""##] {
        let source = format!(
            r##"<svg xmlns="http://www.w3.org/2000/svg"><g><g {filter}><rect id="edit" width="10" height="10"/><circle cx="50" cy="50" r="10"/></g></g></svg>"##
        );
        let mut repo = repo_of(&source);
        let mut state = RenderState::new();
        let full = take(&mut state, &repo);
        assert!(!full.replaced[0].units.is_empty());
        for span in &full.replaced[0].units {
            assert!(full.replaced[0].markup.is_char_boundary(span.start));
            assert!(full.replaced[0].markup.is_char_boundary(span.end));
        }
        let cs = edit_attr(&mut repo, "edit", "width", "30");
        state.note(&repo.dom, &cs);
        let delta = take(&mut state, &repo);
        assert!(delta.replaced.is_empty());
        assert_eq!(delta.replaced_units.len(), 1);
        assert!(!delta.replaced_units[0].markup.contains("circle"));
    }
}

#[test]
fn cached_view_snapshot_preserves_units_without_consuming_pending_edits() {
    let mut repo = repo_of(DECK);
    let mut state = RenderState::new();
    assert!(state.cached_delta().is_none());
    let first = take(&mut state, &repo);
    let cached = state.cached_delta().unwrap();
    assert_eq!(cached.rev, first.rev);
    assert_eq!(cached.order, first.order);
    assert_eq!(cached.root_open_tag, first.root_open_tag);
    assert_eq!(cached.replaced.len(), first.replaced.len());
    for (cached, first) in cached.replaced.iter().zip(&first.replaced) {
        assert_eq!(cached.node_id, first.node_id);
        assert_eq!(cached.markup, first.markup);
        assert_eq!(cached.units.len(), first.units.len());
        for (cached, first) in cached.units.iter().zip(&first.units) {
            assert_eq!(cached.node_id, first.node_id);
            assert_eq!((cached.start, cached.end), (first.start, first.end));
        }
    }
    let omitted = xsvg_dom::NodeId::from_wire(&first.order[0]).unwrap();
    let projected = state.cached_delta_excluding(&[omitted].into()).unwrap();
    assert_eq!(projected.order, first.order);
    assert_eq!(projected.replaced.len() + 1, first.replaced.len());
    assert!(projected
        .replaced
        .iter()
        .all(|r| r.node_id != omitted.wire()));
    let cs = retext_nth(&mut repo, 0, "pending");
    state.note(&repo.dom, &cs);
    let snapshot = state.cached_delta().unwrap();
    assert!(!snapshot
        .replaced
        .iter()
        .any(|r| r.markup.contains("pending")));
    let delta = take(&mut state, &repo);
    assert_eq!(delta.replaced_units.len(), 1);
    assert!(state
        .cached_delta()
        .unwrap()
        .replaced
        .iter()
        .any(|r| r.markup.contains("pending")));
}

#[test]
fn mesh_fits_survive_render_flushes() {
    let repo = repo_of(
        r##"<svg xmlns="http://www.w3.org/2000/svg" xmlns:x="https://xsvg.visioncortex.org">
      <x:mesh points="0,0 10,0 10,10 0,10"><x:face v="0 1 2 3" fill="#f00 #0f0 #00f #fff"/></x:mesh>
    </svg>"##,
    );
    let mut state = RenderState::new();
    with_seams!(m, sh, o, seams);
    state.take_delta(&repo.dom, "balanced", &seams).unwrap();
    let misses = state.mesh_cache().misses();
    let hits = state.mesh_cache().hits();
    assert!(misses > 0);
    state.verify(&repo.dom, "balanced", &seams).unwrap();
    assert_eq!(state.mesh_cache().misses(), misses);
    assert!(state.mesh_cache().hits() > hits);
}

#[test]
fn group_transform_splices_the_opening_tag_and_rebuilds_baked_clip_uses() {
    let mut repo = repo_of(
        r##"<svg xmlns="http://www.w3.org/2000/svg"><g id="outer"><g id="inner" aria-label="日本語"><rect id="leaf" width="10" height="20"/></g><circle r="5"/></g><clipPath id="clip"><use href="#inner"/></clipPath></svg>"##,
    );
    let mut state = RenderState::new();
    take(&mut state, &repo);
    for (id, value) in [
        ("inner", "translate(20 4)"),
        ("outer", "scale(2)"),
        ("leaf", "rotate(30)"),
        ("inner", "translate(-5 8)"),
    ] {
        let cs = edit_attr(&mut repo, id, "transform", value);
        state.note(&repo.dom, &cs);
        let delta = take(&mut state, &repo);
        assert_eq!(delta.kind, DeltaKind::Patch);
        assert!(delta
            .replaced
            .iter()
            .all(|r| r.node_id == wire_of_source_id(&repo, "clip")));
        let patch = delta
            .replaced_units
            .iter()
            .find(|r| r.node_id == wire_of_source_id(&repo, id))
            .unwrap();
        assert_eq!(patch.group_open, id != "leaf");
        assert!(!patch.markup.contains("</g>"));
        if id == "inner" {
            assert_eq!(delta.replaced.len(), 1, "clip geometry follows its use");
        }
    }
    let a = edit_attr(&mut repo, "inner", "fill", "red");
    state.note(&repo.dom, &a);
    let b = edit_attr(&mut repo, "inner", "transform", "rotate(45)");
    state.note(&repo.dom, &b);
    let delta = take(&mut state, &repo);
    assert!(delta
        .replaced
        .iter()
        .any(|r| r.node_id == wire_of_source_id(&repo, "outer")));
}

#[test]
fn a_group_transform_rebuilds_artboard_backdrops_only_where_needed() {
    let mut repo = repo_of(
        r##"<svg xmlns="http://www.w3.org/2000/svg" xmlns:x="https://xsvg.visioncortex.org"><g id="outer"><g id="board" x:artboard="Card" x:fill="#abc" x:frame="10 20 60 40"><g id="content"><circle r="10"/></g></g></g></svg>"##,
    );
    let mut state = RenderState::new();
    take(&mut state, &repo);
    for (id, attr, value, backdrop) in [
        (
            "board",
            "transform",
            "translate(3 5)",
            r#"<rect x="7" y="15""#,
        ),
        (
            "outer",
            "transform",
            "translate(10 20)",
            r#"<rect x="-3" y="-5""#,
        ),
        (
            "board",
            "x:frame",
            "20 30 80 50",
            r#"<rect x="7" y="5" width="80" height="50""#,
        ),
        ("board", "x:fill", "#fed", r##"fill="#fed""##),
        ("outer", "transform", "scale(0)", "singular transform"),
    ] {
        let cs = edit_attr(&mut repo, id, attr, value);
        state.note(&repo.dom, &cs);
        let delta = take(&mut state, &repo); // also verifies against a fresh compile
        assert_eq!(delta.replaced.len(), 1);
        assert!(delta.replaced[0].markup.contains(backdrop));
    }
    let cs = edit_attr(&mut repo, "content", "transform", "translate(1 2)");
    state.note(&repo.dom, &cs);
    let delta = take(&mut state, &repo);
    assert!(delta.replaced.is_empty());
    assert_eq!(delta.replaced_units.len(), 1);
    assert!(delta.replaced_units[0].group_open);
}

#[test]
fn adding_and_removing_a_leaf_backdrop_refreshes_ancestor_spans() {
    let mut repo = repo_of(
        r##"<svg xmlns="http://www.w3.org/2000/svg" xmlns:x="https://xsvg.visioncortex.org"><g id="group"><g id="board" x:artboard="Card" x:frame="0 0 30 40"/></g></svg>"##,
    );
    let mut state = RenderState::new();
    take(&mut state, &repo);
    let board = nth(&repo, "g", 1);
    for value in [Some("#abc"), None] {
        let (_, _, cs) = repo
            .transact(xsvg_edit::TxnMeta::user("Backdrop"), |tx| {
                tx.set_attr(board, "x:fill", value)
            })
            .unwrap();
        state.note(&repo.dom, &cs);
        take(&mut state, &repo);
        let transform = if value.is_some() {
            "scale(2)"
        } else {
            "rotate(10)"
        };
        let cs = edit_attr(&mut repo, "group", "transform", transform);
        state.note(&repo.dom, &cs);
        let delta = take(&mut state, &repo);
        assert_eq!(delta.replaced.len(), usize::from(value.is_some()));
        assert_eq!(
            delta.replaced_units.iter().any(|p| p.group_open),
            value.is_none()
        );
    }
}

#[test]
fn a_changed_span_table_replaces_host_anchors_even_if_markup_is_equal() {
    let mut repo = repo_of(
        r##"<svg xmlns="http://www.w3.org/2000/svg" xmlns:x="https://xsvg.visioncortex.org"><g id="outer"><g id="board" x:artboard="A" x:hidden="true" x:fill="tan"/><circle r="4"/></g></svg>"##,
    );
    let mut state = RenderState::new();
    let initial = take(&mut state, &repo);
    let board = nth(&repo, "g", 1);
    let (_, _, cs) = repo
        .transact(xsvg_edit::TxnMeta::user("Remove fill"), |tx| {
            tx.set_attr(board, "x:fill", None)
        })
        .unwrap();
    state.note(&repo.dom, &cs);
    let refreshed = take(&mut state, &repo);
    assert_eq!(refreshed.replaced.len(), 1);
    assert_eq!(refreshed.replaced[0].markup, initial.replaced[0].markup);
    let outer = wire_of_source_id(&repo, "outer");
    assert!(!initial.replaced[0].units.iter().any(|s| s.node_id == outer));
    assert!(refreshed.replaced[0]
        .units
        .iter()
        .any(|s| s.node_id == outer));
    let cs = edit_attr(&mut repo, "outer", "transform", "translate(2 4)");
    state.note(&repo.dom, &cs);
    let delta = take(&mut state, &repo);
    assert_eq!(delta.replaced_units.len(), 1);
    assert!(delta.replaced_units[0].group_open);
}

// The compile and caret observer see the same projected source. Verify the
// resulting fragment against a fresh whole-document compile after every change.
#[test]
fn typing_cost_excludes_unrelated_artboards_and_preserves_context() {
    let boards = (0..80)
        .map(|i| format!(r#"<g x:artboard="Other{i}"><text>unrelated {i}</text></g>"#))
        .collect::<String>();
    let xml = format!(
        r##"<svg xmlns="http://www.w3.org/2000/svg" xmlns:x="https://xsvg.visioncortex.org">
        <g><x:theme><x:color id="token" name="ink" value="red"/></x:theme></g>
        <g x:artboard="Here" font-family="Arimo"><x:textbox id="box" fill="var(ink)" width="100" height="80"><x:p>one</x:p></x:textbox></g>
        {boards}</svg>"##
    );
    let mut repo = repo_of(&xml);
    let mut st = RenderState::new();
    let node = repo.dom.attr_id("box").unwrap();
    let para = nth(&repo, "p", 0);
    with_seams!(m, sh, o, seams);
    let pull = |st: &mut RenderState, repo: &Repo, local: bool| {
        let mut observed = false;
        let delta = st
            .take_delta_with_layout(&repo.dom, "fast", &seams, Some(node), |layout, source| {
                assert_eq!(source.scope(), local.then_some(node));
                assert!(layout.is_some());
                assert_eq!(source.source().text.contains("unrelated 79"), !local);
                let at = source.offset_of(para).unwrap();
                let style = source.doc().resolved(at, &["font-family"]).unwrap();
                assert_eq!(style[0].value.as_deref(), Some("Arimo"));
                observed = true;
            })
            .unwrap();
        assert!(observed);
        st.verify(&repo.dom, "fast", &seams).unwrap();
        delta
    };
    pull(&mut st, &repo, false);
    for t in ["<wrapped & escaped>", "日本語 on two lines"] {
        let cs = retext(&mut repo, para, t);
        st.note(&repo.dom, &cs);
        assert_eq!(pull(&mut st, &repo, true).replaced_units.len(), 1);
    }
    let cs = edit_attr(&mut repo, "token", "value", "blue");
    st.note(&repo.dom, &cs);
    pull(&mut st, &repo, false);
    let cs = retext(&mut repo, para, "after theme change");
    st.note(&repo.dom, &cs);
    pull(&mut st, &repo, true);
}

#[test]
fn glyph_based_textbox_edits_are_scoped_from_the_first_character() {
    let mut repo = repo_of(
        r#"<svg xmlns="http://www.w3.org/2000/svg" xmlns:x="https://xsvg.visioncortex.org"><g x:artboard="A"><x:textbox id="box" width="200" height="100"><x:p>one</x:p></x:textbox></g><g x:artboard="B"><text>unrelated</text></g></svg>"#,
    );
    let node = repo.dom.attr_id("box").unwrap();
    let para = nth(&repo, "p", 0);
    let mut st = RenderState::new();
    take(&mut st, &repo);
    st.override_attr(&repo.dom, node, "overflow", Some("visible".into()));
    take(&mut st, &repo);
    let cs = retext(&mut repo, para, "first edit");
    st.note(&repo.dom, &cs);
    with_seams!(m, sh, o, seams);
    st.take_delta_with_layout(&repo.dom, "fast", &seams, Some(node), |_, source| {
        assert_eq!(source.scope(), Some(node));
        assert!(!source.source().text.contains("unrelated"));
    })
    .unwrap();
    st.verify(&repo.dom, "fast", &seams).unwrap();
    st.clear_override(&repo.dom, node, "overflow");
    st.take_delta_with_layout(&repo.dom, "fast", &seams, Some(node), |_, source| {
        assert_eq!(source.scope(), Some(node));
    })
    .unwrap();
    st.verify(&repo.dom, "fast", &seams).unwrap();
}

#[test]
fn text_with_cross_board_dependencies_keeps_the_full_compile_context() {
    for (binding, other) in [
        (
            r##"in="#frame""##,
            r#"<rect id="frame" width="100" height="80"/>"#,
        ),
        (
            "",
            r##"<x:connector from="#box" to="#other"/><rect id="other" x="100" width="20" height="20"/>"##,
        ),
    ] {
        let xml = format!(
            r##"<svg xmlns="http://www.w3.org/2000/svg" xmlns:x="https://xsvg.visioncortex.org"><g x:artboard="A"><x:textbox id="box" width="100" height="80" {binding}>one</x:textbox></g><g x:artboard="B">{other}</g></svg>"##
        );
        let mut repo = repo_of(&xml);
        let node = repo.dom.attr_id("box").unwrap();
        let mut st = RenderState::new();
        with_seams!(m, sh, o, seams);
        for text in ["first", "second"] {
            let cs = retext(&mut repo, node, text);
            st.note(&repo.dom, &cs);
            st.take_delta_with_layout(&repo.dom, "fast", &seams, Some(node), |_, source| {
                assert!(source.scope().is_none())
            })
            .unwrap();
            st.verify(&repo.dom, "fast", &seams).unwrap();
        }
    }
}

#[test]
fn local_shape_edit_rechecks_references_after_a_change_elsewhere() {
    let xml = r##"<svg xmlns="http://www.w3.org/2000/svg" xmlns:x="https://xsvg.visioncortex.org"><g x:artboard="A"><rect id="edited" width="20" height="10"/></g><g x:artboard="B"><rect id="other" x="80" width="40" height="20"/><x:offset id="consumer" in="#other" distance="2"/></g></svg>"##;
    let mut repo = repo_of(xml);
    let mut st = RenderState::new();
    take(&mut st, &repo);
    for width in ["30", "40"] {
        let cs = edit_attr(&mut repo, "edited", "width", width);
        st.note(&repo.dom, &cs);
        assert_eq!(take(&mut st, &repo).replaced_units.len(), 1);
    }
    let cs = edit_attr(&mut repo, "consumer", "in", "#edited");
    st.note(&repo.dom, &cs);
    take(&mut st, &repo);
    let cs = edit_attr(&mut repo, "edited", "width", "50");
    st.note(&repo.dom, &cs);
    assert_eq!(take(&mut st, &repo).replaced_units.len(), 2);
}
