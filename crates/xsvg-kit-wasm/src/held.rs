#[cfg(test)]
mod tests {
    use xsvg_dom::DOC_NODE;
    use xsvg_dom::{serialize, Dom, NodeId, WhitespaceMode};
    use xsvg_edit::{import_xml, SiteClock};
    use xsvg_render::ParsedSource;

    const DOC: &str = r##"<svg xmlns="http://www.w3.org/2000/svg" xmlns:x="https://xsvg.visioncortex.org"><x:theme><x:color name="ink" value="#123456"/></x:theme><g font-family="Arimo"><x:textbox x="0" y="0" width="100" height="40" fill="var(ink)">hi</x:textbox></g></svg>"##;

    fn dom() -> (Dom, NodeId, NodeId) {
        let mut clock = SiteClock::new(3);
        let (dom, _) = import_xml(DOC, &mut clock).unwrap();
        let root = dom.children(DOC_NODE)[0];
        let g = dom.children(root)[1];
        let tbox = dom.children(g)[0];
        (dom, g, tbox)
    }

    #[test]
    fn answers_by_node_and_survive_a_move_of_their_holder() {
        let (dom, g, tbox) = dom();
        let held = ParsedSource::new(serialize(&dom, WhitespaceMode::Verbatim)).unwrap();
        // the holder moves (into a Box, as KitDoc's RefCell does); the parse
        // still reads the text it borrowed
        let held = Box::new(held);
        let at = held.offset_of(tbox).unwrap();
        let rs = held.doc().resolved(at, &["font-family", "fill"]).unwrap();
        assert_eq!(rs[0].value.as_deref(), Some("Arimo"));
        match &rs[0].source {
            xsvg_core::Source::Inherited { from, .. } => assert_eq!(held.node_at(*from), Some(g)),
            s => panic!("font-family came from {s:?}"),
        }
        assert_eq!(
            rs[1].computed.as_deref(),
            Some("#123456"),
            "the theme colour substituted"
        );
        assert_eq!(
            held.doc().theme().colors,
            vec![("ink".to_owned(), "#123456".to_owned())]
        );
    }

    /// The editor's lines of a box (the kit's `block_leaves`, what typing,
    /// Enter and the list verbs reconcile against) are the compiler's
    /// blocks (what it lays out), node for node, over every textbox in the
    /// dataset: two implementations of one structure, pinned equal.
    #[test]
    fn editing_lines_are_the_compilers_blocks_over_the_dataset() {
        let dir =
            std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../../xsvg/dataset");
        let mut boxes = 0;
        for entry in std::fs::read_dir(&dir).expect("dataset present (sibling checkout)") {
            let path = entry.unwrap().path();
            if path.extension().and_then(|e| e.to_str()) != Some("xsvg") {
                continue;
            }
            let text = std::fs::read_to_string(&path).unwrap();
            let mut clock = SiteClock::new(5);
            let Ok((dom, _)) = import_xml(&text, &mut clock) else {
                continue;
            };
            let Ok(held) = ParsedSource::new(serialize(&dom, WhitespaceMode::Verbatim)) else {
                continue;
            };
            let mut stack = vec![DOC_NODE];
            while let Some(n) = stack.pop() {
                stack.extend(dom.children(n));
                let is_box = dom
                    .name_of(n)
                    .is_some_and(|q| q.prefix.as_deref() == Some("x") && q.local == "textbox");
                if !is_box {
                    continue;
                }
                let Some(at) = held.offset_of(n) else {
                    continue;
                };
                let compiler: Vec<NodeId> = held
                    .doc()
                    .blocks(at)
                    .unwrap_or_default()
                    .iter()
                    .filter_map(|b| held.node_at(b.start))
                    .collect();
                let editor = crate::paragraphs::block_leaves(&dom, n);
                assert_eq!(
                    editor,
                    compiler,
                    "{}: a box's lines differ from its blocks",
                    path.display()
                );
                boxes += 1;
            }
        }
        assert!(boxes > 10, "the dataset has text boxes ({boxes})");
    }
}
