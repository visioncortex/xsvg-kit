//! Transaction builder tests — docs/Transactions.md §1–§2 and the
//! failed-txn atomicity property (docs/Testing.md §3).

use proptest::prelude::*;
use xsvg_dom::{Dom, NodeId, RawName, DOC_NODE};
use xsvg_edit::{import_xml, EditError, Pos, SiteClock, Txn};

fn base() -> (Dom, SiteClock, NodeId, NodeId) {
    let mut clock = SiteClock::new(1);
    let (dom, _) = import_xml(
        r#"<svg xmlns="http://www.w3.org/2000/svg"><g id="grp"><rect x="1"/></g><text>hi</text></svg>"#,
        &mut clock,
    )
    .unwrap();
    let root = dom.children(DOC_NODE)[0];
    let grp = dom.children(root)[0];
    (dom, clock, root, grp)
}

#[test]
fn create_set_attr_insert_is_atomic() {
    let (mut dom, mut clock, root, _) = base();
    let ((), ops) = Txn::execute(&mut dom, &mut clock, |tx| {
        let el = tx.create_element("circle")?;
        tx.set_attr(el, "r", Some("5"))?; // edits the pending payload
        tx.set_attr(el, "fill", Some("red"))?;
        tx.insert(el, root, Pos::Last)?;
        // read-your-writes:
        assert_eq!(tx.dom().attr(el, &RawName::local("r")), Some("5"));
        Ok(())
    })
    .unwrap();
    // ONE InsertNode op carrying both attrs — creation is atomic
    assert_eq!(ops.len(), 1);
    match &ops[0] {
        xsvg_edit::Op::InsertNode {
            payload: xsvg_dom::RawNode::Element { attrs, .. },
            ..
        } => {
            assert_eq!(attrs.len(), 2);
        }
        other => panic!("expected InsertNode, got {other:?}"),
    }
}

#[test]
fn pending_never_inserted_is_dropped() {
    let (mut dom, mut clock, _, _) = base();
    let before = dom.structural_hash(true);
    let ((), ops) = Txn::execute(&mut dom, &mut clock, |tx| {
        let _orphan = tx.create_element("ghost")?;
        Ok(())
    })
    .unwrap();
    assert!(ops.is_empty());
    assert_eq!(dom.structural_hash(true), before);
}

type Case = Box<dyn FnOnce(&mut Txn) -> Result<(), EditError>>;

#[test]
fn validation_errors_surface_at_the_call_site() {
    let (dom, _clock, root, grp) = base();
    let rect = dom.children(grp)[0];
    let text = *dom.children(root).last().unwrap();

    let cases: Vec<Case> = vec![
        // move under own descendant
        Box::new(move |tx| tx.move_node(grp, grp, Pos::First)),
        // remove the root element
        Box::new(move |tx| tx.remove(tx.dom().children(DOC_NODE)[0])),
        // splice off a char boundary / out of bounds
        Box::new(move |tx| tx.splice_text(dom_text_child(tx, text), 99, 1, "x")),
        // set_attr on a text node
        Box::new(move |tx| tx.set_attr(dom_text_child(tx, text), "x", Some("1"))),
        // bad names
        Box::new(move |tx| tx.set_attr(rect, "1bad name", Some("1"))),
        Box::new(move |tx| tx.create_element("a:b:c").map(|_| ())),
        // bad anchor: Before() a node that is not a child of the target parent
        // (rect lives under grp, so anchoring on rect at root level is foreign)
        Box::new(move |tx| {
            tx.move_node(grp, tx.dom().children(DOC_NODE)[0], Pos::Before(rect))
                .map(|_| ())
        }),
    ];

    for (i, f) in cases.into_iter().enumerate() {
        let (mut dom, mut clock, _, _) = base();
        let before = dom.structural_hash(true);
        let r = Txn::execute(&mut dom, &mut clock, |tx| f(tx));
        assert!(r.is_err(), "case {i} must fail");
        assert_eq!(dom.structural_hash(true), before, "case {i} must roll back");
    }
}

fn dom_text_child(tx: &Txn, text_el: NodeId) -> NodeId {
    tx.dom().children(text_el)[0]
}

#[test]
fn insert_fragment_pastes_subtrees() {
    let (mut dom, mut clock, root, grp) = base();
    let ((), _) = Txn::execute(&mut dom, &mut clock, |tx| {
        let roots = tx.insert_fragment(
            r#"<g id="pasted"><rect x="9"/><circle r="3"/></g><path d="M0,0"/>"#,
            root,
            Pos::After(grp),
        )?;
        assert_eq!(roots.len(), 2);
        assert_eq!(tx.dom().children(roots[0]).len(), 2);
        Ok(())
    })
    .unwrap();
    assert_eq!(
        dom.attr_id("pasted").map(|n| dom.name_of(n).unwrap().local),
        Some("g".into())
    );
    let malformed = Txn::execute(&mut dom, &mut clock, |tx| {
        tx.insert_fragment("<unclosed", root, Pos::Last).map(|_| ())
    });
    assert!(matches!(malformed, Err(EditError::BadFragment(_))));
}

#[test]
fn noop_edits_mint_no_ops() {
    let (mut dom, mut clock, _, grp) = base();
    let rect = dom.children(grp)[0];
    let ((), ops) = Txn::execute(&mut dom, &mut clock, |tx| {
        tx.set_attr(rect, "x", Some("1"))?; // same value as authored
        tx.set_name(rect, "rect")?; // same name
        Ok(())
    })
    .unwrap();
    assert!(ops.is_empty());
}

// ------------------------------------------------------------------ property

#[derive(Clone, Debug)]
struct Step {
    kind: u8,
    a: u32,
    b: u32,
    text: String,
}

fn step() -> impl Strategy<Value = Step> {
    (0u8..6, any::<u32>(), any::<u32>(), "[a-z]{0,5}").prop_map(|(kind, a, b, text)| Step {
        kind,
        a,
        b,
        text,
    })
}

proptest! {
    /// A transaction that fails at ANY point leaves the document bit-identical
    /// — the atomicity half of docs/Transactions.md §1.
    #[test]
    fn failed_transactions_roll_back_exactly(
        steps in proptest::collection::vec(step(), 0..25),
    ) {
        let (mut dom, mut clock, root, _) = base();
        let before = dom.structural_hash(true);
        let result: Result<((), Vec<_>), EditError> =
            Txn::execute(&mut dom, &mut clock, |tx| {
                for s in &steps {
                    let elements: Vec<NodeId> = all_elements(tx.dom());
                    let pick = |r: u32| elements[r as usize % elements.len()];
                    // builder calls may fail (validation) — ignore individual
                    // errors so the stream keeps mutating, then fail hard at
                    // the end.
                    let _ = match s.kind {
                        0 => tx
                            .create_element("rect")
                            .and_then(|el| tx.insert(el, pick(s.a), Pos::First)),
                        1 => tx.set_attr(pick(s.a), "fill", Some(&s.text)),
                        2 => tx.move_node(pick(s.a), pick(s.b), Pos::Last),
                        3 => {
                            let el = pick(s.a);
                            if el == root { Ok(()) } else { tx.remove(el) }
                        }
                        4 => tx
                            .insert_fragment("<g><rect/></g>", pick(s.a), Pos::First)
                            .map(|_| ()),
                        _ => tx.set_name(pick(s.a), if s.text.is_empty() { "g" } else { &s.text }),
                    };
                }
                Err(EditError::Custom("forced failure".into()))
            });
        prop_assert!(result.is_err());
        prop_assert_eq!(dom.structural_hash(true), before);
        prop_assert_eq!(dom.node_count(), 6); // doc, svg, g, rect, text el, text node
    }
}

fn all_elements(dom: &Dom) -> Vec<NodeId> {
    let mut out = Vec::new();
    let mut stack = vec![DOC_NODE];
    while let Some(n) = stack.pop() {
        if n != DOC_NODE && dom.is_element(n) {
            out.push(n);
        }
        let mut kids = dom.children(n);
        kids.reverse();
        stack.extend(kids);
    }
    out
}

#[test]
fn create_text_set_text_and_pos_variants() {
    let (mut dom, mut clock, root, grp) = base();
    let ((), _) = Txn::execute(&mut dom, &mut clock, |tx| {
        // create_text + insert Before/After success paths
        let t = tx.create_text("hello")?;
        tx.insert(t, root, Pos::Before(grp))?;
        assert_eq!(tx.dom().children(root)[0], t);
        // set_text sugar replaces whole content (unicode-safe)
        tx.set_text(t, "héllo 🎈")?;
        assert_eq!(tx.dom().text_of(t), Some("héllo 🎈"));
        // splice success path in the middle
        tx.splice_text(t, 1, "é".len() as u32, "e")?;
        assert_eq!(tx.dom().text_of(t), Some("hello 🎈"));
        Ok(())
    })
    .unwrap();
}

#[test]
fn set_text_emits_the_minimal_splice() {
    // The typing path sends full strings per keystroke; history stays
    // char-grade because set_text diffs to the smallest SpliceText.
    let cases: &[(&str, &str, (u32, &str, &str))] = &[
        ("hello", "hellos", (5, "", "s")),   // append
        ("hello", "hell", (4, "o", "")),     // backspace
        ("hello", "heLLo", (2, "ll", "LL")), // middle replace
        ("aa", "aaa", (2, "", "a")),         // prefix/suffix overlap
        ("h🎈o", "h🎈🎈o", (5, "", "🎈")),   // multibyte boundaries
        ("", "x", (0, "", "x")),             // from empty
        ("x", "", (0, "x", "")),             // to empty
    ];
    for &(from, to, (at, removed, inserted)) in cases {
        let (mut dom, mut clock, root, _) = base();
        let ((t,), _) = Txn::execute(&mut dom, &mut clock, |tx| {
            let t = tx.create_text(from)?;
            tx.insert(t, root, Pos::First)?;
            Ok((t,))
        })
        .unwrap();
        let ((), ops) = Txn::execute(&mut dom, &mut clock, |tx| tx.set_text(t, to)).unwrap();
        assert_eq!(dom.text_of(t), Some(to), "{from:?} -> {to:?}");
        assert_eq!(ops.len(), 1, "{from:?} -> {to:?} is one splice");
        match &ops[0] {
            xsvg_edit::Op::SpliceText {
                at: a,
                removed: r,
                inserted: i,
                ..
            } => {
                assert_eq!(
                    (*a, r.as_str(), i.as_str()),
                    (at, removed, inserted),
                    "{from:?} -> {to:?}"
                );
            }
            other => panic!("expected SpliceText, got {other:?}"),
        }
    }

    // equal content emits nothing at all
    let (mut dom, mut clock, root, _) = base();
    let ((t,), _) = Txn::execute(&mut dom, &mut clock, |tx| {
        let t = tx.create_text("same")?;
        tx.insert(t, root, Pos::First)?;
        Ok((t,))
    })
    .unwrap();
    let ((), ops) = Txn::execute(&mut dom, &mut clock, |tx| tx.set_text(t, "same")).unwrap();
    assert!(ops.is_empty(), "identical text is a no-op");
}

/// Build `<text>Mix <tspan>bold</tspan> runs</text>` under the root and
/// return (element, [text-node ids in document order]).
fn styled_runs(dom: &mut Dom, clock: &mut SiteClock, root: NodeId) -> (NodeId, Vec<NodeId>) {
    let ((el, ids), _) = Txn::execute(dom, clock, |tx| {
        let el = tx.create_element("text")?;
        tx.insert(el, root, Pos::First)?;
        let a = tx.create_text("Mix ")?;
        tx.insert(a, el, Pos::First)?;
        let span = tx.create_element("tspan")?;
        tx.insert(span, el, Pos::After(a))?;
        let b = tx.create_text("bold")?;
        tx.insert(b, span, Pos::First)?;
        let c = tx.create_text(" runs")?;
        tx.insert(c, el, Pos::After(span))?;
        Ok((el, vec![a, b, c]))
    })
    .unwrap();
    (el, ids)
}

#[test]
fn set_text_content_routes_the_splice_across_runs() {
    // concatenation: "Mix bold runs" — spans [0,4) [4,8) [8,13)
    let texts = |dom: &Dom, ids: &[NodeId]| -> Vec<String> {
        ids.iter()
            .map(|id| dom.text_of(*id).unwrap().to_owned())
            .collect()
    };

    // edit inside one run touches only that node
    let (mut dom, mut clock, root, _) = base();
    let (el, ids) = styled_runs(&mut dom, &mut clock, root);
    let ((), ops) = Txn::execute(&mut dom, &mut clock, |tx| {
        tx.set_text_content(el, "Mix BOLD runs")
    })
    .unwrap();
    assert_eq!(texts(&dom, &ids), ["Mix ", "BOLD", " runs"]);
    assert_eq!(ops.len(), 1, "one node touched: {ops:?}");

    // deletion crossing all three nodes: each loses its slice, structure stays
    let (mut dom, mut clock, root, _) = base();
    let (el, ids) = styled_runs(&mut dom, &mut clock, root);
    Txn::execute(&mut dom, &mut clock, |tx| tx.set_text_content(el, "Mins")).unwrap();
    assert_eq!(
        texts(&dom, &ids),
        ["Mi", "", "ns"],
        "emptied run keeps its text node"
    );

    // insertion at a run boundary extends the EARLIER node
    let (mut dom, mut clock, root, _) = base();
    let (el, ids) = styled_runs(&mut dom, &mut clock, root);
    Txn::execute(&mut dom, &mut clock, |tx| {
        tx.set_text_content(el, "Mix bolder runs")
    })
    .unwrap();
    assert_eq!(
        texts(&dom, &ids),
        ["Mix ", "bolder", " runs"],
        "boundary insert stays in the run"
    );

    // replace everything; equal content is a no-op
    let (mut dom, mut clock, root, _) = base();
    let (el, ids) = styled_runs(&mut dom, &mut clock, root);
    let ((), ops) = Txn::execute(&mut dom, &mut clock, |tx| {
        tx.set_text_content(el, "Mix bold runs")
    })
    .unwrap();
    assert!(ops.is_empty(), "identical content is a no-op");
    Txn::execute(&mut dom, &mut clock, |tx| tx.set_text_content(el, "X")).unwrap();
    assert_eq!(texts(&dom, &ids), ["X", "", ""]);

    // degenerates to set_text on a bare text node
    let (mut dom, mut clock, root, _) = base();
    let (_, ids) = styled_runs(&mut dom, &mut clock, root);
    Txn::execute(&mut dom, &mut clock, |tx| {
        tx.set_text_content(ids[1], "BOLD")
    })
    .unwrap();
    assert_eq!(dom.text_of(ids[1]), Some("BOLD"));

    // no text node to carry an insertion → typed error, doc untouched
    let (mut dom, mut clock, root, _) = base();
    let ((empty,), _) = Txn::execute(&mut dom, &mut clock, |tx| {
        let g = tx.create_element("g")?;
        tx.insert(g, root, Pos::First)?;
        Ok((g,))
    })
    .unwrap();
    let err = Txn::execute(&mut dom, &mut clock, |tx| tx.set_text_content(empty, "hi"));
    assert!(err.is_err(), "no text descendants cannot take an insertion");
}

#[test]
fn double_insert_of_a_pending_node_fails() {
    let (mut dom, mut clock, root, _) = base();
    let r = Txn::execute(&mut dom, &mut clock, |tx| {
        let el = tx.create_element("g")?;
        tx.insert(el, root, Pos::First)?;
        tx.insert(el, root, Pos::Last) // no longer pending
    });
    assert!(matches!(r, Err(EditError::NotPending(_))));
}

#[test]
fn txn_meta_constructors_and_error_displays() {
    use xsvg_edit::{Origin, TxnMeta};
    let u = TxnMeta::user("hello");
    assert_eq!(
        (u.label.as_str(), u.origin, u.coalesce_key),
        ("hello", Origin::User, None)
    );
    let g = TxnMeta::gesture("drag", 9);
    assert_eq!(
        (g.label.as_str(), g.origin, g.coalesce_key),
        ("drag", Origin::Gesture, Some(9))
    );

    let n = xsvg_dom::NodeId::new(1, 2);
    for e in [
        EditError::UnknownNode(n),
        EditError::NotAContainer(n),
        EditError::NotAnElement(n),
        EditError::NotAText(n),
        EditError::BadAnchor {
            parent: n,
            anchor: n,
        },
        EditError::WouldCycle { node: n, into: n },
        EditError::RootProtected(n),
        EditError::BadSplice {
            node: n,
            at: 1,
            remove: 2,
            len: 3,
        },
        EditError::BadName("x y".into()),
        EditError::NotPending(n),
        EditError::BadFragment("eof".into()),
        EditError::Custom("c".into()),
    ] {
        assert!(!e.to_string().is_empty());
    }
}

#[test]
fn insert_fragment_keeps_attribute_prefixes_and_binds_namespaces() {
    // The parse wrapper binds svg + x:, and x:-prefixed ATTRIBUTES survive
    // (found live: pasted artboards degraded x:artboard to artboard).
    let (mut dom, mut clock, root, _) = base();
    let ((ids,), _) = Txn::execute(&mut dom, &mut clock, |tx| {
        Ok((tx.insert_fragment(
            r#"<g x:artboard="S" x:frame="0 0 10 10"/>"#,
            root,
            Pos::Last,
        )?,))
    })
    .unwrap();
    let attrs = dom.attrs_of(ids[0]);
    let names: Vec<String> = attrs
        .iter()
        .map(|(n, _)| match &n.prefix {
            Some(p) => format!("{p}:{}", n.local),
            None => n.local.clone(),
        })
        .collect();
    assert_eq!(
        names,
        vec!["x:artboard", "x:frame"],
        "prefixes survive the paste"
    );
}

#[test]
fn inserting_fragment_preserves_the_scope_of_namespace_declarations() {
    let (mut dom, mut clock, root, _) = base();
    let fragment = r#"<metadata><v:trace xmlns:v="urn:trace" v:id="1"><v:child/><v:other xmlns:v="urn:other"/></v:trace></metadata>"#;
    let (ids, _) = Txn::execute(&mut dom, &mut clock, |tx| {
        tx.insert_fragment(fragment, root, Pos::Last)
    })
    .unwrap();
    assert_eq!(xsvg_dom::serialize_subtree(&dom, ids[0]), fragment);
}

#[test]
fn removing_attributes_restores_order_on_inverse() {
    for name in ["a", "b", "c"] {
        let mut clock = SiteClock::new(1);
        let (mut dom, _) = import_xml(
            r#"<svg><text a="1" b="2" c="3">hello</text></svg>"#,
            &mut clock,
        )
        .unwrap();
        let root = dom.children(DOC_NODE)[0];
        let text = dom.children(root)[0];
        let before = dom.content_hash(true);
        let attrs = dom.attrs_of(text);
        let (_, ops) =
            Txn::execute(&mut dom, &mut clock, |tx| tx.set_attr(text, name, None)).unwrap();
        assert!(dom.attr(text, &RawName::local(name)).is_none());
        xsvg_edit::apply_inverse(&mut dom, &ops);
        assert_eq!(dom.attrs_of(text), attrs);
        assert_eq!(dom.content_hash(true), before);
    }
}
