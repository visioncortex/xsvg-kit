//! duplicate_with_id_remap — docs/Artboards.md §3. The artboard-duplicate primitive:
//! fresh ids (doc-wide unique), intra-clone refs remapped, external refs and
//! the original untouched, all in one transaction.

use xsvg_dom::{Dom, NodeId, DOC_NODE};
use xsvg_edit::{import_xml, SiteClock, Txn};

const DOC: &str = r##"<svg xmlns="http://www.w3.org/2000/svg" xmlns:x="https://xsvg.visioncortex.org">
<g id="slide1"><rect id="a" x="0" y="0" width="10" height="10" fill="url(#grad)"/><rect id="b" x="30" y="0" width="10" height="10"/><x:connector from="#a" to="#b"/><use href="#a"/><style>.k { fill: url(#a); }</style></g>
<x:connector from="#a" to="#ext"/>
<rect id="a-2" x="90" y="0" width="5" height="5"/>
</svg>"##;

fn setup() -> (Dom, SiteClock, NodeId) {
    let mut clock = SiteClock::new(1);
    let (dom, _) = import_xml(DOC, &mut clock).expect("import");
    let root = dom.children(DOC_NODE)[0];
    let artboard = dom
        .children(root)
        .into_iter()
        .find(|&n| dom.is_element(n))
        .expect("artboard group");
    (dom, clock, artboard)
}

fn attr(dom: &Dom, id: NodeId, name: &str) -> Option<String> {
    dom.attrs_of(id)
        .iter()
        .find(|(n, _)| n.prefix.is_none() && n.local == name)
        .map(|(_, v)| v.clone())
}

fn find_by_name(dom: &Dom, under: NodeId, local: &str) -> Vec<NodeId> {
    let mut out = Vec::new();
    let mut stack = vec![under];
    while let Some(n) = stack.pop() {
        if dom.name_of(n).is_some_and(|nm| nm.local == local) {
            out.push(n);
        }
        stack.extend(dom.children(n));
    }
    out.reverse();
    out
}

fn all_ids(dom: &Dom) -> Vec<String> {
    let mut out = Vec::new();
    let mut stack = vec![DOC_NODE];
    while let Some(n) = stack.pop() {
        if let Some(v) = attr(dom, n, "id") {
            out.push(v);
        }
        stack.extend(dom.children(n));
    }
    out
}

#[test]
fn ids_freshen_doc_wide_and_refs_remap_inside_only() {
    let (mut dom, mut clock, artboard) = setup();
    let original_hash = dom.content_hash(false);

    let (clone, ops) = Txn::execute(&mut dom, &mut clock, |tx| {
        tx.duplicate_with_id_remap(artboard)
    })
    .expect("dup");

    // one transaction of pure InsertNodes, clone right after the original
    assert!(ops
        .iter()
        .all(|o| matches!(o, xsvg_edit::Op::InsertNode { .. })));
    let root = dom.children(DOC_NODE)[0];
    let kids = dom.children(root);
    let artboard_pos = kids
        .iter()
        .position(|&n| attr(&dom, n, "id").as_deref() == Some("slide1"))
        .unwrap();
    assert_eq!(
        kids[artboard_pos + 1],
        clone,
        "inserted immediately after the original"
    );

    // ids are unique doc-wide; "a" skipped "a-2" (taken) and became "a-3"
    let ids = all_ids(&dom);
    let mut deduped = ids.clone();
    deduped.sort();
    deduped.dedup();
    assert_eq!(
        ids.len(),
        deduped.len(),
        "no duplicate ids anywhere: {ids:?}"
    );
    assert_eq!(attr(&dom, clone, "id").as_deref(), Some("slide1-2"));
    let clone_rects = find_by_name(&dom, clone, "rect");
    assert_eq!(attr(&dom, clone_rects[0], "id").as_deref(), Some("a-3"));
    assert_eq!(attr(&dom, clone_rects[1], "id").as_deref(), Some("b-2"));

    // intra-clone references followed the renames…
    let conn = find_by_name(&dom, clone, "connector")[0];
    assert_eq!(attr(&dom, conn, "from").as_deref(), Some("#a-3"));
    assert_eq!(attr(&dom, conn, "to").as_deref(), Some("#b-2"));
    let use_el = find_by_name(&dom, clone, "use")[0];
    assert_eq!(attr(&dom, use_el, "href").as_deref(), Some("#a-3"));
    // …including url(#…) paints and <style> text
    assert_eq!(
        attr(&dom, clone_rects[0], "fill").as_deref(),
        Some("url(#grad)"),
        "grad is OUTSIDE the clone: untouched"
    );
    let style = find_by_name(&dom, clone, "style")[0];
    let style_text = dom.children(style)[0];
    assert_eq!(dom.text_of(style_text), Some(".k { fill: url(#a-3); }"));

    // the sibling connector outside the clone still points at the ORIGINAL
    let outside = find_by_name(&dom, root, "connector")
        .into_iter()
        .find(|c| attr(&dom, *c, "to").as_deref() == Some("#ext"))
        .unwrap();
    assert_eq!(attr(&dom, outside, "from").as_deref(), Some("#a"));

    // the original subtree is bit-untouched: remove the clone, hash matches
    let ((), _) = Txn::execute(&mut dom, &mut clock, |tx| tx.remove(clone)).expect("rm");
    assert_eq!(dom.content_hash(false), original_hash);
}

#[test]
fn prefix_ids_never_cross_match() {
    // renaming "a" must not rewrite "#ab"; renaming "ab" must not rewrite "#a"
    let doc = r##"<svg xmlns="http://www.w3.org/2000/svg"><g id="g1"><rect id="a"/><path d="M0 0" fill="url(#ab)"/><use href="#a"/></g><rect id="ab"/></svg>"##;
    let mut clock = SiteClock::new(1);
    let (mut dom, _) = import_xml(doc, &mut clock).expect("import");
    let root = dom.children(DOC_NODE)[0];
    let g = dom.children(root)[0];
    let (clone, _) =
        Txn::execute(&mut dom, &mut clock, |tx| tx.duplicate_with_id_remap(g)).expect("dup");
    let path = find_by_name(&dom, clone, "path")[0];
    assert_eq!(
        attr(&dom, path, "fill").as_deref(),
        Some("url(#ab)"),
        "#ab is not #a"
    );
    let use_el = find_by_name(&dom, clone, "use")[0];
    assert_eq!(attr(&dom, use_el, "href").as_deref(), Some("#a-2"));
}

#[test]
fn id_less_subtrees_duplicate_verbatim() {
    let doc =
        r##"<svg xmlns="http://www.w3.org/2000/svg"><g><rect x="1"/><text>hi</text></g></svg>"##;
    let mut clock = SiteClock::new(1);
    let (mut dom, _) = import_xml(doc, &mut clock).expect("import");
    let root = dom.children(DOC_NODE)[0];
    let g = dom.children(root)[0];
    let (clone, _) =
        Txn::execute(&mut dom, &mut clock, |tx| tx.duplicate_with_id_remap(g)).expect("dup");
    fn same_shape(dom: &Dom, a: NodeId, b: NodeId) -> bool {
        dom.payload_of(a) == dom.payload_of(b)
            && dom.children(a).len() == dom.children(b).len()
            && dom
                .children(a)
                .into_iter()
                .zip(dom.children(b))
                .all(|(ca, cb)| same_shape(dom, ca, cb))
    }
    assert!(
        same_shape(&dom, g, clone),
        "id-less clone is payload-identical"
    );
}
