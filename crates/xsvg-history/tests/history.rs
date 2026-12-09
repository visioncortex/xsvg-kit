//! History semantics tests — docs/History.md §2–§3 and docs/Testing.md §3.
//!
//! Unit: undo/redo groups, fork-on-edit preservation, cross-branch checkout.
//! Property: random edit/undo/redo/branch/checkout interleavings never lose a
//! commit, and checkout of ANY recorded commit reproduces its recorded hash.

use proptest::prelude::*;
use xsvg_dom::{Dom, NodeId, RawName, RawNode, DOC_NODE};
use xsvg_edit::{Op, SiteClock};
use xsvg_history::{Origin, Repo};

/// Insert one `<rect x=N>` element under the first child of the doc (the root
/// element), or create the root element if absent.
fn edit_ops(dom: &Dom, clock: &mut SiteClock, n: u32) -> Vec<Op> {
    match dom.children(DOC_NODE).first().copied() {
        None => vec![Op::InsertNode {
            id: clock.mint(),
            parent: DOC_NODE,
            prev: None,
            payload: RawNode::Element {
                name: RawName::local("svg"),
                attrs: vec![],
            },
        }],
        Some(root) => {
            let prev = dom.children(root).last().copied();
            vec![Op::InsertNode {
                id: clock.mint(),
                parent: root,
                prev,
                payload: RawNode::Element {
                    name: RawName::local("rect"),
                    attrs: vec![(RawName::local("x"), n.to_string())],
                },
            }]
        }
    }
}

fn commit_edit(repo: &mut Repo, label: &str, coalesce: Option<u64>, n: u32) -> NodeId {
    repo.commit_with(label, Origin::User, coalesce, |dom, clock| {
        edit_ops(dom, clock, n)
    })
}

#[test]
fn undo_redo_round_trip() {
    let mut r = Repo::new(1);
    commit_edit(&mut r, "root", None, 0);
    let h1 = r.dom.structural_hash(true);
    commit_edit(&mut r, "rect", None, 1);
    let h2 = r.dom.structural_hash(true);

    assert!(r.undo().unwrap().is_some());
    assert_eq!(r.dom.structural_hash(true), h1);
    assert!(r.redo().unwrap().is_some());
    assert_eq!(r.dom.structural_hash(true), h2);
    // at tip: no redo
    assert!(r.redo().unwrap().is_none());
}

#[test]
fn undo_groups_step_together() {
    let mut r = Repo::new(1);
    commit_edit(&mut r, "root", None, 0);
    let h1 = r.dom.structural_hash(true);
    // a 3-commit gesture (same coalesce key)
    for i in 0..3 {
        commit_edit(&mut r, "drag", Some(42), i);
    }
    let h_after = r.dom.structural_hash(true);
    assert_eq!(r.history.commit_count(), 4);

    let undone = r.undo().unwrap().unwrap();
    assert_eq!(undone.len(), 3, "one undo step removes the whole gesture");
    assert_eq!(r.dom.structural_hash(true), h1);
    let redone = r.redo().unwrap().unwrap();
    assert_eq!(redone.len(), 3);
    assert_eq!(r.dom.structural_hash(true), h_after);
}

#[test]
fn edit_after_undo_forks_and_preserves_tip() {
    let mut r = Repo::new(1);
    commit_edit(&mut r, "root", None, 0);
    commit_edit(&mut r, "a", None, 1);
    let tip_a = r.head_commit().unwrap();
    let hash_a = r.dom.structural_hash(true);

    r.undo().unwrap().unwrap();
    commit_edit(&mut r, "b", None, 2); // fork!

    // The abandoned tip lives on as auto/0, and main moved to the new line.
    let auto = r
        .history
        .ref_target("auto/0")
        .expect("abandoned tip preserved");
    assert_eq!(auto, tip_a);
    assert_eq!(r.history.ref_target("main"), r.head_commit());
    assert_eq!(r.history.commit_count(), 3, "nothing was discarded");

    // The old state is reachable: check out the preserved branch.
    let hash_b = r.dom.structural_hash(true);
    assert!(r.checkout(tip_a, None).unwrap());
    assert_eq!(r.dom.structural_hash(true), hash_a);
    // …and back across branches.
    assert!(r.checkout_branch("main").unwrap());
    assert_eq!(r.dom.structural_hash(true), hash_b);
}

#[test]
fn named_branch_checkout_round_trip() {
    let mut r = Repo::new(1);
    commit_edit(&mut r, "root", None, 0);
    commit_edit(&mut r, "one", None, 1);
    let h_main = r.dom.structural_hash(true);
    assert!(r.branch("feature"));
    assert!(r.checkout_branch("feature").unwrap());
    commit_edit(&mut r, "feat-edit", None, 9);
    let h_feat = r.dom.structural_hash(true);
    assert_ne!(h_main, h_feat);

    assert!(r.checkout_branch("main").unwrap());
    assert_eq!(r.dom.structural_hash(true), h_main);
    assert!(r.checkout_branch("feature").unwrap());
    assert_eq!(r.dom.structural_hash(true), h_feat);
}

#[test]
fn detached_edits_stay_detached() {
    let mut r = Repo::new(1);
    commit_edit(&mut r, "root", None, 0);
    let c1 = r.head_commit().unwrap();
    commit_edit(&mut r, "two", None, 1);

    assert!(r.checkout(c1, None).unwrap()); // detach
    assert!(r.history.head().branch.is_none());
    commit_edit(&mut r, "detached-edit", None, 7);
    assert!(r.history.head().branch.is_none());
    // main still points at its old tip
    assert_ne!(r.history.ref_target("main"), r.head_commit());
}

#[test]
fn tampered_history_is_caught_by_the_fidelity_pin() {
    use xsvg_history::{Commit, CommitMeta};
    let mut r = Repo::new(1);
    commit_edit(&mut r, "root", None, 0);
    let good = r.head_commit().unwrap();

    // Hand-forge a commit whose recorded hash does NOT match the state its ops
    // produce (simulates bit-rot / a buggy writer / malicious edit of history).
    let forged_id = {
        let id = xsvg_dom::NodeId::new(1, 999);
        r.history.append(Commit {
            id,
            parent: Some(good),
            extra_parents: vec![],
            meta: CommitMeta {
                label: "forged".into(),
                origin: Origin::User,
                coalesce_key: None,
                created_at_ms: 0,
            },
            ops: vec![],                 // ops change nothing…
            state_hash: Some([0u8; 20]), // …but the pin claims otherwise
        });
        id
    };

    // Arriving at the forged commit must FAIL loudly, not silently succeed.
    let err = r.verify_position().unwrap_err();
    assert_eq!(err.at, forged_id);
    assert_eq!(err.expected, "0".repeat(40));

    // And travel that lands there reports the violation too.
    assert!(r.checkout(good, None).unwrap());
    assert!(r.checkout(forged_id, None).is_err());
}

#[test]
fn redo_returns_none_when_head_left_the_branch_line() {
    let mut r = Repo::new(1);
    commit_edit(&mut r, "root", None, 0);
    commit_edit(&mut r, "a", None, 1);
    r.undo().unwrap().unwrap();
    commit_edit(&mut r, "b", None, 2); // fork: auto/0 preserves the old tip
    let side_tip = r.history.ref_target("auto/0").unwrap();

    // Sit on the side line while claiming branch `main`:
    assert!(r.checkout(side_tip, Some("main")).unwrap());
    assert_eq!(r.history.head().branch.as_deref(), Some("main"));
    // main's tip does not descend from here along first parents → no redo.
    assert!(r.redo().unwrap().is_none());
}

// ------------------------------------------------------------------ property

#[derive(Clone, Debug)]
enum Action {
    Edit { coalesce: Option<u64>, n: u32 },
    Undo,
    Redo,
    Branch(u8),
    CheckoutBranch(u8),
    CheckoutRecorded(u16),
}

fn action() -> impl Strategy<Value = Action> {
    prop_oneof![
        4 => (proptest::option::of(0u64..3), any::<u32>())
            .prop_map(|(coalesce, n)| Action::Edit { coalesce, n }),
        2 => Just(Action::Undo),
        2 => Just(Action::Redo),
        1 => (0u8..4).prop_map(Action::Branch),
        1 => (0u8..4).prop_map(Action::CheckoutBranch),
        2 => any::<u16>().prop_map(Action::CheckoutRecorded),
    ]
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(64))]

    /// After any interleaving: no commit is ever lost, and checking out every
    /// recorded commit reproduces the exact hash recorded when it was made.
    #[test]
    fn time_travel_reproduces_every_recorded_state(
        actions in proptest::collection::vec(action(), 1..60),
        snapshot_cadence in prop_oneof![Just(3usize), Just(7usize), Just(500usize)],
    ) {
        let mut r = Repo::with_snapshot_cadence(1, snapshot_cadence);
        let mut recorded: Vec<(NodeId, u64)> = Vec::new();
        let mut edits = 0u32;

        for a in &actions {
            match a {
                Action::Edit { coalesce, n } => {
                    let id = commit_edit(&mut r, "e", *coalesce, *n);
                    edits += 1;
                    let _ = edits;
                    recorded.push((id, r.dom.structural_hash(true)));
                }
                Action::Undo => { r.undo().unwrap(); }
                Action::Redo => { r.redo().unwrap(); }
                Action::Branch(i) => { r.branch(&format!("b{i}")); }
                Action::CheckoutBranch(i) => { let _ = r.checkout_branch(&format!("b{i}")).unwrap(); }
                Action::CheckoutRecorded(i) => {
                    if !recorded.is_empty() {
                        let (c, _) = recorded[*i as usize % recorded.len()];
                        prop_assert!(r.checkout(c, None).unwrap());
                    }
                }
            }
        }

        // Nothing lost:
        prop_assert_eq!(r.history.commit_count(), recorded.len());
        // Every recorded state is reproducible — checkout() itself verifies the
        // SHA-1 fidelity pin (Err = violation), and we re-assert independently:
        for (c, h) in &recorded {
            prop_assert!(r.checkout(*c, None).unwrap());
            prop_assert_eq!(r.dom.structural_hash(true), *h, "commit {:?}", c);
            let expected = r.history.commit(*c).unwrap().state_hash.unwrap();
            prop_assert_eq!(r.dom.content_hash(true), expected, "sha1 pin {:?}", c);
        }
    }
}

// -------------------------------------------------- transact + observers (M5)

#[test]
fn transact_commits_with_changeset_and_observer() {
    use std::cell::RefCell;
    use std::rc::Rc;
    use xsvg_edit::{Pos, TxnMeta};

    let mut r = Repo::new(1);
    let seen: Rc<RefCell<Vec<usize>>> = Rc::default();
    let sink = seen.clone();
    r.observe(move |cs: &xsvg_edit::ChangeSet| sink.borrow_mut().push(cs.changes.len()));

    // build root + a rect through the validated path
    let ((), commit, cs) = r
        .transact(TxnMeta::user("scaffold"), |tx| {
            let svg = tx.create_element("svg")?;
            tx.insert(svg, xsvg_dom::DOC_NODE, Pos::First)?;
            let rect = tx.create_element("rect")?;
            tx.set_attr(rect, "x", Some("4"))?;
            tx.insert(rect, svg, Pos::First)?;
            Ok(())
        })
        .unwrap();
    assert!(commit.is_some());
    assert_eq!(cs.changes.len(), 2); // svg + rect, both Added
    assert!(cs.structure_dirty, "root element appeared");
    assert_eq!(r.history.commit_count(), 1);
    assert_eq!(seen.borrow().len(), 1);

    // attribute drag: net one change entry, one dirty fragment, no structure
    let root = r.dom.children(xsvg_dom::DOC_NODE)[0];
    let rect = r.dom.children(root)[0];
    let ((), _, cs) = r
        .transact(TxnMeta::gesture("drag", 7), |tx| {
            for i in 0..40 {
                tx.set_attr(rect, "x", Some(&i.to_string()))?;
            }
            Ok(())
        })
        .unwrap();
    assert_eq!(cs.changes.len(), 1);
    let (id, ch) = &cs.changes[0];
    assert_eq!(*id, rect);
    assert_eq!(
        ch.attrs_changed.len(),
        1,
        "40 writes to one attr net to one entry"
    );
    assert_eq!(cs.dirty_top_level, vec![rect]);
    assert!(!cs.structure_dirty);

    // failed transaction: no commit, no notification, doc untouched
    let before = r.dom.structural_hash(true);
    let n_seen = seen.borrow().len();
    let err = r.transact(TxnMeta::user("bad"), |tx| {
        tx.set_attr(rect, "fill", Some("red"))?;
        Err::<(), _>(xsvg_edit::EditError::Custom("nope".into()))
    });
    assert!(err.is_err());
    assert_eq!(r.dom.structural_hash(true), before);
    assert_eq!(r.history.commit_count(), 2);
    assert_eq!(seen.borrow().len(), n_seen);

    // undo notifies with the inverse effect
    r.undo().unwrap().unwrap();
    assert_eq!(seen.borrow().len(), n_seen + 1);
}

#[test]
fn empty_transactions_commit_nothing() {
    use xsvg_edit::TxnMeta;
    let mut r = Repo::new(1);
    commit_edit(&mut r, "root", None, 0);
    let ((), commit, cs) = r.transact(TxnMeta::user("noop"), |_tx| Ok(())).unwrap();
    assert!(commit.is_none());
    assert!(cs.is_empty());
    assert_eq!(r.history.commit_count(), 1);
}

// ------------------------------------------------------- coverage gap fills

#[test]
fn tags_stick_and_log_walks_first_parents() {
    use xsvg_history::RefKind;
    let mut r = Repo::new(1);
    let c1 = commit_edit(&mut r, "one", None, 0);
    let c2 = commit_edit(&mut r, "two", None, 1);
    let c3 = commit_edit(&mut r, "three", None, 2);

    assert!(r.history.set_ref("v1.0", RefKind::Tag, c2));
    assert!(
        !r.history.set_ref("bad", RefKind::Tag, NodeId::new(9, 9)),
        "unknown commit refused"
    );
    assert_eq!(r.history.ref_target("v1.0"), Some(c2));
    let kinds: Vec<_> = r
        .history
        .refs()
        .map(|(n, k, _)| (n.to_owned(), k.clone()))
        .collect();
    assert!(kinds.contains(&("v1.0".into(), RefKind::Tag)));

    assert_eq!(r.history.log(c3), vec![c3, c2, c1]);
    assert_eq!(r.history.commit_ids().count(), 3);
    // commit metadata is intact
    let c = r.history.commit(c2).unwrap();
    assert_eq!(c.meta.label, "two");
    assert_eq!(c.parent, Some(c1));
}

#[test]
fn undo_group_stops_at_key_boundaries() {
    let mut r = Repo::new(1);
    commit_edit(&mut r, "root", None, 0);
    commit_edit(&mut r, "a", Some(1), 1);
    commit_edit(&mut r, "b", Some(1), 2);
    commit_edit(&mut r, "c", Some(2), 3); // different key
    let tip = r.head_commit().unwrap();
    assert_eq!(
        r.history.undo_group(tip),
        vec![tip],
        "key 2 group is just c"
    );
    r.undo().unwrap().unwrap();
    let tip = r.head_commit().unwrap();
    assert_eq!(r.history.undo_group(tip).len(), 2, "key 1 group is a+b");
    // None-key commits are singleton groups
    let mut r2 = Repo::new(1);
    commit_edit(&mut r2, "root", None, 0);
    commit_edit(&mut r2, "x", None, 1);
    assert_eq!(r2.history.undo_group(r2.head_commit().unwrap()).len(), 1);
}

#[test]
fn checkout_unknown_commit_is_ok_false() {
    let mut r = Repo::new(1);
    commit_edit(&mut r, "root", None, 0);
    assert!(!r.checkout(NodeId::new(7, 7), None).unwrap());
    assert!(!r.checkout_branch("nope").unwrap());
    assert!(r.branch("at-head"), "branching at a real head commit works");
    let empty = Repo::new(2);
    let mut empty = empty;
    assert!(!empty.branch("pre-root"), "no commit to branch from yet");
}

#[test]
fn repo_load_reconstructs_a_forked_dag_with_fidelity() {
    use xsvg_history::Repo;

    // Build: shared prefix, fork (auto/0), work on main, sit mid-undo.
    let mut r = Repo::new(1);
    commit_edit(&mut r, "root", None, 0);
    commit_edit(&mut r, "a", None, 1);
    r.undo().unwrap().unwrap();
    commit_edit(&mut r, "b", None, 2); // fork → auto/0
    commit_edit(&mut r, "c", None, 3);
    let want_hash = r.dom.content_hash(true);
    let want_head = r.history.head().clone();

    // Persist-shaped parts…
    let commits: Vec<_> = r
        .history
        .commit_ids()
        .map(|c| r.history.commit(c).unwrap().clone())
        .collect();
    let refs: Vec<_> = r
        .history
        .refs()
        .map(|(n, k, c)| (n.to_owned(), k.clone(), c))
        .collect();

    // …and a fresh site loading them (a second installation opening the file).
    let loaded = Repo::load(2, commits, refs, want_head.clone()).unwrap();
    assert_eq!(
        loaded.dom.content_hash(true),
        want_hash,
        "materialized head matches"
    );
    assert_eq!(loaded.history.head(), &want_head);
    assert_eq!(loaded.history.commit_count(), 4);
    assert_eq!(
        loaded.history.ref_target("auto/0"),
        r.history.ref_target("auto/0")
    );

    // The loaded repo keeps working: Lamport clock is past everything, undo
    // verifies, and a fork numbers auto/1 (not a clashing auto/0).
    let mut loaded = loaded;
    loaded.undo().unwrap().unwrap();
    commit_edit(&mut loaded, "fork-after-load", None, 9);
    assert!(
        loaded.history.ref_target("auto/1").is_some(),
        "auto counter resumed"
    );

    // Tampered parts must FAIL to load.
    let mut bad: Vec<_> = r
        .history
        .commit_ids()
        .map(|c| r.history.commit(c).unwrap().clone())
        .collect();
    for c in &mut bad {
        c.state_hash = Some([0u8; 20]);
    }
    let refs: Vec<_> = r
        .history
        .refs()
        .map(|(n, k, c)| (n.to_owned(), k.clone(), c))
        .collect();
    assert!(Repo::load(2, bad, refs, want_head).is_err());
}

#[test]
fn repo_load_of_an_empty_document() {
    use xsvg_history::{Head, Repo};
    let r = Repo::load(
        1,
        vec![],
        vec![],
        Head {
            branch: Some("main".into()),
            commit: None,
        },
    )
    .unwrap();
    assert_eq!(r.history.commit_count(), 0);
    assert_eq!(r.dom.node_count(), 1);
}
