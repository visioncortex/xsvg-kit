//! Serializer unit tests — docs/Dom.md §5 (the corpus gate covers breadth;
//! these pin the specific contracts: span tables, escaping, node kinds).

use super::serialize::{
    serialize, serialize_subtree, serialize_with, AttrOverrides, WhitespaceMode,
};
use crate::id::{NodeId, DOC_NODE};
use crate::tree::{Dom, RawName, RawNode};

fn id(seq: u32) -> NodeId {
    NodeId::new(1, seq)
}

fn build(nodes: &[(u32, u32, RawNode)]) -> Dom {
    // (seq, parent_seq or 0 for DOC, payload); appended in order
    let mut d = Dom::new();
    for (seq, parent, payload) in nodes {
        d.raw_create(id(*seq), payload);
        let parent = if *parent == 0 { DOC_NODE } else { id(*parent) };
        let prev = d.children(parent).last().copied();
        d.raw_attach(id(*seq), parent, prev);
    }
    d
}

fn elem(name: &str, attrs: &[(&str, &str)]) -> RawNode {
    RawNode::Element {
        name: RawName::local(name),
        attrs: attrs
            .iter()
            .map(|(n, v)| (RawName::local(n), (*v).to_string()))
            .collect(),
    }
}

#[test]
fn spans_and_starts_tables_are_exact() {
    let d = build(&[
        (1, 0, elem("svg", &[("viewBox", "0 0 9 9")])),
        (2, 1, RawNode::Text("\n  ".into())),
        (3, 1, elem("rect", &[("x", "1")])),
        (4, 1, RawNode::Comment("between".into())),
        (5, 1, elem("g", &[])),
        (6, 5, elem("circle", &[("r", "2")])),
    ]);
    let s = serialize(&d, WhitespaceMode::Verbatim);
    assert_eq!(
        s.text,
        "<svg viewBox=\"0 0 9 9\">\n  <rect x=\"1\"/><!--between--><g><circle r=\"2\"/></g></svg>"
    );
    // top_level = direct element children of the ROOT ELEMENT only
    let tl: Vec<(NodeId, &str)> = s
        .top_level
        .iter()
        .map(|(n, r)| (*n, &s.text[r.clone()]))
        .collect();
    assert_eq!(
        tl,
        vec![
            (id(3), "<rect x=\"1\"/>"),
            (id(5), "<g><circle r=\"2\"/></g>")
        ]
    );
    // starts covers EVERY element (root + nested included), keyed by '<' byte
    assert_eq!(s.starts.len(), 4);
    for (start, nid) in &s.starts {
        assert_eq!(&s.text[*start..*start + 1], "<", "start of {nid:?}");
    }
    assert_eq!(s.starts[&0], id(1));
}

#[test]
fn prefixed_names_and_all_node_kinds() {
    let mut d = Dom::new();
    d.raw_create(id(9), &RawNode::Comment("doc level".into()));
    d.raw_attach(id(9), DOC_NODE, None);
    d.raw_create(
        id(8),
        &RawNode::Pi {
            target: "pi".into(),
            data: "d=1".into(),
        },
    );
    d.raw_attach(id(8), DOC_NODE, Some(id(9)));
    d.raw_create(
        id(1),
        &RawNode::Element {
            name: RawName::local("svg"),
            attrs: vec![(RawName::prefixed("xmlns", "x"), "urn:x".into())],
        },
    );
    d.raw_attach(id(1), DOC_NODE, Some(id(8)));
    d.raw_create(
        id(2),
        &RawNode::Element {
            name: RawName::prefixed("x", "textbox"),
            attrs: vec![],
        },
    );
    d.raw_attach(id(2), id(1), None);
    d.raw_create(
        id(3),
        &RawNode::Pi {
            target: "empty".into(),
            data: String::new(),
        },
    );
    d.raw_attach(id(3), id(1), Some(id(2)));

    let s = serialize(&d, WhitespaceMode::Verbatim);
    assert_eq!(
        s.text,
        "<!--doc level--><?pi d=1?><svg xmlns:x=\"urn:x\"><x:textbox/><?empty?></svg>"
    );
    // doc-level nodes and PIs are no fragment units
    assert_eq!(s.top_level.len(), 1);
    assert_eq!(s.top_level[0].0, id(2));
}

#[test]
fn escaping_pins() {
    let d = build(&[
        (1, 0, elem("svg", &[("a", "q\"q & <b> \t\n\r end")])),
        (2, 1, RawNode::Text("a<b&c>d\re".into())),
    ]);
    let s = serialize(&d, WhitespaceMode::Verbatim);
    assert_eq!(
        s.text,
        "<svg a=\"q&quot;q &amp; &lt;b&gt; &#9;&#10;&#13; end\">a&lt;b&amp;c&gt;d&#13;e</svg>"
    );
}

#[test]
fn pretty_currently_equals_verbatim() {
    let d = build(&[(1, 0, elem("svg", &[])), (2, 1, elem("rect", &[]))]);
    assert_eq!(
        serialize(&d, WhitespaceMode::Pretty).text,
        serialize(&d, WhitespaceMode::Verbatim).text
    );
}

#[test]
fn subtree_is_the_export_slice() {
    // the clipboard flavour (docs/Editing.md §10): a node's subtree text is
    // exactly its slice of the whole export, prefixed names and all
    let d = build(&[
        (1, 0, elem("svg", &[])),
        (2, 1, elem("g", &[("transform", "translate(1 2)")])),
        (
            3,
            2,
            elem("rect", &[("x", "1"), ("href", "xsvg-asset://ab")]),
        ),
        (4, 2, RawNode::Text("t & t".into())),
        (5, 1, elem("circle", &[])),
    ]);
    let whole = serialize(&d, WhitespaceMode::Verbatim);
    let sub = serialize_subtree(&d, id(2));
    assert_eq!(
        sub,
        "<g transform=\"translate(1 2)\"><rect x=\"1\" href=\"xsvg-asset://ab\"/>t &amp; t</g>"
    );
    assert_eq!(&whole.text[whole.top_level[0].1.clone()], sub);
    assert_eq!(serialize_subtree(&d, id(4)), "t &amp; t");
    assert_eq!(serialize_subtree(&d, DOC_NODE), "");
    assert_eq!(serialize_subtree(&d, id(99)), "");
}

#[test]
fn overrides_change_only_the_rendered_text() {
    let d = build(&[
        (1, 0, elem("svg", &[])),
        (
            2,
            1,
            elem("rect", &[("x", "1"), ("height", "40"), ("fill", "red")]),
        ),
    ]);
    let mut ov = AttrOverrides::new();
    ov.insert(
        id(2),
        vec![
            ("height".into(), Some("auto".into())),
            ("fill".into(), None),
            ("overflow".into(), Some("visible".into())),
        ],
    );
    let s = serialize_with(&d, WhitespaceMode::Verbatim, &ov);
    // overridden attributes leave their place and follow the document's, in
    // the override's order; a None is left out
    assert_eq!(
        s.text,
        r#"<svg><rect x="1" height="auto" overflow="visible"/></svg>"#
    );
    // the spans follow the rendered text, so fragment compiles stay aligned
    let (_, span) = &s.top_level[0];
    assert_eq!(
        &s.text[span.clone()],
        r#"<rect x="1" height="auto" overflow="visible"/>"#
    );
    // the document itself is untouched, and an empty map is plain serialize
    assert_eq!(
        serialize(&d, WhitespaceMode::Verbatim).text,
        r#"<svg><rect x="1" height="40" fill="red"/></svg>"#
    );
    assert_eq!(
        serialize_with(&d, WhitespaceMode::Verbatim, &AttrOverrides::new()).text,
        serialize(&d, WhitespaceMode::Verbatim).text
    );
}
