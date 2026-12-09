//! Curves compared as curves: every operation that claims to keep a shape,
//! or to approximate one within a bound, is checked by sampling points
//! along both paths and measuring the distance between them — the largest
//! distance from any sample of one to the other's polyline, both ways
//! (a discrete Hausdorff distance). Exact operations must come within the
//! polyline's own discretisation; approximations within their stated bound.
use crate::*;

fn pt(x: f64, y: f64) -> Pt {
    Pt::new(x, y)
}

/// `n` points along every drawn segment of a path (a bare `Z` as the line
/// it draws), in order.
fn samples(segs: &[Seg], n: usize) -> Vec<Pt> {
    let mut out = Vec::new();
    let mut start = Pt::default();
    let mut cur = Pt::default();
    for (i, s) in segs.iter().enumerate() {
        match s {
            Seg::M(p) => {
                start = *p;
                cur = *p;
            }
            Seg::Z => {
                for k in 0..=n {
                    let t = k as f64 / n as f64;
                    out.push(Pt::new(
                        cur.x + (start.x - cur.x) * t,
                        cur.y + (start.y - cur.y) * t,
                    ));
                }
                cur = start;
            }
            _ => {
                for k in 0..=n {
                    out.push(point_at(segs, i, k as f64 / n as f64).unwrap());
                }
                cur = s.end().unwrap();
            }
        }
    }
    out
}
/// The distance from a point to a polyline (its nearest segment).
fn to_polyline(p: Pt, poly: &[Pt]) -> f64 {
    let mut best = f64::INFINITY;
    for w in poly.windows(2) {
        let (a, b) = (w[0], w[1]);
        let (vx, vy) = (b.x - a.x, b.y - a.y);
        let l2 = vx * vx + vy * vy;
        let t = if l2 < 1e-18 {
            0.0
        } else {
            (((p.x - a.x) * vx + (p.y - a.y) * vy) / l2).clamp(0.0, 1.0)
        };
        best = best.min(p.dist(Pt::new(a.x + vx * t, a.y + vy * t)));
    }
    best
}
/// The largest distance between two paths, sampled `n` per segment.
fn error(a: &[Seg], b: &[Seg], n: usize) -> f64 {
    let (sa, sb) = (samples(a, n), samples(b, n));
    let ab = sa.iter().map(|p| to_polyline(*p, &sb)).fold(0.0, f64::max);
    let ba = sb.iter().map(|p| to_polyline(*p, &sa)).fold(0.0, f64::max);
    ab.max(ba)
}
/// The path's size: the longer side of its bounds.
fn size(segs: &[Seg]) -> f64 {
    bounds(segs).map(|r| r.width.max(r.height)).unwrap_or(1.0)
}
/// A chord of points: the true ellipse of an arc, for comparisons that
/// must not go through the code under test.
fn true_arc(from: Pt, a: &Arc, n: usize) -> Vec<Pt> {
    let f = crate::segs::arc_frame(from, a).unwrap();
    (0..=n)
        .map(|k| f.at(f.t1 + f.dt * k as f64 / n as f64))
        .collect()
}
fn poly_error(poly: &[Pt], segs: &[Seg], n: usize) -> f64 {
    let s = samples(segs, n);
    let ab = poly.iter().map(|p| to_polyline(*p, &s)).fold(0.0, f64::max);
    let ba = s.iter().map(|p| to_polyline(*p, poly)).fold(0.0, f64::max);
    ab.max(ba)
}

/// Exact operations: within the polyline's discretisation (a thousandth of
/// the size at 256 samples a segment is far above the chord error of any
/// curve here and far below any real change).
const EXACT: f64 = 1e-3;
/// A quarter-turn cubic for a circular arc errs by 2.7e-4 of the radius;
/// an elliptical one a little more. The bound every arc conversion must meet.
const ARC: f64 = 1e-3;
const N: usize = 256;

const CURVES: &[&str] = &[
    "M0 0 C0 10 10 10 10 0",
    "M0 0 C30 -20 -10 40 50 10",
    "M0 0 Q5 10 10 0",
    "M0 0 Q-20 30 40 5 Q60 -10 10 -30",
    "M0 0 L10 0",
    "M0 0 L10 0 L10 10 Z",
    "M0 0 C0 10 10 10 10 0 C10 -10 20 -10 20 0 L30 0 Z",
    "M10 0 A10 10 0 0 1 0 10",
    "M0 0 A20 10 30 1 0 25 5",
    "M0 0 A5 5 0 0 1 10 0 A5 5 0 0 0 20 0",
    "M20 0 A20 20 0 1 1 -20 0 A20 20 0 1 1 20 0 Z",
    "M0 0 L10 0 Q10 10 0 0 Z",
    "M5 5 C5 5 10 10 10 5 L20 5 A3 3 0 0 1 26 5 Z",
];

#[test]
fn a_split_segment_draws_the_same_curve_at_every_t() {
    for d in CURVES {
        let segs = parse(d);
        for (i, s) in segs.iter().enumerate() {
            if !s.is_drawn() {
                continue;
            }
            for k in 1..8 {
                let t = k as f64 / 8.0;
                let out = split_segment(&segs, i, t);
                assert_eq!(out.len(), segs.len() + 1, "{d} seg {i} t {t}");
                let e = error(&segs, &out, N);
                assert!(e < EXACT * size(&segs), "{d} seg {i} t {t}: error {e}");
                // the new anchor sits on the curve, at its point
                assert!(
                    point_at(&segs, i, t).unwrap().dist(out[i].end().unwrap()) < 1e-9,
                    "{d} seg {i} t {t}"
                );
            }
        }
    }
}

#[test]
fn insert_anchor_by_ordinal_keeps_the_shape_on_every_segment() {
    for d in CURVES {
        let segs = parse(d);
        for a in anchors(&segs) {
            for k in 1..4 {
                let t = k as f64 / 4.0;
                let out = parse(&edit_path(
                    d,
                    &PathOp::InsertAnchor {
                        anchor: a.ordinal,
                        t,
                    },
                ));
                let e = error(&segs, &out, N);
                assert!(
                    e < EXACT * size(&segs),
                    "{d} anchor {} t {t}: error {e}",
                    a.ordinal
                );
            }
        }
    }
}

#[test]
fn an_arc_as_cubics_stays_on_its_ellipse() {
    let arcs = [
        ("M10 0 A10 10 0 0 1 0 10", 10.0),
        ("M0 0 A5 5 0 0 1 10 0", 5.0),
        ("M0 0 A5 5 0 1 1 10 0", 5.0),
        ("M0 0 A5 5 0 1 0 10 0", 5.0),
        ("M0 0 A20 10 30 1 0 25 5", 20.0),
        ("M0 0 A20 10 0 0 1 25 5", 20.0),
        ("M0 0 A3 3 0 0 1 10 0", 5.0), // radii too small: scaled up to the chord
        ("M20 0 A20 20 0 1 1 -20 0", 20.0),
        ("M0 0 A50 20 -70 1 1 10 -3", 50.0),
    ];
    for (d, r) in arcs {
        let segs = parse(d);
        let from = segs[0].end().unwrap();
        let Seg::A(a) = segs[1] else { panic!() };
        let truth = true_arc(from, &a, 4 * N);
        let cubics: Vec<Seg> = std::iter::once(Seg::M(from))
            .chain(
                arc_to_cubics(from, &a)
                    .into_iter()
                    .map(|(c1, c2, p)| Seg::C(c1, c2, p)),
            )
            .collect();
        let e = poly_error(&truth, &cubics, N);
        assert!(e < ARC * r, "{d}: error {e} of radius {r}");
        // the op says the same
        let op = parse(&edit_path(d, &PathOp::ArcsToCubics));
        assert!(op.iter().all(|s| !matches!(s, Seg::A(_))));
        assert!(poly_error(&truth, &op, N) < ARC * r, "{d} via the op");
    }
}

#[test]
fn an_arc_sampled_by_sweep_is_the_arc_the_cubics_draw() {
    // point_at on an arc (the centre form) against the cubic conversion:
    // both describe the same curve, so each sample lies on the other
    for d in [
        "M10 0 A10 10 0 0 1 0 10",
        "M0 0 A20 10 30 1 0 25 5",
        "M20 0 A20 20 0 1 1 -20 0",
    ] {
        let segs = parse(d);
        let cubics = parse(&edit_path(d, &PathOp::ArcsToCubics));
        let e = error(&segs, &cubics, N);
        assert!(e < ARC * size(&segs), "{d}: {e}");
    }
}

#[test]
fn a_similarity_keeps_every_curve_including_arcs() {
    let maps: [Matrix; 5] = [
        [1.0, 0.0, 0.0, 1.0, 100.0, -50.0], // a move
        [2.0, 0.0, 0.0, 2.0, 0.0, 0.0],     // a uniform scale
        [0.0, 1.0, -1.0, 0.0, 0.0, 0.0],    // a quarter turn
        [-1.0, 0.0, 0.0, 1.0, 0.0, 0.0],    // a mirror
        [0.6, 0.8, -0.8, 0.6, 3.0, 4.0],    // a rotation by 53°
    ];
    for d in CURVES {
        let segs = parse(d);
        for m in maps {
            let out = transform_path(&segs, &m);
            // arcs survive a similarity as arcs
            assert_eq!(
                out.iter().filter(|s| matches!(s, Seg::A(_))).count(),
                segs.iter().filter(|s| matches!(s, Seg::A(_))).count(),
                "{d}"
            );
            // the truth: every sample of the original carried through the map
            let truth: Vec<Pt> = samples(&segs, N)
                .iter()
                .map(|p| crate::segs::apply(&m, *p))
                .collect();
            let e = poly_error(&truth, &out, N);
            assert!(e < EXACT * size(&out), "{d} under {m:?}: error {e}");
        }
    }
}

#[test]
fn a_non_uniform_scale_turns_arcs_into_cubics_on_the_scaled_ellipse() {
    let maps: [Matrix; 3] = [
        [2.0, 0.0, 0.0, 1.0, 0.0, 0.0],
        [1.0, 0.0, 0.0, 3.0, 5.0, 5.0],
        [1.0, 0.5, 0.0, 1.0, 0.0, 0.0],
    ];
    for d in CURVES {
        let segs = parse(d);
        for m in maps {
            let out = transform_path(&segs, &m);
            assert!(out.iter().all(|s| !matches!(s, Seg::A(_))), "{d}");
            let truth: Vec<Pt> = samples(&segs, N)
                .iter()
                .map(|p| crate::segs::apply(&m, *p))
                .collect();
            let e = poly_error(&truth, &out, N);
            assert!(e < ARC * size(&out), "{d} under {m:?}: error {e}");
        }
    }
}

#[test]
fn moving_every_anchor_is_a_translation_of_the_curve() {
    for d in CURVES {
        let segs = parse(d);
        let all: Vec<usize> = anchors(&segs).iter().map(|a| a.seg).collect();
        let moved = move_anchors(&segs, &all, 7.0, -3.0);
        let truth: Vec<Pt> = samples(&segs, N)
            .iter()
            .map(|p| Pt::new(p.x + 7.0, p.y - 3.0))
            .collect();
        let e = poly_error(&truth, &moved, N);
        assert!(e < EXACT * size(&segs), "{d}: {e}");
    }
}

#[test]
fn a_reshape_moves_its_point_by_the_delta_and_nothing_at_the_ends() {
    for d in CURVES {
        let segs = parse(d);
        for (i, s) in segs.iter().enumerate() {
            if !matches!(s, Seg::C(..) | Seg::Q(..)) {
                continue;
            }
            for k in 1..4 {
                let t = k as f64 / 4.0;
                let delta = pt(3.0, -2.0);
                let out = reshape_segment(&segs, i, t, delta);
                let before = point_at(&segs, i, t).unwrap();
                let after = point_at(&out, i, t).unwrap();
                assert!(
                    after.dist(Pt::new(before.x + delta.x, before.y + delta.y)) < 1e-9,
                    "{d} seg {i} t {t}"
                );
                assert!(
                    point_at(&out, i, 0.0)
                        .unwrap()
                        .dist(point_at(&segs, i, 0.0).unwrap())
                        < 1e-9
                );
                assert!(
                    point_at(&out, i, 1.0)
                        .unwrap()
                        .dist(point_at(&segs, i, 1.0).unwrap())
                        < 1e-9
                );
                // a zero delta is the identity
                assert!(
                    error(&segs, &reshape_segment(&segs, i, t, pt(0.0, 0.0)), N) < 1e-9,
                    "{d} seg {i}"
                );
            }
        }
    }
}

#[test]
fn nearest_t_finds_the_nearest_point_within_a_sample_step() {
    let probes = [
        pt(5.0, 9.0),
        pt(-3.0, 2.0),
        pt(12.0, -4.0),
        pt(30.0, 30.0),
        pt(0.0, 0.0),
        pt(7.5, 2.5),
    ];
    for d in CURVES {
        let segs = parse(d);
        for (i, s) in segs.iter().enumerate() {
            if !s.is_drawn() {
                continue;
            }
            let fine: Vec<Pt> = (0..=4 * N)
                .map(|k| point_at(&segs, i, k as f64 / (4 * N) as f64).unwrap())
                .collect();
            for p in probes {
                let t = nearest_t(&segs, i, p).unwrap();
                let found = point_at(&segs, i, t).unwrap().dist(p);
                let best = fine.iter().map(|q| q.dist(p)).fold(f64::INFINITY, f64::min);
                assert!(
                    found <= best + 1e-6,
                    "{d} seg {i} probe {p:?}: found {found}, best {best}"
                );
            }
        }
    }
}

#[test]
fn a_circle_from_shape_to_path_is_a_circle_within_the_cubic_bound() {
    let attrs = vec![
        ("cx".to_string(), "5".to_string()),
        ("cy".to_string(), "5".to_string()),
        ("r".to_string(), "4".to_string()),
    ];
    let segs = shape_to_path("circle", &attrs).unwrap();
    let truth: Vec<Pt> = (0..=4 * N)
        .map(|k| {
            let a = k as f64 / (4 * N) as f64 * std::f64::consts::TAU;
            pt(5.0 + 4.0 * a.cos(), 5.0 + 4.0 * a.sin())
        })
        .collect();
    let e = poly_error(&truth, &segs, N);
    assert!(e < ARC * 4.0, "{e}");
    // and the compiler's arc form of a circle, as cubics, lands on the same circle
    let arcs = parse("M9 5 A4 4 0 0 1 5 9 A4 4 0 0 1 1 5 A4 4 0 0 1 5 1 A4 4 0 0 1 9 5 Z");
    assert!(poly_error(&truth, &arcs, N) < ARC * 4.0);
    assert!(error(&arcs, &segs, N) < 2.0 * ARC * 4.0);
}

#[test]
fn a_retracted_handle_set_back_leaves_the_curve_where_set_handle_put_it() {
    // set_handle is a change of shape; what must hold is that the segment's
    // ends never move and that a quadratic raised to a cubic (pull_handles
    // beside it) draws the same curve
    let q = parse("M0 0 Q6 6 12 0 L24 0");
    let pulled = pull_handles(&q, 2, pt(30.0, 0.0)); // the far end: its segment stays a quadratic, untouched
    assert!(error(&q, &pulled, N) < EXACT * size(&q));
    let raised = pull_handles(&parse("M0 0 Q6 6 12 0 L24 0 L36 0"), 2, pt(30.0, 0.0));
    // anchor 2's in-segment (the line 12→24) became a cubic with its controls on its ends: the same line
    let truth = samples(&parse("M0 0 Q6 6 12 0 L24 0"), N);
    let e = poly_error(&truth, &raised[..3], N);
    assert!(e < EXACT * 36.0, "{e}");
}
