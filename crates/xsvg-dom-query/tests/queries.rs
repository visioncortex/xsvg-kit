use xsvg_dom::{Dom, NodeId};
use xsvg_dom_query::{query_elements, query_elements_with_budget, QueryError};
use xsvg_edit::{import_xml, SiteClock};

const SAMPLE: &str = r#"<svg xmlns="http://www.w3.org/2000/svg" xmlns:m="https://xsvg.visioncortex.org">
  <defs><m:mesh id="unused"><m:face/></m:mesh></defs>
  <g m:artboard="One" id="one"><path id="a"/><path id="b"/><text>Hello<tspan> world</tspan><!--hidden--><?p data?></text></g>
  <g m:artboard="Two" id="two"><path id="c"/></g>
</svg>"#;
fn import(s: &str) -> Dom {
    import_xml(s, &mut SiteClock::new(1)).unwrap().0
}
fn ids(dom: &Dom, names: &[&str]) -> Vec<NodeId> {
    names.iter().map(|s| dom.attr_id(s).unwrap()).collect()
}

#[test]
fn authored_defs_and_xpath_namespaces() {
    let dom = import(SAMPLE);
    assert_eq!(
        query_elements(&dom, "//svg:defs/x:mesh[x:face]", None).unwrap(),
        ids(&dom, &["unused"])
    );
    assert_eq!(
        query_elements(&dom, "//*[@x:artboard]", None).unwrap(),
        ids(&dom, &["one", "two"])
    );
    assert!(query_elements(&dom, "//path", None).unwrap().is_empty());
    assert_eq!(
        query_elements(&dom, "id('b')", None).unwrap(),
        ids(&dom, &["b"])
    );
}
#[test]
fn context_order_union_and_reverse_axes() {
    let dom = import(SAMPLE);
    let ctx = Some(dom.attr_id("one").unwrap());
    assert_eq!(
        query_elements(&dom, ".//svg:path", ctx).unwrap(),
        ids(&dom, &["a", "b"])
    );
    assert_eq!(
        query_elements(&dom, "//svg:path[last()] | //svg:path[1]", ctx).unwrap(),
        ids(&dom, &["a", "b", "c"])
    );
    assert_eq!(
        query_elements(
            &dom,
            "preceding-sibling::*[1]",
            Some(dom.attr_id("b").unwrap())
        )
        .unwrap(),
        ids(&dom, &["a"])
    );
    assert_eq!(
        query_elements(
            &dom,
            "ancestor::svg:g[@x:artboard][1]",
            Some(dom.attr_id("c").unwrap())
        )
        .unwrap(),
        ids(&dom, &["two"])
    );
}
#[test]
fn edits_keep_identity_but_update_scope_and_order() {
    let mut dom = import(SAMPLE);
    let a = dom.attr_id("a").unwrap();
    let two = dom.attr_id("two").unwrap();
    dom.raw_detach(a);
    assert_eq!(
        query_elements(&dom, ".", Some(a)),
        Err(QueryError::InvalidContext(a))
    );
    dom.raw_attach(a, two, None);
    assert_eq!(
        query_elements(&dom, "//svg:path", None).unwrap(),
        ids(&dom, &["b", "a", "c"])
    );
    assert_eq!(
        query_elements(&dom, "./svg:path[1]", Some(two)).unwrap(),
        vec![a]
    );
}
#[test]
fn inherited_rebound_and_undeclared_namespaces() {
    let dom = import(
        r#"<g xmlns="http://www.w3.org/2000/svg" xmlns:p="https://xsvg.visioncortex.org"><p:mesh id="m"/><g xmlns:p="urn:other"><p:mesh id="other"/></g><g xmlns=""><path id="plain"/></g></g>"#,
    );
    assert_eq!(
        query_elements(&dom, "//x:mesh", None).unwrap(),
        ids(&dom, &["m"])
    );
    assert_eq!(
        query_elements(&dom, "//path", None).unwrap(),
        ids(&dom, &["plain"])
    );
    assert_eq!(
        query_elements(&dom, "//*[@id='other'][namespace::p='urn:other']", None).unwrap(),
        ids(&dom, &["other"])
    );
}
#[test]
fn text_attributes_comments_and_pi() {
    let dom = import(SAMPLE);
    assert_eq!(
        query_elements(
            &dom,
            "//svg:text[.='Hello world'][comment()='hidden'][processing-instruction('p')='data']",
            None
        )
        .unwrap()
        .len(),
        1
    );
    assert_eq!(
        query_elements(&dom, "//@id[.='a']/parent::*", None).unwrap(),
        ids(&dom, &["a"])
    );
}
#[test]
fn errors_are_typed_and_unknown_prefixes_are_static() {
    let dom = import(SAMPLE);
    for expr in ["//", "//*[false() and nope:path]", "//missing:*"] {
        assert!(
            matches!(
                query_elements(&dom, expr, None),
                Err(QueryError::InvalidExpression(_))
            ),
            "{expr}"
        );
    }
    for expr in [
        "count(//svg:path)",
        "//@id",
        "//svg:path | //comment()",
        "/",
    ] {
        assert_eq!(
            query_elements(&dom, expr, None),
            Err(QueryError::ExpectedElements),
            "{expr}"
        );
    }
    assert!(matches!(
        query_elements(&dom, "missing()", None),
        Err(QueryError::Evaluation(_))
    ));
    assert!(query_elements(&dom, "//*[@id='unbound:literal']", None)
        .unwrap()
        .is_empty());
}
#[test]
fn exhaustion_discards_results_and_the_next_query_recovers() {
    let dom = import(&format!("<g>{}</g>", "<path a='a' b='b'/>".repeat(200)));
    for expr in ["//path[preceding-sibling::path]", "//g[.//@a = .//@b]"] {
        assert_eq!(
            query_elements_with_budget(&dom, expr, None, 6000),
            Err(QueryError::QueryLimitExceeded),
            "{expr}"
        );
    }
    assert_eq!(
        query_elements_with_budget(&dom, "//path", None, 10),
        Err(QueryError::QueryLimitExceeded)
    );
    assert_eq!(query_elements(&dom, "//path", None).unwrap().len(), 200);
}

#[test]
fn generated_mesh_document_handles_broad_queries_without_partial_results() {
    let mut xml = String::from(
        r#"<svg xmlns="http://www.w3.org/2000/svg" xmlns:x="https://xsvg.visioncortex.org"><defs>"#,
    );
    for i in 0..55 {
        xml.push_str(&format!("<x:mesh id='m{i}'>"));
        xml.push_str(&"<x:face/>".repeat(if i == 0 { 22 } else { 10 }));
        xml.push_str("</x:mesh>");
    }
    xml.push_str("</defs></svg>");
    let dom = import(&xml);
    assert_eq!(query_elements(&dom, "//x:mesh", None).unwrap().len(), 55);
    assert_eq!(query_elements(&dom, "//x:face", None).unwrap().len(), 562);
    assert_eq!(
        query_elements(&dom, "/svg:svg[//x:face = //x:face]", None),
        Err(QueryError::QueryLimitExceeded)
    );
    assert_eq!(
        query_elements(&dom, "//x:mesh[last()]", None).unwrap(),
        ids(&dom, &["m54"])
    );
}
