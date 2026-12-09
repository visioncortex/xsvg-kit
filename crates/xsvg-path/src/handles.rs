//! Curve handles (docs/Editing.md §8), by segment index inside the crate
//! (the ops map ordinals to these). An anchor's handles are the control
//! points either side of it: INTO it (its own cubic's second control, a
//! quadratic's one) and OUT of it (the next segment's first). An anchor is
//! SMOOTH by its geometry alone — both handles out, in line through it
//! within a degree — and MIRRORED when they are also the same length;
//! Illustrator's point types read from the path rather than stored.
use crate::anchors::{closing_start, from_of};
use crate::{Pt, Seg};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HandleKey {
    C1,
    C2,
    /// A quadratic's one control, shared by both its anchors.
    Cq,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct HandleRef {
    pub seg: usize,
    pub key: HandleKey,
}

pub(crate) fn handle_point(segs: &[Seg], h: HandleRef) -> Pt {
    match (segs[h.seg], h.key) {
        (Seg::C(c1, _, _), HandleKey::C1) => c1,
        (Seg::C(_, c2, _), HandleKey::C2) => c2,
        (Seg::Q(c, _), HandleKey::Cq) => c,
        _ => Pt::default(),
    }
}
fn set_point(seg: &mut Seg, key: HandleKey, pt: Pt) {
    match (seg, key) {
        (Seg::C(c1, _, _), HandleKey::C1) => *c1 = pt,
        (Seg::C(_, c2, _), HandleKey::C2) => *c2 = pt,
        (Seg::Q(c, _), HandleKey::Cq) => *c = pt,
        _ => {}
    }
}
fn into_ref(segs: &[Seg], seg: usize) -> Option<HandleRef> {
    match segs.get(seg)? {
        Seg::C(..) => Some(HandleRef {
            seg,
            key: HandleKey::C2,
        }),
        Seg::Q(..) => Some(HandleRef {
            seg,
            key: HandleKey::Cq,
        }),
        _ => None,
    }
}
fn out_ref(segs: &[Seg], seg: usize) -> Option<HandleRef> {
    match segs.get(seg)? {
        Seg::C(..) => Some(HandleRef {
            seg,
            key: HandleKey::C1,
        }),
        Seg::Q(..) => Some(HandleRef {
            seg,
            key: HandleKey::Cq,
        }),
        _ => None,
    }
}
/// The segment INTO the anchor at `seg`: its own, or for a subpath's first
/// anchor the closing one (none for an open subpath or a bare `Z`).
pub(crate) fn into_seg(segs: &[Seg], seg: usize) -> Option<usize> {
    if matches!(segs[seg], Seg::M(_)) {
        crate::anchors::closing_segments(segs)
            .into_iter()
            .find(|&(_, s)| s == seg)
            .map(|(c, _)| c)
    } else {
        Some(seg)
    }
}

/// The anchor's handles, in and out.
pub fn anchor_handles(segs: &[Seg], seg: usize) -> (Option<HandleRef>, Option<HandleRef>) {
    let into = into_seg(segs, seg).and_then(|i| into_ref(segs, i));
    (into, out_ref(segs, seg + 1))
}
/// The anchor a handle belongs to: a `C1` to the anchor before its
/// segment, a `C2` to its own (a closing segment's: the first), a
/// quadratic's to neither.
pub fn handle_anchor(segs: &[Seg], h: HandleRef) -> Option<usize> {
    match h.key {
        HandleKey::Cq => None,
        HandleKey::C1 => Some(h.seg - 1),
        HandleKey::C2 => Some(closing_start(segs, h.seg).unwrap_or(h.seg)),
    }
}
fn arms(segs: &[Seg], seg: usize) -> Option<(Pt, Pt, Pt)> {
    let (a, b) = anchor_handles(segs, seg);
    let (a, b) = (a?, b?);
    if a.key == HandleKey::Cq || b.key == HandleKey::Cq {
        return None;
    }
    Some((
        segs[seg].end()?,
        handle_point(segs, a),
        handle_point(segs, b),
    ))
}
/// Both handles out, in line through the anchor within a degree, on
/// opposite sides.
pub fn is_smooth(segs: &[Seg], seg: usize) -> bool {
    let Some((p, ha, hb)) = arms(segs, seg) else {
        return false;
    };
    let u = Pt::new(ha.x - p.x, ha.y - p.y);
    let v = Pt::new(hb.x - p.x, hb.y - p.y);
    let (lu, lv) = (u.x.hypot(u.y), v.x.hypot(v.y));
    if lu < 1e-9 || lv < 1e-9 {
        return false;
    }
    let dot = (u.x * v.x + u.y * v.y) / (lu * lv);
    let cross = (u.x * v.y - u.y * v.x) / (lu * lv);
    dot < 0.0 && cross.abs() < (1.0f64).to_radians().sin()
}
/// A smooth pair of the same length, within a thousandth: kept so under a
/// drag (Figma's "mirror angle and length").
pub fn is_mirrored(segs: &[Seg], seg: usize) -> bool {
    if !is_smooth(segs, seg) {
        return false;
    }
    let (p, ha, hb) = arms(segs, seg).unwrap();
    let (la, lb) = (p.dist(ha), p.dist(hb));
    (la - lb).abs() <= 1e-3 * la.max(lb)
}
/// A cubic with both controls on its anchors, or a quadratic with its
/// control on one, written as the line it draws.
fn straightened(segs: &[Seg], i: usize) -> Seg {
    let s = segs[i];
    let Some(from) = from_of(segs, i) else {
        return s;
    };
    match s {
        Seg::C(c1, c2, p) if c1.same(from) && c2.same(p) => Seg::L(p),
        Seg::Q(c, p) if c.same(from) || c.same(p) => Seg::L(p),
        _ => s,
    }
}
/// The handle `h` at `pt`. On a smooth anchor the opposite handle turns
/// to stay in line, its own length kept (Illustrator) — or the dragged
/// one's when the pair was mirrored — unless `break_pair` leaves it, the
/// anchor then a corner. A quadratic's control moves alone.
pub fn set_handle(segs: &[Seg], h: HandleRef, pt: Pt, break_pair: bool) -> Vec<Seg> {
    let mut out = segs.to_vec();
    set_point(&mut out[h.seg], h.key, pt);
    if let Some(anchor) = handle_anchor(segs, h) {
        if !break_pair && is_smooth(segs, anchor) {
            let (hin, hout) = anchor_handles(segs, anchor);
            let other = if h.key == HandleKey::C2 { hout } else { hin };
            let p = segs[anchor].end().unwrap();
            let len = pt.dist(p);
            if let Some(o) = other.filter(|o| o.key != HandleKey::Cq) {
                if len >= 1e-9 {
                    let other_len = if is_mirrored(segs, anchor) {
                        len
                    } else {
                        handle_point(segs, o).dist(p)
                    };
                    let mirrored = Pt::new(
                        p.x - (pt.x - p.x) / len * other_len,
                        p.y - (pt.y - p.y) / len * other_len,
                    );
                    set_point(&mut out[o.seg], o.key, mirrored);
                }
            }
        }
    }
    out[h.seg] = straightened(&out, h.seg);
    out
}

/// The segments about an anchor as cubics, for a handle to be set on: the
/// one into it (a bare `Z` made a cubic closing segment inserted before
/// it) and the one out of it; a line becomes the cubic with its controls
/// on its anchors, a quadratic the cubic of the same curve, an arc stays
/// and is not offered, as is a side with no segment.
struct Sides {
    res: Vec<Seg>,
    in_seg: Option<usize>,
    out_seg: usize,
    into: Option<(Pt, Pt, Pt)>,
    out_of: Option<(Pt, Pt, Pt)>,
}
fn cubic_sides(segs: &[Seg], seg: usize) -> Sides {
    let mut res = segs.to_vec();
    let p = segs[seg].end().unwrap();
    let mut in_seg = into_seg(segs, seg);
    if matches!(segs[seg], Seg::M(_)) && in_seg.is_none() {
        // the Z that closes this subpath, if any: the line it draws, as a cubic
        let mut z = None;
        for (i, s) in segs.iter().enumerate().skip(seg + 1) {
            match s {
                Seg::M(_) => break,
                Seg::Z => {
                    z = Some(i);
                    break;
                }
                _ => {}
            }
        }
        if let Some(z) = z {
            if z > seg + 1 {
                if let Some(from) = segs[z - 1].end() {
                    if !from.same(p) {
                        res.insert(z, Seg::C(from, p, p));
                        in_seg = Some(z);
                    }
                }
            }
        }
    }
    let as_cubic = |res: &[Seg], i: usize| -> Option<(Pt, Pt, Pt)> {
        let s = *res.get(i)?;
        let from = from_of(res, i)?;
        match s {
            Seg::C(c1, c2, p) => Some((c1, c2, p)),
            Seg::L(p) => Some((from, p, p)),
            Seg::Q(c, p) => Some((
                Pt::new(
                    from.x + 2.0 / 3.0 * (c.x - from.x),
                    from.y + 2.0 / 3.0 * (c.y - from.y),
                ),
                Pt::new(p.x + 2.0 / 3.0 * (c.x - p.x), p.y + 2.0 / 3.0 * (c.y - p.y)),
                p,
            )),
            _ => None,
        }
    };
    let into = in_seg.and_then(|i| as_cubic(&res, i));
    let out_seg = seg + 1;
    let out_of = as_cubic(&res, out_seg);
    Sides {
        res,
        in_seg,
        out_seg,
        into,
        out_of,
    }
}
/// A symmetric pair pulled out of the anchor (Illustrator's Anchor Point
/// tool dragged from it): the out-handle at `out`, the in-handle its
/// mirror, the same length. A line beside it becomes a cubic, a quadratic
/// a cubic of the same curve, a bare `Z` a cubic closing segment; an arc is
/// left. An open end gets the one handle its segment carries.
pub fn pull_handles(segs: &[Seg], seg: usize, out: Pt) -> Vec<Seg> {
    let p = segs[seg].end().unwrap();
    let mirror = Pt::new(2.0 * p.x - out.x, 2.0 * p.y - out.y);
    let Sides {
        mut res,
        in_seg,
        out_seg,
        into,
        out_of,
    } = cubic_sides(segs, seg);
    if let (Some(i), Some((c1, _, e))) = (in_seg, into) {
        res[i] = Seg::C(c1, mirror, e);
    }
    if let Some((_, c2, e)) = out_of {
        res[out_seg] = Seg::C(out, c2, e);
    }
    res
}
/// The anchor made smooth where it stands (Illustrator's convert to
/// smooth): the handles turned onto one line through it — the line through
/// both handle points, the one handle's, or the chord between its
/// neighbours — each keeping its length, a retracted one pulled out to a
/// third of its segment's chord; `mirror` gives both the mean length.
pub fn smooth_anchor(segs: &[Seg], seg: usize, mirror: bool) -> Vec<Seg> {
    let p = segs[seg].end().unwrap();
    let Sides {
        mut res,
        in_seg,
        out_seg,
        into,
        out_of,
    } = cubic_sides(segs, seg);
    if into.is_none() && out_of.is_none() {
        return res;
    }
    let from_pt = in_seg.and_then(|i| from_of(&res, i));
    let hin = into.and_then(|(_, c2, _)| (!c2.same(p)).then_some(c2));
    let hout = out_of.and_then(|(c1, _, _)| (!c1.same(p)).then_some(c1));
    let t = match (hin, hout) {
        (Some(a), Some(b)) => Pt::new(b.x - a.x, b.y - a.y),
        (None, Some(b)) => Pt::new(b.x - p.x, b.y - p.y),
        (Some(a), None) => Pt::new(p.x - a.x, p.y - a.y),
        (None, None) => {
            let a = from_pt.unwrap_or(p);
            let b = out_of.map(|(_, _, e)| e).unwrap_or(p);
            Pt::new(b.x - a.x, b.y - a.y)
        }
    };
    let tl = t.x.hypot(t.y);
    if tl < 1e-9 {
        return res;
    }
    let u = Pt::new(t.x / tl, t.y / tl);
    let mut lin = hin
        .map(|h| h.dist(p))
        .unwrap_or_else(|| from_pt.map(|f| f.dist(p) / 3.0).unwrap_or(0.0));
    let mut lout = hout
        .map(|h| h.dist(p))
        .unwrap_or_else(|| out_of.map(|(_, _, e)| e.dist(p) / 3.0).unwrap_or(0.0));
    if mirror {
        let m = if into.is_some() && out_of.is_some() {
            (lin + lout) / 2.0
        } else {
            lin.max(lout)
        };
        lin = m;
        lout = m;
    }
    if let (Some(i), Some((c1, _, e))) = (in_seg, into) {
        res[i] = Seg::C(c1, Pt::new(p.x - u.x * lin, p.y - u.y * lin), e);
    }
    if let Some((_, c2, e)) = out_of {
        res[out_seg] = Seg::C(Pt::new(p.x + u.x * lout, p.y + u.y * lout), c2, e);
    }
    res
}
/// The anchor made a corner with no handles: both retracted onto it,
/// straight segments written as lines; an arc side is left.
pub fn corner_anchor(segs: &[Seg], seg: usize) -> Vec<Seg> {
    let p = segs[seg].end().unwrap();
    let Sides {
        mut res,
        in_seg,
        out_seg,
        into,
        out_of,
    } = cubic_sides(segs, seg);
    if let (Some(i), Some((c1, _, e))) = (in_seg, into) {
        res[i] = Seg::C(c1, p, e);
        res[i] = straightened(&res, i);
    }
    if let Some((_, c2, e)) = out_of {
        res[out_seg] = Seg::C(p, c2, e);
        res[out_seg] = straightened(&res, out_seg);
    }
    res
}

/// The point on the segment at `i` at parameter `t`: a cubic, a quadratic
/// or a line by its parameter, an arc by the fraction of its sweep.
pub fn point_at(segs: &[Seg], i: usize, t: f64) -> Option<Pt> {
    let from = from_of(segs, i)?;
    let u = 1.0 - t;
    match *segs.get(i)? {
        Seg::C(c1, c2, p) => Some(Pt::new(
            u * u * u * from.x + 3.0 * u * u * t * c1.x + 3.0 * u * t * t * c2.x + t * t * t * p.x,
            u * u * u * from.y + 3.0 * u * u * t * c1.y + 3.0 * u * t * t * c2.y + t * t * t * p.y,
        )),
        Seg::Q(c, p) => Some(Pt::new(
            u * u * from.x + 2.0 * u * t * c.x + t * t * p.x,
            u * u * from.y + 2.0 * u * t * c.y + t * t * p.y,
        )),
        Seg::L(p) => Some(Pt::new(
            from.x + t * (p.x - from.x),
            from.y + t * (p.y - from.y),
        )),
        Seg::A(a) => match crate::segs::arc_frame(from, &a) {
            Some(f) => Some(f.at(f.t1 + f.dt * t)),
            None => Some(Pt::new(
                from.x + t * (a.p.x - from.x),
                from.y + t * (a.p.y - from.y),
            )), // degenerate: the line SVG draws
        },
        _ => None,
    }
}
/// The parameter of the segment's point nearest `pt`: sampled, refined
/// (an arc's by the fraction of its sweep).
pub fn nearest_t(segs: &[Seg], i: usize, pt: Pt) -> Option<f64> {
    point_at(segs, i, 0.0)?;
    let d2 = |t: f64| {
        point_at(segs, i, t)
            .map(|q| (q.x - pt.x).powi(2) + (q.y - pt.y).powi(2))
            .unwrap_or(f64::INFINITY)
    };
    let n = 32;
    let (mut best, mut best_d) = (0.0, f64::INFINITY);
    for k in 0..=n {
        let t = k as f64 / n as f64;
        let d = d2(t);
        if d < best_d {
            best_d = d;
            best = t;
        }
    }
    let mut step = 1.0 / n as f64;
    for _ in 0..20 {
        step /= 2.0;
        for t in [best - step, best + step] {
            if (0.0..=1.0).contains(&t) {
                let d = d2(t);
                if d < best_d {
                    best_d = d;
                    best = t;
                }
            }
        }
    }
    Some(best)
}
/// The curve at `i` reshaped so that its point at `t` moves by `delta`
/// (Illustrator's segment drag), the anchors staying: a cubic's controls
/// share the move by their weights at `t` (the least move that carries the
/// point), a quadratic's one takes it whole — each through `set_handle`,
/// so a smooth anchor beside it keeps its line. A line or an arc is left.
pub fn reshape_segment(segs: &[Seg], i: usize, t: f64, delta: Pt) -> Vec<Seg> {
    match segs[i] {
        Seg::Q(c, _) => {
            let w = 2.0 * (1.0 - t) * t;
            if w < 1e-6 {
                return segs.to_vec();
            }
            set_handle(
                segs,
                HandleRef {
                    seg: i,
                    key: HandleKey::Cq,
                },
                Pt::new(c.x + delta.x / w, c.y + delta.y / w),
                false,
            )
        }
        Seg::C(c1, c2, _) => {
            let w1 = 3.0 * (1.0 - t) * (1.0 - t) * t;
            let w2 = 3.0 * (1.0 - t) * t * t;
            let n = w1 * w1 + w2 * w2;
            if n < 1e-9 {
                return segs.to_vec();
            }
            let n1 = Pt::new(c1.x + delta.x * w1 / n, c1.y + delta.y * w1 / n);
            let n2 = Pt::new(c2.x + delta.x * w2 / n, c2.y + delta.y * w2 / n);
            let first = set_handle(
                segs,
                HandleRef {
                    seg: i,
                    key: HandleKey::C1,
                },
                n1,
                false,
            );
            set_handle(
                &first,
                HandleRef {
                    seg: i,
                    key: HandleKey::C2,
                },
                n2,
                false,
            )
        }
        _ => segs.to_vec(),
    }
}

/// The segment at `i` split at `t` into two that draw the same curve, a
/// new anchor at the point (an anchor added on a curve, Illustrator's
/// Add Anchor Point): a line at the point, a cubic or a quadratic by de
/// Casteljau, an arc at its angle (the same radii and axis, each half's
/// flags its own). Unchanged for an `M` or `Z`.
pub fn split_segment(segs: &[Seg], i: usize, t: f64) -> Vec<Seg> {
    let mut out = segs.to_vec();
    let Some(from) = from_of(segs, i) else {
        return out;
    };
    let t = t.clamp(0.0, 1.0);
    let lerp = |a: Pt, b: Pt| Pt::new(a.x + (b.x - a.x) * t, a.y + (b.y - a.y) * t);
    let halves: Option<(Seg, Seg)> = match segs[i] {
        Seg::L(p) => Some((Seg::L(lerp(from, p)), Seg::L(p))),
        Seg::Q(c, p) => {
            let a = lerp(from, c);
            let b = lerp(c, p);
            let m = lerp(a, b);
            Some((Seg::Q(a, m), Seg::Q(b, p)))
        }
        Seg::C(c1, c2, p) => {
            let a = lerp(from, c1);
            let b = lerp(c1, c2);
            let c = lerp(c2, p);
            let ab = lerp(a, b);
            let bc = lerp(b, c);
            let m = lerp(ab, bc);
            Some((Seg::C(a, ab, m), Seg::C(bc, c, p)))
        }
        Seg::A(arc) => split_arc(from, &arc, t),
        _ => None,
    };
    if let Some((first, second)) = halves {
        out[i] = second;
        out.insert(i, first);
    }
    out
}
/// An arc split at the fraction `t` of its sweep: the point at the angle,
/// each half large when it turns more than a half circle. None for a
/// degenerate arc.
fn split_arc(from: Pt, a: &crate::segs::Arc, t: f64) -> Option<(Seg, Seg)> {
    use crate::segs::Arc;
    let f = crate::segs::arc_frame(from, a)?;
    let dt = f.dt;
    let mid = f.at(f.t1 + dt * t);
    let large = |sweep: f64| sweep.abs() > std::f64::consts::PI;
    Some((
        Seg::A(Arc {
            rx: a.rx,
            ry: a.ry,
            rot: a.rot,
            large: large(dt * t),
            sweep: a.sweep,
            p: mid,
        }),
        Seg::A(Arc {
            rx: a.rx,
            ry: a.ry,
            rot: a.rot,
            large: large(dt * (1.0 - t)),
            sweep: a.sweep,
            p: a.p,
        }),
    ))
}
