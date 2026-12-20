//! Run-structure verbs — inline styling from the caret (docs/Text.md §6).
//! `style_text_range` applies or clears ONE run attribute over a range of a
//! box's editable value; `text_runs` decomposes the value into styled runs
//! (the read side toggles and toolbars consume). Both work in the editable
//! value's offset space: `\n` joins paragraphs/items, `\v` marks forced
//! breaks — structural characters, skipped, never styled.
//!
//! Within a leaf: boundary runs SPLIT at the range edges, covered plain text
//! wraps in a fresh `<tspan>`, covered tspans restyle in place, and a
//! normalization pass leaves the leaf in normal form — no empty runs (the
//! "emptied run revives formatting" quirk retires here), no attribute-less
//! tspans, no equal-attr neighbors. v0 keeps runs one level deep: a nested
//! source run collapses to its outer run's attributes the first time a verb
//! splits it (the editor itself never creates nesting).
//!
//! Pure over `Txn` — unit-tested natively below.

use crate::paragraphs::{is_tbreak, text_content};
use xsvg_dom::{Dom, NodeId};
use xsvg_edit::{EditError, Pos, Txn};

fn is_para(dom: &Dom, id: NodeId) -> bool {
    dom.name_of(id)
        .is_some_and(|n| n.prefix.as_deref() == Some("x") && n.local == "p")
}

fn rendered_attrs(dom: &Dom, id: NodeId) -> Vec<(String, String)> {
    dom.attrs_of(id)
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

/// The LEAVES a box's editable value concatenates (docs/Text.md §4): its
/// `<x:p>` children joined by `\n`, or the element itself.
fn leaves(dom: &Dom, tbox: NodeId) -> Vec<NodeId> {
    let paras: Vec<NodeId> = dom
        .children(tbox)
        .into_iter()
        .filter(|c| is_para(dom, *c))
        .collect();
    if paras.is_empty() {
        vec![tbox]
    } else {
        paras
    }
}

/// One top-level piece of a leaf's flat run structure.
enum Piece {
    /// A plain text node and its byte length in the leaf's value.
    Plain(NodeId, usize),
    /// An element run (tspan): its byte length and node.
    Run(NodeId, usize),
    /// `<tbreak/>` — one `'\v'`, structural (never restyled, so no node).
    Break,
}

fn pieces_of(dom: &Dom, leaf: NodeId) -> Vec<Piece> {
    dom.children(leaf)
        .into_iter()
        .filter_map(|c| {
            if dom.is_text(c) {
                Some(Piece::Plain(c, dom.text_of(c).map(str::len).unwrap_or(0)))
            } else if is_tbreak(dom, c) {
                Some(Piece::Break)
            } else if dom.is_element(c) {
                Some(Piece::Run(c, text_content(dom, c).len()))
            } else {
                None
            }
        })
        .collect()
}

/// The box's EDITABLE VALUE — leaves joined by `'\n'`, `'\v'` for breaks:
/// the offset space every editor verb shares (docs/Text.md §4).
pub fn editable_value(dom: &Dom, tbox: NodeId) -> String {
    leaves(dom, tbox)
        .into_iter()
        .map(|l| text_content(dom, l))
        .collect::<Vec<_>>()
        .join("\n")
}

/// Apply (`Some`) or clear (`None`) run attribute `name` over `[start, end)`
/// byte offsets of `tbox`'s editable value. One transaction; the touched
/// leaves come out normalized.
pub fn style_text_range(
    tx: &mut Txn,
    tbox: NodeId,
    start: usize,
    end: usize,
    name: &str,
    value: Option<&str>,
) -> Result<(), EditError> {
    let mut at = 0usize; // cursor over the box's value
    for (i, leaf) in leaves(tx.dom(), tbox).iter().copied().enumerate() {
        if i > 0 {
            at += 1; // the '\n' between leaves
        }
        let len = text_content(tx.dom(), leaf).len();
        let (ls, le) = (at, at + len);
        at = le;
        let a = start.max(ls);
        let b = end.min(le);
        if a >= b {
            continue;
        }
        style_leaf_range(tx, leaf, a - ls, b - ls, name, value)?;
        normalize_leaf(tx, leaf)?;
    }
    Ok(())
}

fn style_leaf_range(
    tx: &mut Txn,
    leaf: NodeId,
    a: usize,
    b: usize,
    name: &str,
    value: Option<&str>,
) -> Result<(), EditError> {
    // snapshot spans first: splits below restructure the child list
    let mut plan: Vec<(NodeId, bool, usize, usize)> = Vec::new(); // (node, is_run, s, e)
    let mut at = 0usize;
    for p in pieces_of(tx.dom(), leaf) {
        match p {
            Piece::Plain(n, len) => {
                plan.push((n, false, at, at + len));
                at += len;
            }
            Piece::Run(n, len) => {
                plan.push((n, true, at, at + len));
                at += len;
            }
            Piece::Break => at += 1,
        }
    }
    for (node, is_run, s, e) in plan {
        if s >= b || e <= a || s == e {
            continue;
        }
        let covered_from = a.max(s) - s;
        let covered_to = b.min(e) - s;
        let full = covered_from == 0 && covered_to == e - s;
        if is_run {
            let el = if full {
                node
            } else {
                split_run(tx, leaf, node, covered_from, covered_to)?
            };
            tx.set_attr(el, name, value)?;
        } else {
            // plain text: the covered slice moves into a tspan iff setting
            if value.is_none() {
                continue; // clearing an attribute plain text never had
            }
            let text = tx.dom().text_of(node).unwrap_or("").to_owned();
            let (left, mid, right) = (
                &text[..covered_from],
                &text[covered_from..covered_to],
                &text[covered_to..],
            );
            tx.set_text(node, left)?;
            let run = tx.create_element("tspan")?;
            tx.insert(run, leaf, Pos::After(node))?;
            tx.set_attr(run, name, value)?;
            let t = tx.create_text(mid)?;
            tx.insert(t, run, Pos::First)?;
            if !right.is_empty() {
                let r = tx.create_text(right)?;
                tx.insert(r, leaf, Pos::After(run))?;
            }
        }
    }
    Ok(())
}

/// Split run `el` so `[from, to)` of its flat text stands alone; returns the
/// covered piece. Nesting collapses: the split parts carry `el`'s own attrs
/// over flat text (v0 normal form).
fn split_run(
    tx: &mut Txn,
    leaf: NodeId,
    el: NodeId,
    from: usize,
    to: usize,
) -> Result<NodeId, EditError> {
    let text = text_content(tx.dom(), el);
    let attrs = rendered_attrs(tx.dom(), el);
    let make = |tx: &mut Txn, after: NodeId, slice: &str| -> Result<NodeId, EditError> {
        let run = tx.create_element("tspan")?;
        tx.insert(run, leaf, Pos::After(after))?;
        for (n, v) in &attrs {
            tx.set_attr(run, n, Some(v))?;
        }
        let t = tx.create_text(slice)?;
        tx.insert(t, run, Pos::First)?;
        Ok(run)
    };
    // el keeps the left slice (flattened); mid and right follow it
    tx.set_text_content(el, &text[..from])?;
    let mid = make(tx, el, &text[from..to])?;
    if to < text.len() {
        make(tx, mid, &text[to..])?;
    }
    Ok(mid)
}

/// Normal form (docs/Text.md §6): drop emptied runs and stray empty text
/// nodes (keeping the leaf's LAST text node when it would otherwise have
/// none — the enterability mark), unwrap attribute-less tspans, and merge
/// adjacent tspans with identical attribute sets.
fn normalize_leaf(tx: &mut Txn, leaf: NodeId) -> Result<(), EditError> {
    // 1. drop empty runs; unwrap attr-less tspans
    for c in tx.dom().children(leaf) {
        if !tx.dom().is_element(c) || is_tbreak(tx.dom(), c) {
            continue;
        }
        if text_content(tx.dom(), c).is_empty() {
            tx.remove(c)?;
        } else if tx.dom().attrs_of(c).is_empty() {
            let kids = tx.dom().children(c);
            let mut anchor = c;
            for k in kids {
                tx.move_node(k, leaf, Pos::After(anchor))?;
                anchor = k;
            }
            tx.remove(c)?;
        }
    }
    // 2. merge adjacent equal-attr tspans
    let kids = tx.dom().children(leaf);
    let mut prev_run: Option<NodeId> = None;
    for c in kids {
        let is_run = tx.dom().is_element(c) && !is_tbreak(tx.dom(), c);
        let is_empty_text =
            tx.dom().is_text(c) && tx.dom().text_of(c).map(str::is_empty).unwrap_or(true);
        if is_run {
            if let Some(p) = prev_run {
                if rendered_attrs(tx.dom(), p) == rendered_attrs(tx.dom(), c) {
                    let inner = tx.dom().children(c);
                    let mut anchor = *tx.dom().children(p).last().unwrap_or(&p);
                    for k in inner {
                        if anchor == p {
                            tx.move_node(k, p, Pos::First)?;
                        } else {
                            tx.move_node(k, p, Pos::After(anchor))?;
                        }
                        anchor = k;
                    }
                    tx.remove(c)?;
                    continue; // prev_run stays
                }
            }
            prev_run = Some(c);
        } else if !is_empty_text {
            prev_run = None; // real text or a break separates runs
        }
        // empty text nodes between runs don't break adjacency
    }
    // 3. drop stray empty text nodes, keeping one when the leaf is all-empty
    let kids = tx.dom().children(leaf);
    let has_substance = kids.iter().any(|c| {
        (tx.dom().is_text(*c) && tx.dom().text_of(*c).is_some_and(|t| !t.is_empty()))
            || (tx.dom().is_element(*c) && !is_tbreak(tx.dom(), *c))
    });
    if has_substance {
        for c in kids {
            if tx.dom().is_text(c) && tx.dom().text_of(c).map(str::is_empty).unwrap_or(false) {
                tx.remove(c)?;
            }
        }
    }
    Ok(())
}

/// One styled run: its start and end in the box's text, and its own
/// presentation attributes.
pub type TextRun = (usize, usize, Vec<(String, String)>);

/// The read side: the box's editable value decomposed into styled runs —
/// `(start, end, attrs)` with offsets in BYTES of the value (the binding
/// converts to UTF-16 for JS). Plain stretches carry no entry.
pub fn text_runs(dom: &Dom, tbox: NodeId) -> Vec<TextRun> {
    let mut out = Vec::new();
    let mut at = 0usize;
    for (i, leaf) in leaves(dom, tbox).iter().copied().enumerate() {
        if i > 0 {
            at += 1;
        }
        for p in pieces_of(dom, leaf) {
            match p {
                Piece::Plain(_, len) => at += len,
                Piece::Break => at += 1,
                Piece::Run(n, len) => {
                    out.push((at, at + len, rendered_attrs(dom, n)));
                    at += len;
                }
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use xsvg_dom::{serialize, WhitespaceMode, DOC_NODE};
    use xsvg_edit::{import_xml, SiteClock};

    const NS: &str =
        r#"xmlns="http://www.w3.org/2000/svg" xmlns:x="https://xsvg.visioncortex.org""#;

    fn setup(body: &str) -> (xsvg_dom::Dom, SiteClock, NodeId) {
        let mut clock = SiteClock::new(7);
        let (dom, _) = import_xml(&format!("<svg {NS}>{body}</svg>"), &mut clock).unwrap();
        let root = dom.children(DOC_NODE)[0];
        let tbox = dom.children(root)[0];
        (dom, clock, tbox)
    }

    fn xml(dom: &xsvg_dom::Dom) -> String {
        serialize(dom, WhitespaceMode::Verbatim).text
    }

    #[test]
    fn bolding_a_plain_slice_splits_and_wraps() {
        let (mut dom, mut clock, tbox) = setup(r#"<x:textbox>alpha beta gamma</x:textbox>"#);
        Txn::execute(&mut dom, &mut clock, |tx| {
            style_text_range(tx, tbox, 6, 10, "font-weight", Some("700"))
        })
        .unwrap();
        let out = xml(&dom);
        assert!(
            out.contains(r#"alpha <tspan font-weight="700">beta</tspan> gamma"#),
            "{out}"
        );
    }

    #[test]
    fn clearing_the_last_attr_unwraps_and_merges_back() {
        let (mut dom, mut clock, tbox) =
            setup(r#"<x:textbox>a <tspan font-weight="700">b</tspan> c</x:textbox>"#);
        Txn::execute(&mut dom, &mut clock, |tx| {
            style_text_range(tx, tbox, 0, 5, "font-weight", None)
        })
        .unwrap();
        let out = xml(&dom);
        assert!(
            out.contains(">a b c<") && !out.contains("tspan"),
            "unwrapped to plain text: {out}"
        );
    }

    #[test]
    fn partial_coverage_splits_the_run_keeping_its_attrs() {
        let (mut dom, mut clock, tbox) = setup(
            r##"<x:textbox><tspan fill="#f00" font-weight="700">bold red</tspan></x:textbox>"##,
        );
        // italicize just "red": the run splits, both halves keep fill+weight
        Txn::execute(&mut dom, &mut clock, |tx| {
            style_text_range(tx, tbox, 5, 8, "font-style", Some("italic"))
        })
        .unwrap();
        let out = xml(&dom);
        assert!(
            out.contains(r##"<tspan fill="#f00" font-weight="700">bold </tspan>"##),
            "{out}"
        );
        assert!(
            out.contains(
                r##"<tspan fill="#f00" font-weight="700" font-style="italic">red</tspan>"##
            ),
            "{out}"
        );
    }

    #[test]
    fn ranges_route_per_paragraph_and_skip_separators() {
        let (mut dom, mut clock, tbox) =
            setup(r#"<x:textbox><x:p>one</x:p><x:p>two</x:p></x:textbox>"#);
        // "one\ntwo": bold [2, 5) = "e" + "t" across the join
        Txn::execute(&mut dom, &mut clock, |tx| {
            style_text_range(tx, tbox, 2, 5, "font-weight", Some("700"))
        })
        .unwrap();
        let out = xml(&dom);
        assert!(
            out.contains(r#"<x:p>on<tspan font-weight="700">e</tspan></x:p>"#),
            "{out}"
        );
        assert!(
            out.contains(r#"<x:p><tspan font-weight="700">t</tspan>wo</x:p>"#),
            "{out}"
        );
    }

    #[test]
    fn equal_attr_neighbors_merge_and_emptied_runs_drop() {
        let (mut dom, mut clock, tbox) = setup(
            r##"<x:textbox><tspan font-weight="700">ab</tspan><tspan font-weight="700">cd</tspan><tspan fill="#00f"></tspan>x</x:textbox>"##,
        );
        // any styling pass normalizes: touch a zero-width range is a no-op,
        // so restyle the whole thing with the SAME value to trigger the pass
        Txn::execute(&mut dom, &mut clock, |tx| {
            style_text_range(tx, tbox, 0, 4, "font-weight", Some("700"))
        })
        .unwrap();
        let out = xml(&dom);
        assert!(
            out.contains(r#"<tspan font-weight="700">abcd</tspan>x"#) && !out.contains("#00f"),
            "merged neighbors, emptied run dropped: {out}"
        );
    }

    #[test]
    fn text_runs_reads_the_flat_structure() {
        let (mut dom, mut clock, tbox) = setup(
            r#"<x:textbox><x:p>a <tspan font-weight="700">bb</tspan></x:p><x:p>c</x:p></x:textbox>"#,
        );
        let (runs, _) =
            Txn::execute(&mut dom, &mut clock, |tx| Ok(text_runs(tx.dom(), tbox))).unwrap();
        // value "a bb\nc": the bold run covers [2, 4)
        assert_eq!(runs.len(), 1);
        assert_eq!((runs[0].0, runs[0].1), (2, 4));
        assert_eq!(
            runs[0].2,
            vec![("font-weight".to_string(), "700".to_string())]
        );
    }
}
