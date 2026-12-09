//! What the editor reads of a path, in the path's own space: its anchors
//! by ordinal with their handles and point type, the pieces it is drawn in
//! (one per segment, for hit tests), its components with their bounds,
//! and the corner arms at each anchor (for the corner widget).
use crate::anchors::{anchors, from_of};
use crate::handles::{anchor_handles, handle_point, into_seg, is_mirrored, is_smooth};
use crate::segs::{arc_to_cubics, bounds, format, parse, Rect};
use crate::{Pt, Seg};
use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct AnchorInfo {
    pub ordinal: usize,
    pub component: usize,
    pub p: Pt,
    /// The kind of the segment INTO the anchor: `L`, `C`, `Q` or `A`; `Z`
    /// for a subpath's first anchor closed by a bare `Z` (a line); `M` for
    /// an open subpath's first.
    pub kind: String,
    /// The handle into the anchor and out of it, where the segment there is
    /// a curve (on the anchor itself when retracted).
    #[serde(rename = "in")]
    pub handle_in: Option<Pt>,
    pub handle_out: Option<Pt>,
    pub smooth: bool,
    pub mirrored: bool,
    /// Unit directions away from the anchor along each arm (into, out), for
    /// a corner widget; none at an open end.
    pub arms: Option<(Pt, Pt)>,
}
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct PieceInfo {
    /// The anchors at its two ends, by ordinal (a closing edge runs to the first).
    pub from: usize,
    pub to: usize,
    pub component: usize,
    /// Its own path data, from its start.
    pub d: String,
    pub curved: bool,
}
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ComponentInfo {
    pub index: usize,
    /// First ordinal in the packed anchor positions, including the moveto.
    pub first_anchor: usize,
    /// Conservative local bounds for rejecting hits. A component with an
    /// elliptical arc goes to the exact probe.
    pub hit_bounds: Option<Rect>,
    pub d: String,
    pub bounds: Option<Rect>,
}
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct PathInfo {
    pub anchors: Vec<AnchorInfo>,
    pub pieces: Vec<PieceInfo>,
    pub components: Vec<ComponentInfo>,
    pub bounds: Option<Rect>,
    /// The data as the kit writes it.
    pub d: String,
}

fn nonzero(v: Pt) -> Option<Pt> {
    (v.x.hypot(v.y) > 1e-9).then_some(v)
}
fn sub(a: Pt, b: Pt) -> Pt {
    Pt::new(a.x - b.x, a.y - b.y)
}
fn unit(v: Pt) -> Option<Pt> {
    let n = v.x.hypot(v.y);
    (n > 1e-9).then(|| Pt::new(v.x / n, v.y / n))
}
/// The direction a segment leaves its start in.
fn tangent_at_start(from: Pt, s: &Seg) -> Option<Pt> {
    match *s {
        Seg::L(p) => nonzero(sub(p, from)),
        Seg::C(c1, c2, p) => nonzero(sub(c1, from))
            .or(nonzero(sub(c2, from)))
            .or(nonzero(sub(p, from))),
        Seg::Q(c, p) => nonzero(sub(c, from)).or(nonzero(sub(p, from))),
        Seg::A(a) => arc_to_cubics(from, &a)
            .first()
            .and_then(|&(c1, c2, p)| tangent_at_start(from, &Seg::C(c1, c2, p))),
        _ => None,
    }
}
/// The direction a segment arrives at its end in.
fn tangent_at_end(from: Pt, s: &Seg) -> Option<Pt> {
    match *s {
        Seg::L(p) => nonzero(sub(p, from)),
        Seg::C(c1, c2, p) => nonzero(sub(p, c2))
            .or(nonzero(sub(p, c1)))
            .or(nonzero(sub(p, from))),
        Seg::Q(c, p) => nonzero(sub(p, c)).or(nonzero(sub(p, from))),
        Seg::A(a) => {
            let cs = arc_to_cubics(from, &a);
            let last = *cs.last()?;
            let before = if cs.len() > 1 {
                cs[cs.len() - 2].2
            } else {
                from
            };
            tangent_at_end(before, &Seg::C(last.0, last.1, last.2))
        }
        _ => None,
    }
}
/// The two arms at an anchor: unit directions away from it along the
/// segment into it and the one out of it; none at an open end.
fn arms(segs: &[Seg], seg: usize) -> Option<(Pt, Pt)> {
    let at = segs[seg];
    let p = at.end()?;
    // The caller supplies just this anchor's component.
    let start = 0;
    let end = segs.len();
    let closed = end > start && matches!(segs[end - 1], Seg::Z);
    let start_p = segs[start].end()?;
    let (incoming, in_from): (Seg, Pt) = if matches!(at, Seg::M(_)) {
        if !closed {
            return None;
        }
        let last = end - 2;
        let last_seg = segs[last];
        match last_seg {
            Seg::M(_) | Seg::Z => return None,
            s if s.end()?.lands_on(start_p) => (s, from_of(segs, last)?),
            s => (Seg::L(start_p), s.end()?),
        }
    } else {
        (at, from_of(segs, seg)?)
    };
    let next = segs.get(seg + 1).copied();
    let (outgoing, out_from): (Seg, Pt) = match next {
        None | Some(Seg::M(_)) => {
            if !closed {
                return None;
            }
            (
                segs.get(start + 1).copied().unwrap_or(Seg::L(start_p)),
                start_p,
            )
        }
        Some(Seg::Z) => {
            if p.lands_on(start_p) {
                (segs[start + 1], start_p)
            } else {
                (Seg::L(start_p), p)
            }
        }
        Some(n) => (n, p),
    };
    if matches!(outgoing, Seg::Z | Seg::M(_)) {
        return None;
    }
    let t_in = tangent_at_end(in_from, &incoming)?;
    let t_out = tangent_at_start(out_from, &outgoing)?;
    Some((unit(Pt::new(-t_in.x, -t_in.y))?, unit(t_out)?))
}

/// Authored geometry is independent of the node's transform and viewport.
pub struct IndexedPath {
    segments: Vec<Seg>,
    starts: Vec<usize>,
    anchors: std::cell::OnceCell<Vec<crate::Anchor>>,
    edges: std::cell::OnceCell<Vec<Edge>>,
}

struct Edge {
    from: usize,
    to: usize,
    component: usize,
    start: Pt,
    segment: Seg,
}

impl Edge {
    fn piece(&self) -> PieceInfo {
        PieceInfo {
            from: self.from,
            to: self.to,
            component: self.component,
            d: format(&[Seg::M(self.start), self.segment]),
            curved: matches!(self.segment, Seg::C(..) | Seg::Q(..)),
        }
    }

    // Control hulls conservatively enclose Béziers. Arcs go through to the
    // exact stroke probe: their endpoints alone cannot bound the arc.
    fn near(&self, x: f64, y: f64, radius: f64) -> bool {
        let Some(b) = control_bounds(&[Seg::M(self.start), self.segment]) else {
            return true;
        };
        x >= b.x - radius
            && x <= b.x + b.width + radius
            && y >= b.y - radius
            && y <= b.y + b.height + radius
    }
}

// The sampled curve bounds used for selection boxes may miss an extremum.
fn control_bounds(segments: &[Seg]) -> Option<Rect> {
    let mut lo = Pt::new(f64::INFINITY, f64::INFINITY);
    let mut hi = Pt::new(f64::NEG_INFINITY, f64::NEG_INFINITY);
    let mut include = |p: Pt| {
        lo.x = lo.x.min(p.x);
        lo.y = lo.y.min(p.y);
        hi.x = hi.x.max(p.x);
        hi.y = hi.y.max(p.y);
    };
    for segment in segments {
        match *segment {
            Seg::M(p) | Seg::L(p) => include(p),
            Seg::Q(a, p) => {
                include(a);
                include(p);
            }
            Seg::C(a, b, p) => {
                include(a);
                include(b);
                include(p);
            }
            Seg::A(_) => return None,
            Seg::Z => {}
        }
    }
    (lo.x <= hi.x).then_some(Rect {
        x: lo.x,
        y: lo.y,
        width: hi.x - lo.x,
        height: hi.y - lo.y,
    })
}

impl IndexedPath {
    pub fn new(d: &str) -> Self {
        let segments = parse(d);
        let starts = segments
            .iter()
            .enumerate()
            .filter_map(|(i, s)| matches!(s, Seg::M(_)).then_some(i))
            .collect();
        Self {
            segments,
            starts,
            anchors: Default::default(),
            edges: Default::default(),
        }
    }
    pub fn is_open_spine(&self) -> bool {
        self.starts.len() == 1
            && self.segments.iter().any(Seg::is_drawn)
            && !self.segments.iter().any(|s| matches!(s, Seg::Z))
    }
    pub fn component_count(&self) -> usize {
        self.starts.len()
    }
    fn anchors(&self) -> &[crate::Anchor] {
        self.anchors.get_or_init(|| anchors(&self.segments))
    }
    pub fn nearest_t(&self, ordinal: usize, point: Pt) -> Option<f64> {
        let anchor = self.anchors().get(ordinal)?;
        let incoming = into_seg(&self.segments, anchor.seg)?;
        crate::nearest_t(&self.segments, incoming, point)
    }
    pub fn positions(&self) -> Vec<f64> {
        self.anchors().iter().flat_map(|a| [a.p.x, a.p.y]).collect()
    }
    pub fn components(&self) -> Vec<ComponentInfo> {
        self.starts
            .iter()
            .enumerate()
            .map(|(index, &start)| {
                let end = self
                    .starts
                    .get(index + 1)
                    .copied()
                    .unwrap_or(self.segments.len());
                let part = &self.segments[start..end];
                ComponentInfo {
                    index,
                    first_anchor: self.anchors().partition_point(|a| a.component < index),
                    hit_bounds: control_bounds(part),
                    bounds: bounds(part),
                    d: format(part),
                }
            })
            .collect()
    }
    pub fn segment_count(&self) -> usize {
        self.segments.len()
    }
    pub fn nearby(&self, x: f64, y: f64, radius: f64) -> Vec<PieceInfo> {
        self.edges()
            .iter()
            .filter(|edge| edge.near(x, y, radius))
            .map(Edge::piece)
            .collect()
    }
    fn edges(&self) -> &[Edge] {
        self.edges
            .get_or_init(|| build_edges(&self.segments, self.anchors()))
    }
    pub fn report(&self) -> PathInfo {
        let segs = &self.segments;
        let list = self.anchors();
        let anchor_infos = list
            .iter()
            .map(|a| {
                let start = self.starts.get(a.component).copied().unwrap_or(0);
                let end = self
                    .starts
                    .get(a.component.wrapping_add(1))
                    .copied()
                    .unwrap_or(segs.len());
                let segs = &segs[start..end];
                let seg = a.seg - start;
                let (hin, hout) = anchor_handles(segs, seg);
                let kind = match into_seg(segs, seg) {
                    Some(i) => segs[i].kind(),
                    None => {
                        // closed by a bare Z, or open
                        let mut z = false;
                        for s in segs.iter().skip(seg + 1) {
                            match s {
                                Seg::M(_) => break,
                                Seg::Z => {
                                    z = true;
                                    break;
                                }
                                _ => {}
                            }
                        }
                        if z {
                            "Z"
                        } else {
                            "M"
                        }
                    }
                };
                AnchorInfo {
                    ordinal: a.ordinal,
                    component: a.component,
                    p: a.p,
                    kind: kind.to_string(),
                    handle_in: hin.map(|h| handle_point(segs, h)),
                    handle_out: hout.map(|h| handle_point(segs, h)),
                    smooth: is_smooth(segs, seg),
                    mirrored: is_mirrored(segs, seg),
                    arms: arms(segs, seg),
                }
            })
            .collect();
        PathInfo {
            anchors: anchor_infos,
            pieces: self.edges().iter().map(Edge::piece).collect(),
            components: self.components(),
            bounds: bounds(segs),
            d: format(segs),
        }
    }
}

pub fn path_info(d: &str) -> PathInfo {
    IndexedPath::new(d).report()
}

fn build_edges(segs: &[Seg], list: &[crate::Anchor]) -> Vec<Edge> {
    let mut pieces = Vec::new();
    let mut prev: Option<usize> = None;
    let mut start: Option<usize> = None;
    let mut closed = false;
    let mut component = usize::MAX;
    // Pieces refer to the anchor list above. Only ordinary segment endpoints
    // need an ordinal here: the closing edge is routed to its start below.
    let mut ordinals = vec![None; segs.len()];
    for anchor in list {
        ordinals[anchor.seg] = Some(anchor.ordinal);
    }
    for (i, s) in segs.iter().enumerate() {
        if matches!(s, Seg::M(_)) {
            prev = Some(i);
            start = Some(i);
            closed = false;
            component = component.wrapping_add(1);
            continue;
        }
        let (Some(pv), Some(st)) = (prev, start) else {
            continue;
        };
        let from = segs[pv].end().unwrap();
        let from_o = ordinals[pv].unwrap_or(0);
        let st_o = ordinals[st].unwrap_or(0);
        let (to, segment) = match s {
            Seg::Z => {
                let to = segs[st].end().unwrap();
                if closed || from.same(to) {
                    continue;
                }
                (st_o, Seg::L(to))
            }
            _ => match ordinals[i] {
                None => {
                    closed = true;
                    (st_o, *s)
                }
                Some(to) => {
                    prev = Some(i);
                    (to, *s)
                }
            },
        };
        pieces.push(Edge {
            from: from_o,
            to,
            component,
            start: from,
            segment,
        });
    }
    pieces
}
