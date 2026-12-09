//! Import unit tests — docs/Dom.md §2 (breadth lives in the corpus gate and
//! the xml_import fuzzer; these pin the specific contracts).

use xsvg_dom::{serialize, RawName, WhitespaceMode, DOC_NODE};
use xsvg_edit::{import_xml, ImportError, SiteClock, MAX_NESTING_DEPTH};

#[test]
fn depth_guard_refuses_beyond_the_v1_limit() {
    let deep = format!(
        "<svg>{}{}</svg>",
        "<g>".repeat(MAX_NESTING_DEPTH + 1),
        "</g>".repeat(MAX_NESTING_DEPTH + 1)
    );
    match import_xml(&deep, &mut SiteClock::new(1)) {
        Err(e @ (ImportError::TooDeep(_) | ImportError::Xml(_))) => {
            let _ = e.to_string(); // Display path
        }
        Ok(_) => panic!("must refuse pathological nesting"),
    }
    // …and exactly at a modest depth it works fine
    let ok = format!("<svg>{}{}</svg>", "<g>".repeat(64), "</g>".repeat(64));
    assert!(import_xml(&ok, &mut SiteClock::new(1)).is_ok());
}

#[test]
fn xmlns_redeclaration_and_prefixed_attrs_round_trip() {
    let input = r##"<svg xmlns="http://www.w3.org/2000/svg" xmlns:x="urn:x" xmlns:xlink="http://www.w3.org/1999/xlink"><g xmlns:x="urn:other"><x:thing/></g><use xlink:href="#a"/></svg>"##;
    let (dom, _) = import_xml(input, &mut SiteClock::new(1)).unwrap();
    let ser = serialize(&dom, WhitespaceMode::Verbatim);
    // inner redeclaration stays on the inner element
    assert!(
        ser.text.contains(r#"<g xmlns:x="urn:other">"#),
        "{}",
        ser.text
    );
    // prefixed attribute reconstructed with its prefix
    assert!(ser.text.contains(r##"xlink:href="#a""##), "{}", ser.text);
    // outer declarations on the root, once
    assert_eq!(ser.text.matches(r#"xmlns:x="urn:x""#).count(), 1);
    // and the whole thing reparses to the same model
    let (again, _) = import_xml(&ser.text, &mut SiteClock::new(2)).unwrap();
    assert_eq!(dom.content_hash(false), again.content_hash(false));
}

#[test]
fn comments_pis_and_doc_level_content_import() {
    let input = "<?stylesheet href=\"x\"?><!-- head --><svg><!-- inner --><?p?></svg>";
    let (dom, ops) = import_xml(input, &mut SiteClock::new(1)).unwrap();
    assert_eq!(ops.len(), 5);
    let doc_kids = dom.children(DOC_NODE);
    assert_eq!(doc_kids.len(), 3, "pi + comment + root at document level");
    let ser = serialize(&dom, WhitespaceMode::Verbatim);
    assert_eq!(
        ser.text,
        "<?stylesheet href=\"x\"?><!-- head --><svg><!-- inner --><?p?></svg>"
    );
}

#[test]
fn malformed_xml_is_a_typed_error() {
    for bad in ["<unclosed", "text only", "<a></b>", ""] {
        match import_xml(bad, &mut SiteClock::new(1)) {
            Err(ImportError::Xml(e)) => {
                let _ = format!("{e}");
            }
            other => panic!("{bad:?} must fail typed, got ok={}", other.is_ok()),
        }
    }
}

#[test]
fn import_ids_are_dense_and_ordered() {
    let (dom, ops) = import_xml("<svg><a/><b/></svg>", &mut SiteClock::new(3)).unwrap();
    // pre-order minting: svg, a, b — all site 3, seq 1..=3
    let ids: Vec<(u32, u32)> = ops
        .iter()
        .map(|o| (o.target().site, o.target().seq))
        .collect();
    assert_eq!(ids, vec![(3, 1), (3, 2), (3, 3)]);
    let root = dom.children(DOC_NODE)[0];
    assert_eq!(
        dom.name_of(dom.children(root)[0]).unwrap(),
        RawName::local("a")
    );
}
