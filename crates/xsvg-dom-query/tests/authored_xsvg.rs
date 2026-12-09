//! Inspection of authored objects that the compiler expands or replaces.
use xsvg_dom::{Dom, NodeId, RawName};
use xsvg_dom_query::query_elements;
use xsvg_edit::{import_xml, SiteClock};

const DECK: &str = include_str!("../../../fixtures/deck.xsvg");

fn import(xml: &str) -> Dom {
    import_xml(xml, &mut SiteClock::new(1)).unwrap().0
}

fn one(dom: &Dom, xpath: &str, context: Option<NodeId>) -> NodeId {
    let nodes = query_elements(dom, xpath, context).unwrap();
    let [id] = nodes.as_slice() else {
        panic!("expected one match for {xpath}, got {nodes:?}")
    };
    *id
}

#[test]
fn diagram_returns_operands_and_resolves_offset_references_to_the_authored_path() {
    let dom = import(DECK);
    let diagram = one(&dom, "//svg:g[@x:artboard='Diagram']", None);
    let operands =
        query_elements(&dom, ".//x:boolean[@op='union']/svg:circle", Some(diagram)).unwrap();
    let radii: Vec<_> = operands
        .iter()
        .map(|&id| dom.attr(id, &RawName::local("r")))
        .collect();
    assert_eq!(radii, [Some("24"), Some("30"), Some("22")]);
    let offsets = query_elements(&dom, ".//x:offset[@in='#tri3']", Some(diagram)).unwrap();
    assert_eq!(offsets.len(), 2);
    for offset in offsets {
        assert_eq!(
            one(&dom, "id(substring-after(@in, '#'))", Some(offset)),
            dom.attr_id("tri3").unwrap()
        );
    }
}

#[test]
fn chart_rows_are_queryable_as_authored_values_inside_the_data_artboard() {
    let dom = import(DECK);
    let board = one(&dom, "//svg:g[@x:artboard='Data viz']", None);
    let rows = query_elements(&dom, ".//x:plot/x:bars/x:bar[@value >= 75]", Some(board)).unwrap();
    let labels: Vec<_> = rows
        .iter()
        .map(|&id| dom.attr(id, &RawName::local("label")))
        .collect();
    assert_eq!(labels, [Some("Q2"), Some("Q4")]);
    let slice = one(&dom, ".//x:pie/x:slice[@value=40]", Some(board));
    assert_eq!(
        one(&dom, "ancestor::svg:g[@x:artboard][1]", Some(slice)),
        board
    );
}

#[test]
fn textbox_list_items_retain_their_source_text_and_ancestry() {
    let dom = import(DECK);
    let why = one(&dom, "//svg:g[@x:artboard='Why']", None);
    let item = one(
        &dom,
        ".//x:textbox/x:list/x:li[contains(., 'boolean path algebra')]",
        Some(why),
    );
    let textbox = one(&dom, "ancestor::x:textbox[1]", Some(item));
    assert_eq!(dom.parent_of(textbox), Some(why));
    assert!(query_elements(&dom, ".//svg:text", Some(textbox))
        .unwrap()
        .is_empty());
}

#[test]
fn linked_layer_keys_span_artboards_and_keep_hidden_objects_queryable() {
    let dom = import(
        r#"<svg xmlns="http://www.w3.org/2000/svg" xmlns:x="https://xsvg.visioncortex.org">
       <g x:artboard="One"><g x:layer="foreground" x:layer-key="content"><rect id="first"/></g></g>
       <g x:artboard="Two"><g x:layer="background" x:layer-key="paper"><rect id="back"/></g>
         <g x:layer="foreground" x:layer-key="content" style="display:none"><rect id="second"/></g></g></svg>"#,
    );
    let xpath = ".//svg:g[@x:layer-key='content']/svg:rect";
    let first = dom.attr_id("first").unwrap();
    let second = dom.attr_id("second").unwrap();
    assert_eq!(query_elements(&dom, xpath, None).unwrap(), [first, second]);
    let board = one(&dom, "//svg:g[@x:artboard='Two']", None);
    assert_eq!(one(&dom, xpath, Some(board)), second);
}

#[test]
fn referenced_mesh_stays_in_defs_and_instances_do_not_duplicate_source_children() {
    let dom = import(
        r##"<svg xmlns="http://www.w3.org/2000/svg" xmlns:x="https://xsvg.visioncortex.org" xmlns:link="http://www.w3.org/1999/xlink">
      <defs><x:mesh id="paint"><x:face v="0 1 2" fill="#fff"/></x:mesh>
      <g id="symbol"><path id="shape" fill="url(#paint)"/></g></defs>
      <use id="old" link:href="#symbol"/><use id="new" href="#symbol"/></svg>"##,
    );
    assert_eq!(
        one(&dom, "//svg:defs/x:mesh[x:face]", None),
        dom.attr_id("paint").unwrap()
    );
    assert_eq!(
        one(&dom, "//*[@fill='url(#paint)']", None),
        dom.attr_id("shape").unwrap()
    );
    assert_eq!(
        one(&dom, "//svg:use[@xlink:href='#symbol']", None),
        dom.attr_id("old").unwrap()
    );
    assert_eq!(
        one(&dom, "//svg:use[@href='#symbol']", None),
        dom.attr_id("new").unwrap()
    );
    assert!(query_elements(&dom, "//svg:use//svg:path", None)
        .unwrap()
        .is_empty());
}
