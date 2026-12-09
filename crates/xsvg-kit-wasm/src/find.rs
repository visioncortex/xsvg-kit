//! Find & replace over the document's text (docs/Text.md §4). The read side
//! enumerates the document's TEXT TARGETS — the elements chrome edits as one
//! caret stream — and searches each target's editable value; the write side
//! replaces a range of that value through the same reconcile every typing
//! commit uses, so runs and breaks around the match survive.
//!
//! A text target is found top-down: an element is one when it is a paragraph
//! box (an `x:textbox` with `x:p` children — its value joins them) or owns a
//! direct text node with non-whitespace content; a target's subtree is not
//! searched further (a `<tspan>` run or an `<x:p>` inside it belongs to it).
//! Whitespace-only text between elements never makes a container a target.

use crate::paragraphs::{ensure_text, reconcile_line, reconcile_paragraphs};
use crate::runs::editable_value;
use xsvg_dom::{Dom, NodeId, DOC_NODE};
use xsvg_edit::{EditError, Txn};

fn local_name(dom: &Dom, id: NodeId) -> Option<String> {
    dom.name_of(id).map(|n| n.local)
}

fn is_paragraph_box(dom: &Dom, id: NodeId) -> bool {
    local_name(dom, id).as_deref() == Some("textbox")
        && dom
            .children(id)
            .iter()
            .any(|c| local_name(dom, *c).as_deref() == Some("p"))
}

fn owns_text(dom: &Dom, id: NodeId) -> bool {
    dom.children(id)
        .iter()
        .any(|c| dom.is_text(*c) && dom.text_of(*c).is_some_and(|t| !t.trim().is_empty()))
}

/// Every text target under `root` in document order.
pub fn text_targets(dom: &Dom, root: NodeId) -> Vec<NodeId> {
    let mut out = Vec::new();
    let mut stack = vec![root];
    while let Some(id) = stack.pop() {
        if !dom.is_element(id) {
            continue;
        }
        if is_paragraph_box(dom, id) || owns_text(dom, id) {
            out.push(id);
            continue;
        }
        let kids = dom.children(id);
        stack.extend(kids.into_iter().rev());
    }
    out
}

/// The document's text targets (from the root element).
pub fn document_targets(dom: &Dom) -> Vec<NodeId> {
    dom.children(DOC_NODE)
        .into_iter()
        .find(|c| dom.is_element(*c))
        .map(|root| text_targets(dom, root))
        .unwrap_or_default()
}

/// A text target as a search index keeps it (docs/Queries.md §2.1
/// `textTargets`): its editable value, the OBJECT chrome selects for it
/// (the nearest ancestor-or-self whose name is one of `objects`: a list for
/// its items, a table for its cells) and the artboard it lies on (the
/// nearest enclosing element with `x:artboard` below the root, with that
/// name).
#[derive(Debug, PartialEq)]
pub struct TargetInfo {
    pub node: NodeId,
    pub value: String,
    pub object: NodeId,
    pub artboard: Option<(NodeId, String)>,
}

fn rendered_name(dom: &Dom, id: NodeId) -> Option<String> {
    dom.name_of(id).map(|n| match n.prefix {
        Some(p) => format!("{p}:{}", n.local),
        None => n.local,
    })
}

/// Every text target that lies in one of `objects` (names as `nodeInfo`
/// renders them, `"x:textbox"`), in document order, with its value, object
/// and artboard. Targets in no such object (a `<title>`, a `<style>`) are
/// left out.
pub fn target_infos(dom: &Dom, objects: &[String]) -> Vec<TargetInfo> {
    let root = dom
        .children(DOC_NODE)
        .into_iter()
        .find(|c| dom.is_element(*c));
    let artboard_attr = xsvg_dom::RawName::prefixed("x", "artboard");
    document_targets(dom)
        .into_iter()
        .filter_map(|node| {
            let mut object = None;
            let mut artboard = None;
            let mut at = Some(node);
            while let Some(id) = at.filter(|id| Some(*id) != root && dom.is_element(*id)) {
                if object.is_none() && rendered_name(dom, id).is_some_and(|n| objects.contains(&n))
                {
                    object = Some(id);
                }
                if let Some(name) = dom.attr(id, &artboard_attr) {
                    artboard = Some((id, name.to_owned()));
                    break;
                }
                at = dom.parent_of(id);
            }
            Some(TargetInfo {
                node,
                value: crate::runs::editable_value(dom, node),
                object: object?,
                artboard,
            })
        })
        .collect()
}

fn is_word_char(c: char) -> bool {
    c.is_alphanumeric() || c == '_'
}

/// Every match of `query` in the document's targets, in document order, as
/// `(node, start, end)` BYTE offsets into the node's editable value. Matches
/// never overlap; the empty query matches nothing. Case-insensitive search
/// folds both sides with `to_lowercase` (so a fold that changes byte length
/// still maps back exactly through the folded value's char boundaries).
pub fn find_text(
    dom: &Dom,
    query: &str,
    case_sensitive: bool,
    whole_word: bool,
) -> Vec<(NodeId, usize, usize)> {
    if query.is_empty() {
        return Vec::new();
    }
    let mut hits = Vec::new();
    for node in document_targets(dom) {
        let value = editable_value(dom, node);
        for (s, e) in matches_in(&value, query, case_sensitive, whole_word) {
            hits.push((node, s, e));
        }
    }
    hits
}

/// Non-overlapping matches of `query` in `value` as byte ranges of `value`.
pub fn matches_in(
    value: &str,
    query: &str,
    case_sensitive: bool,
    whole_word: bool,
) -> Vec<(usize, usize)> {
    let mut out = Vec::new();
    if query.is_empty() {
        return out;
    }
    // per-char folding keeps a map from folded byte offsets back to the
    // original's, so a length-changing fold (ß → ss) still lands exactly
    let (hay, map): (String, Vec<usize>) = if case_sensitive {
        (
            value.to_string(),
            value.char_indices().map(|(b, _)| b).collect(),
        )
    } else {
        let mut h = String::new();
        let mut m = Vec::new();
        for (b, c) in value.char_indices() {
            for lc in c.to_lowercase() {
                m.push(b);
                h.push(lc);
            }
        }
        (h, m)
    };
    let needle = if case_sensitive {
        query.to_string()
    } else {
        query.to_lowercase()
    };
    // folded offset → original byte offset (the end maps to the char AFTER)
    let orig = |folded: usize| -> usize {
        // `map` is indexed by folded CHAR ordinal; translate byte → ordinal
        let ord = hay[..folded].chars().count();
        map.get(ord).copied().unwrap_or(value.len())
    };
    let mut from = 0usize;
    while from <= hay.len() {
        let Some(rel) = hay[from..].find(&needle) else {
            break;
        };
        let fs = from + rel;
        let fe = fs + needle.len();
        let (s, e) = (orig(fs), orig(fe));
        let word_ok = !whole_word || {
            let before = value[..s]
                .chars()
                .next_back()
                .is_none_or(|c| !is_word_char(c));
            let after = value[e..].chars().next().is_none_or(|c| !is_word_char(c));
            before && after
        };
        if word_ok {
            out.push((s, e));
            from = fe;
        } else {
            // step one folded char past the failed start
            from = fs + hay[fs..].chars().next().map_or(1, char::len_utf8);
        }
    }
    out
}

/// Replace `[start, end)` BYTE offsets of `node`'s editable value with
/// `text`, through the reconcile every typing commit uses: a paragraph box
/// goes through the paragraph reconcile (a `\n` in `text` opens a
/// paragraph), anything else through the line reconcile (`\v` ↔
/// `<tbreak/>`). Runs around the range survive; the run owning the range
/// takes the replacement (the splice convention).
pub fn replace_text_range(
    tx: &mut Txn,
    node: NodeId,
    start: usize,
    end: usize,
    text: &str,
) -> Result<(), EditError> {
    let value = editable_value(tx.dom(), node);
    if start > end || !value.is_char_boundary(start) || !value.is_char_boundary(end) {
        return Err(EditError::BadSplice {
            node,
            at: start as u32,
            remove: end.saturating_sub(start) as u32,
            len: value.len(),
        });
    }
    let new = format!("{}{text}{}", &value[..start], &value[end..]);
    if local_name(tx.dom(), node).as_deref() == Some("textbox") {
        reconcile_paragraphs(tx, node, &new)
    } else {
        ensure_text(tx, node)?;
        reconcile_line(tx, node, &new)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use xsvg_dom::{serialize, WhitespaceMode};
    use xsvg_edit::{import_xml, SiteClock};

    const NS: &str =
        r#"xmlns="http://www.w3.org/2000/svg" xmlns:x="https://xsvg.visioncortex.org""#;

    fn setup(body: &str) -> (xsvg_dom::Dom, SiteClock) {
        let mut clock = SiteClock::new(7);
        let (dom, _) = import_xml(&format!("<svg {NS}>\n  {body}\n</svg>"), &mut clock).unwrap();
        (dom, clock)
    }

    fn xml(dom: &xsvg_dom::Dom) -> String {
        serialize(dom, WhitespaceMode::Verbatim).text
    }

    fn names(dom: &Dom, ids: &[NodeId]) -> Vec<String> {
        ids.iter().map(|i| local_name(dom, *i).unwrap()).collect()
    }

    #[test]
    fn targets_are_the_caret_streams_not_their_runs() {
        let (dom, _) = setup(
            r#"<g><x:textbox><x:p>one <tspan font-weight="700">two</tspan></x:p><x:p>three</x:p></x:textbox>
  <x:list> <x:li>alpha <tspan>beta</tspan></x:li> <x:li></x:li> </x:list>
  <text>label</text><rect/></g>"#,
        );
        let t = document_targets(&dom);
        assert_eq!(
            names(&dom, &t),
            ["textbox", "li", "text"],
            "{:?}",
            names(&dom, &t)
        );
    }

    #[test]
    fn target_infos_name_the_object_and_the_artboard() {
        let (dom, _) = setup(
            r#"<title>Deck</title><g x:artboard="Cover"><x:textbox><x:p>Hello</x:p><x:p>world</x:p></x:textbox>
  <g><x:list><x:li>one</x:li><x:li>two</x:li></x:list></g></g>
  <text>loose</text>"#,
        );
        let objects = ["x:textbox", "x:list", "text"].map(String::from);
        let infos = target_infos(&dom, &objects);
        let read: Vec<_> = infos
            .iter()
            .map(|t| {
                (
                    t.value.clone(),
                    local_name(&dom, t.object).unwrap(),
                    t.artboard.as_ref().map(|(_, n)| n.clone()),
                )
            })
            .collect();
        let cover = Some("Cover".to_owned());
        assert_eq!(
            read,
            [
                (
                    "Hello\nworld".to_owned(),
                    "textbox".to_owned(),
                    cover.clone()
                ),
                ("one".to_owned(), "list".to_owned(), cover.clone()),
                ("two".to_owned(), "list".to_owned(), cover),
                ("loose".to_owned(), "text".to_owned(), None),
            ],
            "the title is no object; items select their list"
        );
        assert_eq!(infos[1].object, infos[2].object);
        assert_eq!(
            infos[0].node, infos[0].object,
            "a paragraph box is its own object"
        );
        assert_ne!(infos[1].node, infos[1].object, "an item is not");
    }

    #[test]
    fn find_is_case_insensitive_by_default_and_reports_value_offsets() {
        let (dom, _) = setup(
            r#"<x:textbox><x:p>Alpha beta</x:p><x:p>ALPHA</x:p></x:textbox><x:list><x:li>alphabet</x:li></x:list>"#,
        );
        let hits = find_text(&dom, "alpha", false, false);
        let offs: Vec<(usize, usize)> = hits.iter().map(|h| (h.1, h.2)).collect();
        // value "Alpha beta\nALPHA": 0..5 and 11..16; then "alphabet" 0..5
        assert_eq!(offs, [(0, 5), (11, 16), (0, 5)], "{offs:?}");
        assert_eq!(
            find_text(&dom, "alpha", true, false).len(),
            1,
            "case-sensitive: only the item"
        );
        assert_eq!(
            find_text(&dom, "alpha", false, true).len(),
            2,
            "whole word drops 'alphabet'"
        );
        assert!(find_text(&dom, "", false, false).is_empty());
    }

    #[test]
    fn matches_never_overlap_and_folding_maps_back_exactly() {
        assert_eq!(matches_in("aaaa", "aa", true, false), [(0, 2), (2, 4)]);
        // 'İ' lowercases to two chars: offsets still land on the original bytes
        let v = "xİx straße";
        let hits = matches_in(v, "i̇x", false, false);
        assert_eq!(hits, [(1, 4)], "{hits:?}");
        assert_eq!(
            matches_in(v, "STRASSE", false, false).len(),
            0,
            "ß folds to ß, not ss (lowercase)"
        );
    }

    #[test]
    fn replace_keeps_the_runs_around_the_match() {
        let (mut dom, mut clock) = setup(
            r#"<x:textbox><x:p>keep <tspan font-weight="700">old</tspan> tail</x:p><x:p>old two</x:p></x:textbox>"#,
        );
        let tbox = document_targets(&dom)[0];
        let hits = find_text(&dom, "old", true, false);
        assert_eq!(hits.len(), 2);
        // replace in reverse so earlier offsets stay valid
        for (node, s, e) in hits.into_iter().rev() {
            Txn::execute(&mut dom, &mut clock, |tx| {
                replace_text_range(tx, node, s, e, "new")
            })
            .unwrap();
        }
        let out = xml(&dom);
        assert!(
            out.contains(
                r#"<x:p>keep <tspan font-weight="700">new</tspan> tail</x:p><x:p>new two</x:p>"#
            ),
            "{out}"
        );
        assert_eq!(tbox, document_targets(&dom)[0]);
    }

    #[test]
    fn replace_offsets_out_of_range_are_typed_errors() {
        let (mut dom, mut clock) = setup(r#"<x:list><x:li>abc</x:li></x:list>"#);
        let li = document_targets(&dom)[0];
        assert!(Txn::execute(&mut dom, &mut clock, |tx| replace_text_range(
            tx, li, 2, 9, "x"
        ))
        .is_err());
        assert!(Txn::execute(&mut dom, &mut clock, |tx| replace_text_range(
            tx, li, 2, 1, "x"
        ))
        .is_err());
        assert!(xml(&dom).contains("<x:li>abc</x:li>"));
    }
}
