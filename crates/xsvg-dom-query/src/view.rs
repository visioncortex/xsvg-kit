//! Per-query preorder ranks and in-scope namespaces. Payloads stay in the DOM.
use std::{cell::Cell, cmp::Ordering, collections::HashMap, rc::Rc};
use xpath_eval::{ExpandedName, Node, NodeKind as Kind};
use xsvg_dom::{Attr, Dom, NodeId, NodeKind, QName};

use crate::{QueryError, XML};

pub(crate) struct Budget(Cell<Option<usize>>);
impl Budget {
    pub fn new(units: usize) -> Self {
        Self(Cell::new(Some(units)))
    }
    pub fn spend(&self, units: usize) -> bool {
        self.0.set(self.0.get().and_then(|n| n.checked_sub(units)));
        self.0.get().is_some()
    }
}

type Namespaces<'a> = Rc<Vec<(&'a str, &'a str)>>;
struct Entry<'a> {
    id: NodeId,
    scope: Namespaces<'a>,
}

pub(crate) struct View<'a> {
    dom: &'a Dom,
    entries: Vec<Entry<'a>>,
    ranks: HashMap<NodeId, usize>,
    pub budget: Budget,
}

fn declaration<'a>(dom: &'a Dom, name: &QName) -> Option<&'a str> {
    let prefix = name.prefix.map(|p| dom.resolve_atom(p));
    let local = dom.resolve_atom(name.local);
    match (prefix, local) {
        (None, "xmlns") => Some(""),
        (Some("xmlns"), p) => Some(p),
        _ => None,
    }
}

impl<'a> View<'a> {
    pub fn new(dom: &'a Dom, budget: Budget) -> Result<Self, QueryError> {
        let mut view = Self {
            dom,
            entries: Vec::new(),
            ranks: HashMap::new(),
            budget,
        };
        let mut stack = vec![(dom.doc_node(), Rc::new(vec![("xml", XML)]))];
        while let Some((id, mut scope)) = stack.pop() {
            if !view.budget.spend(1) {
                return Err(QueryError::QueryLimitExceeded);
            }
            if let Some(NodeKind::Element { attrs, .. }) = dom.kind(id) {
                if !view.budget.spend(attrs.len()) {
                    return Err(QueryError::QueryLimitExceeded);
                }
                for attr in attrs {
                    if let Some(prefix) = declaration(dom, &attr.name) {
                        if !view.budget.spend(scope.len()) {
                            return Err(QueryError::QueryLimitExceeded);
                        }
                        let bindings = Rc::make_mut(&mut scope);
                        bindings.retain(|(p, _)| *p != prefix);
                        if !attr.value.is_empty() {
                            bindings.push((prefix, &attr.value));
                        }
                    }
                }
            }
            let start = stack.len();
            for child in dom.child_ids(id) {
                if !view.budget.spend(1) {
                    return Err(QueryError::QueryLimitExceeded);
                }
                stack.push((child, scope.clone()));
            }
            stack[start..].reverse();
            view.ranks.insert(id, view.entries.len());
            view.entries.push(Entry { id, scope });
        }
        Ok(view)
    }
    pub fn node(&self, id: NodeId) -> Option<Handle<'_>> {
        Some(Handle {
            view: self,
            rank: *self.ranks.get(&id)?,
            part: Part::Tree,
        })
    }
}

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Part {
    Tree,
    Namespace(usize),
    Attribute(usize),
}
#[derive(Clone, Copy)]
pub(crate) struct Handle<'a> {
    view: &'a View<'a>,
    rank: usize,
    part: Part,
}
impl PartialEq for Handle<'_> {
    fn eq(&self, other: &Self) -> bool {
        std::ptr::eq(self.view, other.view) && (self.rank, self.part) == (other.rank, other.part)
    }
}
impl Eq for Handle<'_> {}
impl<'a> Handle<'a> {
    pub fn id(self) -> NodeId {
        self.view.entries[self.rank].id
    }
    fn payload(self) -> &'a NodeKind {
        self.view.dom.kind(self.id()).expect("indexed node")
    }
    fn attrs(self) -> &'a [Attr] {
        match self.payload() {
            NodeKind::Element { attrs, .. } => attrs,
            _ => &[],
        }
    }
    fn scope(self) -> &'a [(&'a str, &'a str)] {
        &self.view.entries[self.rank].scope
    }
    fn name(self) -> Option<(Option<&'a str>, &'a str)> {
        let dom = self.view.dom;
        let name = match self.part {
            Part::Tree => match self.payload() {
                NodeKind::Element { name, .. } => name,
                NodeKind::Pi { target, .. } => return Some((None, target)),
                _ => return None,
            },
            Part::Attribute(i) => &self.attrs()[i].name,
            Part::Namespace(i) => return Some((None, self.scope()[i].0)),
        };
        let prefix = name.prefix.map(|p| dom.resolve_atom(p));
        let uri = if prefix.is_some() || self.part == Part::Tree {
            self.scope()
                .iter()
                .find(|(p, _)| *p == prefix.unwrap_or(""))
                .map(|(_, uri)| *uri)
        } else {
            None
        };
        Some((uri, dom.resolve_atom(name.local)))
    }
    fn leaf_value(self) -> Option<&'a str> {
        match self.part {
            Part::Namespace(i) => Some(self.scope()[i].1),
            Part::Attribute(i) => Some(&self.attrs()[i].value),
            Part::Tree => match self.payload() {
                NodeKind::Text(s) | NodeKind::Comment(s) => Some(s),
                NodeKind::Pi { data, .. } => Some(data),
                _ => None,
            },
        }
    }
}
impl<'a> Node<'a> for Handle<'a> {
    fn charge_work(self, n: usize) -> bool {
        self.view.budget.spend(n)
    }
    fn kind(self) -> Kind {
        match self.part {
            Part::Namespace(_) => Kind::Namespace,
            Part::Attribute(_) => Kind::Attribute,
            Part::Tree => match self.payload() {
                NodeKind::Document => Kind::Root,
                NodeKind::Element { .. } => Kind::Element,
                NodeKind::Text(_) => Kind::Text,
                NodeKind::Comment(_) => Kind::Comment,
                NodeKind::Pi { .. } => Kind::ProcessingInstruction,
            },
        }
    }
    fn parent(self) -> Option<Self> {
        if self.part != Part::Tree {
            return Some(Self {
                part: Part::Tree,
                ..self
            });
        }
        if !self.charge_work(1) {
            return None;
        }
        self.view.node(self.view.dom.parent_of(self.id())?)
    }
    fn children(self) -> impl Iterator<Item = Self> + 'a {
        self.view
            .dom
            .child_ids(self.id())
            .take_while(move |_| self.part == Part::Tree && self.charge_work(1))
            .filter_map(move |id| self.view.node(id))
    }
    fn attributes(self) -> impl Iterator<Item = Self> + 'a {
        self.attrs()
            .iter()
            .enumerate()
            .take_while(move |_| self.part == Part::Tree && self.charge_work(1))
            .filter(move |(_, a)| declaration(self.view.dom, &a.name).is_none())
            .map(move |(i, _)| Self {
                part: Part::Attribute(i),
                ..self
            })
    }
    fn namespaces(self) -> impl Iterator<Item = Self> + 'a {
        (0..self.scope().len())
            .take_while(move |_| self.kind() == Kind::Element && self.charge_work(1))
            .map(move |i| Self {
                part: Part::Namespace(i),
                ..self
            })
    }
    fn expanded_name(self) -> Option<ExpandedName> {
        self.name().map(|(uri, local)| ExpandedName {
            namespace_uri: uri.map(str::to_owned),
            local_name: local.into(),
        })
    }
    fn has_expanded_name(self, uri: Option<&str>, local: &str) -> bool {
        self.name() == Some((uri, local))
    }
    fn is_id_attribute(self) -> bool {
        matches!(self.part, Part::Attribute(_))
            && matches!(self.name(), Some((None | Some(XML), "id")))
    }
    fn with_string_value<R>(self, f: impl FnOnce(&str) -> R) -> R {
        if let Some(s) = self.leaf_value() {
            return f(if self.charge_work(1 + s.len() / 64) {
                s
            } else {
                ""
            });
        }
        let mut text = String::new();
        for n in xpath_eval::descendant(self) {
            if let NodeKind::Text(s) = n.payload() {
                if !self.charge_work(1 + s.len() / 64) {
                    break;
                }
                text.push_str(s);
            }
        }
        f(&text)
    }
    fn string_value(self) -> String {
        self.with_string_value(str::to_owned)
    }
    fn document_order(self, other: Self) -> Ordering {
        (self.rank, self.part).cmp(&(other.rank, other.part))
    }
}
