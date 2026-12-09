//! Paragraph reconciliation — the `x:textbox` MULTILINE editing verb
//! (docs/Text.md §4). The editor's value for a textbox is its paragraphs
//! joined by `\n`; this maps the edited lines back onto `<x:p>` children:
//!
//! - matching leading/trailing lines leave their paragraphs untouched;
//! - the changed window splices line-into-paragraph pairwise (minimal
//!   `SpliceText` via `set_text_content`, styled runs preserved);
//! - EXTRA lines become new `<x:p>` elements copying the attributes of the
//!   paragraph they follow — pressing Enter continues the split paragraph's
//!   formatting (the Slides convention);
//! - missing lines remove their paragraphs (a merge keeps the FIRST
//!   paragraph's styling, which absorbs the text);
//! - a PLAIN textbox (no `<x:p>` children) stays plain for single-line text,
//!   and converts on the first newline by MOVING its inline content — text
//!   nodes and styled `<tspan>` runs alike — into a fresh first paragraph,
//!   so no formatting is lost in the conversion.
//!
//! Pure over `Txn` (no wasm types) — unit-tested natively below.

use xsvg_dom::NodeId;
use xsvg_edit::{EditError, Pos, Txn};

fn named(dom: &xsvg_dom::Dom, id: NodeId, local: &str) -> bool {
    dom.name_of(id)
        .is_some_and(|n| n.prefix.as_deref() == Some("x") && n.local == local)
}

/// The box's BLOCK LEAVES in document order (docs/Text.md §4): a `<x:p>` as
/// itself, and each `<x:li>` of a `<x:list>` block — every one a line of the
/// editable value. Lists inside a textbox flow as gutter paragraphs upstream
/// (Specification §6.16), so the editor's line stream crosses them.
pub(crate) fn block_leaves(dom: &xsvg_dom::Dom, tbox: NodeId) -> Vec<NodeId> {
    let mut out = Vec::new();
    for c in dom.children(tbox) {
        if named(dom, c, "p") {
            out.push(c);
        } else if named(dom, c, "list") {
            out.extend(dom.children(c).into_iter().filter(|i| named(dom, *i, "li")));
        }
    }
    out
}

pub(crate) fn is_tbreak(dom: &xsvg_dom::Dom, id: NodeId) -> bool {
    dom.name_of(id)
        .is_some_and(|n| n.prefix.is_none() && n.local == "tbreak")
}

/// Descendant text in document order, with `'\u{0B}'` for each `<tbreak/>` — the
/// editable-value convention (docs/Text.md §4): `\n` joins paragraphs, `\u{0B}`
/// marks a forced line break inside one.
pub(crate) fn text_content(dom: &xsvg_dom::Dom, id: NodeId) -> String {
    let mut out = String::new();
    let mut stack = vec![id];
    while let Some(n) = stack.pop() {
        if dom.is_text(n) {
            if let Some(t) = dom.text_of(n) {
                out.push_str(t);
            }
        } else if is_tbreak(dom, n) {
            out.push('\u{0B}');
        } else {
            let mut kids = dom.children(n);
            kids.reverse();
            stack.extend(kids);
        }
    }
    out
}

/// A paragraph about to receive text must own a text node — a source
/// `<x:p></x:p>` has none, and `set_text_content` cannot mint one.
pub(crate) fn ensure_text(tx: &mut Txn, el: NodeId) -> Result<(), EditError> {
    let mut stack = vec![el];
    while let Some(n) = stack.pop() {
        if tx.dom().is_text(n) {
            return Ok(());
        }
        stack.extend(tx.dom().children(n));
    }
    let t = tx.create_text("")?;
    tx.insert(t, el, Pos::First)
}

/// One flat inventory slot of a line's content: a text node (its byte length
/// in the concatenation) or a `<tbreak/>` (one `'\u{0B}'`).
enum Slot {
    Text(NodeId, usize),
    Break(NodeId),
}

fn collect_slots(tx: &Txn, el: NodeId, out: &mut Vec<Slot>) {
    for c in tx.dom().children(el) {
        if tx.dom().is_text(c) {
            let len = tx.dom().text_of(c).map(str::len).unwrap_or(0);
            out.push(Slot::Text(c, len));
        } else if is_tbreak(tx.dom(), c) {
            out.push(Slot::Break(c));
        } else {
            collect_slots(tx, c, out);
        }
    }
}

/// The `el`-child ancestor of `n` (or `n` itself) — where a new `<tbreak/>`
/// chain anchors, so breaks stay top-level children of the paragraph.
fn top_level_of(tx: &Txn, el: NodeId, mut n: NodeId) -> NodeId {
    while let Some(p) = tx.dom().parent_of(n) {
        if p == el {
            return n;
        }
        n = p;
    }
    n
}

/// Reconcile ONE edited line onto an element's content: plain text splices
/// route to the owning text nodes (styled runs preserved, the
/// `set_text_content` convention), and `'\u{0B}'` boundaries reconcile onto
/// `<tbreak/>` children — a new `\u{0B}` inserts a break at the caret (the tail
/// continues as PLAIN text after it, the split convention), a deleted `\u{0B}`
/// removes its break, and breaks outside the changed window are untouched.
pub(crate) fn reconcile_line(tx: &mut Txn, el: NodeId, line: &str) -> Result<(), EditError> {
    let old = text_content(tx.dom(), el);
    if old == line {
        return Ok(());
    }
    if !old.contains('\u{0B}') && !line.contains('\u{0B}') {
        ensure_text(tx, el)?;
        return tx.set_text_content(el, line);
    }

    // changed window [p, old.len()-s) → replacement, on char boundaries
    let p = old
        .char_indices()
        .zip(line.char_indices())
        .take_while(|((_, a), (_, b))| a == b)
        .last()
        .map(|((i, a), _)| i + a.len_utf8())
        .unwrap_or(0);
    let s = old[p..]
        .chars()
        .rev()
        .zip(line[p..].chars().rev())
        .take_while(|(a, b)| a == b)
        .map(|(a, _)| a.len_utf8())
        .sum::<usize>();
    let del_end = old.len() - s;
    let pieces: Vec<&str> = line[p..line.len() - s].split('\u{0B}').collect();

    let mut slots = Vec::new();
    collect_slots(tx, el, &mut slots);

    // the insertion OWNER: the earliest text slot whose span contains p (the
    // extend-the-earlier-run convention); created fresh when the caret's
    // sub-line has no text node (an empty paragraph, a blank forced line) —
    // anchored after the break preceding p so it lands on the right line
    let mut at = 0usize;
    let mut owner: Option<NodeId> = None;
    let mut prev_break: Option<NodeId> = None;
    for slot in &slots {
        match slot {
            Slot::Text(n, len) => {
                if at <= p && at + len >= p && owner.is_none() {
                    owner = Some(*n);
                }
                at += len;
            }
            Slot::Break(n) => {
                if at < p {
                    prev_break = Some(*n);
                }
                at += 1;
            }
        }
    }
    let owner = match owner {
        Some(o) => o,
        None => {
            let t = tx.create_text("")?;
            match prev_break {
                Some(b) => tx.insert(t, el, Pos::After(b))?,
                None => tx.insert(t, el, Pos::First)?,
            }
            t
        }
    };

    // pass over the slots: splice every text node against the window, drop
    // breaks inside it; the owner keeps the prefix + first piece (and, when
    // the deletion ends inside the owner itself, hands its tail to the chain)
    let mut tail_from_owner = String::new();
    let mut at = 0usize;
    let mut slots2 = Vec::new();
    collect_slots(tx, el, &mut slots2);
    for slot in slots2 {
        match slot {
            Slot::Text(n, len) => {
                let (a, b) = (at, at + len);
                at = b;
                let t = tx.dom().text_of(n).unwrap_or("").to_owned();
                let keep_left = &t[..p.saturating_sub(a).min(len)];
                let keep_right = if b > del_end {
                    &t[(del_end.saturating_sub(a)).min(len)..]
                } else {
                    ""
                };
                if n == owner {
                    let mut new = keep_left.to_string();
                    new.push_str(pieces[0]);
                    if pieces.len() > 1 {
                        // the tail continues after the LAST new break, plain
                        tail_from_owner = keep_right.to_string();
                    } else {
                        new.push_str(keep_right);
                    }
                    if new != t {
                        tx.set_text(n, &new)?;
                    }
                } else if a >= p && b <= del_end {
                    if !t.is_empty() {
                        tx.set_text(n, "")?; // fully deleted: the run survives empty
                    }
                } else if b > p && a < del_end {
                    let new = format!("{keep_left}{keep_right}");
                    if new != t {
                        tx.set_text(n, &new)?;
                    }
                }
            }
            Slot::Break(n) => {
                if at >= p && at < del_end {
                    tx.remove(n)?; // this '\u{0B}' fell inside the deletion
                }
                at += 1;
            }
        }
    }

    // new breaks: a <tbreak/> + plain text node per extra piece, chained
    // after the owner's top-level child (breaks stay children of `el`)
    let mut anchor = top_level_of(tx, el, owner);
    for (i, piece) in pieces.iter().enumerate().skip(1) {
        let br = tx.create_element("tbreak")?;
        tx.insert(br, el, Pos::After(anchor))?;
        let mut text = piece.to_string();
        if i + 1 == pieces.len() {
            text.push_str(&tail_from_owner);
        }
        let t = tx.create_text(&text)?;
        tx.insert(t, el, Pos::After(br))?;
        anchor = t;
    }
    Ok(())
}

/// Convert a PLAIN box to paragraph form: its existing inline content is
/// wrapped in a first `<x:p>` — MOVES, so styled runs survive the
/// conversion. Returns the paragraph.
fn paragraphize(tx: &mut Txn, tbox: NodeId) -> Result<NodeId, EditError> {
    let p0 = tx.create_element("x:p")?;
    tx.insert(p0, tbox, Pos::First)?;
    let inline: Vec<NodeId> = tx
        .dom()
        .children(tbox)
        .into_iter()
        .filter(|c| *c != p0)
        .collect();
    for n in inline {
        tx.move_node(n, p0, Pos::Last)?;
    }
    Ok(p0)
}

pub fn reconcile_paragraphs(tx: &mut Txn, tbox: NodeId, text: &str) -> Result<(), EditError> {
    let mut paras: Vec<NodeId> = block_leaves(tx.dom(), tbox);
    let lines: Vec<&str> = text.split('\n').collect();

    if paras.is_empty() {
        if lines.len() <= 1 {
            // plain box stays plain: the ordinary styled-run splice, with
            // '\u{0B}' boundaries reconciling onto <tbreak/> children
            return reconcile_line(tx, tbox, text);
        }
        // first newline converts the box (paragraphize)
        paras = vec![paragraphize(tx, tbox)?];
    }

    // line-list diff: untouched leading/trailing paragraphs anchor the change,
    // so an Enter-split truncates ITS paragraph and inserts after it, instead
    // of shifting every following paragraph's text by one position
    let ptexts: Vec<String> = paras.iter().map(|p| text_content(tx.dom(), *p)).collect();
    let (n, m) = (paras.len(), lines.len());
    let mut lead = 0;
    while lead < n.min(m) && ptexts[lead] == lines[lead] {
        lead += 1;
    }
    let mut trail = 0;
    while trail < (n - lead).min(m - lead) && ptexts[n - 1 - trail] == lines[m - 1 - trail] {
        trail += 1;
    }
    let mp = &paras[lead..n - trail];
    let ml = &lines[lead..m - trail];

    let k = mp.len().min(ml.len());
    for j in 0..k {
        ensure_text(tx, mp[j])?;
        reconcile_line(tx, mp[j], ml[j])?;
    }
    if ml.len() > mp.len() {
        let mut anchor: Option<NodeId> = mp
            .last()
            .copied()
            .or_else(|| (lead > 0).then(|| paras[lead - 1]));
        for line in &ml[mp.len()..] {
            // the new leaf copies the KIND and the attributes of the one it
            // follows — Enter after an item continues the list, Enter after
            // a paragraph makes a paragraph (the Slides convention)
            let attrs: Vec<(String, String)> = match anchor {
                Some(a) => tx
                    .dom()
                    .attrs_of(a)
                    .iter()
                    .map(|(name, value)| {
                        let rendered = match &name.prefix {
                            Some(p) => format!("{p}:{}", name.local),
                            None => name.local.clone(),
                        };
                        (rendered, value.clone())
                    })
                    .collect(),
                None => Vec::new(),
            };
            let item = anchor.is_some_and(|a| named(tx.dom(), a, "li"));
            let p = tx.create_element(if item { "x:li" } else { "x:p" })?;
            match anchor {
                // after an item: inside its list; after a paragraph: in the box
                Some(a) => {
                    let parent = tx.dom().parent_of(a).unwrap_or(tbox);
                    tx.insert(p, parent, Pos::After(a))?
                }
                None => tx.insert(p, tbox, Pos::First)?,
            }
            for (name, value) in &attrs {
                tx.set_attr(p, name, Some(value))?;
            }
            let t = tx.create_text("")?;
            tx.insert(t, p, Pos::First)?;
            reconcile_line(tx, p, line)?; // '\u{0B}' in the new line becomes <tbreak/>s
            anchor = Some(p);
        }
    } else {
        for p in &mp[ml.len()..] {
            // a list emptied by the removal goes with its last item
            let parent = tx.dom().parent_of(*p);
            tx.remove(*p)?;
            if let Some(l) = parent.filter(|l| named(tx.dom(), *l, "list")) {
                if !tx
                    .dom()
                    .children(l)
                    .into_iter()
                    .any(|c| named(tx.dom(), c, "li"))
                {
                    tx.remove(l)?;
                }
            }
        }
    }
    Ok(())
}

/// Bullets ON for the leaf at `index` (docs/Text.md §4, the toggle): a
/// paragraph joins the list its neighbour above belongs to, else the one
/// below, else becomes a new one-item `<x:list>` in its place — its inline
/// content MOVED into the item, runs intact. An item already: no-op. Returns
/// the item.
pub fn listify_leaf(tx: &mut Txn, tbox: NodeId, index: usize) -> Result<NodeId, EditError> {
    let leaves = block_leaves(tx.dom(), tbox);
    let Some(&leaf) = leaves.get(index) else {
        return Err(EditError::NotAnElement(tbox));
    };
    if named(tx.dom(), leaf, "li") {
        return Ok(leaf);
    }
    let list_of = |tx: &Txn, n: NodeId| {
        tx.dom()
            .parent_of(n)
            .filter(|l| named(tx.dom(), *l, "list"))
    };
    let above = index
        .checked_sub(1)
        .and_then(|i| leaves.get(i).copied())
        .and_then(|n| list_of(tx, n));
    let below = leaves.get(index + 1).copied().and_then(|n| list_of(tx, n));
    let li = tx.create_element("x:li")?;
    if let Some(l) = above {
        tx.insert(li, l, Pos::Last)?;
    } else if let Some(l) = below {
        tx.insert(li, l, Pos::First)?;
    } else {
        let list = tx.create_element("x:list")?;
        tx.set_attr(list, "list", Some("bullet"))?;
        tx.insert(list, tbox, Pos::After(leaf))?;
        tx.insert(li, list, Pos::First)?;
    }
    for c in tx.dom().children(leaf) {
        tx.move_node(c, li, Pos::Last)?;
    }
    tx.remove(leaf)?;
    Ok(li)
}

/// Bullets OFF for the leaf at `index`: an item becomes a `<x:p>` in the box
/// right after its list, the items after it moving to a new list of the same
/// attributes behind the paragraph (the list splits around it); a list left
/// empty goes. A paragraph already: no-op. Returns the paragraph.
pub fn unlistify_leaf(tx: &mut Txn, tbox: NodeId, index: usize) -> Result<NodeId, EditError> {
    let leaves = block_leaves(tx.dom(), tbox);
    let Some(&leaf) = leaves.get(index) else {
        return Err(EditError::NotAnElement(tbox));
    };
    if !named(tx.dom(), leaf, "li") {
        return Ok(leaf);
    }
    let list = tx
        .dom()
        .parent_of(leaf)
        .ok_or(EditError::NotAnElement(leaf))?;
    let items: Vec<NodeId> = tx
        .dom()
        .children(list)
        .into_iter()
        .filter(|i| named(tx.dom(), *i, "li"))
        .collect();
    let at = items.iter().position(|i| *i == leaf).unwrap_or(0);
    let p = tx.create_element("x:p")?;
    tx.insert(p, tbox, Pos::After(list))?;
    for c in tx.dom().children(leaf) {
        tx.move_node(c, p, Pos::Last)?;
    }
    tx.remove(leaf)?;
    let rest: Vec<NodeId> = items[at + 1..].to_vec();
    if !rest.is_empty() {
        let tail = tx.create_element("x:list")?;
        let attrs: Vec<(String, String)> = tx
            .dom()
            .attrs_of(list)
            .iter()
            .map(|(name, value)| {
                let rendered = match &name.prefix {
                    Some(px) => format!("{px}:{}", name.local),
                    None => name.local.clone(),
                };
                (rendered, value.clone())
            })
            .collect();
        tx.insert(tail, tbox, Pos::After(p))?;
        for (name, value) in &attrs {
            tx.set_attr(tail, name, Some(value))?;
        }
        for i in rest {
            tx.move_node(i, tail, Pos::Last)?;
        }
    }
    if !tx
        .dom()
        .children(list)
        .into_iter()
        .any(|c| named(tx.dom(), c, "li"))
    {
        tx.remove(list)?;
    }
    Ok(p)
}

/// An unprefixed attribute's value.
fn attr(dom: &xsvg_dom::Dom, id: NodeId, local: &str) -> Option<String> {
    dom.attrs_of(id)
        .iter()
        .find(|(n, _)| n.prefix.is_none() && n.local == local)
        .map(|(_, v)| v.clone())
}

/// A list's marker kind (Specification §6.14: `bullet` by default).
fn list_kind(dom: &xsvg_dom::Dom, list: NodeId) -> String {
    attr(dom, list, "list").unwrap_or_else(|| "bullet".into())
}

/// The toolbar's list verb (docs/Text.md §4): lines `from..=to` of the box's
/// value become items of a `kind` list (`bullet` / `number`), or with no
/// kind paragraphs again — one transaction. A plain box is paragraphized
/// first. A paragraph joins the list beside it when that list is of the
/// kind, else becomes a new list in its place; an item of another kind is
/// re-marked (its own `list`, the list's when every item agrees, §6.14's
/// per-item override). Out-of-range lines are clamped.
pub fn set_list_leaves(
    tx: &mut Txn,
    tbox: NodeId,
    from: usize,
    to: usize,
    kind: Option<&str>,
) -> Result<(), EditError> {
    if block_leaves(tx.dom(), tbox).is_empty() {
        paragraphize(tx, tbox)?;
    }
    let count = block_leaves(tx.dom(), tbox).len();
    let (from, to) = (from.min(count - 1), to.min(count - 1));
    let Some(kind) = kind else {
        // a leaf keeps its index through unlistify: one line in, one line out
        for i in from..=to {
            unlistify_leaf(tx, tbox, i)?;
        }
        return Ok(());
    };
    let mut touched: Vec<NodeId> = Vec::new();
    for i in from..=to {
        let leaves = block_leaves(tx.dom(), tbox);
        let leaf = leaves[i];
        if named(tx.dom(), leaf, "li") {
            tx.set_attr(leaf, "list", Some(kind))?;
            // a forced `marker` (Specification §6.14) overrides the list
            // cycle and would keep its bullets under the new kind: it goes,
            // on the item and on its list
            tx.set_attr(leaf, "marker", None)?;
            if let Some(l) = tx.dom().parent_of(leaf) {
                tx.set_attr(l, "marker", None)?;
                touched.push(l);
            }
            continue;
        }
        let list_of = |tx: &Txn, n: NodeId| {
            tx.dom()
                .parent_of(n)
                .filter(|l| named(tx.dom(), *l, "list") && list_kind(tx.dom(), *l) == kind)
        };
        let above = i
            .checked_sub(1)
            .and_then(|j| leaves.get(j).copied())
            .and_then(|n| list_of(tx, n));
        let below = leaves.get(i + 1).copied().and_then(|n| list_of(tx, n));
        let li = tx.create_element("x:li")?;
        let list = if let Some(l) = above {
            tx.insert(li, l, Pos::Last)?;
            l
        } else if let Some(l) = below {
            tx.insert(li, l, Pos::First)?;
            l
        } else {
            let list = tx.create_element("x:list")?;
            tx.set_attr(list, "list", Some(kind))?;
            tx.insert(list, tbox, Pos::After(leaf))?;
            tx.insert(li, list, Pos::First)?;
            list
        };
        for c in tx.dom().children(leaf) {
            tx.move_node(c, li, Pos::Last)?;
        }
        tx.remove(leaf)?;
        touched.push(list);
    }
    // the per-item overrides fold into the list where every item agrees,
    // and go where they say what the list already does
    touched.dedup();
    for list in touched {
        if tx.dom().parent_of(list).is_none() {
            continue;
        }
        let items: Vec<NodeId> = tx
            .dom()
            .children(list)
            .into_iter()
            .filter(|i| named(tx.dom(), *i, "li"))
            .collect();
        let base = list_kind(tx.dom(), list);
        let kinds: Vec<String> = items
            .iter()
            .map(|i| attr(tx.dom(), *i, "list").unwrap_or_else(|| base.clone()))
            .collect();
        if let Some(first) = kinds.first().filter(|k| kinds.iter().all(|x| x == *k)) {
            if *first != base {
                tx.set_attr(list, "list", Some(first))?;
            }
            for i in &items {
                if attr(tx.dom(), *i, "list").is_some() {
                    tx.set_attr(*i, "list", None)?;
                }
            }
        } else {
            for i in &items {
                if attr(tx.dom(), *i, "list").as_deref() == Some(base.as_str()) {
                    tx.set_attr(*i, "list", None)?;
                }
            }
        }
    }
    Ok(())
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
    fn lists_in_a_box_are_lines_too_and_enter_continues_the_list() {
        let (mut dom, mut clock, tbox) = setup(
            r#"<x:textbox><x:p>head</x:p><x:list list="bullet"><x:li>one</x:li><x:li>two</x:li></x:list><x:p>tail</x:p></x:textbox>"#,
        );
        // the value is four lines; editing "two" lands in its item
        Txn::execute(&mut dom, &mut clock, |tx| {
            reconcile_paragraphs(tx, tbox, "head\none\ntwo!\ntail")
        })
        .unwrap();
        assert!(xml(&dom).contains("<x:li>two!</x:li>"), "{}", xml(&dom));
        // Enter after "two!" makes a third ITEM in the list, not a paragraph
        Txn::execute(&mut dom, &mut clock, |tx| {
            reconcile_paragraphs(tx, tbox, "head\none\ntwo!\nthree\ntail")
        })
        .unwrap();
        assert!(
            xml(&dom).contains("<x:li>two!</x:li><x:li>three</x:li></x:list><x:p>tail</x:p>"),
            "{}",
            xml(&dom)
        );
        // deleting every item takes the list with it
        Txn::execute(&mut dom, &mut clock, |tx| {
            reconcile_paragraphs(tx, tbox, "head\ntail")
        })
        .unwrap();
        assert_eq!(xml(&dom).matches("<x:list").count(), 0, "{}", xml(&dom));
    }

    #[test]
    fn listify_and_unlistify_toggle_a_leaf() {
        let (mut dom, mut clock, tbox) = setup(
            r#"<x:textbox><x:p>a</x:p><x:p>b <tspan font-weight="700">bold</tspan></x:p><x:p>c</x:p></x:textbox>"#,
        );
        // bullets on the middle paragraph: a new one-item list in its place, runs intact
        Txn::execute(&mut dom, &mut clock, |tx| listify_leaf(tx, tbox, 1)).unwrap();
        assert!(
            xml(&dom).contains(r#"<x:p>a</x:p><x:list list="bullet"><x:li>b <tspan font-weight="700">bold</tspan></x:li></x:list><x:p>c</x:p>"#),
            "{}",
            xml(&dom)
        );
        // bullets on the paragraph below: it joins the list above
        Txn::execute(&mut dom, &mut clock, |tx| listify_leaf(tx, tbox, 2)).unwrap();
        assert!(
            xml(&dom).contains("</x:li><x:li>c</x:li></x:list>"),
            "{}",
            xml(&dom)
        );
        // bullets off the first item: a paragraph after the list, the rest in a new list behind it
        Txn::execute(&mut dom, &mut clock, |tx| unlistify_leaf(tx, tbox, 1)).unwrap();
        assert!(
            xml(&dom).contains(r#"<x:p>a</x:p><x:p>b <tspan font-weight="700">bold</tspan></x:p><x:list list="bullet"><x:li>c</x:li></x:list>"#),
            "{}",
            xml(&dom)
        );
    }

    #[test]
    fn set_list_marks_a_range_in_one_go() {
        // a plain box is paragraphized first
        let (mut dom, mut clock, tbox) = setup(r#"<x:textbox>solo</x:textbox>"#);
        Txn::execute(&mut dom, &mut clock, |tx| {
            set_list_leaves(tx, tbox, 0, 0, Some("number"))
        })
        .unwrap();
        assert!(
            xml(&dom).contains(r#"<x:list list="number"><x:li>solo</x:li></x:list>"#),
            "{}",
            xml(&dom)
        );

        let (mut dom, mut clock, tbox) = setup(
            r#"<x:textbox><x:p>a</x:p><x:p>b</x:p><x:list list="bullet"><x:li>c</x:li></x:list><x:p>d</x:p></x:textbox>"#,
        );
        // two paragraphs numbered: one new list, not joining the bullets below
        Txn::execute(&mut dom, &mut clock, |tx| {
            set_list_leaves(tx, tbox, 0, 1, Some("number"))
        })
        .unwrap();
        assert!(
            xml(&dom).contains(r#"<x:list list="number"><x:li>a</x:li><x:li>b</x:li></x:list><x:list list="bullet"><x:li>c</x:li></x:list>"#),
            "{}",
            xml(&dom)
        );
        // the bullet item re-marked alone: the whole list agrees, so the list says it
        Txn::execute(&mut dom, &mut clock, |tx| {
            set_list_leaves(tx, tbox, 2, 2, Some("number"))
        })
        .unwrap();
        assert!(
            xml(&dom).contains(r#"<x:list list="number"><x:li>c</x:li></x:list>"#),
            "{}",
            xml(&dom)
        );
        // off for a range: paragraphs again
        Txn::execute(&mut dom, &mut clock, |tx| {
            set_list_leaves(tx, tbox, 0, 1, None)
        })
        .unwrap();
        assert!(
            xml(&dom).contains("<x:p>a</x:p><x:p>b</x:p>"),
            "{}",
            xml(&dom)
        );
    }

    #[test]
    fn plain_single_line_stays_plain() {
        let (mut dom, mut clock, tbox) = setup(r#"<x:textbox>hello</x:textbox>"#);
        Txn::execute(&mut dom, &mut clock, |tx| {
            reconcile_paragraphs(tx, tbox, "hellos")
        })
        .unwrap();
        let out = xml(&dom);
        assert!(out.contains(">hellos<") && !out.contains("<x:p"), "{out}");
    }

    #[test]
    fn first_newline_converts_wrapping_styled_runs() {
        let (mut dom, mut clock, tbox) =
            setup(r#"<x:textbox>Mix <tspan font-weight="800">bold</tspan> tail</x:textbox>"#);
        Txn::execute(&mut dom, &mut clock, |tx| {
            reconcile_paragraphs(tx, tbox, "Mix bold tail\nnew para")
        })
        .unwrap();
        let out = xml(&dom);
        assert!(
            out.contains(r#"<x:p>Mix <tspan font-weight="800">bold</tspan> tail</x:p>"#),
            "inline content MOVED into p0, runs intact: {out}"
        );
        assert!(out.contains("<x:p>new para</x:p>"), "{out}");
    }

    #[test]
    fn enter_split_keeps_the_split_paragraphs_attrs_and_following_paras_untouched() {
        let (mut dom, mut clock, tbox) = setup(
            r##"<x:textbox><x:p>alpha</x:p><x:p align="center" fill="#f00">beta gamma</x:p><x:p>omega</x:p></x:textbox>"##,
        );
        Txn::execute(&mut dom, &mut clock, |tx| {
            reconcile_paragraphs(tx, tbox, "alpha\nbeta\n gamma\nomega")
        })
        .unwrap();
        let out = xml(&dom);
        assert!(
            out.contains(r##"<x:p align="center" fill="#f00">beta</x:p><x:p align="center" fill="#f00"> gamma</x:p>"##),
            "split truncates ITS para and the new one copies its attrs: {out}"
        );
        assert!(
            out.contains("<x:p>omega</x:p>"),
            "trailing para untouched: {out}"
        );
    }

    #[test]
    fn merge_removes_the_absorbed_paragraph_keeping_the_first() {
        let (mut dom, mut clock, tbox) = setup(
            r##"<x:textbox><x:p fill="#00f">one</x:p><x:p fill="#f00">two</x:p><x:p>three</x:p></x:textbox>"##,
        );
        Txn::execute(&mut dom, &mut clock, |tx| {
            reconcile_paragraphs(tx, tbox, "onetwo\nthree")
        })
        .unwrap();
        let out = xml(&dom);
        assert!(
            out.contains(r##"<x:p fill="#00f">onetwo</x:p><x:p>three</x:p>"##)
                && !out.contains(r##"#f00"##),
            "merge keeps the first paragraph's styling: {out}"
        );
    }

    #[test]
    fn shift_enter_inserts_a_tbreak_at_the_caret() {
        // plain box: "alpha beta" + \u{0B} at 5 → <tbreak/> splits the text node,
        // the tail continuing as plain text after it
        let (mut dom, mut clock, tbox) = setup(r#"<x:textbox>alpha beta</x:textbox>"#);
        Txn::execute(&mut dom, &mut clock, |tx| {
            reconcile_paragraphs(tx, tbox, "alpha\u{0B} beta")
        })
        .unwrap();
        let out = xml(&dom);
        assert!(out.contains("alpha<tbreak/> beta"), "{out}");
        // and inside an <x:p>, via the same paragraph commit
        let (mut dom, mut clock, tbox) =
            setup(r#"<x:textbox><x:p>one two</x:p><x:p>three</x:p></x:textbox>"#);
        Txn::execute(&mut dom, &mut clock, |tx| {
            reconcile_paragraphs(tx, tbox, "one\u{0B} two\nthree")
        })
        .unwrap();
        let out = xml(&dom);
        assert!(
            out.contains("<x:p>one<tbreak/> two</x:p><x:p>three</x:p>"),
            "{out}"
        );
    }

    #[test]
    fn deleting_the_v_removes_its_tbreak_and_splices_join() {
        let (mut dom, mut clock, tbox) = setup(r#"<x:textbox>alpha<tbreak/>beta</x:textbox>"#);
        Txn::execute(&mut dom, &mut clock, |tx| {
            reconcile_paragraphs(tx, tbox, "alphabeta")
        })
        .unwrap();
        let out = xml(&dom);
        assert!(
            !out.contains("tbreak") && out.contains(">alphabeta<"),
            "{out}"
        );
    }

    #[test]
    fn breaks_outside_the_changed_window_are_untouched() {
        // editing after the break splices only the tail text node
        let (mut dom, mut clock, tbox) = setup(r#"<x:textbox>keep<tbreak/>tail</x:textbox>"#);
        Txn::execute(&mut dom, &mut clock, |tx| {
            reconcile_paragraphs(tx, tbox, "keep\u{0B}tails")
        })
        .unwrap();
        let out = xml(&dom);
        assert!(out.contains("keep<tbreak/>tails"), "{out}");
    }

    #[test]
    fn shift_enter_inside_a_styled_run_splits_with_a_plain_tail() {
        // the run keeps its head; the tail after the break continues PLAIN
        // (the split convention — run structure verbs are a later arc)
        let (mut dom, mut clock, tbox) =
            setup(r#"<x:textbox>a <tspan font-weight="800">boldtail</tspan></x:textbox>"#);
        Txn::execute(&mut dom, &mut clock, |tx| {
            reconcile_paragraphs(tx, tbox, "a bold\u{0B}tail")
        })
        .unwrap();
        let out = xml(&dom);
        assert!(
            out.contains(r#"<tspan font-weight="800">bold</tspan><tbreak/>tail"#),
            "{out}"
        );
    }

    #[test]
    fn typing_on_a_blank_forced_line_lands_between_its_breaks() {
        let (mut dom, mut clock, tbox) = setup(r#"<x:textbox>a<tbreak/><tbreak/>b</x:textbox>"#);
        Txn::execute(&mut dom, &mut clock, |tx| {
            reconcile_paragraphs(tx, tbox, "a\u{0B}mid\u{0B}b")
        })
        .unwrap();
        let out = xml(&dom);
        assert!(out.contains("a<tbreak/>mid<tbreak/>b"), "{out}");
    }

    #[test]
    fn empty_lines_and_empty_source_paragraphs_survive() {
        let (mut dom, mut clock, tbox) = setup(r#"<x:textbox><x:p>a</x:p><x:p></x:p></x:textbox>"#);
        Txn::execute(&mut dom, &mut clock, |tx| {
            reconcile_paragraphs(tx, tbox, "a\nfilled\n")
        })
        .unwrap();
        let out = xml(&dom);
        assert!(
            out.contains("<x:p>filled</x:p><x:p/>"),
            "middle para filled; the source-empty para matched the trailing empty line: {out}"
        );
    }
}
