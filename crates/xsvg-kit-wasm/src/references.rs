//! Authored fragment targets and their users, published together for one DOM epoch.
use serde::Serialize;
use std::collections::{BTreeSet, HashMap, HashSet};
use xsvg_dom::{Attr, Dom, NodeId, NodeKind, QName, RawName};

#[derive(Default)]
pub(super) struct SourceReferences {
    pub(super) targets: HashMap<String, NodeId>,
    users: HashMap<String, Vec<NodeId>>,
    ambiguous: Vec<NodeId>,
}

fn subtree(dom: &Dom, root: NodeId) -> impl Iterator<Item = NodeId> + '_ {
    let mut stack = vec![root];
    std::iter::from_fn(move || {
        let node = stack.pop()?;
        let start = stack.len();
        stack.extend(dom.child_ids(node));
        stack[start..].reverse();
        Some(node)
    })
}

fn id_attr(dom: &Dom, attr: &Attr) -> bool {
    dom.resolve_atom(attr.name.local) == "id"
        && attr
            .name
            .prefix
            .is_none_or(|p| dom.resolve_atom(p) == "xml")
}

fn svg_element(dom: &Dom, id: NodeId, name: &QName) -> bool {
    let binding = match name.prefix {
        Some(prefix) => RawName::prefixed("xmlns", dom.resolve_atom(prefix)),
        None => RawName::local("xmlns"),
    };
    let mut at = Some(id);
    while let Some(node) = at {
        if let Some(uri) = dom.attr(node, &binding) {
            return uri == "http://www.w3.org/2000/svg";
        }
        at = dom.parent_of(node);
    }
    false
}

// Yield fragment IDs inside CSS url() values, including quoted URLs. The
// boolean distinguishes same-document links from a URL with a file prefix.
fn url_fragments(value: &str, mut visit: impl FnMut(&str, bool)) {
    if !value.contains('#') {
        return;
    }
    for (open, _) in value.match_indices('(') {
        if !value
            .get(open.saturating_sub(3)..open)
            .is_some_and(|s| s.eq_ignore_ascii_case("url"))
        {
            continue;
        }
        let arg = value[open + 1..].trim_start();
        let url = match arg.as_bytes().first() {
            Some(b'\'' | b'"') => {
                let Some((url, tail)) = arg[1..].split_once(arg.as_bytes()[0] as char) else {
                    continue;
                };
                if !tail.trim_start().starts_with(')') {
                    continue;
                }
                url
            }
            _ => match arg.split_once(')') {
                Some((url, _)) => url.trim_end(),
                None => continue,
            },
        };
        if let Some((path, id)) = url.split_once('#') {
            if !id.is_empty() {
                visit(id, path.is_empty());
            }
        }
    }
}

impl SourceReferences {
    pub(super) fn build(dom: &Dom) -> Self {
        let mut index = Self::default();
        for node in subtree(dom, dom.doc_node()) {
            let Some(NodeKind::Element { name, attrs }) = dom.kind(node) else {
                continue;
            };
            let mut ambiguous = matches!(dom.resolve_atom(name.local), "style" | "script" | "link")
                && svg_element(dom, node, name);
            let mut record = |id: &str| {
                let users = index.users.entry(id.to_owned()).or_default();
                if users.last() != Some(&node) {
                    users.push(node);
                }
            };
            for attr in attrs {
                let key = dom.resolve_atom(attr.name.local);
                let value = attr.value.as_str();
                if id_attr(dom, attr) {
                    index.targets.entry(value.to_owned()).or_insert(node);
                }
                if attr.name.prefix.is_none() {
                    match key {
                        "aria-labelledby" | "aria-describedby" => {
                            value.split_whitespace().for_each(&mut record)
                        }
                        "begin" | "end" => {
                            for term in value.split(';').map(str::trim) {
                                // IDs can themselves contain a dot.
                                for (dot, _) in term.match_indices('.') {
                                    record(&term[..dot]);
                                }
                            }
                        }
                        _ => {}
                    }
                }
                if let Some(id) = value.strip_prefix('#') {
                    record(id);
                }
                url_fragments(value, |id, _| record(id));
                // CSS escapes and percent-encoded IRIs require interpretation.
                ambiguous |= value.contains('\\')
                    || (value.contains('%')
                        && (key == "href" || value.to_ascii_lowercase().contains("url("))
                        && value.as_bytes().windows(3).any(|s| {
                            s[0] == b'%' && s[1].is_ascii_hexdigit() && s[2].is_ascii_hexdigit()
                        }));
            }
            if ambiguous {
                index.ambiguous.push(node);
            }
        }
        index
    }

    pub(super) fn in_use(&self, dom: &Dom, root: NodeId, removing: &[NodeId]) -> bool {
        let outside = |user: &NodeId| {
            !dom.is_self_or_ancestor(root, *user)
                && !removing.iter().any(|r| dom.is_self_or_ancestor(*r, *user))
        };
        let mut named = false;
        for node in subtree(dom, root) {
            let Some(NodeKind::Element { attrs, .. }) = dom.kind(node) else {
                continue;
            };
            for attr in attrs.iter().filter(|a| id_attr(dom, a)) {
                named = true;
                if self
                    .users
                    .get(&attr.value)
                    .is_some_and(|users| users.iter().any(outside))
                {
                    return true;
                }
            }
        }
        named && self.ambiguous.iter().any(outside)
    }
}

#[derive(Default, Serialize)]
pub(super) struct RemovalScope {
    // (descendant defs, contains an imported mask as a direct child)
    containers: Vec<(String, bool)>,
    masks: BTreeSet<String>,
}

pub(super) fn removal_scope(dom: &Dom, roots: &[NodeId]) -> RemovalScope {
    let mut result = RemovalScope::default();
    let removing: HashSet<_> = roots.iter().copied().collect();
    let private = RawName::local("data-xsvg-private");
    for &root in roots {
        // Scan overlapping removal roots once.
        let mut parent = dom.parent_of(root);
        while parent.is_some_and(|p| !removing.contains(&p)) {
            parent = parent.and_then(|p| dom.parent_of(p));
        }
        if parent.is_some() {
            continue;
        }
        for node in subtree(dom, root) {
            let Some(NodeKind::Element { name, attrs }) = dom.kind(node) else {
                continue;
            };
            for attr in attrs {
                if attr.name.prefix.is_none()
                    && matches!(dom.resolve_atom(attr.name.local), "mask" | "style")
                {
                    url_fragments(&attr.value, |id, local| {
                        if local {
                            result.masks.insert(id.into());
                        }
                    });
                }
            }
            if !removing.contains(&node)
                && dom.resolve_atom(name.local) == "defs"
                && svg_element(dom, node, name)
            {
                let imported = dom.child_ids(node).any(|child| matches!(dom.kind(child), Some(NodeKind::Element {name, ..})
                    if dom.resolve_atom(name.local) == "mask" && svg_element(dom, child, name) && dom.attr(child, &private) != Some("mask")));
                result.containers.push((node.wire(), imported));
            }
        }
    }
    result
}
