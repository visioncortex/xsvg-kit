//! Incremental render layer — `docs/Rendering.md` §§3–6.
//!
//! Per committed transaction the [`RenderState`] accumulates dirt from
//! [`ChangeSet`]s (`note`), and per flush it assembles a [`RenderDelta`]
//! (`take_delta`): the dirty fragments plus their baked-ref dependents
//! recompiled through the keyed fragment compiler, the authoritative
//! post-restack `order`, and the root open tag when root attributes changed.
//! The classifier's fallback rows (theme/root/doc-level changes) degrade to a
//! full render — which ships in the SAME shape (complete `order` + every
//! fragment in `replaced`), so the host has one reconcile path.
//!
//! **Units** (upstream `docs/Incremental.md` §9): a top-level passthrough
//! container (a deck's artboard `<g>`) is cached with the output span of each
//! direct child, and an edit inside one child recompiles that child alone
//! and splices it over its span, its `unit_dependents` likewise, instead of
//! re-emitting the whole artboard. A transform-only edit to a passthrough group
//! updates its opening tag in place. Other edits to the container tag, or a
//! child added, removed, moved, renamed, restacked or hidden, re-emits the
//! container. The cache stays spliced for verification; the host receives
//! unit replacements and output-span anchors so untouched DOM survives.
//!
//! [`RenderState::verify`] is the debug/CI oracle: fresh per-fragment compiles
//! must equal the cache byte-for-byte, `order` must be exactly the fragment
//! set and a subsequence of the fresh full compile, and the root open tag must
//! reproduce. (The old exact-string assembly recipe assumed pinned `\n`
//! separators; the serializer is Verbatim, so separators are source bytes —
//! this formulation checks the same guarantee at delta granularity.)

mod parsed;
pub use parsed::ParsedSource;

use std::cell::{Cell, RefCell};
use std::collections::{BTreeSet, HashMap, HashSet};

use serde::Serialize;
use xsvg_core::{
    compile_keyed_impl, GlyphOutliner, Measurer, NoResolver, NodeKeys, Platform, Resolver, Shaper,
};
use xsvg_dom::{serialize_with, AttrOverrides, Dom, NodeId, Serialized, WhitespaceMode, DOC_NODE};
use xsvg_edit::{ChangeSet, NodeChange};

/// The `NodeKeys` provider: element start byte → wire id (`n<base36>`), built
/// from the serializer's `starts` table.
pub struct WireKeys(pub HashMap<usize, NodeId>);

impl WireKeys {
    pub fn of(ser: &Serialized) -> Self {
        WireKeys(ser.starts.iter().map(|(start, id)| (*start, *id)).collect())
    }
}

impl NodeKeys for WireKeys {
    fn key(&self, byte_start: usize) -> Option<String> {
        self.0.get(&byte_start).map(|id| id.wire())
    }
}

/// The platform seams, bundled (v1's `Measurer`/`Shaper`/`GlyphOutliner`),
/// plus the optional cross-file `Resolver` that turns `<use href="xsvg-doc://…">`
/// into a baked island (`docs/Islands.md` §7). `None` links nothing: every
/// external `<use>` degrades with upstream's marker.
pub struct Seams<'a> {
    pub measurer: &'a dyn Measurer,
    pub shaper: &'a dyn Shaper,
    pub outliner: &'a dyn GlyphOutliner,
    pub resolver: Option<&'a dyn Resolver>,
}

/// Wraps the host's resolver to RECORD which islands each fragment's compile
/// reached or tried to — directly or through an island's own links, since
/// upstream calls the resolver for every level of the bake. A miss is
/// recorded too, so a fragment whose island arrives later re-emits when the
/// host reports that island changed. One recorder serves a whole flush's
/// session: `current` names the fragment being compiled. This is how the
/// dependency index is a by-product of rendering rather than a scan
/// (`docs/Islands.md` §7).
struct RecordingResolver<'a> {
    inner: &'a dyn Resolver,
    current: Cell<Option<NodeId>>,
    deps: RefCell<HashMap<NodeId, BTreeSet<u128>>>,
}

impl<'a> RecordingResolver<'a> {
    fn new(inner: &'a dyn Resolver) -> Self {
        Self {
            inner,
            current: Cell::new(None),
            deps: RefCell::new(HashMap::new()),
        }
    }
}

impl Resolver for RecordingResolver<'_> {
    fn resolve(&self, base: &str, href: &str) -> Option<(String, String)> {
        if let (Some(frag), Some((id, _))) =
            (self.current.get(), xsvg_dom::refs::parse_doc_ref(href))
        {
            self.deps.borrow_mut().entry(frag).or_default().insert(id);
        }
        self.inner.resolve(base, href)
    }
}

#[derive(Copy, Clone, PartialEq, Eq, Debug, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum DeltaKind {
    None,
    Patch,
    Full,
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Replaced {
    /// Non-overlapping UTF-8 output spans, used to anchor complete unit runs.
    pub units: Vec<UnitSpan>,
    pub node_id: String,
    /// Complete fragment markup; `""` = the fragment now emits nothing
    /// (`x:hidden` etc.) — the host keeps the anchor, drops the nodes.
    pub markup: String,
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct UnitSpan {
    pub node_id: String,
    pub start: usize,
    pub end: usize,
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ReplacedUnit {
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub group_open: bool,
    pub fragment_id: String,
    pub node_id: String,
    pub markup: String,
}

#[derive(Debug, PartialEq, Eq)]
struct CachedSpan {
    id: NodeId,
    range: std::ops::Range<usize>,
    group_open: bool,
}

fn replacement(id: NodeId, markup: &str, spans: &[CachedSpan]) -> Replaced {
    Replaced {
        node_id: id.wire(),
        markup: markup.to_owned(),
        units: spans
            .iter()
            .map(|s| UnitSpan {
                node_id: s.id.wire(),
                start: s.range.start,
                end: s.range.end,
            })
            .collect(),
    }
}

/// The wire protocol to the host (`docs/Rendering.md` §4). `full` deltas carry
/// the same fields, complete: every fragment in `replaced`, the whole `order`.
#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RenderDelta {
    pub rev: u64,
    pub kind: DeltaKind,
    /// Authoritative post-restack order of ALL fragments (wire ids). A full
    /// reconcile target, not a diff.
    pub order: Vec<String>,
    pub replaced: Vec<Replaced>,
    pub replaced_units: Vec<ReplacedUnit>,
    /// Present iff root attributes changed (or on `full`).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub root_open_tag: Option<String>,
}

struct EditScope {
    node: NodeId,
    fragment: NodeId,
    source: xsvg_dom::SubtreeProjection,
}

pub struct RenderState {
    edit_scope: Option<EditScope>,
    edit_scope_revision: u32,
    meshes: std::sync::Arc<xsvg_core::MeshCache>,
    rev: u64,
    full_reason: Option<&'static str>,
    dirty: HashSet<NodeId>,
    root_attrs: bool,
    cache_valid: bool,
    order: Vec<NodeId>,
    markup: HashMap<NodeId, String>,
    root_open: Option<String>,
    /// Visible themes, their token children and ancestors. Moving or removing
    /// a container can change global tokens even across artboard boundaries.
    themes: HashSet<NodeId>,
    /// Fragments whose subtree carried an `id` attribute as of the last flush.
    /// Removing one can release ids that baked refs elsewhere resolve against
    /// — the dependents closure can't seed from a fragment that no longer has
    /// a byte offset (found by the render_incremental fuzzer) — so: full.
    id_bearing: HashSet<NodeId>,
    /// Islands each fragment's compile resolved (transitively) — recorded at
    /// compile time, consumed by [`RenderState::island_changed`].
    island_deps: HashMap<NodeId, BTreeSet<u128>>,
    /// Units dirty inside a fragment that is not itself dirty: fragment →
    /// its children to recompile alone and splice.
    dirty_units: HashMap<NodeId, HashSet<NodeId>>,
    /// Whether every pending write to this group changed only its transform.
    group_transforms: HashMap<NodeId, bool>,
    /// Per cached fragment, each unit's output span within its markup, in
    /// output order; empty when the fragment is its own unit.
    spans: HashMap<NodeId, Vec<CachedSpan>>,
    /// How many units the last flush spliced (diagnostics, tests).
    last_spliced: usize,
    /// Render-only attribute overrides (§3.2): applied when the document is
    /// serialized for the compiler — incremental flushes and verify alike —
    /// never written to the document.
    overrides: AttrOverrides,
}

impl Default for RenderState {
    fn default() -> Self {
        Self::new()
    }
}

impl RenderState {
    pub fn new() -> Self {
        RenderState {
            edit_scope: None,
            edit_scope_revision: 0,
            meshes: Default::default(),
            rev: 0,
            full_reason: Some("initial"),
            dirty: HashSet::new(),
            root_attrs: false,
            cache_valid: false,
            order: Vec::new(),
            markup: HashMap::new(),
            root_open: None,
            themes: HashSet::new(),
            id_bearing: HashSet::new(),
            island_deps: HashMap::new(),
            dirty_units: HashMap::new(),
            group_transforms: HashMap::new(),
            spans: HashMap::new(),
            last_spliced: 0,
            overrides: AttrOverrides::new(),
        }
    }

    pub fn mesh_cache(&self) -> &xsvg_core::MeshCache {
        &self.meshes
    }

    /// How many units the last [`RenderState::take_delta`] recompiled alone
    /// and spliced into their fragment.
    pub fn last_spliced(&self) -> usize {
        self.last_spliced
    }

    /// Cross-document invalidation (`docs/Islands.md` §7): the island `id`
    /// changed (commit, undo, redo, checkout — any HEAD change), so every
    /// fragment whose bake resolved it is dirty. Transitive for free: the
    /// recorder saw every level of the bake. Unknown islands are a no-op.
    pub fn island_changed(&mut self, id: u128) {
        for (frag, deps) in &self.island_deps {
            if deps.contains(&id) {
                self.dirty.insert(*frag);
            }
        }
    }

    /// Every island the current cache depends on — the referrer → island
    /// edges of the dependency index, as of the last flush.
    pub fn islands_used(&self) -> BTreeSet<u128> {
        self.island_deps.values().flatten().copied().collect()
    }

    /// Fold a flush's recorded island edges into the index for the fragments
    /// that were compiled (a fragment that reached nothing drops its entry).
    fn absorb_deps(
        &mut self,
        compiled: impl IntoIterator<Item = NodeId>,
        rec: &RecordingResolver<'_>,
    ) {
        let deps = rec.deps.borrow();
        for id in compiled {
            match deps.get(&id) {
                Some(set) if !set.is_empty() => {
                    self.island_deps.insert(id, set.clone());
                }
                _ => {
                    self.island_deps.remove(&id);
                }
            }
        }
    }

    /// Render `node` with attribute `name` as `value` (None: as if absent),
    /// whatever the document says (§3.2) — an editor's display-only state,
    /// such as a text box showing its overflow while it is edited. Dirties
    /// the node's fragment; the next flush re-emits it.
    pub fn override_attr(&mut self, dom: &Dom, node: NodeId, name: &str, value: Option<String>) {
        self.edit_scope = None;
        let list = self.overrides.entry(node).or_default();
        list.retain(|(n, _)| n != name);
        list.push((name.to_owned(), value));
        self.dirty_fragment_of(dom, node);
    }

    /// Drop an override: `node` renders its document value of `name` again.
    pub fn clear_override(&mut self, dom: &Dom, node: NodeId, name: &str) {
        let Some(list) = self.overrides.get_mut(&node) else {
            return;
        };
        let before = list.len();
        list.retain(|(n, _)| n != name);
        if list.len() != before {
            if list.is_empty() {
                self.overrides.remove(&node);
            }
            // Closing a textbox changes only its own display overflow when
            // the compiler has already proved this unit independent.
            if let Some(scope) = self.edit_scope.as_ref().filter(|s| {
                s.node == node
                    && name == "overflow"
                    && dom.name_of(node).is_some_and(|n| n.local == "textbox")
            }) {
                self.dirty_units
                    .entry(scope.fragment)
                    .or_default()
                    .insert(node);
            } else {
                self.edit_scope = None;
                self.dirty_fragment_of(dom, node);
            }
        }
    }

    /// The overrides in force (for the host's other serializations — text
    /// layout must lay out what is rendered).
    pub fn overrides(&self) -> &AttrOverrides {
        &self.overrides
    }

    /// The fragment holding `node` re-emits on the next flush; the root
    /// element itself takes the root-open-tag path.
    fn dirty_fragment_of(&mut self, dom: &Dom, node: NodeId) {
        let Some(root) = root_element(dom) else {
            return;
        };
        if node == root {
            self.root_attrs = true;
            return;
        }
        let mut at = node;
        while let Some(p) = dom.parent_of(at) {
            if p == root {
                self.dirty.insert(at);
                return;
            }
            at = p;
        }
    }

    /// Host-triggered invalidation (font load completed, quality/settings
    /// changed — the classifier rows the core can't see).
    pub fn invalidate_all(&mut self, reason: &'static str) {
        self.edit_scope = None;
        self.full_reason = Some(reason);
    }

    /// Classify one committed/replayed ChangeSet (`docs/Rendering.md` §3) and
    /// accumulate its dirt. Called with the post-transaction document.
    pub fn note(&mut self, dom: &Dom, cs: &ChangeSet) {
        if cs.is_empty() {
            return;
        }
        if let Some(scope) = &self.edit_scope {
            let local = !cs.structure_dirty
                && cs.parents.is_empty()
                && !cs.changes.is_empty()
                && cs.changes.iter().all(|(id, ch)| {
                    let text = ch.text_changed
                        && ch.attrs_changed.is_empty()
                        && dom.is_self_or_ancestor(scope.node, *id);
                    let geometry = scope.node == *id
                        && !ch.attrs_changed.is_empty()
                        && ch.attrs_changed.iter().all(|a| {
                            a.prefix.is_none()
                                && matches!(
                                    a.local.as_str(),
                                    "x" | "y"
                                        | "width"
                                        | "height"
                                        | "cx"
                                        | "cy"
                                        | "r"
                                        | "rx"
                                        | "ry"
                                        | "d"
                                        | "points"
                                        | "x1"
                                        | "y1"
                                        | "x2"
                                        | "y2"
                                        | "transform"
                                )
                        });
                    !ch.added && !ch.removed && !ch.moved && !ch.renamed && (text || geometry)
                });
            if !local {
                self.edit_scope = None;
            }
        }
        let root = root_element(dom);
        for (id, ch) in &cs.changes {
            if Some(*id) == root {
                if ch.renamed || ch.moved || ch.removed {
                    self.full_reason = Some("root element structure changed");
                }
                if !ch.attrs_changed.is_empty() {
                    self.root_attrs = true;
                }
            } else if (ch.moved || ch.removed || ch.renamed) && self.themes.contains(id) {
                self.full_reason = Some("theme structure changed");
            } else if !ch.attrs_changed.is_empty()
                && dom
                    .parent_of(*id)
                    .and_then(|p| dom.name_of(p))
                    .is_some_and(|n| n.local == "theme")
            {
                self.full_reason = Some("theme token changed");
            } else if ch.removed && self.id_bearing.contains(id) {
                self.full_reason = Some("id-bearing fragment removed");
            } else if ch
                .attrs_changed
                .iter()
                .any(|n| n.prefix.is_none() && n.local == "id")
            {
                // an id changed value, appeared, or vanished: any baked ref
                // anywhere may now resolve differently
                self.full_reason = Some("id attribute changed");
            } else if dom.exists(*id) && dom.parent_of(*id) == Some(DOC_NODE) {
                // prolog/epilog content (PIs, comments beside the root)
                self.full_reason = Some("document-level content changed");
            }
        }
        // Units (module docs): each touched node, and each parent an insert,
        // remove or move touched, maps to the fragment's own level or to one
        // of its children.
        let mut frag_level: HashSet<NodeId> = HashSet::new();
        let mut unit_level: HashMap<NodeId, HashSet<NodeId>> = HashMap::new();
        if let Some(root) = root {
            for (id, ch) in &cs.changes {
                if dom.exists(*id) {
                    if dom.name_of(*id).is_some_and(|n| n.local == "g") {
                        let only = transform_only(ch);
                        self.group_transforms
                            .entry(*id)
                            .and_modify(|v| *v &= only)
                            .or_insert(only);
                    }
                    classify(dom, root, *id, Some(ch), &mut frag_level, &mut unit_level);
                }
            }
            for p in &cs.parents {
                if dom.exists(*p) {
                    self.group_transforms.insert(*p, false);
                    classify(dom, root, *p, None, &mut frag_level, &mut unit_level);
                }
            }
        }
        for id in &cs.dirty_top_level {
            if !dom.exists(*id) {
                continue; // removed fragment — the order recompute covers it
            }
            match dom.name_of(*id) {
                Some(n) if n.prefix.as_deref() == Some("x") && n.local == "theme" => {
                    self.full_reason = Some("theme changed");
                }
                Some(_) => match unit_level.remove(id) {
                    Some(units) if !frag_level.contains(id) => {
                        self.dirty_units.entry(*id).or_default().extend(units);
                    }
                    _ => {
                        self.dirty.insert(*id);
                    }
                },
                // text/comment directly under the root: it interleaves
                // fragments in the output — no fragment owns it
                None => self.full_reason = Some("top-level non-element content changed"),
            }
        }
    }

    /// Assemble the pending delta and clear the dirt. `quality` as in v1.
    pub fn take_delta(
        &mut self,
        dom: &Dom,
        quality: &str,
        seams: &Seams<'_>,
    ) -> Result<RenderDelta, String> {
        self.take_delta_with_layout(dom, quality, seams, None, |_, _| {})
    }

    /// An editor with an active textbox can read its caret geometry from the
    /// very session compiling the visible text, including display overrides.
    /// A clean flush does not compile or call the observer.
    pub fn take_delta_with_layout(
        &mut self,
        dom: &Dom,
        quality: &str,
        seams: &Seams<'_>,
        textbox: Option<NodeId>,
        layout: impl FnOnce(Option<xsvg_core::TextLayout>, std::rc::Rc<ParsedSource>),
    ) -> Result<RenderDelta, String> {
        self.rev += 1;
        let rev = self.rev;

        let Some(root) = root_element(dom) else {
            // no root element (fresh doc, undone past import): total, empty
            self.reset_cache(Vec::new(), HashMap::new(), None, HashSet::new());
            return Ok(RenderDelta {
                rev,
                kind: DeltaKind::Full,
                order: Vec::new(),
                replaced: Vec::new(),
                replaced_units: Vec::new(),
                root_open_tag: None,
            });
        };

        if self.cache_valid
            && self.full_reason.is_none()
            && self.dirty.is_empty()
            && self.dirty_units.is_empty()
            && !self.root_attrs
            && self.order == compute_order(dom, root)
        {
            self.last_spliced = 0;
            return Ok(RenderDelta {
                rev,
                kind: DeltaKind::None,
                order: self.order.iter().map(|id| id.wire()).collect(),
                replaced: vec![],
                replaced_units: vec![],
                root_open_tag: None,
            });
        }
        let scoped = self.edit_scope.as_ref().filter(|scope| {
            textbox.is_none_or(|id| id == scope.node)
                && self.cache_valid
                && self.full_reason.is_none()
                && !self.root_attrs
                && self.dirty.is_empty()
                && self.dirty_units.len() == 1
                && self.dirty_units.contains_key(&scope.fragment)
                && self.spans.get(&scope.fragment).is_some_and(|spans| {
                    spans.iter().any(|sp| sp.id == scope.node && !sp.group_open)
                })
        });
        if let Some(scope) = scoped {
            let (node, fragment) = (scope.node, scope.fragment);
            let mut parsed = ParsedSource::new(scope.source.serialize(dom, &self.overrides))?;
            parsed.scope = Some(node);
            let parsed = std::rc::Rc::new(parsed);
            let at = parsed.offset_of(node).expect("scope includes edited unit");
            let keys = WireKeys::of(parsed.source());
            let platform = Platform::new(seams.measurer, seams.shaper, seams.outliner)
                .with_mesh_cache(self.meshes.as_ref())
                .with_keys(&keys);
            let session =
                xsvg_core::CompileSession::from_parsed(&platform, parsed.doc(), quality, true, "");
            let markup = session.compile_unit(at)?;
            if textbox.is_some() {
                layout(session.text_layout(at), parsed.clone());
            }
            let mut replaced = Vec::new();
            let mut replaced_units = Vec::new();
            self.last_spliced = 0;
            if let Some((unit, fallback)) = self.splice_unit(fragment, node, markup) {
                if fallback {
                    replaced.push(replacement(
                        fragment,
                        &self.markup[&fragment],
                        &self.spans[&fragment],
                    ));
                } else {
                    replaced_units.push(unit);
                }
            }
            self.edit_scope_revision = xsvg_dom::mutations();
            self.dirty_units.clear();
            self.group_transforms.clear();
            let kind = if self.last_spliced == 0 {
                DeltaKind::None
            } else {
                DeltaKind::Patch
            };
            return Ok(RenderDelta {
                rev,
                kind,
                order: self.order.iter().map(|n| n.wire()).collect(),
                replaced,
                replaced_units,
                root_open_tag: None,
            });
        }
        self.edit_scope = None;
        let parsed = std::rc::Rc::new(ParsedSource::new(serialize_with(
            dom,
            WhitespaceMode::Verbatim,
            &self.overrides,
        ))?);
        let ser = parsed.source();
        let keys = WireKeys::of(ser);
        let themes = theme_ids(dom, &parsed);
        if self.cache_valid && themes != self.themes {
            self.full_reason = Some("theme declarations changed");
        }
        let id_bearing = id_bearing_ids(dom, ser);

        // ONE parse per flush (upstream docs/Compile Session.md): every
        // fragment compile and the dependents closure run against this
        // session over the text just serialized; it is dropped with the flush
        let meshes = self.meshes.clone();
        let rec = RecordingResolver::new(seams.resolver.unwrap_or(&NoResolver));
        let platform = Platform::new(seams.measurer, seams.shaper, seams.outliner)
            .with_mesh_cache(meshes.as_ref())
            .with_resolver(&rec)
            .with_keys(&keys);
        let session =
            xsvg_core::CompileSession::from_parsed(&platform, parsed.doc(), quality, true, "");
        // Glyph-based caret modes, direct DOM edits and shape gestures do not
        // request a textbox layout. Derive their compilation unit from the
        // actual change, using the compiler's unit boundary.
        let candidate = textbox.or_else(|| {
            if self.dirty_units.len() != 1 || !self.dirty.is_empty() {
                return None;
            }
            let changed = self.dirty_units.values().next()?;
            if changed.len() != 1 {
                return None;
            }
            let at = parsed.offset_of(*changed.iter().next()?)?;
            parsed.node_at(session.unit_range(at)?.0)
        });
        // Entering a rich textbox requests an overflow preview but uses glyph
        // geometry rather than a compiler caret layout. Establish its edit
        // scope during that preview so the first keystroke can use it too.
        let candidate = candidate.or_else(|| {
            let mut overrides = self.overrides.iter();
            let (node, attrs) = overrides.next()?;
            (overrides.next().is_none()
                && attrs.len() == 1
                && attrs[0].0 == "overflow"
                && dom.name_of(*node).is_some_and(|n| n.local == "textbox"))
            .then_some(*node)
        });
        if let Some(id) = candidate {
            let at = parsed.offset_of(id);
            if let Some(fragment) = top_of(dom, root, id).filter(|f| *f != id) {
                if let Some(roots) = at
                    .and_then(|at| session.independent_edit_scope(at))
                    .and_then(|offsets| {
                        offsets
                            .into_iter()
                            .map(|at| parsed.node_at(at))
                            .collect::<Option<Vec<_>>>()
                    })
                {
                    self.edit_scope_revision = xsvg_dom::mutations();
                    self.edit_scope = Some(EditScope {
                        node: id,
                        fragment,
                        source: xsvg_dom::SubtreeProjection::new(dom, &roots),
                    });
                }
            }
            if textbox.is_some() {
                layout(at.and_then(|at| session.text_layout(at)), parsed.clone());
            }
        }
        // a fragment with each unit's output span (units keyed back to nodes)
        let compile_spans =
            |id: NodeId, offset: usize| -> Result<(String, Vec<CachedSpan>), String> {
                rec.current.set(Some(id));
                let (m, raw) = session.compile_fragment_edit_spans(offset)?;
                Ok((m, unit_spans(ser, &raw)))
            };
        // a unit alone; its island edges are recorded under its fragment
        let compile_unit = |fragment: NodeId, offset: usize| -> Result<String, String> {
            rec.current.set(Some(fragment));
            session.compile_unit(offset)
        };
        self.last_spliced = 0;

        // an id-bearing fragment ADDED since last flush can capture existing
        // baked refs — escalate before choosing the patch path
        if self.full_reason.is_none() && self.cache_valid {
            for id in &self.dirty {
                if !self.markup.contains_key(id) && subtree_has_id(dom, *id) {
                    self.full_reason = Some("id-bearing fragment added");
                    break;
                }
            }
        }

        if self.full_reason.take().is_some() || !self.cache_valid {
            let new_order = compute_order(dom, root);
            let mut markup = HashMap::new();
            let mut replaced = Vec::new();
            self.island_deps.clear();
            self.spans.clear();
            for (id, range) in &ser.top_level {
                let (m, sp) = compile_spans(*id, range.start)?;
                markup.insert(*id, m);
                self.spans.insert(*id, sp);
            }
            self.absorb_deps(ser.top_level.iter().map(|(id, _)| *id), &rec);
            for id in &new_order {
                replaced.push(replacement(*id, &markup[id], &self.spans[id]));
            }
            let root_open = root_open_tag(ser, dom, root, quality, seams)?;
            let order_wire = new_order.iter().map(|n| n.wire()).collect();
            self.reset_cache(new_order, markup, Some(root_open.clone()), themes);
            self.id_bearing = id_bearing;
            return Ok(RenderDelta {
                rev,
                kind: DeltaKind::Full,
                order: order_wire,
                replaced,
                replaced_units: Vec::new(),
                root_open_tag: Some(root_open),
            });
        }

        // ---- patch path
        let spans: HashMap<NodeId, usize> =
            ser.top_level.iter().map(|(id, r)| (*id, r.start)).collect();
        // dirty fragments still present, in document order
        let mut dirty: Vec<NodeId> = ser
            .top_level
            .iter()
            .map(|(id, _)| *id)
            .filter(|id| self.dirty.contains(id))
            .collect();
        // dirty units of clean fragments: spliced when the cache knows them,
        // else the fragment re-emits whole
        let group_transforms = std::mem::take(&mut self.group_transforms);
        let mut units: Vec<(NodeId, NodeId)> = Vec::new();
        let add_unit = |t: NodeId,
                        touched: NodeId,
                        direct_edit: bool,
                        dirty: &mut Vec<NodeId>,
                        units: &mut Vec<(NodeId, NodeId)>| {
            // The compiler owns boundaries, including nested passthrough layers.
            // Resolve touched descendants only after the current source is parsed.
            let u = parsed
                .offset_of(touched)
                .and_then(|start| session.unit_range(start))
                .and_then(|(start, _)| ser.starts.get(&start).copied())
                .unwrap_or(touched);
            if dirty.contains(&t) || units.contains(&(t, u)) {
                return;
            }
            let known = self.spans.get(&t).is_some_and(|v| {
                v.iter().any(|span| {
                    span.id == u
                        && (!span.group_open
                            || (direct_edit
                                && touched == u
                                && group_transforms.get(&u) == Some(&true)))
                })
            });
            if known && parsed.offset_of(u).is_some() {
                units.push((t, u));
            } else if spans.contains_key(&t) {
                dirty.push(t);
            }
        };
        for (t, us) in std::mem::take(&mut self.dirty_units) {
            for u in us {
                add_unit(t, u, true, &mut dirty, &mut units);
            }
        }
        // units that bake a reference into a spliced unit (upstream's unit
        // closure: it sees the sibling edge the top-level scan cannot)
        let seeds: Vec<usize> = units
            .iter()
            .filter_map(|(_, u)| parsed.offset_of(*u))
            .collect();
        if !seeds.is_empty() {
            for (dep_start, _) in session.unit_dependents(&seeds) {
                let Some(&d) = ser.starts.get(&dep_start) else {
                    continue;
                };
                match top_of(dom, root, d) {
                    // a top-level fragment is dirty itself, once; a node
                    // inside one dirties its unit
                    Some(t) if t == d && !dirty.contains(&d) => dirty.push(d),
                    Some(t) if t == d => {}
                    Some(t) => add_unit(t, d, false, &mut dirty, &mut units),
                    None => {}
                }
            }
        }
        // baked-ref dependents of whole fragments (v1's closure — single point of truth)
        let seed_starts: Vec<usize> = dirty
            .iter()
            .filter_map(|id| spans.get(id).copied())
            .collect();
        for (dep_start, _) in session.dependents(&seed_starts) {
            if let Some((id, _)) = ser.top_level.iter().find(|(_, r)| r.start == dep_start) {
                if !dirty.contains(id) {
                    dirty.push(*id);
                }
            }
        }
        units.retain(|(t, _)| !dirty.contains(t)); // a fragment re-emitted whole has its units

        let mut replaced = Vec::new();
        for id in &dirty {
            let (m, sp) = compile_spans(*id, spans[id])?;
            if self.markup.get(id) != Some(&m) || self.spans.get(id) != Some(&sp) {
                replaced.push(replacement(*id, &m, &sp));
            }
            self.markup.insert(*id, m);
            self.spans.insert(*id, sp);
        }
        self.absorb_deps(dirty.iter().copied(), &rec);
        // splice: each unit over its span, later spans shifting by the change
        let mut spliced: Vec<NodeId> = Vec::new();
        let mut replaced_units = Vec::new();
        let mut fallback = HashSet::new();
        for (t, u) in &units {
            let Some(span) = self
                .spans
                .get(t)
                .and_then(|spans| spans.iter().find(|s| s.id == *u))
            else {
                continue;
            };
            let m = if span.group_open {
                session.compile_group_open(parsed.offset_of(*u).expect("admitted unit"))?
            } else {
                compile_unit(*t, parsed.offset_of(*u).expect("admitted unit"))?
            };
            let Some((unit, whole)) = self.splice_unit(*t, *u, m) else {
                continue;
            };
            if whole {
                fallback.insert(*t);
            }
            replaced_units.push(unit);
            if !spliced.contains(t) {
                spliced.push(*t);
            }
        }
        // a unit's island edges join its fragment's (the other units' stay)
        {
            let deps = rec.deps.borrow();
            for t in &spliced {
                if let Some(set) = deps.get(t) {
                    self.island_deps
                        .entry(*t)
                        .or_default()
                        .extend(set.iter().copied());
                }
            }
        }
        for t in &fallback {
            replaced.push(replacement(*t, &self.markup[t], &self.spans[t]));
        }
        replaced_units.retain(|u| !fallback.iter().any(|t| t.wire() == u.fragment_id));
        // prune fragments that left the top level
        let present: HashSet<NodeId> = ser.top_level.iter().map(|(id, _)| *id).collect();
        self.markup.retain(|id, _| present.contains(id));
        self.spans.retain(|id, _| present.contains(id));
        self.island_deps.retain(|id, _| present.contains(id));

        let new_order = compute_order(dom, root);
        let order_changed = new_order != self.order;
        self.order = new_order;
        self.themes = themes;
        self.id_bearing = id_bearing;

        let mut root_open_tag_out = None;
        if self.root_attrs {
            let t = root_open_tag(ser, dom, root, quality, seams)?;
            if self.root_open.as_ref() != Some(&t) {
                root_open_tag_out = Some(t.clone());
            }
            self.root_open = Some(t);
        }

        self.dirty.clear();
        self.root_attrs = false;

        let kind = if replaced.is_empty()
            && replaced_units.is_empty()
            && !order_changed
            && root_open_tag_out.is_none()
        {
            DeltaKind::None
        } else {
            DeltaKind::Patch
        };
        Ok(RenderDelta {
            rev,
            kind,
            order: self.order.iter().map(|n| n.wire()).collect(),
            replaced,
            replaced_units,
            root_open_tag: root_open_tag_out,
        })
    }

    /// Materialize a new view from the last completed render, without any
    /// compilation. Pending edits still flow through the next ordinary delta.
    pub fn cached_delta(&self) -> Option<RenderDelta> {
        self.cached_delta_excluding(&HashSet::new())
    }

    /// Seed a projected view. Keep every id in paint order, but omit the
    /// markup and unit spans of fragments known to be outside the projection.
    pub fn cached_delta_excluding(&self, omitted: &HashSet<NodeId>) -> Option<RenderDelta> {
        if !self.cache_valid {
            return None;
        }
        Some(RenderDelta {
            rev: self.rev,
            kind: DeltaKind::Full,
            order: self.order.iter().map(|id| id.wire()).collect(),
            replaced: self
                .order
                .iter()
                .filter(|id| !omitted.contains(id))
                .map(|id| {
                    replacement(
                        *id,
                        &self.markup[id],
                        self.spans.get(id).map(Vec::as_slice).unwrap_or(&[]),
                    )
                })
                .collect(),
            replaced_units: vec![],
            root_open_tag: self.root_open.clone(),
        })
    }

    /// Debug/CI oracle (`docs/Rendering.md` §6): the delta-maintained cache
    /// must equal what a from-scratch compile of the current document says.
    /// Call after `take_delta`; pending dirt is an error.
    pub fn verify(&self, dom: &Dom, quality: &str, seams: &Seams<'_>) -> Result<(), String> {
        if self.full_reason.is_some() || !self.dirty.is_empty() || self.root_attrs {
            return Err("verify called with pending dirt".into());
        }
        let Some(root) = root_element(dom) else {
            return if self.order.is_empty() {
                Ok(())
            } else {
                Err("cache not empty for empty doc".into())
            };
        };
        let ser = serialize_with(dom, WhitespaceMode::Verbatim, &self.overrides);
        let keys = WireKeys::of(&ser);

        // (a) order is exactly the fragment set, in restack order
        let expect_order = compute_order(dom, root);
        if expect_order != self.order {
            return Err(format!(
                "order mismatch: cached {:?} vs {:?}",
                self.order, expect_order
            ));
        }
        // (b) every fresh fragment compile equals the cache, byte-for-byte
        let resolver = seams.resolver.unwrap_or(&NoResolver);
        let platform = Platform::new(seams.measurer, seams.shaper, seams.outliner)
            .with_mesh_cache(self.mesh_cache())
            .with_resolver(resolver)
            .with_keys(&keys);
        let session = platform.session(&ser.text, quality, true, "")?;
        for (id, range) in &ser.top_level {
            let (fresh, raw) = session.compile_fragment_edit_spans(range.start)?;
            if self.markup.get(id) != Some(&fresh) {
                return Err(format!("stale cache for fragment {}", id.wire()));
            }
            // the unit spans the splices maintain equal a fresh compile's
            if self.spans.get(id).map(Vec::as_slice).unwrap_or(&[])
                != unit_spans(&ser, &raw).as_slice()
            {
                return Err(format!("stale unit spans for fragment {}", id.wire()));
            }
        }
        // (c) the fresh full compile contains the cached fragments as an
        // ordered subsequence (the verbatim-slice invariant, end to end)
        let full = session.compile()?;
        let mut pos = 0usize;
        for id in &self.order {
            let m = &self.markup[id];
            if m.is_empty() {
                continue; // hidden fragment: no bytes
            }
            match full[pos..].find(m.as_str()) {
                Some(at) => pos += at + m.len(),
                None => {
                    return Err(format!(
                        "fragment {} not in full compile after byte {pos}",
                        id.wire()
                    ))
                }
            }
        }
        // (d) the root open tag reproduces
        let fresh_root = root_open_tag(&ser, dom, root, quality, seams)?;
        if self.root_open.as_ref() != Some(&fresh_root) {
            return Err(format!(
                "root open tag mismatch: cached {:?} vs {fresh_root:?}",
                self.root_open
            ));
        }
        Ok(())
    }

    /// A node-local authored query after rendering with display-only overrides.
    /// Mutations before the next render must read the current full document.
    pub fn authored_text_source(
        &self,
        dom: &Dom,
        node: NodeId,
    ) -> Option<Result<ParsedSource, String>> {
        let scope = self.edit_scope.as_ref()?;
        if self.edit_scope_revision != xsvg_dom::mutations()
            || !dom.is_self_or_ancestor(scope.node, node)
        {
            return None;
        }
        if self.overrides.iter().any(|(id, attrs)| {
            *id != scope.node || attrs.iter().any(|(name, _)| name != "overflow")
        }) {
            return None;
        }
        Some(
            ParsedSource::new(scope.source.serialize(dom, &AttrOverrides::new())).map(
                |mut source| {
                    source.scope = Some(scope.node);
                    source
                },
            ),
        )
    }

    fn splice_unit(
        &mut self,
        fragment: NodeId,
        unit: NodeId,
        output: String,
    ) -> Option<(ReplacedUnit, bool)> {
        let markup = self.markup.get_mut(&fragment)?;
        let spans = self.spans.get_mut(&fragment)?;
        let i = spans.iter().position(|s| s.id == unit)?;
        let range = spans[i].range.clone();
        if markup[range.clone()] == output {
            return None;
        }
        let whole = range.is_empty() || output.is_empty();
        markup.replace_range(range.clone(), &output);
        let grew = output.len() as isize - range.len() as isize;
        spans[i].range.end = range.start + output.len();
        for later in &mut spans[i + 1..] {
            later.range = later.range.start.wrapping_add_signed(grew)
                ..later.range.end.wrapping_add_signed(grew);
        }
        self.last_spliced += 1;
        Some((
            ReplacedUnit {
                group_open: spans[i].group_open,
                fragment_id: fragment.wire(),
                node_id: unit.wire(),
                markup: output,
            },
            whole,
        ))
    }

    fn reset_cache(
        &mut self,
        order: Vec<NodeId>,
        markup: HashMap<NodeId, String>,
        root_open: Option<String>,
        themes: HashSet<NodeId>,
    ) {
        self.order = order;
        self.markup = markup;
        self.root_open = root_open;
        self.themes = themes;
        self.cache_valid = true;
        self.dirty.clear();
        self.dirty_units.clear();
        self.group_transforms.clear();
        self.root_attrs = false;
        self.full_reason = None;
    }
}

/// Upstream's unit spans keyed back to nodes: each span's source start is an
/// element start the serializer recorded. A span it did not record drops the
/// whole list, which only costs a whole-fragment re-emit later.
fn unit_spans(ser: &Serialized, raw: &[xsvg_core::EditSpan]) -> Vec<CachedSpan> {
    let mut out = Vec::with_capacity(raw.len());
    for sp in raw {
        let Some(&id) = ser.starts.get(&sp.span.source.0) else {
            return Vec::new();
        };
        out.push(CachedSpan {
            id,
            range: sp.span.output.0..sp.span.output.1,
            group_open: sp.group_open,
        });
    }
    out
}

/// The direct child of the root that holds `id` (itself when top-level).
fn top_of(dom: &Dom, root: NodeId, id: NodeId) -> Option<NodeId> {
    let mut cur = id;
    loop {
        match dom.parent_of(cur) {
            Some(p) if p == root => return Some(cur),
            Some(p) if p == DOC_NODE => return None,
            Some(p) => cur = p,
            None => return None,
        }
    }
}

fn transform_only(ch: &NodeChange) -> bool {
    !ch.added
        && !ch.removed
        && !ch.moved
        && !ch.renamed
        && !ch.text_changed
        && matches!(ch.attrs_changed.as_slice(), [attr] if attr.prefix.is_none() && attr.local == "transform")
}

/// Where a touched node's change lands (module docs): the fragment's own
/// level — its tag, or a child added, removed, moved, renamed, restacked or
/// hidden — or the child (unit) it lies in. `own` is the node's own change;
/// None when it is listed as a parent whose children changed.
fn classify(
    dom: &Dom,
    root: NodeId,
    n: NodeId,
    own: Option<&NodeChange>,
    frag_level: &mut HashSet<NodeId>,
    unit_level: &mut HashMap<NodeId, HashSet<NodeId>>,
) {
    if n == root || n == DOC_NODE {
        return; // the root's own changes are classified elsewhere
    }
    let mut chain = vec![n];
    loop {
        match dom.parent_of(*chain.last().unwrap()) {
            Some(p) if p == root => break,
            Some(p) if p == DOC_NODE => return,
            Some(p) => chain.push(p),
            None => return,
        }
    }
    let t = *chain.last().unwrap();
    if own.is_none() || (chain.len() == 1 && !own.is_some_and(transform_only)) {
        frag_level.insert(t); // the container itself: its tag, or its list of children
        return;
    }
    if let Some(ch) = own {
        let changes_spans = ch.attrs_changed.iter().any(|a| {
            a.prefix.as_deref() == Some("x")
                && matches!(
                    a.local.as_str(),
                    "layer" | "order" | "hidden" | "artboard" | "fill"
                )
        });
        if ch.added || ch.removed || ch.moved || ch.renamed || changes_spans {
            frag_level.insert(t);
            return;
        }
    }
    let u = if dom.is_text(n) {
        dom.parent_of(n).unwrap_or(n)
    } else {
        n
    };
    unit_level.entry(t).or_default().insert(u);
}

fn subtree_has_id(dom: &Dom, id: NodeId) -> bool {
    let name = xsvg_dom::RawName::local("id");
    let mut stack = vec![id];
    while let Some(n) = stack.pop() {
        if dom.attr(n, &name).is_some() {
            return true;
        }
        stack.extend(dom.child_ids(n));
    }
    false
}

fn id_bearing_ids(dom: &Dom, ser: &Serialized) -> HashSet<NodeId> {
    ser.top_level
        .iter()
        .map(|(id, _)| *id)
        .filter(|id| subtree_has_id(dom, *id))
        .collect()
}

fn root_element(dom: &Dom) -> Option<NodeId> {
    dom.child_ids(DOC_NODE).find(|&c| dom.is_element(c))
}

fn theme_ids(dom: &Dom, parsed: &ParsedSource) -> HashSet<NodeId> {
    let mut ids = HashSet::new();
    for &at in parsed.doc().theme_offsets() {
        if let Some(theme) = parsed.node_at(at) {
            ids.extend(dom.child_ids(theme).filter(|id| dom.is_element(*id)));
            ids.extend(std::iter::successors(Some(theme), |id| dom.parent_of(*id)));
        }
    }
    ids
}

fn xattr(dom: &Dom, id: NodeId, local: &str) -> Option<String> {
    dom.attr(id, &xsvg_dom::RawName::prefixed("x", local))
        .map(str::to_owned)
}

/// Replicate the compiler's restack (`docs/Rendering.md` §1): stable sort of
/// the root's element children by (layer band, x:order, document index).
pub fn compute_order(dom: &Dom, root: NodeId) -> Vec<NodeId> {
    let kids: Vec<NodeId> = dom
        .children(root)
        .into_iter()
        .filter(|&c| dom.is_element(c))
        .collect();
    let mut idx: Vec<usize> = (0..kids.len()).collect();
    let band = |id: NodeId| -> i32 {
        match xattr(dom, id, "layer").as_deref() {
            Some("background") => -1,
            Some("foreground") => 1,
            Some(_) => 0,
            None => 0,
        }
    };
    let ord = |id: NodeId| -> f64 {
        xattr(dom, id, "order")
            .and_then(|v| v.trim().parse::<f64>().ok())
            .unwrap_or(0.0)
    };
    idx.sort_by(|&a, &b| {
        band(kids[a])
            .cmp(&band(kids[b]))
            .then(
                ord(kids[a])
                    .partial_cmp(&ord(kids[b]))
                    .unwrap_or(std::cmp::Ordering::Equal),
            )
            .then(a.cmp(&b))
    });
    idx.into_iter().map(|i| kids[i]).collect()
}

/// The compiled root open tag, without compiling the document: compile a
/// mini-document of just the root open tag plus one `<g/>` probe child, and
/// slice everything before the probe (`docs/Rendering.md` §4). The root's key
/// maps from byte 0 — where the root starts in the mini source.
fn root_open_tag(
    ser: &Serialized,
    dom: &Dom,
    root: NodeId,
    quality: &str,
    seams: &Seams<'_>,
) -> Result<String, String> {
    let end = ser.root_open_end.ok_or("no root open tag recorded")?;
    let root_start = ser
        .starts
        .iter()
        .find(|(_, id)| **id == root)
        .map(|(s, _)| *s)
        .ok_or("root start unknown")?;
    let open = &ser.text[root_start..end];
    let name = dom.name_of(root).ok_or("root has no name")?;
    let qname = match &name.prefix {
        Some(p) => format!("{p}:{}", name.local),
        None => name.local.clone(),
    };
    let mini = if let Some(stripped) = open.strip_suffix("/>") {
        format!("{stripped}><g/></{qname}>")
    } else {
        format!("{open}<g/></{qname}>")
    };
    let keys = WireKeys(HashMap::from([(0usize, root)]));
    let out = compile_keyed_impl(
        &mini,
        quality,
        true,
        &keys,
        seams.measurer,
        seams.shaper,
        seams.outliner,
    )?;
    // '<' is escaped inside compiled attribute values: the tag starts at the
    // first `<qname` (skipping the compiler's banner comment) and ends just
    // before the `<g` probe child. An `<xsvg>` root compiles to `<svg>` (its
    // alias), so that is the name to find (found by the corpus sweep: every
    // `<xsvg>`-rooted document failed its first flush).
    let emitted = if qname == "xsvg" {
        "svg"
    } else {
        qname.as_str()
    };
    let open_tag = format!("<{emitted}");
    let start = out
        .find(&open_tag)
        .ok_or("root tag not found in mini compile")?;
    let cut = out[start..]
        .find("<g")
        .ok_or("probe child not found in mini compile")?;
    Ok(out[start..start + cut].trim_end().to_owned())
}
