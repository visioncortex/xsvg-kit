//! The edit operations, keyed by anchor ORDINAL (xsvg §5.4): what a
//! Direct Select gesture writes, `d` in and `d` out.
use crate::anchors::{closing_segments, from_of, seg_of};
use crate::handles::{
    anchor_handles, corner_anchor, into_seg, pull_handles, reshape_segment, set_handle,
    smooth_anchor, split_segment,
};
use crate::segs::{apply, format, parse, subpaths, transform_path, Matrix};
use crate::{Pt, Seg};
use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Side {
    In,
    Out,
}

/// One edit. `anchors` are ordinals; a matrix is `[a b c d e f]` in the
/// path's own space; points are in the path's own space.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "op", rename_all = "camelCase")]
pub enum PathOp {
    /// The anchors moved by (dx, dy), their handles with them: a cubic's
    /// handle into a moved anchor and the next cubic's out of it; a
    /// quadratic's one control, serving both anchors, when either moves.
    MoveAnchors {
        anchors: Vec<usize>,
        dx: f64,
        dy: f64,
    },
    /// Move endpoints while rotating/scaling each cubic's handles with its
    /// chord. Both handle/control-polygon length ratios remain unchanged.
    MoveAnchorsProportional {
        anchors: Vec<usize>,
        dx: f64,
        dy: f64,
    },
    /// The anchors carried through `m`, handles by the rule of a move; an
    /// arc whose two ends both move is carried whole, radii and axis with
    /// it, one end moving keeps its radii and re-fits the chord.
    TransformAnchors { anchors: Vec<usize>, m: Matrix },
    /// The anchors removed, the path closing over each gap; a removed
    /// first anchor hands its subpath's start to the next; a subpath left
    /// with fewer than two anchors goes.
    RemoveAnchors { anchors: Vec<usize> },
    /// One handle of an anchor at a point; the pair kept in line on a
    /// smooth anchor unless `break_pair`.
    SetHandle {
        anchor: usize,
        side: Side,
        at: Pt,
        #[serde(default)]
        break_pair: bool,
    },
    /// A symmetric pair pulled out of an anchor, the out-handle at `out`.
    PullHandles { anchor: usize, out: Pt },
    /// The anchors made smooth where they stand; `mirror` also equal.
    Smooth {
        anchors: Vec<usize>,
        #[serde(default)]
        mirror: bool,
    },
    /// The anchors made corners, their handles retracted.
    Corner { anchors: Vec<usize> },
    /// The segment INTO `anchor` reshaped so its point at `t` moves by `delta`.
    Reshape { anchor: usize, t: f64, delta: Pt },
    /// A new anchor on the segment INTO `anchor` at `t`, the curve unchanged
    /// (a bare `Z` closing line split into a line and the `Z`).
    InsertAnchor { anchor: usize, t: f64 },
    /// Components (subpaths, by index) carried through `m`, the rest as they were.
    TransformParts { components: Vec<usize>, m: Matrix },
    /// The whole path through `m` (flatten transform).
    Transform { m: Matrix },
    /// Every arc as cubics, a quarter turn per cubic at most.
    ArcsToCubics,
}

fn seg_set(segs: &[Seg], ordinals: &[usize]) -> Vec<usize> {
    ordinals.iter().filter_map(|&o| seg_of(segs, o)).collect()
}

/// The anchors at segment indices `idx` carried through `m`.
pub fn transform_anchors(segs: &[Seg], idx: &[usize], m: &Matrix) -> Vec<Seg> {
    let mut pick: Vec<usize> = idx.to_vec();
    for (c, s) in closing_segments(segs) {
        if pick.contains(&s) {
            pick.push(c);
        }
    }
    let has = |i: usize| pick.contains(&i);
    let mv = |p: Pt| apply(m, p);
    segs.iter()
        .enumerate()
        .map(|(i, s)| {
            let mut out = *s;
            if has(i) {
                out = match out {
                    Seg::C(c1, c2, p) => Seg::C(c1, mv(c2), mv(p)),
                    Seg::M(p) => Seg::M(mv(p)),
                    Seg::L(p) => Seg::L(mv(p)),
                    Seg::Q(c, p) => Seg::Q(c, mv(p)),
                    Seg::A(a) => Seg::A(crate::segs::Arc { p: mv(a.p), ..a }),
                    Seg::Z => Seg::Z,
                };
            }
            let from_moved = i > 0 && has(i - 1) && !matches!(segs[i - 1], Seg::Z);
            match (out, from_moved) {
                (Seg::C(c1, c2, p), true) => Seg::C(mv(c1), c2, p),
                (Seg::Q(c, p), fm) if fm || has(i) => Seg::Q(mv(c), p),
                (Seg::A(a), true) if has(i) => Seg::A(transform_arc(&a, m)),
                _ => out,
            }
        })
        .collect()
}
pub fn move_anchors(segs: &[Seg], idx: &[usize], dx: f64, dy: f64) -> Vec<Seg> {
    transform_anchors(segs, idx, &[1.0, 0.0, 0.0, 1.0, dx, dy])
}
/// A cubic follows the similarity between its old and new endpoint chord.
/// Every control-polygon side scales equally, preserving both handle/L
/// ratios. Coincident starting endpoints have no direction or scale, so
/// those segments retain the ordinary handle translation instead.
fn move_anchors_proportional(segs: &[Seg], idx: &[usize], dx: f64, dy: f64) -> Vec<Seg> {
    let mut out = move_anchors(segs, idx, dx, dy);
    for (i, seg) in segs.iter().enumerate() {
        let Seg::C(x, y, b) = *seg else { continue };
        let (Some(a), Some(next_a), Some(next_b)) =
            (from_of(segs, i), from_of(&out, i), out[i].end())
        else {
            continue;
        };
        let old = Pt::new(b.x - a.x, b.y - a.y);
        let new = Pt::new(next_b.x - next_a.x, next_b.y - next_a.y);
        if old == new {
            continue;
        }
        let length = old.x.hypot(old.y);
        if length == 0.0 {
            continue;
        }
        let ux = old.x / length;
        let uy = old.y / length;
        let re = (ux * new.x + uy * new.y) / length;
        let im = (ux * new.y - uy * new.x) / length;
        let carry = |p: Pt, origin: Pt, destination: Pt| {
            let x = p.x - origin.x;
            let y = p.y - origin.y;
            Pt::new(
                destination.x + re * x - im * y,
                destination.y + im * x + re * y,
            )
        };
        out[i] = Seg::C(carry(x, a, next_a), carry(y, b, next_b), next_b);
    }
    out
}
/// An arc's radii, axis and sweep under `m` (its end apart): exact for a
/// similarity, the axes' scales otherwise.
fn transform_arc(a: &crate::segs::Arc, m: &Matrix) -> crate::segs::Arc {
    let det = m[0] * m[3] - m[1] * m[2];
    let sx = m[0].hypot(m[1]);
    let sy = m[2].hypot(m[3]);
    let similarity = (m[0] * m[2] + m[1] * m[3]).abs()
        < 1e-9 * if sx * sy == 0.0 { 1.0 } else { sx * sy }
        && (sx - sy).abs() < 1e-9 * if sx == 0.0 { 1.0 } else { sx };
    let ax = crate::segs::apply_vector(
        m,
        Pt::new(a.rot.to_radians().cos(), a.rot.to_radians().sin()),
    );
    let rx = a.rx * sx;
    let ry = if similarity { a.ry * sx } else { a.ry * sy };
    let rot = if (rx - ry).abs() < 1e-9 {
        0.0
    } else {
        ax.y.atan2(ax.x).to_degrees()
    };
    crate::segs::Arc {
        rx,
        ry,
        rot,
        large: a.large,
        sweep: if det < 0.0 { !a.sweep } else { a.sweep },
        p: a.p,
    }
}
/// The anchors at segment indices `idx` removed.
pub fn remove_anchors(segs: &[Seg], idx: &[usize]) -> Vec<Seg> {
    let mut drop: Vec<usize> = idx.to_vec();
    for (c, m) in closing_segments(segs) {
        if drop.contains(&m) {
            drop.push(c);
        }
    }
    let mut out = Vec::new();
    let mut parts: Vec<Vec<(usize, Seg)>> = Vec::new();
    for (i, s) in segs.iter().enumerate() {
        if matches!(s, Seg::M(_)) || parts.is_empty() {
            parts.push(vec![(i, *s)]);
        } else {
            parts.last_mut().unwrap().push((i, *s));
        }
    }
    for part in parts {
        let mut kept: Vec<Seg> = Vec::new();
        for (i, s) in part {
            if drop.contains(&i) {
                continue;
            }
            kept.push(match (kept.is_empty(), s.end()) {
                (true, Some(p)) => Seg::M(p),
                _ => s,
            });
        }
        if kept.iter().filter(|s| !matches!(s, Seg::Z)).count() >= 2 {
            out.extend(kept);
        }
    }
    out
}

/// Apply one op to path data.
pub fn edit_path(d: &str, op: &PathOp) -> String {
    let segs = parse(d);
    let out = match op {
        PathOp::MoveAnchors { anchors: a, dx, dy } => {
            move_anchors(&segs, &seg_set(&segs, a), *dx, *dy)
        }
        PathOp::MoveAnchorsProportional { anchors: a, dx, dy } => {
            move_anchors_proportional(&segs, &seg_set(&segs, a), *dx, *dy)
        }
        PathOp::TransformAnchors { anchors: a, m } => {
            transform_anchors(&segs, &seg_set(&segs, a), m)
        }
        PathOp::RemoveAnchors { anchors: a } => remove_anchors(&segs, &seg_set(&segs, a)),
        PathOp::SetHandle {
            anchor,
            side,
            at,
            break_pair,
        } => {
            let Some(i) = seg_of(&segs, *anchor) else {
                return format(&segs);
            };
            let (hin, hout) = anchor_handles(&segs, i);
            match if *side == Side::In { hin } else { hout } {
                Some(h) => set_handle(&segs, h, *at, *break_pair),
                None => segs.clone(),
            }
        }
        PathOp::PullHandles { anchor, out } => match seg_of(&segs, *anchor) {
            Some(i) => pull_handles(&segs, i, *out),
            None => segs.clone(),
        },
        PathOp::Smooth { anchors: a, mirror } => {
            // later anchors first: a closing segment inserted for a subpath's
            // first anchor shifts the segment indices past it, not the ordinals
            let mut cur = segs.clone();
            let mut idx = seg_set(&segs, a);
            idx.sort_unstable_by(|x, y| y.cmp(x));
            for i in idx {
                cur = smooth_anchor(&cur, i, *mirror);
            }
            cur
        }
        PathOp::Corner { anchors: a } => {
            let mut cur = segs.clone();
            let mut idx = seg_set(&segs, a);
            idx.sort_unstable_by(|x, y| y.cmp(x));
            for i in idx {
                cur = corner_anchor(&cur, i);
            }
            cur
        }
        PathOp::Reshape { anchor, t, delta } => {
            match seg_of(&segs, *anchor).and_then(|i| into_seg(&segs, i)) {
                Some(i) => reshape_segment(&segs, i, *t, *delta),
                None => segs.clone(),
            }
        }
        PathOp::InsertAnchor { anchor, t } => match seg_of(&segs, *anchor) {
            Some(i) => match into_seg(&segs, i) {
                Some(seg) => split_segment(&segs, seg, *t),
                None if matches!(segs[i], Seg::M(_)) => {
                    // a subpath closed by a bare Z: the line it draws, split
                    let start = segs[i].end().unwrap();
                    let mut z = None;
                    for (k, s) in segs.iter().enumerate().skip(i + 1) {
                        match s {
                            Seg::M(_) => break,
                            Seg::Z => {
                                z = Some(k);
                                break;
                            }
                            _ => {}
                        }
                    }
                    match z.and_then(|k| segs[k - 1].end().map(|from| (k, from))) {
                        Some((k, from)) if !from.lands_on(start) => {
                            let mut out = segs.clone();
                            out.insert(
                                k,
                                Seg::L(Pt::new(
                                    from.x + (start.x - from.x) * t,
                                    from.y + (start.y - from.y) * t,
                                )),
                            );
                            out
                        }
                        _ => segs.clone(),
                    }
                }
                None => segs.clone(),
            },
            None => segs.clone(),
        },
        PathOp::TransformParts { components, m } => subpaths(&segs)
            .into_iter()
            .enumerate()
            .flat_map(|(i, part)| {
                if components.contains(&i) {
                    transform_path(&part, m)
                } else {
                    part
                }
            })
            .collect(),
        PathOp::Transform { m } => transform_path(&segs, m),
        PathOp::ArcsToCubics => {
            let mut out = Vec::new();
            let mut cur = Pt::default();
            let mut start = cur;
            for s in &segs {
                match *s {
                    Seg::A(a) => {
                        for (c1, c2, p) in crate::segs::arc_to_cubics(cur, &a) {
                            out.push(Seg::C(c1, c2, p));
                        }
                        cur = a.p;
                    }
                    Seg::Z => {
                        out.push(Seg::Z);
                        cur = start;
                    }
                    Seg::M(p) => {
                        out.push(*s);
                        cur = p;
                        start = p;
                    }
                    _ => {
                        out.push(*s);
                        cur = s.end().unwrap();
                    }
                }
            }
            out
        }
    };
    format(&out)
}
