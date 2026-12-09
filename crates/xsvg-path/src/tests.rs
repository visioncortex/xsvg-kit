use crate::*;

fn d(s: &str) -> String {
    format(&parse(s))
}
fn pt(x: f64, y: f64) -> Pt {
    Pt::new(x, y)
}

#[test]
fn parses_relatives_shorthands_and_glued_arc_flags() {
    assert_eq!(
        d("m1 2 l3 4 h5 v6 s1 1 2 2 t3 3 z"),
        "M1,2 L4,6 L9,6 L9,12 C9,12 10,13 11,14 Q11,14 14,17 Z"
    );
    assert_eq!(d("M0 0 A5 5 0 0110 10"), "M0,0 A5,5 0 0 1 10,10");
    assert_eq!(d("M0 0 A5 5 0 1 0 10 10"), "M0,0 A5,5 0 1 0 10,10");
    assert_eq!(d("M0 0 L1e1 2.5e-1"), "M0,0 L10,0.25");
    assert_eq!(d("M0 0 L10"), "M0,0"); // a malformed tail is dropped
    assert_eq!(format(&[Seg::L(pt(-0.0001, 1.23456))]), "L-0.0001,1.23456");
}

#[test]
fn carries_lines_and_curves_through_an_affine_and_keeps_an_arc_under_a_similarity() {
    let segs = parse("M0 0 L10 0 C10 5 5 10 0 10 Z");
    assert_eq!(
        format(&transform_path(&segs, &[2.0, 0.0, 0.0, 2.0, 1.0, 1.0])),
        "M1,1 L21,1 C21,11 11,21 1,21 Z"
    );
    let arc = parse("M0 0 A5 5 0 0 1 10 0");
    assert_eq!(
        format(&transform_path(&arc, &[0.0, 1.0, -1.0, 0.0, 0.0, 0.0])),
        "M0,0 A5,5 90 0 1 0,10"
    );
    assert_eq!(
        format(&transform_path(&arc, &[-1.0, 0.0, 0.0, 1.0, 0.0, 0.0])),
        "M0,0 A5,5 180 0 0 -10,0"
    );
    let sheared = transform_path(&arc, &[2.0, 0.0, 0.0, 1.0, 0.0, 0.0]);
    assert!(sheared.iter().all(|s| !matches!(s, Seg::A(_))));
    assert_eq!(sheared.last().unwrap().end(), Some(pt(20.0, 0.0)));
}

#[test]
fn arc_to_cubics_lands_on_the_end_and_samples_the_circle() {
    let a = Arc {
        rx: 5.0,
        ry: 5.0,
        rot: 0.0,
        large: false,
        sweep: true,
        p: pt(10.0, 0.0),
    };
    let cs = arc_to_cubics(pt(0.0, 0.0), &a);
    assert_eq!(cs.len(), 2);
    assert_eq!(cs.last().unwrap().2, pt(10.0, 0.0));
    let mid = cs[0].2;
    assert!((mid.dist(pt(5.0, 0.0)) - 5.0).abs() < 1e-9);
}

#[test]
fn basic_shapes_become_paths() {
    let attrs = |kv: &[(&str, &str)]| {
        kv.iter()
            .map(|(k, v)| (k.to_string(), v.to_string()))
            .collect::<Vec<_>>()
    };
    assert_eq!(
        shape_to_d(
            "rect",
            &attrs(&[("x", "1"), ("y", "2"), ("width", "10"), ("height", "5")])
        )
        .unwrap(),
        "M1,2 L11,2 L11,7 L1,7 Z"
    );
    assert_eq!(
        shape_to_d(
            "line",
            &attrs(&[("x1", "0"), ("y1", "0"), ("x2", "3"), ("y2", "4")])
        )
        .unwrap(),
        "M0,0 L3,4"
    );
    assert_eq!(
        shape_to_d("polygon", &attrs(&[("points", "0,0 10 0, 10,10")])).unwrap(),
        "M0,0 L10,0 L10,10 Z"
    );
    let circle =
        parse(&shape_to_d("circle", &attrs(&[("cx", "5"), ("cy", "5"), ("r", "2")])).unwrap());
    assert_eq!(circle[0], Seg::M(pt(7.0, 5.0)));
    let Seg::C(first, _, _) = circle[1] else {
        panic!("circle must use cubics")
    };
    assert!(
        first.dist(pt(
            7.0,
            5.0 + 2.0 * 4.0 / 3.0 * (std::f64::consts::PI / 8.0).tan()
        )) < 1e-12
    );
    assert!(shape_to_d("text", &[]).is_none());
}

#[test]
fn anchors_by_ordinal_with_the_closing_segment_folded() {
    let segs = parse("M0 0 L10 0 L10 10 Z M4 4 L6 4 L6 6 L4 6 Z");
    let a = anchors(&segs);
    assert_eq!(
        a.iter()
            .map(|a| (a.ordinal, a.seg, a.component))
            .collect::<Vec<_>>(),
        vec![
            (0, 0, 0),
            (1, 1, 0),
            (2, 2, 0),
            (3, 4, 1),
            (4, 5, 1),
            (5, 6, 1),
            (6, 7, 1)
        ]
    );
    let closed = parse("M0 0 L10 0 Q10 10 0 0 Z");
    assert_eq!(closing_segments(&closed), vec![(2, 0)]);
    assert_eq!(
        anchors(&closed).iter().map(|a| a.seg).collect::<Vec<_>>(),
        vec![0, 1]
    );
}

#[test]
fn moves_anchors_with_their_handles_a_quadratic_control_with_either_end() {
    let segs = parse("M0 0 C0 10 10 10 10 0 C10 -10 20 -10 20 0");
    assert_eq!(
        format(&move_anchors(&segs, &[1], 5.0, 0.0)),
        "M0,0 C0,10 15,10 15,0 C15,-10 20,-10 20,0"
    );
    let q = parse("M0 0 Q5 10 10 0 Q15 -10 20 0");
    assert_eq!(
        format(&move_anchors(&q, &[1], 5.0, 0.0)),
        "M0,0 Q10,10 15,0 Q20,-10 20,0"
    );
    assert_eq!(
        format(&move_anchors(&q, &[0], 0.0, 5.0)),
        "M0,5 Q5,15 10,0 Q15,-10 20,0"
    );
    assert_eq!(
        format(&move_anchors(&q, &[0, 1, 2], 3.0, 4.0)),
        format(&transform_path(&q, &[1.0, 0.0, 0.0, 1.0, 3.0, 4.0]))
    );
    // the closing segment's end is the first anchor: it moves with it
    let closed = parse("M0 0 L10 0 Q10 10 0 0 Z");
    assert_eq!(
        format(&move_anchors(&closed, &[0], 1.0, 1.0)),
        "M1,1 L10,0 Q11,11 1,1 Z"
    );
}

#[test]
fn carries_an_arc_whole_when_both_ends_move_and_refits_when_one_does() {
    let segs = parse("M0 0 L10 0 A5 5 0 0 1 20 0 L30 0");
    assert_eq!(
        format(&transform_anchors(
            &segs,
            &[1, 2],
            &[2.0, 0.0, 0.0, 2.0, 0.0, 0.0]
        )),
        "M0,0 L20,0 A10,10 0 0 1 40,0 L30,0"
    );
    assert_eq!(
        format(&move_anchors(&segs, &[2], 0.0, 5.0)),
        "M0,0 L10,0 A5,5 0 0 1 20,5 L30,0"
    );
}

#[test]
fn removes_anchors_closing_over_the_gap_and_dropping_a_subpath_left_too_short() {
    let segs = parse("M0 0 L10 0 L10 10 L0 10 Z M20 20 L30 20 Z");
    assert_eq!(
        format(&remove_anchors(&segs, &[1])),
        "M0,0 L10,10 L0,10 Z M20,20 L30,20 Z"
    );
    assert_eq!(
        format(&remove_anchors(&segs, &[0])),
        "M10,0 L10,10 L0,10 Z M20,20 L30,20 Z"
    );
    assert_eq!(
        format(&remove_anchors(&segs, &[5])),
        "M0,0 L10,0 L10,10 L0,10 Z"
    ); // one anchor left: the subpath goes
       // a closing segment goes with the first anchor
    assert_eq!(
        format(&remove_anchors(
            &parse("M0 0 L10 0 L10 10 Q5 15 0 0 Z"),
            &[0]
        )),
        "M10,0 L10,10 Z"
    );
}

#[test]
fn lists_an_anchors_handles_and_whose_each_is() {
    let segs = parse("M0 0 C0 10 10 10 10 0 C10 -10 20 -10 20 0 L30 0");
    let (hin, hout) = anchor_handles(&segs, 1);
    assert_eq!(
        hin,
        Some(HandleRef {
            seg: 1,
            key: HandleKey::C2
        })
    );
    assert_eq!(
        hout,
        Some(HandleRef {
            seg: 2,
            key: HandleKey::C1
        })
    );
    assert_eq!(anchor_handles(&segs, 0).0, None);
    assert_eq!(anchor_handles(&segs, 3), (None, None));
    let closed = parse("M0 0 L10 0 C10 10 0 10 0 0 Z");
    assert_eq!(
        anchor_handles(&closed, 0).0,
        Some(HandleRef {
            seg: 2,
            key: HandleKey::C2
        })
    );
    assert_eq!(
        handle_anchor(
            &segs,
            HandleRef {
                seg: 2,
                key: HandleKey::C1
            }
        ),
        Some(1)
    );
    assert_eq!(
        handle_anchor(
            &closed,
            HandleRef {
                seg: 2,
                key: HandleKey::C2
            }
        ),
        Some(0)
    );
    assert_eq!(
        handle_anchor(
            &parse("M0 0 Q5 5 10 0"),
            HandleRef {
                seg: 1,
                key: HandleKey::Cq
            }
        ),
        None
    );
}

#[test]
fn a_smooth_anchor_keeps_its_pair_in_line_a_mirrored_one_equal_alt_breaks_it() {
    let segs = parse("M0 0 C0 10 10 10 10 0 C10 -10 20 -10 20 0 L30 0");
    assert!(is_smooth(&segs, 1));
    assert!(!is_smooth(&segs, 0));
    assert!(!is_smooth(
        &parse("M0 0 C0 10 10 10 10 0 C20 10 20 -10 20 0"),
        1
    ));
    // the same length: mirrored, so the other takes the dragged length
    assert_eq!(
        format(&set_handle(
            &segs,
            HandleRef {
                seg: 2,
                key: HandleKey::C1
            },
            pt(15.0, 0.0),
            false
        )),
        "M0,0 C0,10 5,0 10,0 C15,0 20,-10 20,0 L30,0"
    );
    // unequal: the other keeps its own (Illustrator)
    assert_eq!(
        format(&set_handle(
            &parse("M0 0 C0 10 10 10 10 0 C10 -20 20 -10 20 0"),
            HandleRef {
                seg: 2,
                key: HandleKey::C1
            },
            pt(15.0, 0.0),
            false
        )),
        "M0,0 C0,10 0,0 10,0 C15,0 20,-10 20,0"
    );
    assert_eq!(
        format(&set_handle(
            &segs,
            HandleRef {
                seg: 2,
                key: HandleKey::C1
            },
            pt(15.0, 0.0),
            true
        )),
        "M0,0 C0,10 10,10 10,0 C15,0 20,-10 20,0 L30,0"
    );
    assert_eq!(
        format(&set_handle(
            &segs,
            HandleRef {
                seg: 1,
                key: HandleKey::C1
            },
            pt(5.0, 5.0),
            false
        )),
        "M0,0 C5,5 10,10 10,0 C10,-10 20,-10 20,0 L30,0"
    );
}

#[test]
fn a_handle_on_its_anchor_retracts_both_retracted_the_cubic_is_a_line() {
    assert_eq!(
        format(&set_handle(
            &parse("M0 0 C0 0 10 10 10 0"),
            HandleRef {
                seg: 1,
                key: HandleKey::C2
            },
            pt(10.0, 0.0),
            false
        )),
        "M0,0 L10,0"
    );
    assert_eq!(
        format(&set_handle(
            &parse("M0 0 C0 10 10 10 10 0"),
            HandleRef {
                seg: 1,
                key: HandleKey::C2
            },
            pt(10.0, 0.0),
            false
        )),
        "M0,0 C0,10 10,0 10,0"
    );
    assert_eq!(
        format(&set_handle(
            &parse("M0 0 Q5 5 10 0"),
            HandleRef {
                seg: 1,
                key: HandleKey::Cq
            },
            pt(10.0, 0.0),
            false
        )),
        "M0,0 L10,0"
    );
}

#[test]
fn pulls_a_symmetric_pair_out_of_an_anchor() {
    let segs = parse("M0 0 L10 0 L20 0");
    let pulled = pull_handles(&segs, 1, pt(15.0, 5.0));
    assert_eq!(format(&pulled), "M0,0 C0,0 5,-5 10,0 C15,5 20,0 20,0");
    assert!(is_smooth(&pulled, 1));
    assert_eq!(
        format(&pull_handles(
            &parse("M0 0 Q6 6 12 0 L24 0"),
            1,
            pt(18.0, 0.0)
        )),
        "M0,0 C4,4 6,0 12,0 C18,0 24,0 24,0"
    );
    assert_eq!(
        format(&pull_handles(&segs, 0, pt(0.0, 5.0))),
        "M0,0 C0,5 10,0 10,0 L20,0"
    );
    assert_eq!(
        format(&pull_handles(&segs, 2, pt(25.0, 0.0))),
        "M0,0 L10,0 C10,0 15,0 20,0"
    );
    assert_eq!(
        format(&pull_handles(
            &parse("M0 0 L10 0 L10 10 Z"),
            0,
            pt(5.0, -5.0)
        )),
        "M0,0 C5,-5 10,0 10,0 L10,10 C10,10 -5,5 0,0 Z"
    );
    assert_eq!(
        format(&pull_handles(
            &parse("M0 0 A5 5 0 0 1 10 0 L20 0"),
            1,
            pt(15.0, 5.0)
        )),
        "M0,0 A5,5 0 0 1 10,0 C15,5 20,0 20,0"
    );
}

#[test]
fn converts_to_smooth_mirrored_and_corner() {
    let bent = parse("M0 0 C0 10 5 10 10 0 C15 10 20 -10 20 0");
    let smooth = smooth_anchor(&bent, 1, false);
    assert!(is_smooth(&smooth, 1) && is_mirrored(&smooth, 1));
    assert_path_near(
        format(&smooth),
        "M0,0 C0,10 -1.18,0 10,0 C21.18,0 20,-10 20,0",
    );
    assert_path_near(
        format(&smooth_anchor(&parse("M0 0 L10 0 L10 30"), 1, false)),
        "M0,0 C0,0 8.946,-3.162 10,0 C13.162,9.487 10,30 10,30",
    );
    assert_path_near(
        format(&smooth_anchor(&parse("M0 0 C0 0 5 5 10 0 L20 0"), 1, false)),
        "M0,0 C0,0 5,5 10,0 C12.357,-2.357 20,0 20,0",
    );
    assert_path_near(
        format(&smooth_anchor(
            &parse("M0 0 C0 0 6 8 10 0 C10 -5 20 0 20 0"),
            1,
            true,
        )),
        "M0,0 C0,0 7.95,6.664 10,0 C12.05,-6.664 20,0 20,0",
    );
    let mirrored = smooth_anchor(&bent, 1, true);
    assert_eq!(
        format(&set_handle(
            &mirrored,
            HandleRef {
                seg: 2,
                key: HandleKey::C1
            },
            pt(10.0, -20.0),
            false
        )),
        "M0,0 C0,10 10,20 10,0 C10,-20 20,-10 20,0"
    );
    assert_eq!(
        format(&corner_anchor(
            &parse("M0 0 C0 0 5 5 10 0 C15 -5 20 0 20 0"),
            1
        )),
        "M0,0 L10,0 L20,0"
    );
    assert_eq!(
        format(&corner_anchor(&parse("M0 0 C0 10 5 5 10 0 L20 0"), 1)),
        "M0,0 C0,10 10,0 10,0 L20,0"
    );
}

#[test]
fn reshapes_a_segment_through_its_point() {
    let segs = parse("M0 0 C0 10 10 10 10 0");
    assert_eq!(point_at(&segs, 1, 0.5), Some(pt(5.0, 7.5)));
    assert!((nearest_t(&segs, 1, pt(5.0, 9.0)).unwrap() - 0.5).abs() < 1e-6);
    assert_eq!(nearest_t(&segs, 1, pt(0.0, 0.0)), Some(0.0));
    // an arc too, by the fraction of its sweep (the sweep-1 half circle runs above, y negative)
    assert!(
        (nearest_t(&parse("M0 0 A5 5 0 0 1 10 0"), 1, pt(5.0, -9.0)).unwrap() - 0.5).abs() < 1e-6
    );
    assert!(
        point_at(&parse("M0 0 A5 5 0 0 1 10 0"), 1, 0.5)
            .unwrap()
            .dist(pt(5.0, -5.0))
            < 1e-9
    );
    let out = reshape_segment(&segs, 1, 0.5, pt(0.0, 4.0));
    assert_eq!(point_at(&out, 1, 0.5), Some(pt(5.0, 11.5)));
    assert_path_near(format(&out), "M0,0 C0,15.333 10,15.333 10,0");
    let q = reshape_segment(&parse("M0 0 Q5 10 10 0"), 1, 0.5, pt(0.0, 2.0));
    assert!((point_at(&q, 1, 0.5).unwrap().y - 7.0).abs() < 1e-9);
    let smooth = parse("M0 0 C0 10 10 10 10 0 C10 -10 20 -10 20 0");
    assert!(is_smooth(
        &reshape_segment(&smooth, 1, 0.5, pt(3.0, 0.0)),
        1
    ));
    assert_eq!(
        format(&reshape_segment(&parse("M0 0 L10 0"), 1, 0.5, pt(0.0, 4.0))),
        "M0,0 L10,0"
    );
}

#[test]
fn ops_are_keyed_by_ordinal_and_survive_an_inserted_closing_segment() {
    let d = "M0 0 L10 0 L10 10 Z M20 20 L30 20 L30 30 Z";
    // the closing cubic inserted for anchor 0 shifts no ordinal: anchor 3 is still the second subpath's first
    let out = edit_path(
        d,
        &PathOp::Smooth {
            anchors: vec![0, 3],
            mirror: false,
        },
    );
    let info = path_info(&out);
    assert_eq!(info.anchors.len(), 6);
    assert_eq!(info.anchors[3].p, pt(20.0, 20.0));
    assert!(info.anchors[0].smooth && info.anchors[3].smooth);
    assert_eq!(
        edit_path(
            d,
            &PathOp::MoveAnchors {
                anchors: vec![4],
                dx: 1.0,
                dy: 0.0
            }
        ),
        "M0,0 L10,0 L10,10 Z M20,20 L31,20 L30,30 Z"
    );
    assert_eq!(
        edit_path(
            "M0 0 Q5 5 10 0",
            &PathOp::SetHandle {
                anchor: 0,
                side: Side::Out,
                at: pt(5.0, 8.0),
                break_pair: false
            }
        ),
        "M0,0 Q5,8 10,0"
    );
    assert_path_near(
        edit_path(
            "M0 0 L10 0 C10 10 0 10 0 0 Z",
            &PathOp::Reshape {
                anchor: 0,
                t: 0.5,
                delta: pt(0.0, 1.0),
            },
        ),
        "M0,0 L10,0 C10,11.333 0,11.333 0,0 Z",
    );
    assert_eq!(
        edit_path(
            "M0 0 L10 0 Z M5 5 L6 5",
            &PathOp::TransformParts {
                components: vec![1],
                m: [1.0, 0.0, 0.0, 1.0, 1.0, 1.0]
            }
        ),
        "M0,0 L10,0 Z M6,6 L7,6"
    );
    assert_path_near(
        edit_path("M0 0 A5 5 0 0 1 10 0", &PathOp::ArcsToCubics),
        "M0,0 C0,-2.761 2.239,-5 5,-5 C7.761,-5 10,-2.761 10,0",
    );
    let json: PathOp =
        serde_json::from_str(r#"{"op":"setHandle","anchor":1,"side":"in","at":{"x":1,"y":2}}"#)
            .unwrap();
    assert_eq!(
        json,
        PathOp::SetHandle {
            anchor: 1,
            side: Side::In,
            at: pt(1.0, 2.0),
            break_pair: false
        }
    );
}

#[test]
fn path_info_reports_anchors_handles_pieces_components_and_arms() {
    let info = path_info("M0 0 C0 10 10 10 10 0 C10 -10 20 -10 20 0 L30 0 Z M4 4 L6 4 L6 6 Z");
    assert_eq!(
        info.anchors
            .iter()
            .map(|a| a.kind.as_str())
            .collect::<Vec<_>>(),
        vec!["Z", "C", "C", "L", "Z", "L", "L"]
    );
    assert_eq!(info.anchors[1].handle_in, Some(pt(10.0, 10.0)));
    assert_eq!(info.anchors[1].handle_out, Some(pt(10.0, -10.0)));
    assert!(info.anchors[1].smooth && info.anchors[1].mirrored);
    assert_eq!(info.anchors[3].handle_in, None);
    assert_eq!(
        info.pieces
            .iter()
            .map(|p| (p.from, p.to, p.curved))
            .collect::<Vec<_>>(),
        vec![
            (0, 1, true),
            (1, 2, true),
            (2, 3, false),
            (3, 0, false),
            (4, 5, false),
            (5, 6, false),
            (6, 4, false)
        ]
    );
    assert_eq!(info.pieces[3].d, "M30,0 L0,0");
    assert_eq!(info.components.len(), 2);
    assert_eq!(
        info.components[1].bounds,
        Some(Rect {
            x: 4.0,
            y: 4.0,
            width: 2.0,
            height: 2.0
        })
    );
    // a closing curve is the piece back to the first anchor; the Z after it draws nothing
    let folded = path_info("M0 0 L10 0 Q10 10 0 0 Z");
    assert_eq!(
        folded
            .pieces
            .iter()
            .map(|p| (p.from, p.to))
            .collect::<Vec<_>>(),
        vec![(0, 1), (1, 0)]
    );
    assert_eq!(folded.pieces[1].d, "M10,0 Q10,10 0,0");
    assert_eq!(folded.anchors[0].kind, "Q");
    // arms: a rect's corner, both ways along its edges; an open end has none
    let rect = path_info("M0 0 L10 0 L10 10 L0 10 Z");
    let (a, b) = rect.anchors[1].arms.unwrap();
    assert_eq!((a, b), (pt(-1.0, 0.0), pt(0.0, 1.0)));
    assert!(rect.anchors[0].arms.is_some());
    assert!(path_info("M0 0 L10 0").anchors[0].arms.is_none());
    assert!(path_info("M0 0 L10 0 L20 0").anchors[1].arms.is_some()); // straight through: arms opposite, the widget decides
}

#[test]
fn splits_a_segment_at_a_point_without_changing_the_curve() {
    let segs = parse("M0 0 C0 10 10 10 10 0");
    let out = split_segment(&segs, 1, 0.5);
    assert_eq!(format(&out), "M0,0 C0,5 2.5,7.5 5,7.5 C7.5,7.5 10,5 10,0");
    for k in 0..=10 {
        let t = k as f64 / 10.0;
        let before = point_at(&segs, 1, t).unwrap();
        let after = if t <= 0.5 {
            point_at(&out, 1, t * 2.0)
        } else {
            point_at(&out, 2, (t - 0.5) * 2.0)
        }
        .unwrap();
        assert!(before.dist(after) < 1e-9, "t={t}");
    }
    assert_eq!(
        format(&split_segment(&parse("M0 0 Q5 10 10 0"), 1, 0.5)),
        "M0,0 Q2.5,5 5,5 Q7.5,5 10,0"
    );
    assert_eq!(
        format(&split_segment(&parse("M0 0 L10 0"), 1, 0.25)),
        "M0,0 L2.5,0 L10,0"
    );
    // an arc: the point on the arc, each half an arc of the same circle
    let arc = split_segment(&parse("M0 0 A5 5 0 0 1 10 0"), 1, 0.5);
    assert_path_near(format(&arc), "M0,0 A5,5 0 0 1 5,-5 A5,5 0 0 1 10,0");
    // the op, by the segment's end ordinal; a bare Z's line too
    assert_eq!(
        edit_path(
            "M0 0 L10 0 L10 10 Z",
            &PathOp::InsertAnchor { anchor: 1, t: 0.5 }
        ),
        "M0,0 L5,0 L10,0 L10,10 Z"
    );
    assert_eq!(
        edit_path(
            "M0 0 L10 0 L10 10 Z",
            &PathOp::InsertAnchor { anchor: 0, t: 0.5 }
        ),
        "M0,0 L10,0 L10,10 L5,5 Z"
    );
    assert_eq!(
        edit_path(
            "M0 0 L10 0 C10 10 0 10 0 0 Z",
            &PathOp::InsertAnchor { anchor: 0, t: 0.5 }
        ),
        "M0,0 L10,0 C10,5 7.5,7.5 5,7.5 C2.5,7.5 0,5 0,0 Z"
    );
}

// Approximate reference coordinates describe geometry, not output precision.
fn assert_path_near(actual: String, expected: &str) {
    let a = parse(&actual);
    let b = parse(expected);
    assert_eq!(a.len(), b.len());
    for i in 0..a.len() {
        assert_eq!(a[i].kind(), b[i].kind());
        if let (Some(x), Some(y)) = (a[i].end(), b[i].end()) {
            assert!(x.dist(y) < 0.001, "{actual} != {expected}");
        }
        for k in 0..=20 {
            if let (Some(x), Some(y)) = (
                point_at(&a, i, k as f64 / 20.0),
                point_at(&b, i, k as f64 / 20.0),
            ) {
                assert!(x.dist(y) < 0.001, "{actual} != {expected}");
            }
        }
    }
}

#[test]
fn path_format_preserves_precision_and_normalises_negative_zero() {
    let original = parse("M-0 0.0000000123456789 L123456789.12345679 -0.000123456789 C0.12345678912345678 0.3333333333333333 0.7777777777777778 0.0000000001 1 1 Q0.123456789 0.987654321 2 2 A0.123456789 0.987654321 12.3456789 1 0 3 3 Z");
    assert_eq!(parse(&format(&original)), original);
    assert!(format(&original).starts_with("M0,"));
    assert_eq!(path_info(&format(&original)).d, format(&original));
}

#[test]
fn repeated_small_edits_and_mesh_reshape_preserve_precision() {
    let original = "M0.123456789 0.987654321 C0.2 0.8 0.7 0.4 0.9 0.1";
    let mut d = original.to_string();
    for _ in 0..100 {
        d = edit_path(
            &d,
            &PathOp::MoveAnchors {
                anchors: vec![0, 1],
                dx: 0.000001,
                dy: -0.000002,
            },
        );
    }
    let before = parse(original);
    let after = parse(&d);
    for i in 0..=20 {
        let a = point_at(&before, 1, i as f64 / 20.0).unwrap();
        let b = point_at(&after, 1, i as f64 / 20.0).unwrap();
        assert!(b.dist(pt(a.x + 0.0001, a.y - 0.0002)) < 1e-12);
    }
    let delta = pt(0.0000123456789, -0.0000987654321);
    let edited = parse(&edit_path(
        original,
        &PathOp::Reshape {
            anchor: 1,
            t: 0.37,
            delta,
        },
    ));
    let a = point_at(&before, 1, 0.37).unwrap();
    let b = point_at(&edited, 1, 0.37).unwrap();
    assert!(b.dist(pt(a.x + delta.x, a.y + delta.y)) < 1e-12);
    assert_eq!(edited[0], before[0]);
    assert_eq!(edited[1].end(), before[1].end());
}

#[test]
fn proportional_moves_preserve_control_polygon_ratios() {
    let d = "M0 0 C0.2 0.5 0.8 -0.3 1 0";
    let ratios = |segs: &[Seg]| {
        let Seg::M(a) = segs[0] else { panic!() };
        let Seg::C(x, y, b) = segs[1] else { panic!() };
        let l = a.dist(x) + x.dist(y) + y.dist(b);
        (a.dist(x) / l, y.dist(b) / l)
    };
    let expected = ratios(&parse(d));
    for anchors in [vec![0], vec![1], vec![0, 1]] {
        for (dx, dy) in [(1.7, 0.0), (0.0, 2.3), (-2.1, -0.7), (0.00001, -0.00003)] {
            let out = parse(&edit_path(
                d,
                &PathOp::MoveAnchorsProportional {
                    anchors: anchors.clone(),
                    dx,
                    dy,
                },
            ));
            let actual = ratios(&out);
            assert!((actual.0 - expected.0).abs() < 1e-12);
            assert!((actual.1 - expected.1).abs() < 1e-12);
            let endpoints = parse(&edit_path(
                d,
                &PathOp::MoveAnchors {
                    anchors: anchors.clone(),
                    dx,
                    dy,
                },
            ));
            assert_eq!(out[0], endpoints[0]);
            assert_eq!(out[1].end(), endpoints[1].end());
        }
    }
    let collapsed = parse(&edit_path(
        d,
        &PathOp::MoveAnchorsProportional {
            anchors: vec![1],
            dx: -1.0,
            dy: 0.0,
        },
    ));
    assert_eq!(
        collapsed[1],
        Seg::C(pt(0.0, 0.0), pt(0.0, 0.0), pt(0.0, 0.0))
    );
    let looped = "M0 0 C1 2 -1 2 0 0";
    assert_eq!(
        edit_path(
            looped,
            &PathOp::MoveAnchorsProportional {
                anchors: vec![1],
                dx: 1.0,
                dy: 0.0
            }
        ),
        edit_path(
            looped,
            &PathOp::MoveAnchors {
                anchors: vec![1],
                dx: 1.0,
                dy: 0.0
            }
        )
    );
    let closed = "M0 0 C0 1 1 1 1 0 C1 -1 0 -1 0 0 Z";
    let out = path_info(&edit_path(
        closed,
        &PathOp::MoveAnchorsProportional {
            anchors: vec![0],
            dx: 0.3,
            dy: 0.4,
        },
    ));
    assert_eq!(out.anchors.len(), 2);
    assert_eq!(out.anchors[0].p, pt(0.3, 0.4));
}
