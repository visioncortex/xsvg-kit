//! Item split/merge — the sibling-item editing verbs (docs/Text.md §4).
//! A list's `<x:li>` bullets edit one item per caret stream; Enter and
//! multi-line paste hand the item's edited value (WITH newlines) to
//! [`split_text_item`], and boundary Backspace/Delete call
//! [`merge_text_items`]:
//!
//! - split: the item keeps the first line (an ordinary styled-run splice);
//!   each following line becomes a NEW sibling element of the same name
//!   inserted after it, copying the split item's attributes — indent,
//!   marker, per-item font-size all continue (generated markers renumber on
//!   the recompile). Returns the created ids so chrome can move the caret.
//! - merge: the second item's text is absorbed into the first (the FIRST
//!   item's attributes and styling win — the paragraph-merge convention)
//!   and the second is removed.
//!
//! The mechanism is name-agnostic (any element with text and siblings);
//! chrome decides which elements are items. Pure over `Txn` — unit-tested
//! natively below.

use crate::paragraphs::{ensure_text, reconcile_line, text_content};
use xsvg_dom::NodeId;
use xsvg_edit::{EditError, Pos, Txn};

fn rendered_name(tx: &Txn, id: NodeId) -> Result<String, EditError> {
    let name = tx.dom().name_of(id).ok_or(EditError::NotAnElement(id))?;
    Ok(match &name.prefix {
        Some(p) => format!("{p}:{}", name.local),
        None => name.local.clone(),
    })
}

fn rendered_attrs(tx: &Txn, id: NodeId) -> Vec<(String, String)> {
    tx.dom()
        .attrs_of(id)
        .iter()
        .map(|(name, value)| {
            let rendered = match &name.prefix {
                Some(p) => format!("{p}:{}", name.local),
                None => name.local.clone(),
            };
            (rendered, value.clone())
        })
        .collect()
}

/// Reconcile an item's edited value: line 0 splices into the item itself;
/// every further line becomes a new following sibling of the same name,
/// attributes copied from `item`. Returns the created siblings in order.
pub fn split_text_item(tx: &mut Txn, item: NodeId, text: &str) -> Result<Vec<NodeId>, EditError> {
    // an item needs an element to hold its new siblings — the root (whose
    // parent is the document node) cannot fan out
    let parent = tx
        .dom()
        .parent_of(item)
        .filter(|p| tx.dom().is_element(*p))
        .ok_or(EditError::RootProtected(item))?;
    let name = rendered_name(tx, item)?;
    let attrs = rendered_attrs(tx, item);
    let mut lines = text.split('\n');
    let first = lines.next().unwrap_or("");
    ensure_text(tx, item)?;
    reconcile_line(tx, item, first)?; // '\u{0B}' in the line ↔ <tbreak/>
    let mut created = Vec::new();
    let mut anchor = item;
    for line in lines {
        let el = tx.create_element(&name)?;
        tx.insert(el, parent, Pos::After(anchor))?;
        for (n, v) in &attrs {
            tx.set_attr(el, n, Some(v))?;
        }
        // a text node even when the line is empty — the structural mark that
        // keeps an empty item enterable (docs/Text.md §6); reconcile_line
        // materializes any '\u{0B}' as <tbreak/> children
        let t = tx.create_text("")?;
        tx.insert(t, el, Pos::First)?;
        reconcile_line(tx, el, line)?;
        created.push(el);
        anchor = el;
    }
    Ok(created)
}

/// Absorb `second`'s text into `first` (first's attributes and styling win)
/// and remove `second`. Returns the offset of the join in the merged text —
/// where the caret lands — in UTF-16 code units, the JS string index space
/// every editor offset lives in.
pub fn merge_text_items(tx: &mut Txn, first: NodeId, second: NodeId) -> Result<usize, EditError> {
    // removing `second` must not take the merged result with it: merging an
    // item into itself (or into a descendant of `second`) is a cycle
    let mut n = Some(first);
    while let Some(cur) = n {
        if cur == second {
            return Err(EditError::WouldCycle {
                node: second,
                into: first,
            });
        }
        n = tx.dom().parent_of(cur);
    }
    let a = text_content(tx.dom(), first);
    let b = text_content(tx.dom(), second);
    ensure_text(tx, first)?;
    reconcile_line(tx, first, &format!("{a}{b}"))?;
    tx.remove(second)?;
    Ok(a.encode_utf16().count())
}

/// Splice ACROSS sibling items — the cross-item selection's edit: replace
/// `first`'s text from `start` and everything through `last`'s text before
/// `end` with `insert`. `first` keeps its head, the insert, and `last`'s
/// tail (first's attributes and styling win, the merge convention); every
/// element strictly between is removed and so is `last`. `first == last` is
/// a plain in-item splice. Offsets are BYTE offsets into each item's text
/// content. Returns the byte offset just after the insert in `first`'s new
/// text — where the caret lands.
pub fn splice_text_items(
    tx: &mut Txn,
    first: NodeId,
    start: usize,
    last: NodeId,
    end: usize,
    insert: &str,
) -> Result<usize, EditError> {
    let a = text_content(tx.dom(), first);
    let b = text_content(tx.dom(), last);
    let bad = |node: NodeId, at: usize, len: usize| EditError::BadSplice {
        node,
        at: at as u32,
        remove: 0,
        len,
    };
    if !a.is_char_boundary(start) {
        return Err(bad(first, start, a.len()));
    }
    if !b.is_char_boundary(end) {
        return Err(bad(last, end, b.len()));
    }
    let head = format!("{}{insert}", &a[..start]);
    if first == last {
        if end < start {
            return Err(bad(first, end, a.len()));
        }
        ensure_text(tx, first)?;
        reconcile_line(tx, first, &format!("{head}{}", &a[end..]))?;
        return Ok(head.len());
    }
    // `last` must be a LATER sibling of `first`: the span runs forward
    let parent = tx
        .dom()
        .parent_of(first)
        .ok_or(EditError::RootProtected(first))?;
    if tx.dom().parent_of(last) != Some(parent) {
        return Err(EditError::BadAnchor {
            parent,
            anchor: last,
        });
    }
    let kids = tx.dom().children(parent);
    let i = kids
        .iter()
        .position(|k| *k == first)
        .ok_or(EditError::UnknownNode(first))?;
    let j = kids
        .iter()
        .position(|k| *k == last)
        .ok_or(EditError::UnknownNode(last))?;
    if j <= i {
        return Err(EditError::BadAnchor {
            parent,
            anchor: last,
        });
    }
    ensure_text(tx, first)?;
    reconcile_line(tx, first, &format!("{head}{}", &b[end..]))?;
    // the crossed items go (whitespace text between siblings stays as it was)
    for k in kids[i + 1..=j].iter().rev() {
        if tx.dom().is_element(*k) {
            tx.remove(*k)?;
        }
    }
    Ok(head.len())
}

#[cfg(test)]
mod tests {
    use super::*;
    use xsvg_dom::{serialize, WhitespaceMode, DOC_NODE};
    use xsvg_edit::{import_xml, SiteClock};

    const NS: &str =
        r#"xmlns="http://www.w3.org/2000/svg" xmlns:x="https://xsvg.visioncortex.org""#;

    #[test]
    fn splice_across_items_keeps_head_insert_and_tail() {
        let (mut dom, mut clock, items) = setup(
            r#"<x:list><x:li>alpha <tspan font-weight="700">one</tspan></x:li><x:li>middle</x:li><x:li indent="1">two omega</x:li></x:list>"#,
        );
        let (caret, _) = Txn::execute(&mut dom, &mut clock, |tx| {
            splice_text_items(tx, items[0], 6, items[2], 3, "X")
        })
        .unwrap();
        assert_eq!(caret, 7, "just after the insert");
        let out = xml(&dom);
        // the splice is the ordinary reconcile: the run owning the changed
        // window (the bold "one") keeps the insert AND the absorbed tail —
        // typed text takes the style at the selection's start, and the first
        // item's styling wins the merge (docs/Text.md §4)
        assert!(
            out.contains(
                r#"<x:list><x:li>alpha <tspan font-weight="700">X omega</tspan></x:li></x:list>"#
            ),
            "head + insert + last's tail in the FIRST item, middles gone: {out}"
        );
    }

    #[test]
    fn splice_across_adjacent_items_with_nothing_inserted_is_a_merge() {
        let (mut dom, mut clock, items) =
            setup(r#"<x:list><x:li>ab</x:li><x:li>cd</x:li></x:list>"#);
        let (caret, _) = Txn::execute(&mut dom, &mut clock, |tx| {
            splice_text_items(tx, items[0], 1, items[1], 1, "")
        })
        .unwrap();
        assert_eq!(caret, 1);
        assert!(
            xml(&dom).contains("<x:list><x:li>ad</x:li></x:list>"),
            "{}",
            xml(&dom)
        );
    }

    #[test]
    fn splice_within_one_item_is_a_plain_splice() {
        let (mut dom, mut clock, items) = setup(r#"<x:list><x:li>hello world</x:li></x:list>"#);
        let (caret, _) = Txn::execute(&mut dom, &mut clock, |tx| {
            splice_text_items(tx, items[0], 0, items[0], 5, "bye")
        })
        .unwrap();
        assert_eq!(caret, 3);
        assert!(
            xml(&dom).contains("<x:li>bye world</x:li>"),
            "{}",
            xml(&dom)
        );
    }

    #[test]
    fn splice_backwards_or_across_parents_is_a_typed_error() {
        let (mut dom, mut clock, items) =
            setup(r#"<x:list><x:li>ab</x:li><x:li>cd</x:li></x:list>"#);
        assert!(
            Txn::execute(&mut dom, &mut clock, |tx| splice_text_items(
                tx, items[1], 0, items[0], 1, ""
            ))
            .is_err(),
            "last before first"
        );
        assert!(
            Txn::execute(&mut dom, &mut clock, |tx| splice_text_items(
                tx, items[0], 9, items[1], 0, ""
            ))
            .is_err(),
            "offset past the text"
        );
        assert!(
            xml(&dom).contains("<x:li>ab</x:li><x:li>cd</x:li>"),
            "untouched on error"
        );
    }

    fn setup(body: &str) -> (xsvg_dom::Dom, SiteClock, Vec<NodeId>) {
        let mut clock = SiteClock::new(7);
        let (dom, _) = import_xml(&format!("<svg {NS}>{body}</svg>"), &mut clock).unwrap();
        let root = dom.children(DOC_NODE)[0];
        let list = dom.children(root)[0];
        let items = dom
            .children(list)
            .into_iter()
            .filter(|c| dom.is_element(*c))
            .collect();
        (dom, clock, items)
    }

    fn xml(dom: &xsvg_dom::Dom) -> String {
        serialize(dom, WhitespaceMode::Verbatim).text
    }

    #[test]
    fn enter_split_copies_attrs_and_returns_the_new_item() {
        let (mut dom, mut clock, items) = setup(
            r#"<x:list><x:li indent="1" marker="▸">alpha beta</x:li><x:li>omega</x:li></x:list>"#,
        );
        let (created, _) = Txn::execute(&mut dom, &mut clock, |tx| {
            split_text_item(tx, items[0], "alpha\n beta")
        })
        .unwrap();
        assert_eq!(created.len(), 1);
        let out = xml(&dom);
        assert!(
            out.contains(
                r#"<x:li indent="1" marker="▸">alpha</x:li><x:li indent="1" marker="▸"> beta</x:li><x:li>omega</x:li>"#
            ),
            "split keeps prefix, new sibling copies attrs, following item untouched: {out}"
        );
    }

    #[test]
    fn split_at_end_creates_an_empty_but_enterable_item() {
        let (mut dom, mut clock, items) = setup(r#"<x:list><x:li>alpha</x:li></x:list>"#);
        let (created, _) = Txn::execute(&mut dom, &mut clock, |tx| {
            split_text_item(tx, items[0], "alpha\n")
        })
        .unwrap();
        // the empty item carries a real (empty) text node — the structural
        // mark of a text leaf, so it stays enterable (docs/Text.md §6)
        assert!(dom.children(created[0]).iter().any(|c| dom.is_text(*c)));
        let out = xml(&dom);
        assert!(out.contains("<x:li>alpha</x:li><x:li></x:li>"), "{out}");
    }

    #[test]
    fn multiline_paste_fans_out_into_one_item_per_line() {
        let (mut dom, mut clock, items) = setup(r#"<x:list><x:li>seed</x:li></x:list>"#);
        let (created, _) = Txn::execute(&mut dom, &mut clock, |tx| {
            split_text_item(tx, items[0], "one\ntwo\nthree")
        })
        .unwrap();
        assert_eq!(created.len(), 2);
        let out = xml(&dom);
        assert!(
            out.contains("<x:li>one</x:li><x:li>two</x:li><x:li>three</x:li>"),
            "{out}"
        );
    }

    #[test]
    fn split_preserves_the_prefix_styled_runs() {
        let (mut dom, mut clock, items) = setup(
            r#"<x:list><x:li>keep <tspan font-weight="800">bold</tspan> tail</x:li></x:list>"#,
        );
        Txn::execute(&mut dom, &mut clock, |tx| {
            split_text_item(tx, items[0], "keep bold\n tail")
        })
        .unwrap();
        let out = xml(&dom);
        assert!(
            out.contains(r#"<x:li>keep <tspan font-weight="800">bold</tspan></x:li>"#),
            "prefix splice keeps runs (the splice removed the tail): {out}"
        );
        assert!(out.contains("<x:li> tail</x:li>"), "{out}");
    }

    #[test]
    fn merge_absorbs_the_second_keeping_the_firsts_attrs() {
        let (mut dom, mut clock, items) =
            setup(r#"<x:list><x:li indent="1">alpha</x:li><x:li marker="▸"> beta</x:li></x:list>"#);
        let (join, _) = Txn::execute(&mut dom, &mut clock, |tx| {
            merge_text_items(tx, items[0], items[1])
        })
        .unwrap();
        assert_eq!(join, 5, "caret lands at the join");
        let out = xml(&dom);
        assert!(
            out.contains(r#"<x:li indent="1">alpha beta</x:li>"#) && !out.contains("▸"),
            "first item's attrs win, second removed: {out}"
        );
    }

    #[test]
    fn degenerate_targets_are_typed_errors_not_corruption() {
        let (mut dom, mut clock, items) =
            setup(r#"<x:list><x:li>alpha</x:li><x:li>beta</x:li></x:list>"#);
        let root = dom.children(DOC_NODE)[0];
        // splitting the ROOT would fan siblings out at document level
        let split_root = Txn::execute(&mut dom, &mut clock, |tx| split_text_item(tx, root, "a\nb"));
        assert!(
            split_root.is_err(),
            "root split must not mint doc-level siblings"
        );
        // merging an item into itself would remove the merged result
        let self_merge = Txn::execute(&mut dom, &mut clock, |tx| {
            merge_text_items(tx, items[0], items[0])
        });
        assert!(self_merge.is_err(), "self-merge must not remove the result");
        // failed transactions leave the document untouched
        let out = xml(&dom);
        assert!(out.contains("<x:li>alpha</x:li><x:li>beta</x:li>"), "{out}");
    }

    #[test]
    fn merging_an_empty_item_away_is_clean() {
        let (mut dom, mut clock, items) = setup(r#"<x:list><x:li>alpha</x:li><x:li/></x:list>"#);
        let (join, _) = Txn::execute(&mut dom, &mut clock, |tx| {
            merge_text_items(tx, items[0], items[1])
        })
        .unwrap();
        assert_eq!(join, 5);
        let out = xml(&dom);
        assert!(out.contains("<x:li>alpha</x:li></x:list>"), "{out}");
    }
}
