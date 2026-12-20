//! The wasm boundary — `docs/Rendering.md`, `docs/Transactions.md` §1.
//!
//! The document lives in Rust memory; JS gets a [`KitDoc`] handle, wire-string
//! node ids (`n<base36>`, the same tokens `data-xsvg-node` carries), change
//! events, and (M6) full-compile rendering. Edits are single-transaction
//! methods for now — multi-op atomic transactions from JS arrive with the
//! owned-txn refactor (M7/M8). The persist bridge ships whole-history batches
//! (`export_batch`/`import_batch`); the debounced incremental bridge is M8.

mod find;
mod held;
mod items;
mod outline;
mod paragraphs;
mod project;
mod references;
mod runs;
mod tables;
mod workspace;

pub use workspace::Workspace;

use std::collections::HashMap;

use wasm_bindgen::prelude::*;
use xsvg_dom::{serialize, serialize_with, NodeId, WhitespaceMode, DOC_NODE};
use xsvg_edit::{ChangeSet, Pos, TxnMeta};
use xsvg_history::{Head, Origin, RefKind, Repo};
use xsvg_store::{decode_batch, BatchExportCache, HeadState, RefUpdate};
use xsvg_wasm::{JsMeasurer, JsOutliner, JsShaper};

// Panic hook installation comes from xsvg-wasm's #[wasm_bindgen(start)]
// (linked as rlib) — defining another start symbol collides at link time.

fn nid(wire: &str) -> Result<NodeId, JsError> {
    NodeId::from_wire(wire).ok_or_else(|| JsError::new(&format!("bad node id: {wire}")))
}

fn err<E: std::fmt::Display>(e: E) -> JsError {
    JsError::new(&e.to_string())
}

/// ChangeSet → plain JSON (wire-string ids) for the host.
fn changeset_json(cs: &ChangeSet) -> serde_json::Value {
    serde_json::json!({
        "changes": cs.changes.iter().map(|(id, c)| serde_json::json!({
            "id": id.wire(),
            "added": c.added,
            "removed": c.removed,
            "moved": c.moved,
            "renamed": c.renamed,
            "textChanged": c.text_changed,
            "attrsChanged": c.attrs_changed.iter().map(|n| match &n.prefix {
                Some(p) => format!("{p}:{}", n.local),
                None => n.local.clone(),
            }).collect::<Vec<_>>(),
        })).collect::<Vec<_>>(),
        "dirtyTopLevel": cs.dirty_top_level.iter().map(|n| n.wire()).collect::<Vec<_>>(),
        "structureDirty": cs.structure_dirty,
    })
}

fn json_out(v: serde_json::Value) -> JsValue {
    JsValue::from_str(&v.to_string())
}

fn style_utf16_range(
    tx: &mut xsvg_edit::Txn<'_>,
    id: NodeId,
    start: usize,
    end: usize,
    name: &str,
    value: Option<&str>,
) -> Result<(), xsvg_edit::EditError> {
    let text = runs::editable_value(tx.dom(), id);
    runs::style_text_range(
        tx,
        id,
        utf16_to_byte(&text, start),
        utf16_to_byte(&text, end),
        name,
        value,
    )
}

/// JS string indices are UTF-16 code units; the DOM's strings are UTF-8.
fn utf16_to_byte(s: &str, off: usize) -> usize {
    let mut u = 0usize;
    for (b, ch) in s.char_indices() {
        if u >= off {
            return b;
        }
        u += ch.len_utf16();
    }
    s.len()
}

fn byte_to_utf16(s: &str, byte: usize) -> usize {
    s[..byte.min(s.len())].chars().map(char::len_utf16).sum()
}

struct WireKeys(HashMap<usize, NodeId>);

/// The browser measurer, OWNED: `xsvg_wasm::JsMeasurer` borrows its two JS
/// functions per call, which is right for a one-shot compile but cannot sit
/// inside the measurement cache a document keeps across flushes. This holds
/// the handles and builds the borrowing adapter per measurement (two
/// references, free).
struct OwnedJsMeasurer {
    measure: js_sys::Function,
    metrics: js_sys::Function,
}

impl xsvg_core::Measurer for OwnedJsMeasurer {
    fn measure(&self, text: &str, style: &xsvg_core::TextStyle, size: f64) -> f64 {
        JsMeasurer::new(&self.measure, &self.metrics).measure(text, style, size)
    }
    fn font_metrics(&self, style: &xsvg_core::TextStyle, size: f64) -> xsvg_core::FontMetrics {
        JsMeasurer::new(&self.measure, &self.metrics).font_metrics(style, size)
    }
}

/// The measurement cache a document keeps across flushes (upstream
/// `MeasureCache`, docs/Compile Session.md §5): a word measured once in a
/// font is never sent across the wasm↔JS boundary again. Keyed by the JS
/// functions it was built over, so a host that swaps its seams gets a fresh
/// one; dropped on `invalidateRender` (font availability changed).
type Measurer = xsvg_core::MeasureCache<OwnedJsMeasurer>;
impl xsvg_core::NodeKeys for WireKeys {
    fn key(&self, byte_start: usize) -> Option<String> {
        self.0.get(&byte_start).map(|id| id.wire())
    }
}

/// BLAKE3-256 of the bytes as lowercase hex — an asset's identity
/// (`docs/Assets.md` §1). The same function the native store uses, so a
/// browser and a desktop app name the same bytes the same way.
/// The process-wide mutation counter (docs/Queries.md §3): moves on every
/// change to any document, open transactions, undo and checkout included.
/// A host caches query answers until it moves.
#[wasm_bindgen(js_name = mutationCount)]
pub fn mutation_count() -> u32 {
    xsvg_dom::mutations()
}

/// The mutation count excluding splices into existing text nodes. Attribute,
/// name and hierarchy queries can cache against this clock.
#[wasm_bindgen(js_name = elementMutationCount)]
pub fn element_mutation_count() -> u32 {
    xsvg_dom::element_mutations()
}

/// The counter's byte address in this module's linear memory, fixed for the
/// module's life (a static): read it as a `Uint32Array` over `wasmMemory()`
/// to check for changes without a call across the boundary.
#[wasm_bindgen(js_name = mutationCountAddress)]
pub fn mutation_count_address() -> u32 {
    &xsvg_dom::MUTATIONS as *const _ as u32
}

/// This module's linear memory (for `mutationCountAddress`).
#[wasm_bindgen(js_name = wasmMemory)]
pub fn wasm_memory() -> JsValue {
    wasm_bindgen::memory()
}

// ---- path geometry (xsvg-path; docs/Editing.md §8): d in, d out, no document

/// What the editor reads of path data (`xsvg_path::path_info`), as JSON.
/// The compiler's own elements as a manifest (xsvg `describe`,
/// docs/Extensibility.md §11): every `x:` element with its parameters —
/// kind, default, `min`, `max`, `step`, the enum's values — as JSON, for a
/// property panel that steps a number by the schema's step. Pure.
#[wasm_bindgen(js_name = schemaManifest)]
pub fn schema_manifest() -> String {
    xsvg_core::describe_impl()
}

/// One authored path shared between inspection, selection and direct editing.
#[wasm_bindgen]
pub struct PathIndex(xsvg_path::IndexedPath);
#[wasm_bindgen(js_name = indexPath)]
pub fn index_path(d: &str) -> PathIndex {
    PathIndex(xsvg_path::IndexedPath::new(d))
}
#[wasm_bindgen]
impl PathIndex {
    /// Segment count for the cache budget, component count, and open-spine eligibility.
    pub fn summary(&self) -> Vec<u32> {
        vec![
            self.0.segment_count() as u32,
            self.0.component_count() as u32,
            self.0.is_open_spine() as u32,
        ]
    }
    #[wasm_bindgen(js_name = nearestT)]
    pub fn nearest_t(&self, ordinal: usize, x: f64, y: f64) -> f64 {
        self.0
            .nearest_t(ordinal, xsvg_path::Pt::new(x, y))
            .unwrap_or(f64::NAN)
    }
    pub fn positions(&self) -> Vec<f64> {
        self.0.positions()
    }
    pub fn components(&self) -> String {
        serde_json::to_string(&self.0.components()).unwrap()
    }
    pub fn nearby(&self, x: f64, y: f64, radius: f64) -> String {
        serde_json::to_string(&self.0.nearby(x, y, radius)).unwrap()
    }
    pub fn report(&self) -> String {
        serde_json::to_string(&self.0.report()).unwrap()
    }
}

#[wasm_bindgen(js_name = pathInfo)]
pub fn path_info(d: &str) -> String {
    serde_json::to_string(&xsvg_path::path_info(d)).unwrap_or_else(|_| "null".into())
}
/// Path data with one edit applied (`xsvg_path::edit_path`); `op` is a
/// JSON `PathOp` (`{"op":"moveAnchors","anchors":[1],"dx":5,"dy":0}`).
#[wasm_bindgen(js_name = editPath)]
pub fn edit_path(d: &str, op: &str) -> Result<String, JsError> {
    let op: xsvg_path::PathOp =
        serde_json::from_str(op).map_err(|e| JsError::new(&format!("bad path op: {e}")))?;
    Ok(xsvg_path::edit_path(d, &op))
}
/// The parameter of the point nearest (x, y) on the segment INTO the
/// anchor at `ordinal` (a press on a curve); NaN for none.
#[wasm_bindgen(js_name = nearestT)]
pub fn nearest_t(d: &str, ordinal: usize, x: f64, y: f64) -> f64 {
    xsvg_path::IndexedPath::new(d)
        .nearest_t(ordinal, xsvg_path::Pt::new(x, y))
        .unwrap_or(f64::NAN)
}
/// A basic shape's path data from its attributes (JSON `[[name, value]]`);
/// null for an element that is not one.
#[wasm_bindgen(js_name = shapeToPath)]
pub fn shape_to_path(name: &str, attrs: &str) -> Option<String> {
    let attrs: Vec<(String, String)> = serde_json::from_str(attrs).ok()?;
    xsvg_path::shape_to_d(name, &attrs)
}

#[wasm_bindgen(js_name = assetHash)]
pub fn asset_hash(bytes: &[u8]) -> String {
    xsvg_store::asset_hex(blake3::hash(bytes).as_bytes())
}

fn text_layout_json(tl: &xsvg_core::TextLayout, ser: &xsvg_dom::Serialized) -> serde_json::Value {
    let wire_at = |start: usize| ser.starts.get(&start).map(|n| n.wire());
    let paras: Vec<serde_json::Value> = tl
        .paras
        .iter()
        .map(|p| {
            serde_json::json!({
                // the paragraph's own node: <x:p>, or the textbox itself
                "node": wire_at(p.span.0),
                "style": {
                    "family": p.style.family,
                    "size": p.style.size,
                    "weight": p.style.weight,
                    "style": p.style.style,
                    "lineHeight": p.style.line_height,
                    "letterSpacing": p.style.letter_spacing,
                    "wordSpacing": p.style.word_spacing,
                    "textTransform": match p.style.text_transform {
                        xsvg_core::TextTransform::None => "none",
                        xsvg_core::TextTransform::Uppercase => "uppercase",
                        xsvg_core::TextTransform::Lowercase => "lowercase",
                    },
                },
                "anchor": p.anchor,
                "rtl": p.rtl,
                "metrics": {
                    "ascent": p.metrics.ascent,
                    "descent": p.metrics.descent,
                    "capHeight": p.metrics.cap_height,
                    "xHeight": p.metrics.x_height,
                },
                "words": p.words,
                "lines": p.lines.iter().map(|l| serde_json::json!({
                    "text": l.text,
                    "x": l.x,
                    "baseline": l.baseline,
                    "size": l.size,
                    "justifyWidth": l.justify_width,
                    "wordSpacing": l.word_spacing,
                    "words": [l.words.0, l.words.1],
                    "overflow": l.overflow,
                })).collect::<Vec<_>>(),
            })
        })
        .collect();
    serde_json::json!({
        "content": [tl.content.0, tl.content.1, tl.content.2, tl.content.3],
        "paras": paras,
    })
}

#[wasm_bindgen]
pub struct KitDoc {
    batch_cache: std::cell::RefCell<BatchExportCache>,
    source_references: Option<(u32, references::SourceReferences)>,
    document_origin: Option<xsvg_store::DocumentOrigin>,
    repo: Repo,
    render: xsvg_render::RenderState,
    /// ChangeSets since the last delta pull — fed by an internal observer
    /// (commits AND replays), classified lazily at `takeRenderDelta`.
    pending: std::rc::Rc<std::cell::RefCell<Vec<ChangeSet>>>,
    /// Open multi-op transaction: (pre-minted commit id, eagerly applied ops).
    open: Option<(NodeId, Vec<xsvg_edit::Op>)>,
    /// How many of the open transaction's ops the render state has already
    /// been told about (`docs/Rendering.md` §6 gesture lane: a preview
    /// renders the uncommitted state; only the ops since the last pull are
    /// new dirt).
    open_rendered: usize,
    /// The workspace this document compiles through (`docs/Islands.md` §7):
    /// its `<use href="xsvg-doc://…">` links resolve to fellow members.
    workspace: Option<std::rc::Rc<std::cell::RefCell<workspace::Registry>>>,
    /// The measurement cache, kept across flushes (see [`Measurer`]).
    measurer: Option<Measurer>,
    /// Who is committing (`docs/Commands.md` §4): the command layer sets
    /// this around an agent's command so its commits carry
    /// `Origin::Programmatic` instead of `Origin::User`.
    programmatic: bool,
    /// The document parsed for questions (docs/Queries.md §2.2), with the
    /// mutation count it was made at: rebuilt on the first question after
    /// any change, so a render's many questions share one parse.
    held: std::cell::RefCell<Option<(u32, std::rc::Rc<xsvg_render::ParsedSource>)>>,
    // Theme tokens read element names and attributes, never character data.
    theme_json: std::cell::RefCell<Option<(u32, String)>>,
}

impl KitDoc {
    fn references(&mut self) -> (&xsvg_dom::Dom, &references::SourceReferences) {
        let dom = &self.repo.dom;
        let epoch = xsvg_dom::element_mutations();
        let cached = &mut self.source_references;
        if cached.as_ref().is_none_or(|(at, _)| *at != epoch) {
            *cached = Some((epoch, references::SourceReferences::build(dom)));
        }
        (dom, &cached.as_ref().unwrap().1)
    }

    /// Wrap a repo, wiring the internal ChangeSet accumulator. The initial
    /// full render covers everything before this point (imports included).
    fn with_repo(mut repo: Repo) -> KitDoc {
        let pending = std::rc::Rc::new(std::cell::RefCell::new(Vec::new()));
        let sink = pending.clone();
        repo.observe(move |cs: &ChangeSet| sink.borrow_mut().push(cs.clone()));
        KitDoc {
            batch_cache: Default::default(),
            source_references: None,
            document_origin: None,
            repo,
            render: xsvg_render::RenderState::new(),
            pending,
            open: None,
            open_rendered: 0,
            workspace: None,
            measurer: None,
            programmatic: false,
            held: std::cell::RefCell::new(None),
            theme_json: Default::default(),
        }
    }

    /// The origin a commit made now carries: a coalesced run is a gesture,
    /// otherwise the current actor's (`docs/Commands.md` §4).
    fn origin_for(&self, coalesce: Option<u64>) -> Origin {
        if coalesce.is_some() {
            Origin::Gesture
        } else if self.programmatic {
            Origin::Programmatic
        } else {
            Origin::User
        }
    }

    fn meta(&self, label: &str, coalesce: Option<u64>) -> TxnMeta {
        TxnMeta {
            label: label.to_owned(),
            origin: self.origin_for(coalesce),
            coalesce_key: coalesce,
            at_ms: now_ms(),
        }
    }

    /// Take the measurement cache for a compile — the kept one when it was
    /// built over these same JS functions, a fresh one otherwise. Taken out
    /// of `self` for the call (the render state borrows `self` mutably) and
    /// put back with `keep_measurer`.
    fn take_measurer(
        &mut self,
        measure: &js_sys::Function,
        metrics: &js_sys::Function,
    ) -> Measurer {
        match self.measurer.take() {
            Some(m)
                if m.inner().measure.loose_eq(measure) && m.inner().metrics.loose_eq(metrics) =>
            {
                m
            }
            _ => xsvg_core::MeasureCache::new(OwnedJsMeasurer {
                measure: measure.clone(),
                metrics: metrics.clone(),
            }),
        }
    }

    fn keep_measurer(&mut self, m: Measurer) {
        self.measurer = Some(m);
    }

    fn mesh_platform<'a>(
        &'a self,
        measure: &'a js_sys::Function,
        metrics: &'a js_sys::Function,
        rasterize: &'a js_sys::Function,
        outline_run: &'a js_sys::Function,
        advances: &'a js_sys::Function,
    ) -> impl xsvg_core::Host + 'a {
        xsvg_core::Platform::new(
            JsMeasurer::new(measure, metrics),
            JsShaper::new(rasterize),
            JsOutliner::new(outline_run, advances),
        )
        .with_mesh_cache(self.render.mesh_cache())
    }

    fn resolver(&self) -> Option<workspace::WorkspaceResolver> {
        self.workspace
            .as_ref()
            .map(|r| workspace::WorkspaceResolver(r.clone()))
    }
}

#[wasm_bindgen]
impl KitDoc {
    /// A fresh, empty document.
    #[wasm_bindgen(constructor)]
    pub fn new() -> KitDoc {
        KitDoc::with_repo(Repo::new(1))
    }

    /// Import `.xsvg` text as a new document (one Import-origin commit,
    /// `docs/Format.md` §12).
    #[wasm_bindgen(js_name = importXsvg)]
    pub fn import_xsvg(text: &str) -> Result<KitDoc, JsError> {
        // Parse once up front for a typed error…
        xsvg_edit::import_xml(text, &mut xsvg_edit::SiteClock::new(0)).map_err(err)?;
        let mut repo = Repo::new(1);
        let text = text.to_owned();
        repo.commit_with("Import", Origin::Import, None, move |_, clock| {
            let (_, ops) = xsvg_edit::import_xml(&text, clock).expect("validated above");
            ops
        });
        Ok(KitDoc::with_repo(repo))
    }

    /// Deliver ChangeSets (JSON string) for every commit AND every replay
    /// (undo/redo/checkout) — the render loop's feed.
    ///
    /// RE-ENTRANCY: the callback fires while this document is still (mutably)
    /// borrowed by the operation that caused it. Calling ANY KitDoc method
    /// synchronously from the callback throws wasm-bindgen's recursive-borrow
    /// error — defer with `queueMicrotask` (the host does; do the same).
    #[wasm_bindgen(js_name = setOnChange)]
    pub fn set_on_change(&mut self, f: js_sys::Function) {
        self.repo.observe(move |cs: &ChangeSet| {
            let _ = f.call1(&JsValue::NULL, &json_out(changeset_json(cs)));
        });
    }

    // ---------------------------------------------------------------- render

    /// Full compile of the current state, keyed: every emitted element carries
    /// `data-xsvg-node="n…"`. Seam callbacks as in v1's `compile`
    /// (measure/metrics: canvas; rasterize: svg probe; outline/advance:
    /// opentype.js or stubs).
    ///
    /// Total over every reachable history state: a document with no root
    /// element (fresh `new()`, or undone past the first commit) renders as
    /// `""` — hosts show a blank canvas — instead of a compiler parse error.
    #[allow(clippy::too_many_arguments)]
    #[wasm_bindgen(js_name = renderFull)]
    pub fn render_full(
        &self,
        quality: &str,
        measure: &js_sys::Function,
        metrics: &js_sys::Function,
        rasterize: &js_sys::Function,
        outline_run: &js_sys::Function,
        advances: &js_sys::Function,
        rasterize_at_display_resolution: Option<f64>,
    ) -> Result<String, JsError> {
        let dom = &self.repo.dom;
        if !dom
            .children(DOC_NODE)
            .into_iter()
            .any(|c| dom.is_element(c))
        {
            return Ok(String::new());
        }
        let ser = serialize(&self.repo.dom, WhitespaceMode::Verbatim);
        let keys = WireKeys(ser.starts.iter().map(|(start, id)| (*start, *id)).collect());
        let resolver = self.resolver();
        let platform = xsvg_core::Platform::new(
            JsMeasurer::new(measure, metrics),
            JsShaper::new(rasterize),
            JsOutliner::new(outline_run, advances),
        )
        .with_resolver(
            resolver
                .as_ref()
                .map(|r| r as &dyn xsvg_core::Resolver)
                .unwrap_or(&xsvg_core::NoResolver),
        )
        .with_keys(keys)
        .with_mesh_cache(self.render.mesh_cache());
        xsvg_core::compile_with(
            &ser.text,
            &xsvg_core::Options {
                quality,
                sourcemap: true,
                rasterize_at_display_resolution,
                ..Default::default()
            },
            &platform,
        )
        .map_err(err)
    }

    /// Pull the pending [`RenderDelta`] as JSON (`docs/Rendering.md` §4):
    /// classifies every ChangeSet since the last pull, recompiles dirty
    /// fragments + dependents, and clears the dirt. First pull (and fallback
    /// rows) is a `full` delta in the same shape. Seams as in `renderFull`.
    #[allow(clippy::too_many_arguments)]
    #[wasm_bindgen(js_name = takeRenderDelta)]
    pub fn take_render_delta(
        &mut self,
        quality: &str,
        measure: &js_sys::Function,
        metrics: &js_sys::Function,
        rasterize: &js_sys::Function,
        outline_run: &js_sys::Function,
        advances: &js_sys::Function,
        textbox: Option<String>,
    ) -> Result<String, JsError> {
        // The gesture lane (`docs/Rendering.md` §6): a pull mid-transaction
        // renders the uncommitted state — the ops applied since the last
        // pull are noted as dirt. Commit retains only unpreviewed operations
        // as new render dirt, so releasing a gesture does not compile the
        // already displayed state again.
        if let Some((_, buf)) = &self.open {
            if buf.len() > self.open_rendered {
                let cs = ChangeSet::from_ops(&self.repo.dom, &buf[self.open_rendered..]);
                self.pending.borrow_mut().push(cs);
            }
            self.open_rendered = buf.len();
        }
        for cs in self.pending.borrow_mut().drain(..) {
            self.render.note(&self.repo.dom, &cs);
        }
        let m = self.take_measurer(measure, metrics);
        let sh = JsShaper::new(rasterize);
        let o = JsOutliner::new(outline_run, advances);
        let resolver = self.resolver();
        let seams = xsvg_render::Seams {
            measurer: &m,
            shaper: &sh,
            outliner: &o,
            resolver: resolver.as_ref().map(|r| r as &dyn xsvg_core::Resolver),
        };
        let target = textbox.as_deref().map(nid).transpose()?;
        // Authored queries can share this parse only if display overrides
        // describe exactly the same attributes as the source document.
        let share = target.is_some()
            && self.render.overrides().iter().all(|(id, attrs)| {
                attrs.iter().all(|(name, value)| {
                    let key = match name.split_once(':') {
                        Some((p, n)) => xsvg_dom::RawName::prefixed(p, n),
                        None => xsvg_dom::RawName::local(name.as_str()),
                    };
                    self.repo.dom.attr(*id, &key) == value.as_deref()
                })
            });
        let mut layout = None;
        let delta = self.render.take_delta_with_layout(
            &self.repo.dom,
            quality,
            &seams,
            target,
            |tl, source| {
                layout = Some(tl.map(|tl| text_layout_json(&tl, source.source())));
                if share {
                    *self.held.borrow_mut() = Some((xsvg_dom::mutations(), source));
                }
            },
        );
        self.keep_measurer(m);
        let delta = delta.map_err(err)?;
        #[derive(serde::Serialize)]
        struct EditorDelta {
            #[serde(flatten)]
            delta: xsvg_render::RenderDelta,
            #[serde(rename = "textLayout", skip_serializing_if = "Option::is_none")]
            layout: Option<Option<serde_json::Value>>,
        }
        Ok(serde_json::to_string(&EditorDelta { delta, layout }).expect("delta serializes"))
    }

    /// Source mesh nodes in document order, addressed by stable wire id.
    #[wasm_bindgen(js_name = meshDefinitions)]
    pub fn mesh_definitions(
        &self,
        measure: &js_sys::Function,
        metrics: &js_sys::Function,
        rasterize: &js_sys::Function,
        outline_run: &js_sys::Function,
        advances: &js_sys::Function,
    ) -> Result<Vec<String>, JsError> {
        let platform = self.mesh_platform(measure, metrics, rasterize, outline_run, advances);
        self.with_parse(|h| {
            xsvg_core::CompileSession::from_parsed(&platform, h.doc(), "balanced", false, "")
                .mesh_definitions()
                .into_iter()
                .filter_map(|(at, _)| h.node_at(at).map(|id| id.wire()))
                .collect()
        })
    }

    /// Standalone preview sharing the canvas fit cache and the document query parse.
    #[allow(clippy::too_many_arguments)]
    #[wasm_bindgen(js_name = meshSwatch)]
    pub fn mesh_swatch(
        &self,
        node: &str,
        quality: &str,
        measure: &js_sys::Function,
        metrics: &js_sys::Function,
        rasterize: &js_sys::Function,
        outline_run: &js_sys::Function,
        advances: &js_sys::Function,
    ) -> Result<String, JsError> {
        let id = nid(node)?;
        let platform = self.mesh_platform(measure, metrics, rasterize, outline_run, advances);
        self.with_parse(|h| {
            let at = h.offset_of(id).ok_or("missing mesh node")?;
            let swatch =
                xsvg_core::CompileSession::from_parsed(&platform, h.doc(), quality, false, "")
                    .mesh_swatch(at)?;
            Ok::<_, String>(
                serde_json::json!({
                    "svg": swatch.svg, "bounds": swatch.bounds, "key": swatch.key.to_string()
                })
                .to_string(),
            )
        })?
        .map_err(err)
    }

    /// Full delta for a newly attached view, using already compiled output.
    #[wasm_bindgen(js_name = cachedRenderDelta)]
    pub fn cached_render_delta(&self, omit: Option<Vec<String>>) -> String {
        let omitted = omit
            .into_iter()
            .flatten()
            .filter_map(|id| NodeId::from_wire(&id))
            .collect();
        serde_json::to_string(&self.render.cached_delta_excluding(&omitted))
            .expect("render snapshot serializes")
    }

    /// Render `node`'s attribute `name` as `value` — or, given null, as if
    /// it were absent — whatever the document says (docs/Rendering.md §3.2):
    /// display-only editor state, such as a text box showing its overflow
    /// while it is edited. Never written to the document or its history;
    /// text layout and caret stops follow it (they describe what is drawn).
    /// The node's fragment re-emits on the next `takeRenderDelta`.
    #[wasm_bindgen(js_name = overrideRenderAttr)]
    pub fn override_render_attr(
        &mut self,
        node: &str,
        name: &str,
        value: Option<String>,
    ) -> Result<(), JsError> {
        let id = nid(node)?;
        self.render.override_attr(&self.repo.dom, id, name, value);
        Ok(())
    }

    /// Drop a render override: the document's value renders again.
    #[wasm_bindgen(js_name = clearRenderOverride)]
    pub fn clear_render_override(&mut self, node: &str, name: &str) -> Result<(), JsError> {
        let id = nid(node)?;
        self.render.clear_override(&self.repo.dom, id, name);
        Ok(())
    }

    // ------------------------------------------------------------- queries
    // The compiler's answers about the document (docs/Queries.md §2.2,
    // upstream Incremental.md §10), from the held parse. Node ids in, wire ids
    // out: every source offset in an answer comes back as the node there.

    /// Run `f` on the held parse, (re)parsing first when the document changed.
    fn with_parse<R>(&self, f: impl FnOnce(&xsvg_render::ParsedSource) -> R) -> Result<R, JsError> {
        let now = xsvg_dom::mutations();
        let mut slot = self.held.borrow_mut();
        if slot
            .as_ref()
            .is_none_or(|(at, h)| *at != now || h.scope().is_some())
        {
            *slot = Some((
                now,
                std::rc::Rc::new(
                    xsvg_render::ParsedSource::new(serialize(
                        &self.repo.dom,
                        WhitespaceMode::Verbatim,
                    ))
                    .map_err(|e| JsError::new(&e))?,
                ),
            ));
        }
        Ok(f(&slot.as_ref().expect("just made").1))
    }

    // A projected textbox contains its complete text, inherited attributes and
    // theme. Whole-document queries and queries for other nodes keep with_parse.
    fn with_text_parse<R>(
        &self,
        id: NodeId,
        f: impl FnOnce(&xsvg_render::ParsedSource) -> R,
    ) -> Result<R, JsError> {
        if let Some((at, source)) = self.held.borrow().as_ref() {
            if *at == xsvg_dom::mutations()
                && source
                    .scope()
                    .is_none_or(|root| self.repo.dom.is_self_or_ancestor(root, id))
            {
                return Ok(f(source));
            }
        }
        if let Some(source) = self.render.authored_text_source(&self.repo.dom, id) {
            let source = std::rc::Rc::new(source.map_err(err)?);
            let answer = f(&source);
            *self.held.borrow_mut() = Some((xsvg_dom::mutations(), source));
            return Ok(answer);
        }
        self.with_parse(f)
    }

    /// The effective value of each of `properties` (JSON array of names) on
    /// `node`, by the compiler's cascade: `[{property, value, computed,
    /// source: {kind: own|token|inherited|implied|initial, token?, from?}}]`,
    /// `from` the enclosing node that supplied it. `null` for a node the
    /// parse has no element for.
    #[wasm_bindgen(js_name = queryResolved)]
    pub fn query_resolved(&self, node: &str, properties: &str) -> Result<String, JsError> {
        let id = nid(node)?;
        let props: Vec<String> = serde_json::from_str(properties).map_err(err)?;
        let refs: Vec<&str> = props.iter().map(String::as_str).collect();
        self.with_text_parse(id, |h| {
            let Some(rs) = h.offset_of(id).and_then(|at| h.doc().resolved(at, &refs)) else { return "null".to_owned() };
            let out: Vec<serde_json::Value> = rs
                .iter()
                .map(|r| {
                    let source = match &r.source {
                        xsvg_core::Source::Own => serde_json::json!({ "kind": "own" }),
                        xsvg_core::Source::Token(t) => serde_json::json!({ "kind": "token", "token": t }),
                        xsvg_core::Source::Inherited { from, token } => serde_json::json!({
                            "kind": "inherited",
                            "from": h.node_at(*from).map(|n| n.wire()),
                            "token": token,
                        }),
                        xsvg_core::Source::Implied => serde_json::json!({ "kind": "implied" }),
                        xsvg_core::Source::Initial => serde_json::json!({ "kind": "initial" }),
                    };
                    serde_json::json!({ "property": r.property, "value": r.value, "computed": r.computed, "source": source })
                })
                .collect();
            serde_json::Value::Array(out).to_string()
        })
    }

    /// The theme's tokens as the compiler loaded them (`x:doc` excluded,
    /// later wins, document order): `{colors: [{name, value}], fonts:
    /// [{name, props: {property: value}}]}`.
    #[wasm_bindgen(js_name = queryTheme)]
    pub fn query_theme(&self) -> Result<String, JsError> {
        let revision = xsvg_dom::element_mutations();
        if let Some((stamp, json)) = self.theme_json.borrow().as_ref() {
            if *stamp == revision {
                return Ok(json.clone());
            }
        }
        let json = self.with_parse(|h| {
            let t = h.doc().theme();
            serde_json::json!({
                "colors": t.colors.iter().map(|(n, v)| serde_json::json!({ "name": n, "value": v })).collect::<Vec<_>>(),
                "fonts": t.fonts.iter().map(|(n, ps)| serde_json::json!({
                    "name": n,
                    "props": ps.iter().map(|(k, v)| (k.clone(), serde_json::Value::String(v.clone()))).collect::<serde_json::Map<_, _>>(),
                })).collect::<Vec<_>>(),
            })
            .to_string()
        })?;
        *self.theme_json.borrow_mut() = Some((revision, json.clone()));
        Ok(json)
    }

    /// `node`'s text as pieces, each in the style it renders in (UTF-16
    /// offsets into its text content, a `<tbreak/>` one): `[{start, end,
    /// family, size, weight, style, fill, decoration, highlight, shift,
    /// href, border: {width, color, opacity} | null}]`. `null` when the
    /// node holds no text. A box of paragraphs answers per paragraph.
    #[wasm_bindgen(js_name = queryTextStyle)]
    pub fn query_text_style(&self, node: &str) -> Result<String, JsError> {
        let id = nid(node)?;
        self.with_text_parse(id, |h| {
            let Some(ps) = h.offset_of(id).and_then(|at| h.doc().text_style(at)) else { return "null".to_owned() };
            serde_json::Value::Array(
                ps.iter()
                    .map(|p| serde_json::json!({
                        "start": p.start, "end": p.end, "family": p.family, "size": p.size,
                        "weight": p.weight, "style": p.style, "fill": p.fill,
                        "decoration": p.decoration, "highlight": p.highlight, "shift": p.shift, "href": p.href,
                        "border": p.border.as_ref().map(|b| serde_json::json!({ "width": b.width, "color": b.color, "opacity": b.opacity })),
                    }))
                    .collect(),
            )
            .to_string()
        })
    }

    /// A box's (or list's) block leaves in reading order: `[{id, kind: "p"} |
    /// {id, kind: "li", level, list, marker}]`, `list` the list's node.
    /// `[]` for a box of one flow; `null` for anything else.
    #[wasm_bindgen(js_name = queryBlocks)]
    pub fn query_blocks(&self, node: &str) -> Result<String, JsError> {
        let id = nid(node)?;
        self.with_text_parse(id, |h| {
            let Some(bs) = h.offset_of(id).and_then(|at| h.doc().blocks(at)) else {
                return "null".to_owned();
            };
            serde_json::Value::Array(
                bs.iter()
                    .map(|b| {
                        let id = h.node_at(b.start).map(|n| n.wire());
                        match &b.kind {
                            xsvg_core::BlockKind::Paragraph => {
                                serde_json::json!({ "id": id, "kind": "p" })
                            }
                            xsvg_core::BlockKind::Item {
                                level,
                                list,
                                marker,
                            } => serde_json::json!({
                                "id": id, "kind": "li", "level": level,
                                "list": h.node_at(*list).map(|n| n.wire()), "marker": marker,
                            }),
                        }
                    })
                    .collect(),
            )
            .to_string()
        })
    }

    /// Which run attributes `node`'s text draws: `{typography, fill, border,
    /// highlight, decoration, shift, href}`; `null` when it holds no text.
    #[wasm_bindgen(js_name = queryRunSupport)]
    pub fn query_run_support(&self, node: &str) -> Result<String, JsError> {
        let id = nid(node)?;
        self.with_text_parse(id, |h| match h.offset_of(id).and_then(|at| h.doc().run_support(at)) {
            Some(r) => serde_json::json!({
                "typography": r.typography, "fill": r.fill, "border": r.border, "highlight": r.highlight,
                "decoration": r.decoration, "shift": r.shift, "href": r.href,
            })
            .to_string(),
            None => "null".to_owned(),
        })
    }

    /// The corners the shape at `node` draws (xsvg §5.4 `x:corners`), for an
    /// editor's corner widget: per corner `{anchor, at, requested,
    /// effective, clamped, from, to, center}` (points as `[x, y]` in the
    /// node's own space; `center` null for a chamfer). `null` for a node
    /// that is no shape or has no corners.
    #[wasm_bindgen(js_name = queryCorners)]
    pub fn query_corners(&self, node: &str) -> Result<String, JsError> {
        let id = nid(node)?;
        self.with_parse(|h| match h.offset_of(id).and_then(|at| h.doc().corners(at)) {
            Some(cs) => serde_json::json!(cs
                .iter()
                .map(|c| serde_json::json!({
                    "anchor": c.anchor, "at": [c.at.0, c.at.1], "requested": c.requested, "effective": c.effective,
                    "clamped": c.clamped, "from": [c.from.0, c.from.1], "to": [c.to.0, c.to.1],
                    "center": c.center.map(|p| vec![p.0, p.1]),
                }))
                .collect::<Vec<_>>())
            .to_string(),
            None => "null".to_owned(),
        })
    }

    /// Debug oracle (`docs/Rendering.md` §6): assert the delta-maintained
    /// cache equals a from-scratch compile. Dev/CI only — a full compile per
    /// call. Throws on divergence.
    ///
    /// Ok(()) without checking while a transaction is open: mid-txn the DOM
    /// carries eagerly-applied ops the cache hasn't seen, so "divergence" is
    /// guaranteed and meaningless. Hosts that verify on idle need no guard —
    /// the flush after commit() schedules the next verify anyway.
    #[allow(clippy::too_many_arguments)]
    #[wasm_bindgen(js_name = verifyRender)]
    pub fn verify_render(
        &mut self,
        quality: &str,
        measure: &js_sys::Function,
        metrics: &js_sys::Function,
        rasterize: &js_sys::Function,
        outline_run: &js_sys::Function,
        advances: &js_sys::Function,
    ) -> Result<(), JsError> {
        if self.open.is_some() {
            return Ok(());
        }
        let m = self.take_measurer(measure, metrics);
        let sh = JsShaper::new(rasterize);
        let o = JsOutliner::new(outline_run, advances);
        let resolver = self.resolver();
        let seams = xsvg_render::Seams {
            measurer: &m,
            shaper: &sh,
            outliner: &o,
            resolver: resolver.as_ref().map(|r| r as &dyn xsvg_core::Resolver),
        };
        let r = self.render.verify(&self.repo.dom, quality, &seams);
        self.keep_measurer(m);
        r.map_err(err)
    }

    /// Host-side invalidation (font loads, quality change): next pull is full.
    #[wasm_bindgen(js_name = invalidateRender)]
    pub fn invalidate_render(&mut self) {
        self.render.invalidate_all("host invalidation");
        // font availability may have changed: measurements are stale
        self.measurer = None;
    }

    /// Compile through `ws` from now on (`docs/Islands.md` §7): island links
    /// resolve to fellow members' published state. The next pull is full so
    /// links that degraded before now bake.
    #[wasm_bindgen(js_name = attachWorkspace)]
    pub fn attach_workspace(&mut self, ws: &Workspace) {
        self.workspace = Some(ws.registry.clone());
        self.render.invalidate_all("workspace attached");
    }

    /// Cross-document invalidation: island `id` changed, so every fragment
    /// whose bake resolved it re-emits on the next pull. Cheap when this
    /// document never linked it. The host calls this on every member the
    /// workspace names as a dependent, then refreshes that member's views.
    #[wasm_bindgen(js_name = islandChanged)]
    pub fn island_changed(&mut self, id: &str) -> Result<bool, JsError> {
        let id = xsvg_store::parse_doc_hex(id)
            .ok_or_else(|| JsError::new(&format!("bad document id: {id}")))?;
        let before = self.render.islands_used().contains(&id);
        self.render.island_changed(id);
        Ok(before)
    }

    /// Islands the current render depends on (transitively). JSON array of hex.
    #[wasm_bindgen(js_name = islandsUsed)]
    pub fn islands_used(&self) -> JsValue {
        let ids: Vec<String> = self
            .render
            .islands_used()
            .into_iter()
            .map(xsvg_store::doc_hex)
            .collect();
        json_out(serde_json::json!(ids))
    }

    /// Rendered text geometry of an `<x:textbox>` (docs/Text.md; upstream seam
    /// `text_layout_impl`, docs/Incremental.md §6): JSON `{content, paras}`
    /// with per-paragraph wire ids, rendered style/metrics, wrap words, and
    /// placed lines — the caret substrate. Returns the string "null" when
    /// `node` is not a textbox (or renders to nothing). Read-only; legal
    /// mid-transaction, reflecting eagerly-applied ops like `nodeInfo`.
    #[allow(clippy::too_many_arguments)]
    #[wasm_bindgen(js_name = textLayout)]
    pub fn text_layout(
        &self,
        node: &str,
        quality: &str,
        measure: &js_sys::Function,
        metrics: &js_sys::Function,
        rasterize: &js_sys::Function,
        outline_run: &js_sys::Function,
        advances: &js_sys::Function,
    ) -> Result<String, JsError> {
        let id = nid(node)?;
        let ser = serialize_with(
            &self.repo.dom,
            WhitespaceMode::Verbatim,
            self.render.overrides(),
        ); // what is rendered: overrides apply
           // wire id → byte offset via the span table (the reverse of `starts`)
        let Some((&offset, _)) = ser.starts.iter().find(|(_, nid)| **nid == id) else {
            return Ok("null".into());
        };
        let m = JsMeasurer::new(measure, metrics);
        let sh = JsShaper::new(rasterize);
        let o = JsOutliner::new(outline_run, advances);
        let Some(tl) = xsvg_core::text_layout_impl(&ser.text, offset, quality, &m, &sh, &o) else {
            return Ok("null".into());
        };
        Ok(text_layout_json(&tl, &ser).to_string())
    }

    /// How big an `<x:textbox>` must be to hold its content (upstream seam
    /// `measure_textbox_impl`, docs/Incremental.md §8): JSON `{width, height}` —
    /// the box laid out at its authored width with height unbounded, the outer
    /// height the cap band of its stacked blocks plus padding, the outer width
    /// the widest line plus padding (at most the authored width). The paste flow
    /// inserts with the max width and a placeholder height, asks, and writes the
    /// answer back in the same transaction. The string "null" when `node` is not
    /// a rectangular textbox. Read-only; legal mid-transaction, like `textLayout`.
    #[allow(clippy::too_many_arguments)]
    #[wasm_bindgen(js_name = measureTextbox)]
    pub fn measure_textbox(
        &self,
        node: &str,
        quality: &str,
        measure: &js_sys::Function,
        metrics: &js_sys::Function,
        rasterize: &js_sys::Function,
        outline_run: &js_sys::Function,
        advances: &js_sys::Function,
    ) -> Result<String, JsError> {
        let id = nid(node)?;
        let ser = serialize(&self.repo.dom, WhitespaceMode::Verbatim);
        let Some((&offset, _)) = ser.starts.iter().find(|(_, nid)| **nid == id) else {
            return Ok("null".into());
        };
        let m = JsMeasurer::new(measure, metrics);
        let sh = JsShaper::new(rasterize);
        let o = JsOutliner::new(outline_run, advances);
        let Some(size) = xsvg_core::measure_textbox_impl(&ser.text, offset, quality, &m, &sh, &o)
        else {
            return Ok("null".into());
        };
        Ok(serde_json::json!({ "width": size.width, "height": size.height }).to_string())
    }

    /// Caret stops on OUTLINED text (docs/Text.md §8): an `<x:textbox
    /// outline="true">`, warped or not, or an `<x:textpath>` with a geometric
    /// effect. `{runs: [{text, stops: [{top: [x, y], bottom: [x, y]}]}]}` in the
    /// user space of the paths the compile emitted for the node (the keyed
    /// element's CTM maps it to the screen); `text.chars().count() + 1` stops
    /// per run, stop i before scalar i. The string "null" when the node renders
    /// live text instead (no outline, or the outliner declined: `charGeometry`'s
    /// case). Read-only; legal mid-transaction, like `textLayout`.
    #[allow(clippy::too_many_arguments)]
    #[wasm_bindgen(js_name = caretStops)]
    pub fn caret_stops(
        &self,
        node: &str,
        quality: &str,
        measure: &js_sys::Function,
        metrics: &js_sys::Function,
        rasterize: &js_sys::Function,
        outline_run: &js_sys::Function,
        advances: &js_sys::Function,
    ) -> Result<String, JsError> {
        let id = nid(node)?;
        let ser = serialize_with(
            &self.repo.dom,
            WhitespaceMode::Verbatim,
            self.render.overrides(),
        ); // what is rendered: overrides apply
        let Some((&offset, _)) = ser.starts.iter().find(|(_, nid)| **nid == id) else {
            return Ok("null".into());
        };
        let m = JsMeasurer::new(measure, metrics);
        let sh = JsShaper::new(rasterize);
        let o = JsOutliner::new(outline_run, advances);
        let Some(cs) = xsvg_core::caret_stops_impl(&ser.text, offset, quality, &m, &sh, &o) else {
            return Ok("null".into());
        };
        let runs: Vec<serde_json::Value> = cs
            .runs
            .iter()
            .map(|r| {
                serde_json::json!({
                    "text": r.text,
                    "stops": r.stops.iter().map(|s| serde_json::json!({
                        "top": [s.top.0, s.top.1],
                        "bottom": [s.bottom.0, s.bottom.1],
                    })).collect::<Vec<_>>(),
                })
            })
            .collect();
        Ok(serde_json::json!({ "runs": runs }).to_string())
    }

    /// Convert to path (xsvg docs/Incremental.md §11): the markup that replaces
    /// `node` in the source — its text as glyph paths under one group, a basic
    /// shape as its `<path>`, every unspent attribute as authored — as JSON
    /// `{ markup }`; or `{ error: { reason, family?, weight?, style? } }` when
    /// nothing converts (the font the outliner has no bytes for, or a named
    /// limit). `null` for an unknown node. Read-only: the host inserts the
    /// markup itself (`replaceNode`), so the edit is one commit of its own.
    #[allow(clippy::too_many_arguments)]
    #[wasm_bindgen(js_name = toPath)]
    pub fn to_path(
        &self,
        node: &str,
        quality: &str,
        measure: &js_sys::Function,
        metrics: &js_sys::Function,
        rasterize: &js_sys::Function,
        outline_run: &js_sys::Function,
        advances: &js_sys::Function,
    ) -> Result<String, JsError> {
        self.convert(
            node,
            quality,
            measure,
            metrics,
            rasterize,
            outline_run,
            advances,
            false,
        )
    }

    /// `toPath` with every arc of the result expanded to cubic Béziers (xsvg
    /// `to_spline`, Incremental.md §11): a circle as four cubics at its
    /// extremes, a rounded corner as one, for an editor whose path model has
    /// no arcs. The same answer shape as `toPath`.
    #[allow(clippy::too_many_arguments)]
    #[wasm_bindgen(js_name = toSpline)]
    pub fn to_spline(
        &self,
        node: &str,
        quality: &str,
        measure: &js_sys::Function,
        metrics: &js_sys::Function,
        rasterize: &js_sys::Function,
        outline_run: &js_sys::Function,
        advances: &js_sys::Function,
    ) -> Result<String, JsError> {
        self.convert(
            node,
            quality,
            measure,
            metrics,
            rasterize,
            outline_run,
            advances,
            true,
        )
    }

    #[allow(clippy::too_many_arguments)]
    fn convert(
        &self,
        node: &str,
        quality: &str,
        measure: &js_sys::Function,
        metrics: &js_sys::Function,
        rasterize: &js_sys::Function,
        outline_run: &js_sys::Function,
        advances: &js_sys::Function,
        spline: bool,
    ) -> Result<String, JsError> {
        let id = nid(node)?;
        let ser = serialize_with(
            &self.repo.dom,
            WhitespaceMode::Verbatim,
            self.render.overrides(),
        );
        let Some((&offset, _)) = ser.starts.iter().find(|(_, nid)| **nid == id) else {
            return Ok("null".into());
        };
        let m = JsMeasurer::new(measure, metrics);
        let sh = JsShaper::new(rasterize);
        let o = JsOutliner::new(outline_run, advances);
        let converted = if spline {
            xsvg_core::to_spline_impl(&ser.text, offset, quality, &m, &sh, &o)
        } else {
            xsvg_core::to_path_impl(&ser.text, offset, quality, &m, &sh, &o)
        };
        let out = match converted {
            Ok(markup) => serde_json::json!({ "markup": markup }),
            Err(e) => serde_json::json!({ "error": {
                "reason": e.reason, "family": e.family, "weight": e.weight, "style": e.style,
            } }),
        };
        Ok(out.to_string())
    }

    /// The operands of the `<x:boolean>` at `node` for the curve-keeping
    /// algebra (xsvg `boolean_operands`, Incremental.md §11; the kit's
    /// `xsvg-pathops-wasm` module runs it in a Worker): JSON `{ op, operands:
    /// [{ paths, evenOdd }], flat }` — each operand lowered as convert-to-path
    /// lowers it (text outlined, arcs as cubics) under its fill rule, the op
    /// by name, and the compiler's flattened result (`""` for an empty
    /// region, `null` for no geometry) that gates the curved one. `null` for
    /// a node that is not an `<x:boolean>` with a known op. Read-only.
    #[allow(clippy::too_many_arguments)]
    #[wasm_bindgen(js_name = booleanOperands)]
    pub fn boolean_operands(
        &self,
        node: &str,
        quality: &str,
        measure: &js_sys::Function,
        metrics: &js_sys::Function,
        rasterize: &js_sys::Function,
        outline_run: &js_sys::Function,
        advances: &js_sys::Function,
    ) -> Result<String, JsError> {
        let id = nid(node)?;
        let ser = serialize_with(
            &self.repo.dom,
            WhitespaceMode::Verbatim,
            self.render.overrides(),
        );
        let Some((&offset, _)) = ser.starts.iter().find(|(_, nid)| **nid == id) else {
            return Ok("null".into());
        };
        let m = JsMeasurer::new(measure, metrics);
        let sh = JsShaper::new(rasterize);
        let o = JsOutliner::new(outline_run, advances);
        let Some(b) = xsvg_core::boolean_operands_impl(&ser.text, offset, quality, &m, &sh, &o)
        else {
            return Ok("null".into());
        };
        let op = match b.op {
            xsvg_core::BoolOp::Union => "union",
            xsvg_core::BoolOp::Intersect => "intersect",
            xsvg_core::BoolOp::Subtract => "subtract",
            xsvg_core::BoolOp::Exclude => "exclude",
        };
        Ok(serde_json::json!({
            "op": op,
            "operands": b.operands.iter().map(|o| serde_json::json!({ "paths": o.paths, "evenOdd": o.even_odd })).collect::<Vec<_>>(),
            "flat": b.flat,
        })
        .to_string())
    }

    /// Path data with every arc as cubic Béziers (xsvg `arcs_to_cubics`,
    /// Incremental.md §11): at most a quarter turn per cubic, everything that
    /// is not an arc byte for byte as given, a degenerate arc dropped and a
    /// zero-radius one the line SVG draws. Pure: the document is not read.
    #[wasm_bindgen(js_name = arcsToCubics)]
    pub fn arcs_to_cubics(&self, d: &str) -> String {
        xsvg_core::arcs_to_cubics(d)
    }

    // ------------------------------------------------------------ owned txn
    // The multi-op transaction handle (docs/Transactions.md §1): begin() opens
    // a buffer, txn* calls validate + apply eagerly (each call atomic: a
    // failed call leaves the open txn intact), commit() seals everything as
    // ONE commit — one undo step, one SHA-1 pin — and rollback() restores the
    // document bit-exactly. History travel and single-txn edits are refused
    // while a transaction is open. Handle state lives on KitDoc because a
    // wasm-bindgen object cannot borrow the document across calls.

    /// Open a multi-op transaction. Errors if one is already open.
    pub fn begin(&mut self) -> Result<(), JsError> {
        if self.open.is_some() {
            return Err(JsError::new("a transaction is already open"));
        }
        let id = self.repo.mint_commit_id();
        self.open = Some((id, Vec::new()));
        self.open_rendered = 0;
        Ok(())
    }

    /// Seal the open transaction as one commit. Returns the commit id, or
    /// null if the transaction made no effective change.
    pub fn commit(&mut self, label: &str) -> Result<JsValue, JsError> {
        let (id, ops) = self
            .open
            .take()
            .ok_or_else(|| JsError::new("no open transaction"))?;
        // The observer sees the whole commit for history, but the renderer
        // already saw the previewed prefix. Preserve existing pending dirt
        // (including fused attributes), then replace this commit's observer
        // entry with just its unpreviewed tail.
        let unrendered = if self.open_rendered < ops.len() {
            Some(ChangeSet::from_ops(
                &self.repo.dom,
                &ops[self.open_rendered..],
            ))
        } else {
            None
        };
        let pending_before = self.pending.borrow().len();
        self.open_rendered = 0;
        let meta = TxnMeta {
            label: label.to_owned(),
            origin: self.origin_for(None),
            coalesce_key: None,
            at_ms: now_ms(),
        };
        let committed = self.repo.commit_applied(id, meta, ops);
        let mut pending = self.pending.borrow_mut();
        pending.truncate(pending_before);
        if let Some(cs) = unrendered {
            pending.push(cs);
        }
        Ok(match committed {
            Some((id, _)) => JsValue::from_str(&id.wire()),
            None => JsValue::NULL,
        })
    }

    /// Discard the open transaction: applied ops are inverted in reverse —
    /// the document is bit-identical to before `begin()`.
    pub fn rollback(&mut self) -> Result<(), JsError> {
        let (_, ops) = self
            .open
            .take()
            .ok_or_else(|| JsError::new("no open transaction"))?;
        xsvg_edit::apply_inverse(&mut self.repo.dom, &ops);
        // a preview rendered some of these ops: their inverses are dirt the
        // next pull must see, or the canvas keeps showing the discarded state
        if self.open_rendered > 0 {
            let inverse: Vec<xsvg_edit::Op> = ops.iter().rev().map(|o| o.invert()).collect();
            let cs = ChangeSet::from_ops(&self.repo.dom, &inverse);
            self.pending.borrow_mut().push(cs);
        }
        self.open_rendered = 0;
        Ok(())
    }

    #[wasm_bindgen(js_name = txnSetAttr)]
    pub fn txn_set_attr(
        &mut self,
        node: &str,
        name: &str,
        value: Option<String>,
    ) -> Result<(), JsError> {
        let id = nid(node)?;
        self.txn_step(move |tx| tx.set_attr(id, name, value.as_deref()))
    }

    /// A run attribute over a text element's whole value inside the open
    /// transaction (docs/Text.md §6): what `style_text_range` does from 0 to
    /// the end, so element attributes and the runs under them change in one
    /// commit (paint format).
    #[wasm_bindgen(js_name = txnStyleTextWhole)]
    pub fn txn_style_text_whole(
        &mut self,
        node: &str,
        name: &str,
        value: Option<String>,
    ) -> Result<(), JsError> {
        let id = nid(node)?;
        self.txn_step(move |tx| {
            let end = runs::editable_value(tx.dom(), id).len();
            if end == 0 {
                return Ok(());
            }
            runs::style_text_range(tx, id, 0, end, name, value.as_deref())
        })
    }

    /// Apply a run style while a gesture is open. Offsets use JS UTF-16 units.
    #[wasm_bindgen(js_name = txnStyleTextRange)]
    pub fn txn_style_text_range(
        &mut self,
        node: &str,
        start: usize,
        end: usize,
        name: &str,
        value: Option<String>,
    ) -> Result<(), JsError> {
        let id = nid(node)?;
        self.txn_step(move |tx| style_utf16_range(tx, id, start, end, name, value.as_deref()))
    }

    #[wasm_bindgen(js_name = txnSetText)]
    pub fn txn_set_text(&mut self, node: &str, text: &str) -> Result<(), JsError> {
        let id = nid(node)?;
        self.txn_step(move |tx| tx.set_text(id, text))
    }

    #[wasm_bindgen(js_name = txnSetTextContent)]
    pub fn txn_set_text_content(&mut self, node: &str, text: &str) -> Result<(), JsError> {
        let id = nid(node)?;
        self.txn_step(move |tx| tx.set_text_content(id, text))
    }

    #[wasm_bindgen(js_name = txnRemove)]
    pub fn txn_remove(&mut self, node: &str) -> Result<(), JsError> {
        let id = nid(node)?;
        self.txn_step(move |tx| tx.remove(id))
    }

    /// Duplicate-with-id-remap inside the open transaction (docs/Artboards.md
    /// §3) — lets callers clone AND re-place in one commit. Returns the
    /// clone's root wire id.
    #[wasm_bindgen(js_name = txnDuplicate)]
    pub fn txn_duplicate(&mut self, node: &str) -> Result<String, JsError> {
        let id = nid(node)?;
        self.txn_step(move |tx| tx.duplicate_with_id_remap(id))
            .map(|n| n.wire())
    }

    /// insertFragment inside the open transaction — artboard verbs compose an
    /// insert with root-viewport growth in one commit (docs/Artboards.md §2).
    /// Returns the inserted top-level wire ids (JSON).
    #[wasm_bindgen(js_name = txnInsertFragment)]
    pub fn txn_insert_fragment(&mut self, xml: &str, parent: &str) -> Result<JsValue, JsError> {
        let parent = nid(parent)?;
        let xml = xml.to_owned();
        let roots = self.txn_step(move |tx| tx.insert_fragment(&xml, parent, Pos::Last))?;
        Ok(json_out(serde_json::json!(roots
            .iter()
            .map(|r| r.wire())
            .collect::<Vec<_>>())))
    }

    #[wasm_bindgen(js_name = txnMoveNode)]
    pub fn txn_move_node(
        &mut self,
        node: &str,
        parent: &str,
        before: Option<String>,
    ) -> Result<(), JsError> {
        let id = nid(node)?;
        let parent = nid(parent)?;
        let pos = match before {
            Some(b) => Pos::Before(nid(&b)?),
            None => Pos::Last,
        };
        self.txn_step(move |tx| tx.move_node(id, parent, pos))
    }

    // ----------------------------------------------------------------- edits
    // Single-transaction methods (each = one commit). `coalesce` groups
    // keystroke runs into one undo step (BigInt from JS).

    #[wasm_bindgen(js_name = setAttr)]
    pub fn set_attr(
        &mut self,
        node: &str,
        name: &str,
        value: Option<String>,
        label: &str,
        coalesce: Option<u64>,
    ) -> Result<JsValue, JsError> {
        let id = nid(node)?;
        self.edit(label, coalesce, move |tx| {
            tx.set_attr(id, name, value.as_deref())
        })
    }

    #[wasm_bindgen(js_name = setText)]
    pub fn set_text(
        &mut self,
        node: &str,
        text: &str,
        label: &str,
        coalesce: Option<u64>,
    ) -> Result<JsValue, JsError> {
        let id = nid(node)?;
        self.edit(label, coalesce, move |tx| tx.set_text(id, text))
    }

    /// The `x:textbox` MULTILINE editing verb (docs/Text.md §4): the edited
    /// value is the box's paragraphs joined by `\n`; lines reconcile onto
    /// `<x:p>` children — splices into matching paragraphs, Enter-splits copy
    /// the split paragraph's attributes, merges keep the first paragraph's,
    /// and a plain box converts on its first newline by MOVING its inline
    /// content (styled runs intact) into a fresh first paragraph. Same
    /// typing-lane semantics as [`setText`].
    #[wasm_bindgen(js_name = setTextParagraphs)]
    pub fn set_text_paragraphs(
        &mut self,
        node: &str,
        text: &str,
        label: &str,
        coalesce: Option<u64>,
    ) -> Result<JsValue, JsError> {
        let id = nid(node)?;
        self.edit(label, coalesce, move |tx| {
            paragraphs::reconcile_paragraphs(tx, id, text)
        })
    }

    /// Bullets ON for line `index` of a textbox's value (docs/Text.md §4): the
    /// paragraph joins the list beside it or becomes a new one-item list in
    /// its place. Returns the item's wire id.
    #[wasm_bindgen(js_name = listifyLeaf)]
    pub fn listify_leaf(
        &mut self,
        node: &str,
        index: usize,
        label: &str,
    ) -> Result<String, JsError> {
        let id = nid(node)?;
        let (li, _, _) = self
            .repo
            .transact(self.meta(label, None), |tx| {
                paragraphs::listify_leaf(tx, id, index)
            })
            .map_err(err)?;
        Ok(li.wire())
    }

    /// The toolbar's list verb for lines `from..=to` of a textbox's value
    /// (docs/Text.md §4): a `kind` list (`bullet` / `number`), or with an
    /// empty kind paragraphs again; one commit.
    #[wasm_bindgen(js_name = setListLeaves)]
    pub fn set_list_leaves(
        &mut self,
        node: &str,
        from: usize,
        to: usize,
        kind: &str,
        label: &str,
    ) -> Result<(), JsError> {
        let id = nid(node)?;
        let kind = (!kind.is_empty()).then(|| kind.to_owned());
        self.repo
            .transact(self.meta(label, None), |tx| {
                paragraphs::set_list_leaves(tx, id, from, to, kind.as_deref())
            })
            .map_err(err)?;
        Ok(())
    }

    /// Bullets OFF for line `index`: the item becomes a paragraph after its
    /// list, the items after it in a new list behind. Returns the paragraph.
    #[wasm_bindgen(js_name = unlistifyLeaf)]
    pub fn unlistify_leaf(
        &mut self,
        node: &str,
        index: usize,
        label: &str,
    ) -> Result<String, JsError> {
        let id = nid(node)?;
        let (p, _, _) = self
            .repo
            .transact(self.meta(label, None), |tx| {
                paragraphs::unlistify_leaf(tx, id, index)
            })
            .map_err(err)?;
        Ok(p.wire())
    }

    /// The sibling-ITEM split verb (docs/Text.md §4): `text` is the item's
    /// edited value WITH newlines — the item keeps the first line (styled-run
    /// splice), each further line becomes a new sibling element of the same
    /// name copying the item's attributes. One commit; returns the created
    /// wire ids (JSON array) so chrome can move the caret in. Enter passes
    /// one `\n`; a multi-line paste passes them all.
    #[wasm_bindgen(js_name = splitTextItem)]
    pub fn split_text_item(
        &mut self,
        node: &str,
        text: &str,
        label: &str,
        coalesce: Option<u64>,
    ) -> Result<JsValue, JsError> {
        self.no_open()?;
        let id = nid(node)?;
        let text = text.to_owned();
        let meta = TxnMeta {
            label: label.to_owned(),
            origin: self.origin_for(coalesce),
            coalesce_key: coalesce,
            at_ms: now_ms(),
        };
        let (created, _, _) = self
            .repo
            .transact(meta, |tx| items::split_text_item(tx, id, &text))
            .map_err(err)?;
        Ok(json_out(serde_json::json!(created
            .iter()
            .map(|c| c.wire())
            .collect::<Vec<_>>())))
    }

    /// The sibling-ITEM merge verb (docs/Text.md §4): absorb `second`'s text
    /// into `first` (the first item's attributes and styling win) and remove
    /// `second`. One commit; returns the char offset of the join — where the
    /// caret lands in the merged item.
    #[wasm_bindgen(js_name = mergeTextItems)]
    pub fn merge_text_items(
        &mut self,
        first: &str,
        second: &str,
        label: &str,
    ) -> Result<usize, JsError> {
        self.no_open()?;
        let a = nid(first)?;
        let b = nid(second)?;
        let meta = TxnMeta {
            label: label.to_owned(),
            origin: self.origin_for(None),
            coalesce_key: None,
            at_ms: now_ms(),
        };
        let (join, _, _) = self
            .repo
            .transact(meta, |tx| items::merge_text_items(tx, a, b))
            .map_err(err)?;
        Ok(join)
    }

    /// The cross-item splice (docs/Text.md §4): replace `first`'s text from
    /// `start` through `last`'s text before `end` with `insert` — first
    /// keeps head + insert + last's tail, the items between and `last` go.
    /// Offsets in UTF-16 units; returns the caret's UTF-16 offset in `first`.
    /// One commit on the typing lane (label + coalesce key).
    #[wasm_bindgen(js_name = spliceTextItems)]
    #[allow(clippy::too_many_arguments)]
    pub fn splice_text_items(
        &mut self,
        first: &str,
        start: usize,
        last: &str,
        end: usize,
        insert: &str,
        label: &str,
        coalesce: Option<u64>,
    ) -> Result<usize, JsError> {
        self.no_open()?;
        let f = nid(first)?;
        let l = nid(last)?;
        let insert = insert.to_owned();
        let meta = TxnMeta {
            label: label.to_owned(),
            origin: self.origin_for(coalesce),
            coalesce_key: coalesce,
            at_ms: now_ms(),
        };
        let (caret, _, _) = self
            .repo
            .transact(meta, |tx| {
                let a = paragraphs::text_content(tx.dom(), f);
                let b = paragraphs::text_content(tx.dom(), l);
                let at = items::splice_text_items(
                    tx,
                    f,
                    utf16_to_byte(&a, start),
                    l,
                    utf16_to_byte(&b, end),
                    &insert,
                )?;
                Ok(byte_to_utf16(&paragraphs::text_content(tx.dom(), f), at))
            })
            .map_err(err)?;
        Ok(caret)
    }

    /// The document's text targets for a search index (docs/Queries.md
    /// §2.1): `[{node, value, object, artboard: {id, name} | null}]` in
    /// document order, `value` the editable value (offsets in UTF-16), only
    /// targets inside an element named in `objects` (a JSON list of names as
    /// `nodeInfo` renders them).
    #[wasm_bindgen(js_name = queryTextTargets)]
    pub fn query_text_targets(&self, objects: &str) -> Result<String, JsError> {
        let objects: Vec<String> = serde_json::from_str(objects).map_err(err)?;
        let out: Vec<serde_json::Value> = find::target_infos(&self.repo.dom, &objects)
            .into_iter()
            .map(|t| {
                serde_json::json!({
                    "node": t.node.wire(),
                    "value": t.value,
                    "object": t.object.wire(),
                    "artboard": t
                        .artboard
                        .map(|(id, name)| serde_json::json!({ "id": id.wire(), "name": name })),
                })
            })
            .collect();
        Ok(serde_json::Value::Array(out).to_string())
    }

    /// Find (docs/Text.md §4): every match of `query` across the document's
    /// text targets, in document order — `[{node, start, end}]` JSON with
    /// offsets in UTF-16 units of the node's editable value (the same space
    /// every caret verb uses). Case-insensitive unless asked; `wholeWord`
    /// bounds matches by non-word characters. Empty query → no hits.
    #[wasm_bindgen(js_name = findText)]
    pub fn find_text(
        &self,
        query: &str,
        case_sensitive: bool,
        whole_word: bool,
    ) -> Result<JsValue, JsError> {
        let dom = &self.repo.dom;
        let hits = find::find_text(dom, query, case_sensitive, whole_word);
        let mut last: Option<(NodeId, String)> = None;
        let out: Vec<serde_json::Value> = hits
            .into_iter()
            .map(|(node, s, e)| {
                if last.as_ref().map(|(n, _)| *n) != Some(node) {
                    last = Some((node, runs::editable_value(dom, node)));
                }
                let val = &last.as_ref().unwrap().1;
                serde_json::json!({
                    "node": node.wire(),
                    "start": byte_to_utf16(val, s),
                    "end": byte_to_utf16(val, e),
                })
            })
            .collect();
        Ok(json_out(serde_json::json!(out)))
    }

    /// Replace `[start, end)` (UTF-16 units) of `node`'s editable value with
    /// `text` through the ordinary reconcile — runs and breaks around the
    /// range survive. One commit; a coalesce key groups a replace-all into
    /// one undo step.
    #[wasm_bindgen(js_name = replaceTextRange)]
    pub fn replace_text_range(
        &mut self,
        node: &str,
        start: usize,
        end: usize,
        text: &str,
        label: &str,
        coalesce: Option<u64>,
    ) -> Result<JsValue, JsError> {
        let id = nid(node)?;
        let text = text.to_owned();
        self.edit(label, coalesce, move |tx| {
            let val = runs::editable_value(tx.dom(), id);
            find::replace_text_range(
                tx,
                id,
                utf16_to_byte(&val, start),
                utf16_to_byte(&val, end),
                &text,
            )
        })
    }

    /// Table structure verbs (docs/Text.md §4) — the grid around the cells.
    /// An empty body row before/after `row`, one enterable cell per cell of
    /// `row`; returns the new cells' wire ids (JSON array, column order).
    #[wasm_bindgen(js_name = insertTableRow)]
    pub fn insert_table_row(
        &mut self,
        row: &str,
        after: bool,
        label: &str,
    ) -> Result<JsValue, JsError> {
        self.no_open()?;
        let id = nid(row)?;
        let meta = TxnMeta {
            label: label.to_owned(),
            origin: self.origin_for(None),
            coalesce_key: None,
            at_ms: now_ms(),
        };
        let (created, _, _) = self
            .repo
            .transact(meta, |tx| tables::insert_table_row(tx, id, after))
            .map_err(err)?;
        Ok(json_out(serde_json::json!(created
            .iter()
            .map(|c| c.wire())
            .collect::<Vec<_>>())))
    }

    #[wasm_bindgen(js_name = deleteTableRow)]
    pub fn delete_table_row(&mut self, row: &str, label: &str) -> Result<JsValue, JsError> {
        let id = nid(row)?;
        self.edit(label, None, move |tx| tables::delete_table_row(tx, id))
    }

    /// A column at index `at` (clamped): one empty cell per row (a header
    /// cell in an all-header row) and, when `cols` is authored, a token
    /// copied from the neighbouring column. Returns the new cells (row order).
    #[wasm_bindgen(js_name = insertTableColumn)]
    pub fn insert_table_column(
        &mut self,
        table: &str,
        at: usize,
        label: &str,
    ) -> Result<JsValue, JsError> {
        self.no_open()?;
        let id = nid(table)?;
        let meta = TxnMeta {
            label: label.to_owned(),
            origin: self.origin_for(None),
            coalesce_key: None,
            at_ms: now_ms(),
        };
        let (created, _, _) = self
            .repo
            .transact(meta, |tx| tables::insert_table_column(tx, id, at))
            .map_err(err)?;
        Ok(json_out(serde_json::json!(created
            .iter()
            .map(|c| c.wire())
            .collect::<Vec<_>>())))
    }

    #[wasm_bindgen(js_name = deleteTableColumn)]
    pub fn delete_table_column(
        &mut self,
        table: &str,
        at: usize,
        label: &str,
    ) -> Result<JsValue, JsError> {
        let id = nid(table)?;
        self.edit(label, None, move |tx| {
            tables::delete_table_column(tx, id, at)
        })
    }

    /// The read side: a cell's grid position — `{table, row, rowIndex,
    /// colIndex, rows, cols}` JSON (`cols` = cells in ITS row), or null when
    /// `cell` is not a td/th in a tr.
    #[wasm_bindgen(js_name = tableCellPosition)]
    pub fn table_cell_position(&self, cell: &str) -> Result<JsValue, JsError> {
        let id = nid(cell)?;
        let dom = &self.repo.dom;
        Ok(match tables::cell_position(dom, id) {
            Some((table, row, ri, ci)) => json_out(serde_json::json!({
                "table": table.wire(),
                "row": row.wire(),
                "rowIndex": ri,
                "colIndex": ci,
                "rows": tables::rows_of(dom, table).len(),
                "cols": tables::cells_of(dom, row).len(),
            })),
            None => JsValue::NULL,
        })
    }

    /// Multi-node [`setText`]: make the concatenation of the element's
    /// descendant text nodes equal `text`, splices routed to the nodes owning
    /// the changed span (docs/Text.md §4 — styled-run editing). Same typing
    /// lane semantics (label + coalesce key).
    #[wasm_bindgen(js_name = setTextContent)]
    pub fn set_text_content(
        &mut self,
        node: &str,
        text: &str,
        label: &str,
        coalesce: Option<u64>,
    ) -> Result<JsValue, JsError> {
        let id = nid(node)?;
        self.edit(label, coalesce, move |tx| tx.set_text_content(id, text))
    }

    /// [`setTextContent`]'s break-aware sibling for SINGLE-LINE targets
    /// (list items, plain boxes): `'\v'` boundaries in `text` reconcile onto
    /// `<tbreak/>` children — inserted at the caret, removed when deleted,
    /// untouched outside the changed window — with plain splices routing to
    /// the owning text nodes as ever. Same typing-lane semantics.
    #[wasm_bindgen(js_name = setTextLine)]
    pub fn set_text_line(
        &mut self,
        node: &str,
        text: &str,
        label: &str,
        coalesce: Option<u64>,
    ) -> Result<JsValue, JsError> {
        let id = nid(node)?;
        let text = text.to_owned();
        self.edit(label, coalesce, move |tx| {
            paragraphs::ensure_text(tx, id)?;
            paragraphs::reconcile_line(tx, id, &text)
        })
    }

    /// The run-styling verb (docs/Text.md §6): apply (`value`) or clear
    /// (null) ONE run attribute over `[start, end)` of the box's editable
    /// value — offsets in UTF-16 units (JS string indices). Boundary runs
    /// split, covered ones restyle, and the touched leaves normalize (empty
    /// runs drop, attribute-less tspans unwrap, equal neighbors merge). One
    /// commit; a `coalesce` key joins it to the typing run it styles (the
    /// pending-style lane: the typed text and its style undo as one step).
    #[wasm_bindgen(js_name = styleTextRange)]
    #[allow(clippy::too_many_arguments)]
    pub fn style_text_range(
        &mut self,
        node: &str,
        start: usize,
        end: usize,
        name: &str,
        value: Option<String>,
        label: &str,
        coalesce: Option<u64>,
    ) -> Result<JsValue, JsError> {
        let id = nid(node)?;
        let name = name.to_owned();
        self.edit(label, coalesce, move |tx| {
            style_utf16_range(tx, id, start, end, &name, value.as_deref())
        })
    }

    /// The read side of §6: the box's editable value decomposed into styled
    /// runs — `[{ start, end, attrs }]` JSON, offsets in UTF-16 units.
    /// Chrome derives toggle state (⌘B pressed?) and toolbar states from it.
    #[wasm_bindgen(js_name = textRuns)]
    pub fn text_runs(&self, node: &str) -> Result<JsValue, JsError> {
        let id = nid(node)?;
        let dom = &self.repo.dom;
        let val = runs::editable_value(dom, id);
        Ok(json_out(serde_json::json!(runs::text_runs(dom, id)
            .into_iter()
            .map(|(s, e, attrs)| serde_json::json!({
                "start": byte_to_utf16(&val, s),
                "end": byte_to_utf16(&val, e),
                "attrs": attrs.into_iter().collect::<std::collections::BTreeMap<_, _>>(),
            }))
            .collect::<Vec<_>>())))
    }

    pub fn remove(&mut self, node: &str, label: &str) -> Result<JsValue, JsError> {
        let id = nid(node)?;
        self.edit(label, None, move |tx| tx.remove(id))
    }

    /// Clone a subtree with fresh `id`s and intra-clone refs remapped — the
    /// artboard-duplicate primitive (`docs/Artboards.md` §3). One commit; returns
    /// the clone's root wire id.
    pub fn duplicate(&mut self, node: &str, label: &str) -> Result<String, JsError> {
        self.no_open()?;
        let id = nid(node)?;
        let meta = TxnMeta {
            label: label.to_owned(),
            origin: self.origin_for(None),
            coalesce_key: None,
            at_ms: now_ms(),
        };
        let (new_id, _, _) = self
            .repo
            .transact(meta, |tx| tx.duplicate_with_id_remap(id))
            .map_err(err)?;
        Ok(new_id.wire())
    }

    /// Attached elements with the given qualified tag name in source order.
    #[wasm_bindgen(js_name = elementsByName)]
    pub fn elements_by_name(&self, name: &str) -> Vec<String> {
        self.repo
            .dom
            .elements_by_name(name)
            .into_iter()
            .map(|id| id.wire())
            .collect()
    }

    /// Revision of this document's element tree and any listed attributes
    /// (whitespace-separated qualified names), including open transactions.
    #[wasm_bindgen(js_name = hierarchyRevision)]
    pub fn hierarchy_revision(&self, attributes: &str) -> f64 {
        self.repo.dom.hierarchy_revision(attributes) as f64
    }

    /// Wire id of the root element (None for an empty document) — the parent
    /// for top-level inserts (artboards, pastes). Apps must not scrape it from
    /// rendered markup.
    #[wasm_bindgen(js_name = rootId)]
    pub fn root_id(&self) -> Option<String> {
        let dom = &self.repo.dom;
        dom.children(DOC_NODE)
            .into_iter()
            .find(|&c| dom.is_element(c))
            .map(|n| n.wire())
    }

    #[wasm_bindgen(js_name = moveNode)]
    pub fn move_node(
        &mut self,
        node: &str,
        parent: &str,
        before: Option<String>,
        label: &str,
    ) -> Result<JsValue, JsError> {
        let id = nid(node)?;
        let parent = nid(parent)?;
        let pos = match before {
            Some(b) => Pos::Before(nid(&b)?),
            None => Pos::Last,
        };
        self.edit(label, None, move |tx| tx.move_node(id, parent, pos))
    }

    /// Paste XML under `parent`; returns the inserted top-level wire ids (JSON).
    #[wasm_bindgen(js_name = insertFragment)]
    pub fn insert_fragment(
        &mut self,
        xml: &str,
        parent: &str,
        label: &str,
    ) -> Result<JsValue, JsError> {
        let parent = nid(parent)?;
        let (roots, _, _) = self
            .repo
            .transact(self.meta(label, None), |tx| {
                tx.insert_fragment(xml, parent, Pos::Last)
            })
            .map_err(err)?;
        Ok(json_out(serde_json::json!(roots
            .iter()
            .map(|r| r.wire())
            .collect::<Vec<_>>())))
    }

    /// One builder call against the OPEN transaction: validated + applied
    /// eagerly; ops append to the open buffer. A failed call rolls back only
    /// itself (Txn::execute inverts its own ops) — the txn stays open.
    fn txn_step<R>(
        &mut self,
        f: impl FnOnce(&mut xsvg_edit::Txn<'_>) -> Result<R, xsvg_edit::EditError>,
    ) -> Result<R, JsError> {
        let Some((_, buf)) = self.open.as_mut() else {
            return Err(JsError::new("no open transaction (call begin() first)"));
        };
        let (r, ops) =
            xsvg_edit::Txn::execute(&mut self.repo.dom, &mut self.repo.clock, f).map_err(err)?;
        // In-transaction peephole (`docs/Transactions.md` §3): a SetAttr on a
        // (node, attr) the open transaction already set fuses with it —
        // first.old → latest.new, dropped when they agree. A gesture that
        // sets the same attributes every frame commits one op per attribute,
        // not one per frame; the DOM is already at the latest value. When the
        // fused op was already rendered by a preview, the change is new dirt
        // the next pull must see, so it is noted here.
        for op in ops {
            if let xsvg_edit::Op::SetAttr {
                id,
                name,
                new: Some(_),
                old: Some(_),
                ..
            } = &op
            {
                // Value-only updates may fuse. Adding/removing attributes
                // changes their order: never fuse through that boundary,
                // including the tail operations that make removal invertible.
                let at = buf
                    .iter()
                    .enumerate()
                    .rev()
                    .find_map(|(i, b)| {
                        if b.target() != *id {
                            return None;
                        }
                        Some(match b {
                            xsvg_edit::Op::SetAttr {
                                name: n,
                                new: Some(_),
                                ..
                            } if n == name => Some(i),
                            xsvg_edit::Op::SetAttr {
                                new: Some(_),
                                old: Some(_),
                                ..
                            } => return None,
                            _ => None,
                        })
                    })
                    .flatten();
                let xsvg_edit::Op::SetAttr { new, .. } = &op else {
                    unreachable!()
                };
                if let Some(i) = at {
                    let rendered = i < self.open_rendered;
                    let mut drop = false;
                    if let xsvg_edit::Op::SetAttr {
                        old, new: latest, ..
                    } = &mut buf[i]
                    {
                        *latest = new.clone();
                        drop = old == latest;
                    }
                    if rendered {
                        let cs = ChangeSet::from_ops(&self.repo.dom, std::slice::from_ref(&op));
                        self.pending.borrow_mut().push(cs);
                    }
                    if drop {
                        buf.remove(i);
                        if rendered {
                            self.open_rendered -= 1;
                        }
                    }
                    continue;
                }
            }
            buf.push(op);
        }
        Ok(r)
    }

    /// History travel and single-txn edits are refused mid-transaction.
    fn no_open(&self) -> Result<(), JsError> {
        if self.open.is_some() {
            return Err(JsError::new(
                "refused: a transaction is open (commit or rollback it)",
            ));
        }
        Ok(())
    }

    fn edit(
        &mut self,
        label: &str,
        coalesce: Option<u64>,
        f: impl FnOnce(&mut xsvg_edit::Txn<'_>) -> Result<(), xsvg_edit::EditError>,
    ) -> Result<JsValue, JsError> {
        self.no_open()?;
        let meta = TxnMeta {
            label: label.to_owned(),
            origin: self.origin_for(coalesce),
            coalesce_key: coalesce,
            at_ms: now_ms(),
        };
        let ((), _, cs) = self.repo.transact(meta, f).map_err(err)?;
        Ok(json_out(changeset_json(&cs)))
    }

    // --------------------------------------------------------------- history

    pub fn undo(&mut self) -> Result<bool, JsError> {
        self.no_open()?;
        Ok(self.repo.undo().map_err(err)?.is_some())
    }

    pub fn redo(&mut self) -> Result<bool, JsError> {
        self.no_open()?;
        Ok(self.repo.redo().map_err(err)?.is_some())
    }

    pub fn checkout(&mut self, commit: &str) -> Result<bool, JsError> {
        self.no_open()?;
        self.repo.checkout(nid(commit)?, None).map_err(err)
    }

    /// Jump to an exact position on an existing branch, preserving its redo tip.
    #[wasm_bindgen(js_name = checkoutOnBranch)]
    pub fn checkout_on_branch(&mut self, commit: &str, branch: &str) -> Result<bool, JsError> {
        self.no_open()?;
        let target = nid(commit)?;
        let history = &self.repo.history;
        let Some(tip) = history.ref_target(branch) else {
            return Ok(false);
        };
        if !history.log(tip).contains(&target) {
            return Ok(false);
        }
        self.repo.checkout(target, Some(branch)).map_err(err)
    }

    /// First-parent edges for drawing the history tree, including side lines.
    #[wasm_bindgen(js_name = historyParents)]
    pub fn history_parents(&self) -> JsValue {
        let history = &self.repo.history;
        let parents: HashMap<_, _> = history
            .commit_ids()
            .map(|id| {
                (
                    id.wire(),
                    history
                        .commit(id)
                        .unwrap()
                        .parent
                        .map(|parent| parent.wire()),
                )
            })
            .collect();
        json_out(serde_json::json!(parents))
    }

    #[wasm_bindgen(js_name = checkoutBranch)]
    pub fn checkout_branch(&mut self, name: &str) -> Result<bool, JsError> {
        self.no_open()?;
        self.repo.checkout_branch(name).map_err(err)
    }

    pub fn branch(&mut self, name: &str) -> bool {
        self.repo.branch(name)
    }

    /// `{ branch, commit }` (JSON).
    pub fn head(&self) -> JsValue {
        let h = self.repo.history.head();
        json_out(serde_json::json!({
            "branch": h.branch,
            "commit": h.commit.map(|c| c.wire()),
        }))
    }

    /// Who commits from now on (`docs/Commands.md` §4): `true` stamps
    /// `Origin::Programmatic` on every commit until reset. The command layer
    /// brackets an agent's command with it; chrome never calls it.
    #[wasm_bindgen(js_name = setActor)]
    pub fn set_actor(&mut self, programmatic: bool) {
        self.programmatic = programmatic;
    }

    /// Optimistic-concurrency check (`docs/Commands.md` §3): the nodes any
    /// commit touched since `head` (a commit wire id, or "" for the empty
    /// history) — JSON array of wire ids, deduplicated — or `null` when
    /// `head` is not an ancestor of the current position (the history moved
    /// elsewhere: a fork, a checkout, an undo past it), which a caller must
    /// treat as "everything changed".
    #[wasm_bindgen(js_name = changedSince)]
    pub fn changed_since(&self, head: &str) -> JsValue {
        let expected = if head.is_empty() {
            None
        } else {
            NodeId::from_wire(head)
        };
        if !head.is_empty() && expected.is_none() {
            return JsValue::NULL;
        }
        let Some(cur) = self.repo.history.head().commit else {
            return if expected.is_none() {
                json_out(serde_json::json!([]))
            } else {
                JsValue::NULL
            };
        };
        let mut touched = std::collections::BTreeSet::new();
        let mut found = expected.is_none();
        for id in self.repo.history.log(cur) {
            if Some(id) == expected {
                found = true;
                break;
            }
            if let Some(c) = self.repo.history.commit(id) {
                for op in &c.ops {
                    touched.insert(op.target().wire());
                }
            }
        }
        if !found {
            return JsValue::NULL;
        }
        json_out(serde_json::json!(touched.into_iter().collect::<Vec<_>>()))
    }

    /// First-parent log from the head position (JSON array, newest first).
    /// `at` is the commit's wall-clock time in unix millis (0: unknown — an
    /// import, or a commit from before stamping) — display-only, so chrome
    /// can fold a quick run of like commits into one row (History.md §1.1).
    pub fn log(&self) -> JsValue {
        let items: Vec<serde_json::Value> = self
            .repo
            .history
            .head()
            .commit
            .map(|at| self.repo.history.log(at))
            .unwrap_or_default()
            .into_iter()
            .filter_map(|c| self.repo.history.commit(c))
            .map(|c| {
                serde_json::json!({
                    "id": c.id.wire(),
                    "label": c.meta.label,
                    "coalesce": c.meta.coalesce_key,
                    "at": c.meta.created_at_ms,
                })
            })
            .collect();
        json_out(serde_json::json!(items))
    }

    /// All refs (JSON array of `{ name, kind, commit }`).
    pub fn refs(&self) -> JsValue {
        let items: Vec<serde_json::Value> = self
            .repo
            .history
            .refs()
            .map(|(name, kind, c)| {
                serde_json::json!({
                    "name": name,
                    "kind": if matches!(kind, RefKind::Tag) { "tag" } else { "branch" },
                    "commit": c.wire(),
                })
            })
            .collect();
        json_out(serde_json::json!(items))
    }

    // ------------------------------------------------------- persist bridge

    #[wasm_bindgen(js_name = documentOrigin)]
    pub fn document_origin(&self) -> Option<String> {
        self.document_origin
            .as_ref()
            .map(|o| serde_json::to_string(o).expect("serializable origin"))
    }

    #[wasm_bindgen(js_name = setDocumentOrigin)]
    pub fn set_document_origin(&mut self, json: &str) -> Result<(), JsError> {
        let origin: xsvg_store::DocumentOrigin = serde_json::from_str(json).map_err(err)?;
        if !origin.valid() {
            return Err(JsError::new("Invalid origin filename"));
        }
        if self
            .document_origin
            .as_ref()
            .is_some_and(|existing| existing != &origin)
        {
            return Err(JsError::new("Document origin is already set"));
        }
        self.document_origin = Some(origin);
        Ok(())
    }

    /// Whole-history batch (`docs/Format.md` §10 wire form) — feed it to the
    /// native store, a file download, or localStorage.
    #[wasm_bindgen(js_name = exportBatch)]
    pub fn export_batch(&self) -> Vec<u8> {
        let mut ids: Vec<NodeId> = self.repo.history.commit_ids().collect();
        ids.sort_by(|a, b| a.lamport_cmp(*b));
        let head = self.repo.history.head();
        let head_state = HeadState::of(
            head.branch.as_deref(),
            head.commit.map(|c| c.pack()),
            head.branch
                .as_deref()
                .and_then(|b| self.repo.history.ref_target(b))
                .map(|c| c.pack()),
        );
        let refs: Vec<_> = self
            .repo
            .history
            .refs()
            .map(|(n, k, c)| RefUpdate {
                name: n.to_owned(),
                kind: if matches!(k, RefKind::Tag) { 1 } else { 0 },
                commit: Some(c.pack()),
            })
            .collect();
        self.batch_cache.borrow_mut().encode(
            ids.into_iter()
                .map(|id| self.repo.history.commit(id).unwrap()),
            &refs,
            &head_state,
            &self.document_origin,
        )
    }

    /// Rebuild a document from an `exportBatch` payload — SHA-1-verified on
    /// arrival ([`Repo::load`]).
    #[wasm_bindgen(js_name = importBatch)]
    pub fn import_batch(bytes: &[u8]) -> Result<KitDoc, JsError> {
        let batch = decode_batch(bytes).map_err(err)?;
        let commits = batch
            .commits
            .iter()
            .map(|r| r.to_commit())
            .collect::<Result<Vec<_>, _>>()
            .map_err(err)?;
        let refs: Vec<(String, RefKind, NodeId)> = batch
            .ref_updates
            .iter()
            .filter_map(|r| {
                Some((
                    r.name.clone(),
                    if r.kind == 1 {
                        RefKind::Tag
                    } else {
                        RefKind::Branch
                    },
                    NodeId::unpack(r.commit?),
                ))
            })
            .collect();
        let head = match &batch.head {
            Some(HeadState::Ref(name)) => Head {
                branch: Some(name.clone()),
                commit: refs.iter().find(|(n, _, _)| n == name).map(|(_, _, c)| *c),
            },
            Some(HeadState::Detached(c)) => Head {
                branch: None,
                commit: Some(NodeId::unpack(*c)),
            },
            // undo position: on the branch, at (or before) a specific commit —
            // keeps redo alive across reopen (docs/History.md §2.1)
            Some(HeadState::RefAt { name, commit }) => Head {
                branch: Some(name.clone()),
                commit: commit.map(NodeId::unpack),
            },
            None => Head {
                branch: Some("main".into()),
                commit: None,
            },
        };
        let repo = Repo::load(1, commits, refs, head).map_err(err)?;
        let mut doc = KitDoc::with_repo(repo);
        doc.batch_cache.get_mut().prime(&batch.commits);
        doc.document_origin = batch.document_origin;
        Ok(doc)
    }

    // ----------------------------------------------------------------- misc

    /// Every asset any reachable state mentions (`docs/Assets.md` §2.1):
    /// the attribute values of every op in the whole in-memory history plus
    /// the live tree. JSON array of lowercase hex. A host compares this
    /// against what its store holds to find GC candidates; the kit never
    /// collects on its own.
    #[wasm_bindgen(js_name = referencedAssets)]
    pub fn referenced_assets(&self) -> JsValue {
        let mut out = std::collections::BTreeSet::new();
        for id in self.repo.history.commit_ids() {
            if let Some(c) = self.repo.history.commit(id) {
                for op in &c.ops {
                    xsvg_store::op_asset_refs(op, &mut out);
                }
            }
        }
        xsvg_dom::refs::dom_asset_refs(&self.repo.dom, &mut out);
        json_out(serde_json::json!(out
            .iter()
            .map(xsvg_store::asset_hex)
            .collect::<Vec<_>>()))
    }

    /// Standalone source extraction uses compiler offsets from this exact serialization.
    #[wasm_bindgen(js_name = extractArtboards)]
    pub fn extract_artboards(
        &self,
        nodes: Vec<String>,
        frame: &[f64],
        transparent: bool,
    ) -> Result<String, JsError> {
        let ser = serialize(&self.repo.dom, WhitespaceMode::Verbatim);
        let ids = nodes
            .iter()
            .map(|id| nid(id))
            .collect::<Result<std::collections::HashSet<_>, _>>()?;
        let offsets: Vec<_> = ser
            .starts
            .iter()
            .filter_map(|(at, id)| ids.contains(id).then_some(*at))
            .collect();
        if offsets.len() != ids.len() {
            return Err(JsError::new("An export artboard is unavailable."));
        }
        let frame = if frame.is_empty() {
            None
        } else {
            Some(
                frame
                    .try_into()
                    .map_err(|_| JsError::new("Invalid export frame."))?,
            )
        };
        xsvg_core::extract_artboards(&ser.text, &offsets, frame, transparent).map_err(err)
    }

    #[wasm_bindgen(js_name = exportXsvg)]
    pub fn export_xsvg(&self) -> String {
        serialize(&self.repo.dom, WhitespaceMode::Verbatim).text
    }

    /// One node's subtree as source text — the copy half of the object
    /// clipboard (`docs/Editing.md` §10); `insertFragment` is the paste half.
    /// Empty for an unknown node.
    #[wasm_bindgen(js_name = nodeXml)]
    pub fn node_xml(&self, node: &str) -> Result<String, JsError> {
        Ok(xsvg_dom::serialize_subtree(&self.repo.dom, nid(node)?))
    }

    /// Resolve a single source id (bare id or xml:id), first in document order.
    /// Share the index across selections, including misses. Element mutations
    /// invalidate it even inside an uncommitted gesture or on history replay.
    #[wasm_bindgen(js_name = elementById)]
    pub fn element_by_id(&mut self, value: &str) -> Option<String> {
        self.references()
            .1
            .targets
            .get(value)
            .copied()
            .map(NodeId::wire)
    }

    /// Does any surviving artwork reference a named element in this subtree?
    #[wasm_bindgen(js_name = definitionInUse)]
    pub fn definition_in_use(
        &mut self,
        definition: &str,
        removing: Vec<String>,
    ) -> Result<bool, JsError> {
        let root = nid(definition)?;
        let removing = removing
            .iter()
            .map(|r| nid(r))
            .collect::<Result<Vec<_>, _>>()?;
        let (dom, index) = self.references();
        Ok(index.in_use(dom, root, &removing))
    }

    /// The mask links and defs containers inside a pending deletion.
    #[wasm_bindgen(js_name = definitionRemovalScope)]
    pub fn definition_removal_scope(&self, roots: Vec<String>) -> Result<String, JsError> {
        let roots = roots
            .iter()
            .map(|r| nid(r))
            .collect::<Result<Vec<_>, _>>()?;
        serde_json::to_string(&references::removal_scope(&self.repo.dom, &roots)).map_err(err)
    }

    /// Authored elements selected by XPath 1.0, in document order.
    #[wasm_bindgen(js_name = queryElements)]
    pub fn query_elements(
        &self,
        xpath: &str,
        context: Option<String>,
    ) -> Result<Vec<String>, JsError> {
        let context = context.as_deref().map(nid).transpose()?;
        let nodes = xsvg_dom_query::query_elements(&self.repo.dom, xpath, context).map_err(err)?;
        Ok(nodes.into_iter().map(NodeId::wire).collect())
    }

    /// SHA-1 content hash (hex) of the current state, ids included — the
    /// fidelity pin (`docs/Format.md` §4.1).
    #[wasm_bindgen(js_name = contentHash)]
    pub fn content_hash(&self) -> String {
        xsvg_dom::hex(&self.repo.dom.content_hash(true))
    }

    /// `{ name, attrs: [[name, value]…] }` for an element (JSON), null otherwise.
    #[wasm_bindgen(js_name = nodeInfo)]
    pub fn node_info(&self, node: &str, shallow: Option<bool>) -> Result<JsValue, JsError> {
        let id = nid(node)?;
        let Some(name) = self.repo.dom.name_of(id) else {
            return Ok(JsValue::NULL);
        };
        let render = |n: &xsvg_dom::RawName| match &n.prefix {
            Some(p) => format!("{p}:{}", n.local),
            None => n.local.clone(),
        };
        // first direct text child, if any — kept for single-node callers
        // (setText); the typing lane edits `textContent` via setTextContent
        let text_child = self
            .repo
            .dom
            .children(id)
            .into_iter()
            .find(|c| self.repo.dom.is_text(*c));
        // full descendant text, document order, with '\v' for each <tbreak/>
        // — the editable value convention (docs/Text.md §4); equals `text`
        // for single-text-child elements
        let mut content = String::new();
        let mut stack = if shallow.unwrap_or(false) {
            Vec::new()
        } else {
            vec![id]
        };
        while let Some(n) = stack.pop() {
            if self.repo.dom.is_text(n) {
                if let Some(t) = self.repo.dom.text_of(n) {
                    content.push_str(t);
                }
            } else if self
                .repo
                .dom
                .name_of(n)
                .is_some_and(|nm| nm.prefix.is_none() && nm.local == "tbreak")
            {
                content.push('\u{0B}');
            } else {
                let mut kids = self.repo.dom.children(n);
                kids.reverse();
                stack.extend(kids);
            }
        }
        Ok(json_out(serde_json::json!({
            "name": render(&name),
            "attrs": self
                .repo
                .dom
                .attrs_of(id)
                .iter()
                .map(|(n, v)| serde_json::json!([render(n), v]))
                .collect::<Vec<_>>(),
            "textNode": text_child.map(|c| c.wire()),
            "text": text_child.and_then(|c| self.repo.dom.text_of(c).map(str::to_owned)),
            "textContent": content,
            // the parent ELEMENT (null at the root) — sibling lookups (item
            // crossing, merge targets) go nodeInfo(parent).children
            "parent": self
                .repo
                .dom
                .parent_of(id)
                .filter(|p| self.repo.dom.is_element(*p))
                .map(|p| p.wire()),
            // element children, document order — lets chrome see structure
            // (e.g. a textbox's <x:p> paragraphs) without a traversal API
            "children": self
                .repo
                .dom
                .children(id)
                .into_iter()
                .filter_map(|c| {
                    let n = self.repo.dom.name_of(c)?;
                    Some(serde_json::json!({ "id": c.wire(), "name": render(&n) }))
                })
                .collect::<Vec<_>>(),
        })))
    }

    #[wasm_bindgen(js_name = commitCount)]
    pub fn commit_count(&self) -> usize {
        self.repo.history.commit_count()
    }
}

/// Wall-clock unix millis for a commit's `created_at` (Format.md §4):
/// display-only, never part of an id, a hash or replay.
fn now_ms() -> i64 {
    #[cfg(target_arch = "wasm32")]
    {
        js_sys::Date::now() as i64
    }
    #[cfg(not(target_arch = "wasm32"))]
    {
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| d.as_millis() as i64)
    }
}

impl Default for KitDoc {
    fn default() -> Self {
        Self::new()
    }
}

#[wasm_bindgen(js_name = trimSvgDefinitions)]
pub fn trim_svg_definitions(source: &str) -> Result<String, JsError> {
    xsvg_core::trim_svg_definitions(source).map_err(err)
}

#[wasm_bindgen(js_name = trimXsvgDefinitions)]
pub fn trim_xsvg_definitions(source: &str) -> Result<String, JsError> {
    xsvg_core::trim_xsvg_definitions(source).map_err(err)
}
