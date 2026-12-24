//! Store suite — `docs/Testing.md` §5.
//!
//! End-to-end: Repo → persist batches → real files on disk → reopen →
//! reconstruct → identical structural hash. Plus head fidelity across every
//! travel position, crash images, an actual SIGABRT'd child process, and the
//! union/compaction properties the piece set is supposed to have.
//!
//! Ported from the SQLite suite: the guarantees are the store's, not the
//! backend's, so they outlive the storage model they were first written for.

use xsvg_dom::{Dom, NodeId, RawName, RawNode, DOC_NODE};
use xsvg_edit::{apply_all, Op};
use xsvg_history::{Origin, Repo};
use xsvg_store::{
    decode_snapshot, encode_snapshot, CommitRecord, HeadState, PersistBatch, RefUpdate,
    SnapshotRecord,
};
use xsvg_store_log::{Durability, Frontier, LogStore, PieceName, StoreError};

fn edit(repo: &mut Repo, n: u32) -> NodeId {
    repo.commit_with("edit", Origin::User, None, |dom, clock| {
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
            Some(root) => vec![Op::InsertNode {
                id: clock.mint(),
                parent: root,
                prev: dom.children(root).last().copied(),
                payload: RawNode::Element {
                    name: RawName::local("rect"),
                    attrs: vec![(RawName::local("x"), n.to_string())],
                },
            }],
        }
    })
}

/// Persist a repo's full history as one batch (bridge shape).
fn batch_of(repo: &Repo, snapshot_at: Option<NodeId>) -> PersistBatch {
    batch_of_at(repo, repo.head_commit().unwrap(), snapshot_at)
}

/// Like `batch_of`, but takes the tip explicitly — for a repo whose head is
/// undone (log() from the branch tip, not from head).
fn batch_of_at(repo: &Repo, tip: NodeId, snapshot_at: Option<NodeId>) -> PersistBatch {
    let mut commits: Vec<CommitRecord> = repo
        .history
        .log(tip)
        .into_iter()
        .map(|c| CommitRecord::from_commit(repo.history.commit(c).unwrap()))
        .collect();
    commits.reverse(); // oldest first
    PersistBatch {
        document_origin: None,
        commits,
        ref_updates: repo
            .history
            .refs()
            .map(|(name, _, c)| RefUpdate {
                name: name.to_owned(),
                kind: 0,
                commit: Some(c.pack()),
            })
            .collect(),
        head: Some(HeadState::Ref("main".into())),
        snapshot: snapshot_at.map(|c| SnapshotRecord {
            commit: c.pack(),
            state: encode_snapshot(&repo.dom),
        }),
    }
}

/// Rebuild a document from a LoadedDoc (what the wasm core does on open).
fn materialize(loaded: &xsvg_store::LoadedDoc) -> Dom {
    let mut dom = match &loaded.snapshot {
        Some(s) => decode_snapshot(&s.state).expect("snapshot decodes"),
        None => Dom::new(),
    };
    for c in &loaded.commits {
        apply_all(&mut dom, &c.to_commit().expect("ops decode").ops);
    }
    dom
}

/// Materialize at the head POSITION (not the walk tip): replay stops at the
/// head commit — commits above it are the redo tail.
fn materialize_at(loaded: &xsvg_store::LoadedDoc, head_position: Option<u64>) -> Dom {
    let mut dom = match &loaded.snapshot {
        Some(s) => decode_snapshot(&s.state).expect("snapshot decodes"),
        None => Dom::new(),
    };
    if loaded.snapshot.as_ref().map(|s| s.commit) == head_position {
        return dom;
    }
    for c in &loaded.commits {
        apply_all(&mut dom, &c.to_commit().expect("ops decode").ops);
        if Some(c.id) == head_position {
            break;
        }
    }
    dom
}

fn all_commits(store: &mut LogStore) -> Vec<CommitRecord> {
    store.commits_above(&Frontier::new()).unwrap()
}

// ------------------------------------------------------------ round trips

#[test]
fn save_reopen_round_trip() {
    let dir = tempfile::tempdir().unwrap();
    let mut repo = Repo::new(1);
    for i in 0..10 {
        edit(&mut repo, i);
    }
    let want = repo.dom.structural_hash(true);

    {
        let mut store = LogStore::open(dir.path()).unwrap();
        let ack = store.append_batch(&batch_of(&repo, None)).unwrap();
        assert_eq!(ack, Some(repo.head_commit().unwrap().pack()));
        store.publish().unwrap();
    }

    let mut store = LogStore::open(dir.path()).unwrap();
    let loaded = store.load().unwrap();
    assert_eq!(loaded.schema_version, xsvg_store_log::STORE_FORMAT_VERSION);
    assert_eq!(loaded.head, Some(HeadState::Ref("main".into())));
    assert_eq!(loaded.commits.len(), 10);
    assert!(loaded.snapshot.is_none());
    assert_eq!(materialize(&loaded).structural_hash(true), want);
}

#[test]
fn unpublished_work_survives_reopen_too() {
    // The pending log is the crash boundary: an ack means durable, whether or
    // not a segment has been written yet (`docs/Store.md` §7.2).
    let dir = tempfile::tempdir().unwrap();
    let mut repo = Repo::new(1);
    for i in 0..3 {
        edit(&mut repo, i);
    }
    {
        let mut store = LogStore::open(dir.path()).unwrap();
        store.append_batch(&batch_of(&repo, None)).unwrap();
        // no publish
    }
    let mut store = LogStore::open(dir.path()).unwrap();
    assert_eq!(
        materialize(&store.load().unwrap()).content_hash(true),
        repo.dom.content_hash(true)
    );
}

#[test]
fn snapshot_short_circuits_load() {
    let dir = tempfile::tempdir().unwrap();
    let mut repo = Repo::new(1);
    for i in 0..5 {
        edit(&mut repo, i);
    }
    let snap_at = repo.head_commit().unwrap();
    let mut store = LogStore::open(dir.path()).unwrap();
    store.append_batch(&batch_of(&repo, Some(snap_at))).unwrap();

    let before = repo.head_commit().unwrap();
    edit(&mut repo, 100);
    edit(&mut repo, 101);
    let head = repo.head_commit().unwrap();
    let tail: Vec<CommitRecord> = repo
        .history
        .log(head)
        .into_iter()
        .take_while(|c| *c != before)
        .map(|c| CommitRecord::from_commit(repo.history.commit(c).unwrap()))
        .collect();
    store
        .append_batch(&PersistBatch {
            document_origin: None,
            commits: tail.into_iter().rev().collect(),
            ref_updates: vec![RefUpdate {
                name: "main".into(),
                kind: 0,
                commit: Some(head.pack()),
            }],
            head: Some(HeadState::Ref("main".into())),
            snapshot: None,
        })
        .unwrap();

    let loaded = store.load().unwrap();
    assert_eq!(loaded.snapshot.as_ref().unwrap().commit, snap_at.pack());
    assert_eq!(
        loaded.commits.len(),
        2,
        "only the commits above the snapshot load"
    );
    assert_eq!(
        materialize(&loaded).structural_hash(true),
        repo.dom.structural_hash(true)
    );
}

#[test]
fn a_replayed_batch_is_idempotent() {
    // The log's answer to SQL's unique constraint: appending the same commits
    // twice cannot duplicate them, because ids dedupe on union.
    let dir = tempfile::tempdir().unwrap();
    let mut repo = Repo::new(1);
    edit(&mut repo, 0);
    edit(&mut repo, 1);

    let mut store = LogStore::open(dir.path()).unwrap();
    let batch = batch_of(&repo, None);
    store.append_batch(&batch).unwrap();
    store.publish().unwrap();
    store.append_batch(&batch).unwrap();
    store.publish().unwrap();

    assert_eq!(all_commits(&mut store).len(), 2, "no duplicates");
    assert_eq!(store.load().unwrap().commits.len(), 2);
}

// ------------------------------------------------------ corruption / gating

#[test]
fn a_garbage_directory_is_ignored_not_fatal() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("random.txt"), b"not a piece").unwrap();
    std::fs::write(dir.path().join("base-notahash.seg"), b"not a piece").unwrap();
    let mut store = LogStore::open(dir.path()).unwrap();
    let loaded = store.load().unwrap();
    assert!(
        loaded.commits.is_empty(),
        "nothing matched the grammar, nothing loaded"
    );
}

#[test]
fn a_piece_from_another_document_is_quarantined() {
    let a = tempfile::tempdir().unwrap();
    let b = tempfile::tempdir().unwrap();
    let mut repo = Repo::new(1);
    edit(&mut repo, 0);

    let mut sa = LogStore::open(a.path()).unwrap();
    sa.append_batch(&batch_of(&repo, None)).unwrap();
    let name = sa.publish().unwrap()[0];

    // Drop A's piece into an unrelated document's store.
    let mut sb = LogStore::open(b.path()).unwrap();
    sb.append_batch(&batch_of(&repo, None)).unwrap();
    sb.publish().unwrap();
    std::fs::copy(
        a.path().join(name.to_filename()),
        b.path().join(name.to_filename()),
    )
    .unwrap();

    let loaded = sb.load().unwrap();
    assert_eq!(
        loaded.commits.len(),
        1,
        "the foreign piece contributes nothing"
    );
    assert!(sb
        .quarantined()
        .iter()
        .any(|q| q.reason.contains("document")));
}

#[test]
fn a_corrupt_op_payload_fails_typed_on_decode() {
    let dir = tempfile::tempdir().unwrap();
    let mut repo = Repo::new(1);
    edit(&mut repo, 0);
    let mut store = LogStore::open(dir.path()).unwrap();

    let mut batch = batch_of(&repo, None);
    batch.commits[0].ops = vec![vec![0xff, 0xff, 0xff, 0xff]];
    store.append_batch(&batch).unwrap();
    store.publish().unwrap();

    let loaded = store.load().unwrap(); // the record loads fine…
    assert!(
        loaded.commits[0].to_commit().is_err(),
        "…decode fails typed, not panic"
    );
}

#[test]
fn a_future_epoch_is_refused() {
    let dir = tempfile::tempdir().unwrap();
    LogStore::open(dir.path()).unwrap();

    let refs_path = dir.path().join("cache/refs.bin");
    let mut refs = xsvg_store_log::RefsFile::decode(&std::fs::read(&refs_path).unwrap()).unwrap();
    refs.epoch = 42;
    std::fs::write(&refs_path, refs.encode()).unwrap();

    match LogStore::open(dir.path()) {
        Err(StoreError::FutureEpoch(42)) => {}
        other => panic!("expected FutureEpoch, got {:?}", other.err()),
    }
}

#[test]
fn a_corrupt_refs_file_loses_names_not_history() {
    // `cache/refs.bin` is private, disposable state (`docs/Store.md` I4, §7.3):
    // losing it must cost branch names and the undo position, never commits.
    let dir = tempfile::tempdir().unwrap();
    let mut repo = Repo::new(1);
    for i in 0..3 {
        edit(&mut repo, i);
    }
    {
        let mut store = LogStore::open(dir.path()).unwrap();
        store.append_batch(&batch_of(&repo, None)).unwrap();
        store.publish().unwrap();
    }
    std::fs::write(dir.path().join("cache/refs.bin"), b"\x01 not a refs file").unwrap();

    let mut store =
        LogStore::open(dir.path()).expect("a corrupt cache must not brick the document");
    let loaded = store.load().unwrap();
    assert_eq!(loaded.commits.len(), 3, "history survives");
    assert_eq!(
        materialize(&loaded).content_hash(true),
        repo.dom.content_hash(true),
        "and materializes to the same state"
    );
}

#[test]
fn a_missing_refs_file_recovers_head_from_the_pending_log() {
    // The crash window between appending a frame and saving refs: the log is
    // the durable one, so reopen re-folds its ref/head updates (§7.2).
    let dir = tempfile::tempdir().unwrap();
    let mut repo = Repo::new(1);
    edit(&mut repo, 0);
    {
        let mut store = LogStore::open(dir.path()).unwrap();
        store.append_batch(&batch_of(&repo, None)).unwrap();
    }
    std::fs::remove_file(dir.path().join("cache/refs.bin")).unwrap();

    let mut store = LogStore::open(dir.path()).unwrap();
    let loaded = store.load().unwrap();
    assert_eq!(
        loaded.head,
        Some(HeadState::Ref("main".into())),
        "head re-folded from the log"
    );
    assert!(
        loaded.refs.iter().any(|r| r.name == "main"),
        "refs re-folded too"
    );
    assert_eq!(loaded.commits.len(), 1);
}

#[test]
fn a_snapshot_for_the_same_commit_is_replaced() {
    let dir = tempfile::tempdir().unwrap();
    let mut repo = Repo::new(1);
    edit(&mut repo, 0);
    let at = repo.head_commit().unwrap();

    let mut store = LogStore::open(dir.path()).unwrap();
    store.append_batch(&batch_of(&repo, Some(at))).unwrap();
    // A second snapshot at the same commit overwrites rather than duplicating.
    store
        .append_batch(&PersistBatch {
            snapshot: Some(SnapshotRecord {
                commit: at.pack(),
                state: encode_snapshot(&repo.dom),
            }),
            ..Default::default()
        })
        .unwrap();

    let loaded = store.load().unwrap();
    assert_eq!(loaded.snapshot.as_ref().unwrap().commit, at.pack());
    assert_eq!(
        materialize(&loaded).content_hash(true),
        repo.dom.content_hash(true)
    );
    let snaps = std::fs::read_dir(dir.path().join("cache"))
        .unwrap()
        .filter(|e| {
            e.as_ref()
                .unwrap()
                .file_name()
                .to_string_lossy()
                .starts_with("snap-")
        })
        .count();
    assert_eq!(snaps, 1, "one file per commit, not one per write");
}

#[test]
fn a_future_piece_codec_is_refused_not_guessed() {
    let dir = tempfile::tempdir().unwrap();
    let mut repo = Repo::new(1);
    edit(&mut repo, 0);
    let mut store = LogStore::open(dir.path()).unwrap();
    store.append_batch(&batch_of(&repo, None)).unwrap();
    let name = store.publish().unwrap()[0];

    // Bump the version byte of a published segment and rename it to match its
    // new bytes, so it passes the integrity check and reaches the decoder.
    let path = dir.path().join(name.to_filename());
    let mut bytes = std::fs::read(&path).unwrap();
    bytes[0] = 99;
    let renamed = PieceName::Segment {
        site: 1,
        segseq: 0,
        hash: xsvg_store_log::piece_hash(&bytes),
    };
    std::fs::remove_file(&path).unwrap();
    std::fs::write(dir.path().join(renamed.to_filename()), &bytes).unwrap();

    let loaded = store.load().unwrap();
    assert!(
        loaded.commits.is_empty(),
        "a piece from the future contributes nothing"
    );
    assert!(
        store
            .quarantined()
            .iter()
            .any(|q| q.reason.contains("newer than this build")),
        "and says so: {:?}",
        store.quarantined()
    );
}

// ---------------------------------------------------- time-travel fidelity
// The user-facing guarantee: any historical point materialized FROM THE FILES
// matches the SHA-1 recorded when that state was created (docs/Format.md §4.1).

#[test]
fn detached_head_persists_and_resumes_with_fidelity() {
    let dir = tempfile::tempdir().unwrap();
    let mut repo = Repo::new(1);
    edit(&mut repo, 0);
    let c2 = edit(&mut repo, 1);
    let c3 = edit(&mut repo, 2);
    repo.undo().unwrap().unwrap(); // head behind tip, at c2

    {
        let mut store = LogStore::open(dir.path()).unwrap();
        store
            .append_batch(&PersistBatch {
                head: Some(HeadState::Detached(c2.pack())),
                ..batch_of_at(&repo, c3, None)
            })
            .unwrap();
        store.publish().unwrap();
    }

    let mut store = LogStore::open(dir.path()).unwrap();
    let loaded = store.load().unwrap();
    assert_eq!(loaded.head, Some(HeadState::Detached(c2.pack())));
    assert_eq!(
        loaded.commits.len(),
        2,
        "head chain stops at the detached commit"
    );
    let dom = materialize(&loaded);
    let pinned = loaded.commits.last().unwrap().state_hash.unwrap();
    assert_eq!(
        dom.content_hash(true),
        pinned,
        "reopened state matches the recorded SHA-1"
    );

    // Redo is rediscoverable: main sits above; hydrate the missing commit and
    // roll forward — again SHA-1-verified.
    let main_tip = loaded
        .refs
        .iter()
        .find(|r| r.name == "main")
        .and_then(|r| r.commit)
        .unwrap();
    assert_eq!(main_tip, c3.pack());
    let mut seen = Frontier::new();
    seen.observe(c2.pack());
    let above = store.commits_above(&seen).unwrap();
    let mut dom = dom;
    for rec in &above {
        apply_all(&mut dom, &rec.to_commit().unwrap().ops);
    }
    let tip_pin = above
        .iter()
        .find(|r| r.id == c3.pack())
        .unwrap()
        .state_hash
        .unwrap();
    assert_eq!(
        dom.content_hash(true),
        tip_pin,
        "redo-after-reopen matches the tip's SHA-1"
    );
}

#[test]
fn undo_position_head_round_trips() {
    // docs/Format.md §5 `refat:` — undo twice, save, reopen: the head lands on
    // the same branch at the same position, the redo tail is in the load, and
    // rolling forward reaches the tip.
    let dir = tempfile::tempdir().unwrap();
    let mut repo = Repo::new(1);
    edit(&mut repo, 0);
    let c2 = edit(&mut repo, 1);
    edit(&mut repo, 2);
    let c4 = edit(&mut repo, 3);
    repo.undo().unwrap().unwrap();
    repo.undo().unwrap().unwrap(); // on main, at c2, two behind tip
    let undone_hash = repo.dom.content_hash(true);

    let head = Some(HeadState::RefAt {
        name: "main".into(),
        commit: Some(c2.pack()),
    });
    {
        let mut store = LogStore::open(dir.path()).unwrap();
        store
            .append_batch(&PersistBatch {
                head: head.clone(),
                ..batch_of_at(&repo, c4, None)
            })
            .unwrap();
        store.publish().unwrap();
    }

    let mut store = LogStore::open(dir.path()).unwrap();
    let loaded = store.load().unwrap();
    assert_eq!(
        loaded.head, head,
        "branch + undo position both survive reopen"
    );
    assert_eq!(
        loaded.commits.len(),
        4,
        "the redo tail loads with the document"
    );
    assert_eq!(
        materialize_at(&loaded, Some(c2.pack())).content_hash(true),
        undone_hash,
        "reopened state matches the undone position's SHA-1"
    );
    let tip_pin = loaded
        .commits
        .iter()
        .find(|r| r.id == c4.pack())
        .unwrap()
        .state_hash
        .unwrap();
    assert_eq!(
        materialize(&loaded).content_hash(true),
        tip_pin,
        "rolling forward through the tail reaches the tip's SHA-1"
    );
}

#[test]
fn snapshot_above_undo_position_is_not_used() {
    // A snapshot at the TIP must not short-circuit a load whose head is an
    // undo position below it — state would come out ahead of the head.
    let dir = tempfile::tempdir().unwrap();
    let mut repo = Repo::new(1);
    edit(&mut repo, 0);
    let c2 = edit(&mut repo, 1);
    let c3 = edit(&mut repo, 2);
    let batch = batch_of(&repo, Some(c3)); // snapshot at tip
    repo.undo().unwrap().unwrap(); // head at c2
    let undone_hash = repo.dom.content_hash(true);

    let mut store = LogStore::open(dir.path()).unwrap();
    store
        .append_batch(&PersistBatch {
            head: Some(HeadState::RefAt {
                name: "main".into(),
                commit: Some(c2.pack()),
            }),
            ..batch
        })
        .unwrap();

    let loaded = store.load().unwrap();
    assert!(
        loaded.snapshot.is_none(),
        "the tip snapshot sits above the head position and must be skipped"
    );
    assert_eq!(
        loaded.commits.len(),
        3,
        "full chain loads from the root instead"
    );
    assert_eq!(
        materialize_at(&loaded, Some(c2.pack())).content_hash(true),
        undone_hash
    );
}

#[test]
fn pre_history_head_round_trips() {
    // Undo past the first commit: head is `refat::<name>` — the empty
    // document. Reopen must land there, with the whole history as redo tail.
    let dir = tempfile::tempdir().unwrap();
    let mut repo = Repo::new(1);
    edit(&mut repo, 0);
    let c2 = edit(&mut repo, 1);
    while repo.undo().unwrap().is_some() {}
    assert!(repo.head_commit().is_none(), "undone past the first commit");

    let head = Some(HeadState::RefAt {
        name: "main".into(),
        commit: None,
    });
    let mut store = LogStore::open(dir.path()).unwrap();
    store
        .append_batch(&PersistBatch {
            head: head.clone(),
            ..batch_of_at(&repo, c2, None)
        })
        .unwrap();

    let loaded = store.load().unwrap();
    assert_eq!(loaded.head, head, "pre-history position survives reopen");
    assert!(loaded.snapshot.is_none());
    assert_eq!(loaded.commits.len(), 2, "the full redo tail loads");
    assert_eq!(
        materialize_at(&loaded, None).content_hash(true),
        Dom::new().content_hash(true),
        "head materializes as the empty document"
    );
}

#[test]
fn every_branch_point_is_reproducible_from_the_files() {
    let dir = tempfile::tempdir().unwrap();

    // Build a fork: main diverges from a shared prefix; auto/0 preserves the
    // abandoned line (edit-after-undo).
    let mut repo = Repo::new(1);
    edit(&mut repo, 0);
    edit(&mut repo, 1);
    repo.undo().unwrap().unwrap();
    edit(&mut repo, 2); // fork → auto/0

    let all: Vec<CommitRecord> = {
        let mut v: Vec<_> = repo
            .history
            .refs()
            .flat_map(|(_, _, tip)| repo.history.log(tip))
            .collect();
        v.sort();
        v.dedup();
        v.sort_by(|a, b| a.lamport_cmp(*b));
        v.into_iter()
            .map(|c| CommitRecord::from_commit(repo.history.commit(c).unwrap()))
            .collect()
    };
    let refs: Vec<RefUpdate> = repo
        .history
        .refs()
        .map(|(n, _, c)| RefUpdate {
            name: n.to_owned(),
            kind: 0,
            commit: Some(c.pack()),
        })
        .collect();
    assert!(
        refs.iter().any(|r| r.name == "auto/0"),
        "fork branch persisted"
    );

    {
        let mut store = LogStore::open(dir.path()).unwrap();
        store
            .append_batch(&PersistBatch {
                document_origin: None,
                commits: all,
                ref_updates: refs,
                head: Some(HeadState::Ref("main".into())),
                snapshot: None,
            })
            .unwrap();
        store.publish().unwrap();
    }

    // Reopen and check out EVERY commit of EVERY branch from scratch.
    let mut store = LogStore::open(dir.path()).unwrap();
    let records = all_commits(&mut store);
    let by_id: std::collections::HashMap<u64, &CommitRecord> =
        records.iter().map(|r| (r.id, r)).collect();
    assert_eq!(records.len(), 3);
    for rec in &records {
        let mut chain = Vec::new();
        let mut cur = Some(rec.id);
        while let Some(id) = cur {
            let r = by_id[&id];
            chain.push(r);
            cur = r.parent;
        }
        chain.reverse();
        let mut dom = Dom::new();
        for r in &chain {
            apply_all(&mut dom, &r.to_commit().unwrap().ops);
        }
        assert_eq!(
            dom.content_hash(true),
            rec.state_hash.unwrap(),
            "commit {} reproduces its recorded SHA-1 from the files",
            rec.id
        );
    }
}

#[test]
fn extra_parents_and_ref_deletion_round_trip() {
    let dir = tempfile::tempdir().unwrap();
    let mut repo = Repo::new(1);
    edit(&mut repo, 0);
    let mut batch = batch_of(&repo, None);
    batch.commits[0].extra_parents = vec![7, 5, 9];
    batch.ref_updates.push(RefUpdate {
        name: "doomed".into(),
        kind: 0,
        commit: Some(1),
    });

    let mut store = LogStore::open(dir.path()).unwrap();
    store.append_batch(&batch).unwrap();
    store.publish().unwrap();

    let loaded = store.load().unwrap();
    assert_eq!(
        loaded.commits[0].extra_parents,
        vec![7, 5, 9],
        "order preserved"
    );
    assert!(loaded.refs.iter().any(|r| r.name == "doomed"));

    store
        .append_batch(&PersistBatch {
            ref_updates: vec![RefUpdate {
                name: "doomed".into(),
                kind: 0,
                commit: None,
            }],
            ..Default::default()
        })
        .unwrap();
    let mut store = LogStore::open(dir.path()).unwrap();
    assert!(
        !store
            .load()
            .unwrap()
            .refs
            .iter()
            .any(|r| r.name == "doomed"),
        "a None target deletes the ref, durably"
    );
}

// ---------------------------------------------------- union & compaction

#[test]
fn compaction_preserves_the_materialized_state() {
    let dir = tempfile::tempdir().unwrap();
    let mut repo = Repo::new(1);
    for i in 0..6 {
        edit(&mut repo, i);
    }
    let want = repo.dom.content_hash(true);
    let cut = repo.history.log(repo.head_commit().unwrap())[3]; // an older commit

    let mut store = LogStore::open(dir.path()).unwrap();
    store.append_batch(&batch_of(&repo, None)).unwrap();
    store.publish().unwrap();

    // The caller materializes the covered prefix and hands the store its bytes:
    // the store is semantically dumb and cannot replay.
    let mut frontier = Frontier::new();
    let mut prefix = Dom::new();
    for c in store.load().unwrap().commits.iter() {
        apply_all(&mut prefix, &c.to_commit().unwrap().ops);
        frontier.observe(c.id);
        if c.id == cut.pack() {
            break;
        }
    }
    let state_hash = prefix.content_hash(true);
    store
        .compact(&frontier, encode_snapshot(&prefix), state_hash)
        .unwrap();

    let mut store = LogStore::open(dir.path()).unwrap();
    let loaded = store.load().unwrap();
    assert!(
        loaded.snapshot.is_some(),
        "the baseline is the starting state"
    );
    assert_eq!(
        materialize(&loaded).content_hash(true),
        want,
        "compaction preserves what the document *is*, only forgetting how it got there"
    );

    // The baseline carries a fidelity pin the consumer can check, the same way
    // it checks a commit's own (`docs/Format.md` §4.1).
    let pin = store
        .baseline_fidelity_pin()
        .unwrap()
        .expect("a baseline pin");
    assert_eq!(pin, state_hash);
    let base = decode_snapshot(&loaded.snapshot.as_ref().unwrap().state).unwrap();
    assert_eq!(
        base.content_hash(true),
        pin,
        "the baseline state matches its pin"
    );
}

#[test]
fn two_working_copies_converge_by_dropping_files_together() {
    // The whole point of the piece set: no merge algorithm, no transport
    // smarts — two directories' segments unioned in either order agree.
    let a = tempfile::tempdir().unwrap();
    let b = tempfile::tempdir().unwrap();

    let mut ra = Repo::new(1);
    edit(&mut ra, 0);
    let mut sa = LogStore::open(a.path()).unwrap();
    sa.append_batch(&batch_of(&ra, None)).unwrap();
    let a_seg = sa.publish().unwrap()[0];

    // B is a *clone* of the same document — it adopts the document id from the
    // piece it was seeded with, then diverges under its own site.
    std::fs::copy(
        a.path().join(a_seg.to_filename()),
        b.path().join(a_seg.to_filename()),
    )
    .unwrap();
    let mut rb = Repo::new(2);
    edit(&mut rb, 7);
    let mut sb = LogStore::open(b.path()).unwrap();
    sb.append_batch(&batch_of(&rb, None)).unwrap();
    let b_seg = sb.publish().unwrap()[0];

    // The transport delivers B's new segment to A. No merge, no conflict: a
    // differently-named immutable file lands in the directory.
    std::fs::copy(
        b.path().join(b_seg.to_filename()),
        a.path().join(b_seg.to_filename()),
    )
    .unwrap();

    let ids_a: Vec<u64> = all_commits(&mut sa).iter().map(|c| c.id).collect();
    let ids_b: Vec<u64> = all_commits(&mut sb).iter().map(|c| c.id).collect();
    assert_eq!(ids_a.len(), 2);
    assert_eq!(
        ids_a, ids_b,
        "union commutes: both copies see the same commits, in the same order"
    );
}

#[test]
fn frontier_queries_return_strictly_newer_commits_in_lamport_order() {
    let dir = tempfile::tempdir().unwrap();
    let mut repo = Repo::new(1);
    for i in 0..4 {
        edit(&mut repo, i);
    }
    let mut store = LogStore::open(dir.path()).unwrap();
    store.append_batch(&batch_of(&repo, None)).unwrap();
    store.publish().unwrap();

    let all = all_commits(&mut store);
    assert_eq!(all.len(), 4);

    let everything = store.frontier().unwrap();
    assert!(
        store.commits_above(&everything).unwrap().is_empty(),
        "nothing is newer than all"
    );

    let mut partial = Frontier::new();
    partial.observe(all[1].id);
    let some = store.commits_above(&partial).unwrap();
    assert_eq!(some.len(), 2);
    assert!(
        some.windows(2)
            .all(|w| (w[0].id as u32) <= (w[1].id as u32)),
        "Lamport order"
    );
}

// ------------------------------------------------- file-level E2E (real disk)

/// Helper: runs in the child process when CRASH_CHILD_DIR is set — append
/// commits through the real store, then die WITHOUT any cleanup (no Drop, no
/// publish, no flush). The parent asserts recovery.
#[test]
fn crash_child_helper() {
    let Ok(dir) = std::env::var("CRASH_CHILD_DIR") else {
        return;
    };
    let mut repo = Repo::new(1);
    for i in 0..5 {
        edit(&mut repo, i);
    }
    let mut store = LogStore::open(std::path::Path::new(&dir)).unwrap();
    let ack = store.append_batch(&batch_of(&repo, None)).unwrap();
    assert_eq!(ack, Some(repo.head_commit().unwrap().pack()));
    std::process::abort(); // SIGABRT: no destructors, nothing tidied
}

#[test]
fn kill_minus_nine_loses_nothing_that_was_acked() {
    let dir = tempfile::tempdir().unwrap();
    let exe = std::env::current_exe().unwrap();
    let status = std::process::Command::new(exe)
        .arg("crash_child_helper")
        .arg("--exact")
        .arg("--nocapture")
        .env("CRASH_CHILD_DIR", dir.path())
        .status()
        .unwrap();
    assert!(!status.success(), "child must die by SIGABRT");

    let mut store = LogStore::open(dir.path()).expect("the crashed store opens");
    let records = all_commits(&mut store);
    assert_eq!(records.len(), 5, "all acked commits survive the crash");
    let dom = materialize(&store.load().unwrap());
    let pin = records
        .iter()
        .max_by_key(|r| r.id as u32)
        .unwrap()
        .state_hash
        .unwrap();
    assert_eq!(
        dom.content_hash(true),
        pin,
        "recovered head matches its SHA-1 pin"
    );
}

#[test]
fn a_crash_image_of_the_directory_replays_to_the_same_state() {
    let dir = tempfile::tempdir().unwrap();
    let live = dir.path().join("live");
    let image = dir.path().join("image");

    let mut repo = Repo::new(1);
    for i in 0..4 {
        edit(&mut repo, i);
    }
    let mut store = LogStore::open(&live).unwrap();
    store.append_batch(&batch_of(&repo, None)).unwrap();

    // While the writer is STILL OPEN, copy the tree — exactly what a crash (or
    // a file-sync daemon) captures. Nothing may depend on a clean shutdown.
    copy_tree(&live, &image);
    drop(store);

    let mut recovered = LogStore::open(&image).unwrap();
    assert_eq!(all_commits(&mut recovered).len(), 4);
    assert_eq!(
        materialize(&recovered.load().unwrap()).content_hash(true),
        repo.dom.content_hash(true),
        "crash image replays to the same state"
    );
}

#[test]
fn a_second_reader_sees_published_work() {
    // Single-writer discipline (`docs/Store.md` §7.1): readers observe the
    // shared pieces; the pending log belongs to the writer alone.
    let dir = tempfile::tempdir().unwrap();
    let mut repo = Repo::new(1);
    edit(&mut repo, 0);
    let mut writer = LogStore::open(dir.path()).unwrap();
    writer.append_batch(&batch_of(&repo, None)).unwrap();
    writer.publish().unwrap();

    let mut reader = LogStore::open(dir.path()).unwrap();
    assert_eq!(all_commits(&mut reader).len(), 1);

    edit(&mut repo, 1);
    let head = repo.head_commit().unwrap();
    writer
        .append_batch(&PersistBatch {
            document_origin: None,
            commits: vec![CommitRecord::from_commit(
                repo.history.commit(head).unwrap(),
            )],
            ref_updates: vec![RefUpdate {
                name: "main".into(),
                kind: 0,
                commit: Some(head.pack()),
            }],
            head: Some(HeadState::Ref("main".into())),
            snapshot: None,
        })
        .unwrap();
    writer.publish().unwrap();

    assert_eq!(
        all_commits(&mut reader).len(),
        2,
        "the reader picks up new segments"
    );
}

#[test]
fn both_durability_tiers_round_trip() {
    let dir = tempfile::tempdir().unwrap();
    let mut repo = Repo::new(1);
    edit(&mut repo, 0);

    for (name, tier) in [("normal", Durability::Normal), ("full", Durability::Full)] {
        let path = dir.path().join(name);
        let mut store = LogStore::open_durable(&path, tier).unwrap();
        store.append_batch(&batch_of(&repo, None)).unwrap();
        store.publish().unwrap();

        let mut store = LogStore::open(&path).unwrap();
        assert_eq!(
            materialize(&store.load().unwrap()).content_hash(true),
            repo.dom.content_hash(true),
            "{name} tier round-trips"
        );
    }
}

#[test]
fn published_pieces_are_never_rewritten() {
    // Immutability is what makes any file transport safe: once a piece is
    // named, its bytes are fixed forever.
    let dir = tempfile::tempdir().unwrap();
    let mut repo = Repo::new(1);
    edit(&mut repo, 0);
    let mut store = LogStore::open(dir.path()).unwrap();
    store.append_batch(&batch_of(&repo, None)).unwrap();
    let first = store.publish().unwrap()[0];
    let bytes = std::fs::read(dir.path().join(first.to_filename())).unwrap();

    for i in 1..4 {
        edit(&mut repo, i);
        let head = repo.head_commit().unwrap();
        store
            .append_batch(&PersistBatch {
                commits: vec![CommitRecord::from_commit(
                    repo.history.commit(head).unwrap(),
                )],
                ..Default::default()
            })
            .unwrap();
        store.publish().unwrap();
    }

    assert_eq!(
        std::fs::read(dir.path().join(first.to_filename())).unwrap(),
        bytes,
        "the first segment is byte-identical after three more publishes"
    );
    let segments = std::fs::read_dir(dir.path())
        .unwrap()
        .filter_map(|e| e.unwrap().file_name().to_str().and_then(PieceName::parse))
        .count();
    assert_eq!(
        segments, 4,
        "each publish added a file rather than editing one"
    );
}

fn copy_tree(from: &std::path::Path, to: &std::path::Path) {
    std::fs::create_dir_all(to).unwrap();
    for entry in std::fs::read_dir(from).unwrap() {
        let entry = entry.unwrap();
        let target = to.join(entry.file_name());
        if entry.file_type().unwrap().is_dir() {
            copy_tree(&entry.path(), &target);
        } else {
            std::fs::copy(entry.path(), target).unwrap();
        }
    }
}

// ------------------------------------------------------- data-loss hazards
// Each of these asks the same question: can an acked commit disappear?

#[test]
fn hazard_a_collided_commit_is_not_silently_dropped() {
    // publish() skips a pending commit whose id is already published with
    // different content — then clears the log. Whatever it skipped must not
    // evaporate with it.
    let dir = tempfile::tempdir().unwrap();
    let mut repo = Repo::new(1);
    edit(&mut repo, 0);
    let mut store = LogStore::open(dir.path()).unwrap();
    store.append_batch(&batch_of(&repo, None)).unwrap();
    store.publish().unwrap();

    // A different commit reusing a published id — what a duplicated working
    // copy produces once the two copies' pieces meet.
    let mut clash = batch_of(&repo, None);
    clash.commits[0].label = "a different commit at the same id".into();
    clash.commits[0].state_hash = Some([0xab; 20]);
    store.append_batch(&clash).unwrap();
    store.publish().unwrap();

    let survivors = all_commits(&mut store);
    assert_eq!(survivors.len(), 1, "one of the two is authoritative");
    assert!(
        store
            .quarantined()
            .iter()
            .any(|q| q.reason.contains("collides")),
        "and the loser is reported, not swallowed: {:?}",
        store.quarantined()
    );

    // The unpublishable commit is *kept*, not discarded with the log — losing
    // it here would be the exact data loss the collision only threatened.
    let log_len = std::fs::metadata(dir.path().join("cache/pending.log"))
        .unwrap()
        .len();
    assert!(
        log_len > 0,
        "the retained commit is still durable in the log"
    );
    let mut reopened = LogStore::open(dir.path()).unwrap();
    reopened.publish().unwrap();
    assert!(
        std::fs::metadata(dir.path().join("cache/pending.log"))
            .unwrap()
            .len()
            > 0,
        "and survives reopen + republish rather than quietly draining away"
    );
}

#[test]
fn hazard_b_a_corrupt_frame_reports_what_it_discarded() {
    // Recovery truncates at the first damaged frame — correct for a sequential
    // log, but everything after it is acked work being dropped. Silence would
    // make that indistinguishable from "nothing was there".
    let dir = tempfile::tempdir().unwrap();
    let mut repo = Repo::new(1);
    let mut store = LogStore::open(dir.path()).unwrap();
    for i in 0..4 {
        edit(&mut repo, i);
        let head = repo.head_commit().unwrap();
        store
            .append_batch(&PersistBatch {
                commits: vec![CommitRecord::from_commit(
                    repo.history.commit(head).unwrap(),
                )],
                ..Default::default()
            })
            .unwrap();
    }
    drop(store);

    // Corrupt the middle of the log.
    let log = dir.path().join("cache/pending.log");
    let mut bytes = std::fs::read(&log).unwrap();
    let first_len = u32::from_le_bytes(bytes[0..4].try_into().unwrap()) as usize;
    let second_payload = 8 + first_len + 8;
    bytes[second_payload] ^= 0xff;
    std::fs::write(&log, &bytes).unwrap();

    let mut store = LogStore::open(dir.path()).unwrap();
    assert_eq!(
        all_commits(&mut store).len(),
        1,
        "only the intact prefix survives"
    );
    assert!(
        store
            .quarantined()
            .iter()
            .any(|q| q.name.contains("pending.log")),
        "the discarded tail is reported: {:?}",
        store.quarantined()
    );
}

#[test]
fn hazard_c_compaction_does_not_strand_unpublished_work() {
    // Compacting while the log still holds unpublished commits must not fold
    // them away or drop them.
    let dir = tempfile::tempdir().unwrap();
    let mut repo = Repo::new(1);
    for i in 0..3 {
        edit(&mut repo, i);
    }
    let mut store = LogStore::open(dir.path()).unwrap();
    store.append_batch(&batch_of(&repo, None)).unwrap();
    store.publish().unwrap();

    // Two more edits that are durable but NOT yet published.
    let published_tip = repo.head_commit().unwrap();
    for i in 3..5 {
        edit(&mut repo, i);
    }
    let tail: Vec<CommitRecord> = repo
        .history
        .log(repo.head_commit().unwrap())
        .into_iter()
        .take_while(|c| *c != published_tip)
        .map(|c| CommitRecord::from_commit(repo.history.commit(c).unwrap()))
        .collect();
    store
        .append_batch(&PersistBatch {
            document_origin: None,
            commits: tail.into_iter().rev().collect(),
            ref_updates: vec![RefUpdate {
                name: "main".into(),
                kind: 0,
                commit: Some(repo.head_commit().unwrap().pack()),
            }],
            head: Some(HeadState::Ref("main".into())),
            snapshot: None,
        })
        .unwrap();

    // Compact over the published prefix only.
    let mut frontier = Frontier::new();
    let mut prefix = Dom::new();
    for c in repo.history.log(published_tip).into_iter().rev() {
        let rec = CommitRecord::from_commit(repo.history.commit(c).unwrap());
        apply_all(&mut prefix, &rec.to_commit().unwrap().ops);
        frontier.observe(rec.id);
    }
    let hash = prefix.content_hash(true);
    store
        .compact(&frontier, encode_snapshot(&prefix), hash)
        .unwrap();

    let mut store = LogStore::open(dir.path()).unwrap();
    assert_eq!(
        materialize(&store.load().unwrap()).content_hash(true),
        repo.dom.content_hash(true),
        "unpublished work survives a compaction underneath it"
    );
    store.publish().unwrap();
    let mut store = LogStore::open(dir.path()).unwrap();
    assert_eq!(
        materialize(&store.load().unwrap()).content_hash(true),
        repo.dom.content_hash(true),
        "and still survives being published afterwards"
    );
}

// ------------------------------------------------ the packed representation
// A `.xsvgproj` is the document as users know it: one file, mailable,
// double-clickable (`docs/Store.md` §2.1).

#[test]
fn a_document_packs_and_explodes_losslessly() {
    let dir = tempfile::tempdir().unwrap();
    let mut repo = Repo::new(1);
    for i in 0..5 {
        edit(&mut repo, i);
    }
    let mut store = LogStore::open(dir.path()).unwrap();
    store.append_batch(&batch_of(&repo, None)).unwrap();
    store.publish().unwrap();
    let want = repo.dom.content_hash(true);

    let packed = store.pack(true).unwrap();
    assert_eq!(
        store.pack(true).unwrap(),
        packed,
        "packing is deterministic"
    );

    let exploded = tempfile::tempdir().unwrap();
    let n = xsvg_store_log::unpack_to(&packed, exploded.path()).unwrap();
    assert!(n > 0);

    let mut reopened = LogStore::open(exploded.path()).unwrap();
    assert_eq!(reopened.document_id(), store.document_id(), "same document");
    assert_eq!(
        materialize(&reopened.load().unwrap()).content_hash(true),
        want,
        "explode(pack(store)) preserves the piece set exactly"
    );
}

#[test]
fn a_packed_document_edits_in_place() {
    // Double-click a .xsvgproj, draw, close, reopen — with the working set in
    // host storage, never inside the file (§2.4).
    let home = tempfile::tempdir().unwrap();
    let doc = home.path().join("poster.xsvgproj");
    let cache_root = home.path().join("app-cache");

    let mut repo = Repo::new(1);
    edit(&mut repo, 0);
    {
        let mut store = LogStore::open_packed(&doc, &cache_root).unwrap();
        assert!(store.is_packed());
        store.append_batch(&batch_of(&repo, None)).unwrap();
        store.publish().unwrap();
    }
    assert!(doc.is_file(), "the document is one file, not a directory");

    // Reopen and keep drawing.
    let mut store = LogStore::open_packed(&doc, &cache_root).unwrap();
    assert_eq!(
        materialize(&store.load().unwrap()).content_hash(true),
        repo.dom.content_hash(true)
    );
    edit(&mut repo, 1);
    let head = repo.head_commit().unwrap();
    store
        .append_batch(&PersistBatch {
            document_origin: None,
            commits: vec![CommitRecord::from_commit(
                repo.history.commit(head).unwrap(),
            )],
            ref_updates: vec![RefUpdate {
                name: "main".into(),
                kind: 0,
                commit: Some(head.pack()),
            }],
            head: Some(HeadState::Ref("main".into())),
            snapshot: None,
        })
        .unwrap();
    store.publish().unwrap();

    let mut store = LogStore::open_packed(&doc, &cache_root).unwrap();
    assert_eq!(
        materialize(&store.load().unwrap()).content_hash(true),
        repo.dom.content_hash(true),
        "edits made through the packed file persist in it"
    );
}

#[test]
fn a_packed_document_carries_no_private_state() {
    // Mailing a document must not leak the author's pending edits, undo
    // position, or site claim (§2.4, §3.2).
    let dir = tempfile::tempdir().unwrap();
    let mut repo = Repo::new(1);
    edit(&mut repo, 0);
    let mut store = LogStore::open(dir.path()).unwrap();
    store.append_batch(&batch_of(&repo, None)).unwrap();
    store.publish().unwrap();
    // Unpublished work sitting in the log at pack time.
    edit(&mut repo, 1);
    let head = repo.head_commit().unwrap();
    store
        .append_batch(&PersistBatch {
            commits: vec![CommitRecord::from_commit(
                repo.history.commit(head).unwrap(),
            )],
            head: Some(HeadState::Detached(head.pack())),
            ..Default::default()
        })
        .unwrap();

    let packed = store.pack(true).unwrap();
    let names: Vec<String> = xsvg_store_log::read_archive(&packed)
        .into_iter()
        .map(|(n, _)| n)
        .collect();
    assert!(
        !names.iter().any(|n| n.contains("pending")),
        "no pending log: {names:?}"
    );
    assert!(
        !names.iter().any(|n| n.contains("cache")),
        "no cache: {names:?}"
    );

    // The advisory refs seed carries names, not identity.
    let seed = xsvg_store_log::read_archive(&packed)
        .into_iter()
        .find(|(n, _)| n == xsvg_store_log::REFS_ENTRY)
        .map(|(_, b)| xsvg_store_log::RefsFile::decode(&b).unwrap())
        .expect("a refs seed");
    assert_eq!(seed.site, 0, "the sender's site claim does not travel");
    assert_eq!(seed.install, 0, "nor the install id");

    // A recipient claims its own identity rather than inheriting.
    let their_home = tempfile::tempdir().unwrap();
    let their_doc = their_home.path().join("received.xsvgproj");
    std::fs::write(&their_doc, &packed).unwrap();
    let theirs = LogStore::open_packed(&their_doc, &their_home.path().join("cache")).unwrap();
    assert_ne!(theirs.site(), 0);
    assert_ne!(theirs.site(), store.site(), "recipient mints its own site");
}

#[test]
fn a_mailed_copy_merges_back_by_union() {
    // The story the piece set is for: send a document, both sides edit, merge
    // by dropping the file back in — no merge algorithm anywhere (§2.3).
    let mine = tempfile::tempdir().unwrap();
    let mut repo = Repo::new(1);
    edit(&mut repo, 0);
    let mut author = LogStore::open(mine.path()).unwrap();
    author.append_batch(&batch_of(&repo, None)).unwrap();
    author.publish().unwrap();
    let sent = author.pack(false).unwrap();

    // The recipient explodes it, edits under their own site, and packs it back.
    let theirs = tempfile::tempdir().unwrap();
    xsvg_store_log::unpack_to(&sent, theirs.path()).unwrap();
    let mut them = LogStore::open(theirs.path()).unwrap();
    let mut their_repo = Repo::new(2);
    edit(&mut their_repo, 7);
    them.append_batch(&batch_of(&their_repo, None)).unwrap();
    them.publish().unwrap();
    let returned = them.pack(false).unwrap();

    // Meanwhile the author kept working.
    edit(&mut repo, 1);
    let head = repo.head_commit().unwrap();
    author
        .append_batch(&PersistBatch {
            commits: vec![CommitRecord::from_commit(
                repo.history.commit(head).unwrap(),
            )],
            ..Default::default()
        })
        .unwrap();
    author.publish().unwrap();

    let added = author.import_archive(&returned).unwrap();
    assert_eq!(added, 1, "one new segment arrived");
    assert_eq!(
        all_commits(&mut author).len(),
        3,
        "both lines of work are present"
    );
    assert_eq!(
        author.import_archive(&returned).unwrap(),
        0,
        "re-importing adds nothing"
    );
}

#[test]
fn an_archive_from_another_document_is_refused_by_import() {
    let a = tempfile::tempdir().unwrap();
    let b = tempfile::tempdir().unwrap();
    let mut repo = Repo::new(1);
    edit(&mut repo, 0);

    let mut sa = LogStore::open(a.path()).unwrap();
    sa.append_batch(&batch_of(&repo, None)).unwrap();
    sa.publish().unwrap();

    let mut sb = LogStore::open(b.path()).unwrap();
    sb.append_batch(&batch_of(&repo, None)).unwrap();
    sb.publish().unwrap();

    assert_eq!(
        sb.import_archive(&sa.pack(false).unwrap()).unwrap(),
        0,
        "not a union candidate"
    );
    assert!(sb
        .quarantined()
        .iter()
        .any(|q| q.reason.contains("document")));
}

#[test]
fn a_hostile_archive_cannot_write_outside_the_store() {
    // Entry names are data, never paths: unpack derives every filename from
    // the content hash, so traversal has nothing to traverse.
    let home = tempfile::tempdir().unwrap();
    let target = home.path().join("store");
    let canary = home.path().join("VICTIM");

    let hostile = xsvg_store_log::write_archive(&[
        ("../VICTIM".to_string(), b"pwned".to_vec()),
        ("../../VICTIM".to_string(), b"pwned".to_vec()),
        (
            format!("{}/VICTIM", home.path().display()),
            b"pwned".to_vec(),
        ),
        ("assets/../../VICTIM".to_string(), b"pwned".to_vec()),
        ("cache/refs.bin".to_string(), b"pwned".to_vec()),
    ]);
    let written = xsvg_store_log::unpack_to(&hostile, &target).unwrap();

    assert_eq!(
        written, 1,
        "only the assets/ entry is taken, and only as content"
    );
    assert!(!canary.exists(), "nothing escaped the store directory");
    assert!(
        !target.join("cache/refs.bin").exists(),
        "private state cannot be injected"
    );
    // The one accepted entry landed under its own content hash, not its name.
    let assets: Vec<String> = std::fs::read_dir(target.join("assets"))
        .unwrap()
        .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    assert_eq!(assets.len(), 1);
    assert_eq!(
        assets[0],
        xsvg_store_log::hex(&xsvg_store_log::full_hash(b"pwned"))
    );

    let mut store = LogStore::open(&target).unwrap();
    assert!(
        store.load().unwrap().commits.is_empty(),
        "and contributed no history"
    );
}

#[test]
fn a_truncated_document_opens_to_what_survived() {
    let dir = tempfile::tempdir().unwrap();
    let mut repo = Repo::new(1);
    for i in 0..4 {
        edit(&mut repo, i);
        let head = repo.head_commit().unwrap();
        let mut store = LogStore::open(dir.path()).unwrap();
        store
            .append_batch(&PersistBatch {
                document_origin: None,
                commits: vec![CommitRecord::from_commit(
                    repo.history.commit(head).unwrap(),
                )],
                ref_updates: vec![RefUpdate {
                    name: "main".into(),
                    kind: 0,
                    commit: Some(head.pack()),
                }],
                head: Some(HeadState::Ref("main".into())),
                snapshot: None,
            })
            .unwrap();
        store.publish().unwrap();
    }
    let packed = LogStore::open(dir.path()).unwrap().pack(false).unwrap();

    // Half a file — an interrupted download, a truncated attachment.
    let home = tempfile::tempdir().unwrap();
    let doc = home.path().join("half.xsvgproj");
    std::fs::write(&doc, &packed[..packed.len() / 2]).unwrap();

    let mut store = LogStore::open_packed(&doc, &home.path().join("cache"))
        .expect("a truncated document still opens");
    let loaded = store.load().unwrap();
    assert!(
        loaded.commits.len() < 4,
        "some history was lost with the tail — that is the honest outcome"
    );
}

// ------------------------------------------------------------------ assets
// docs/Assets.md §2: the store holds bytes by their own hash, carries them
// in the packed file, unions them like pieces, and answers "which are live".

/// Insert an `<image href="xsvg-asset://…">` under the root.
fn insert_image(repo: &mut Repo, hash: &[u8; 32]) -> NodeId {
    let href = xsvg_store::asset_ref(hash);
    repo.commit_with("image", Origin::User, None, |dom, clock| {
        let root = dom.children(DOC_NODE).first().copied().unwrap();
        vec![Op::InsertNode {
            id: clock.mint(),
            parent: root,
            prev: dom.children(root).last().copied(),
            payload: RawNode::Element {
                name: RawName::local("image"),
                attrs: vec![(RawName::local("href"), href.clone())],
            },
        }]
    })
}

#[test]
fn a_packed_document_carries_its_assets() {
    let dir = tempfile::tempdir().unwrap();
    let mut repo = Repo::new(1);
    edit(&mut repo, 0);
    let mut store = LogStore::open(dir.path()).unwrap();
    store.append_batch(&batch_of(&repo, None)).unwrap();
    store.publish().unwrap();
    let logo = store.put_asset(b"\x89PNG logo bytes").unwrap();
    assert!(store.has_asset(&logo).unwrap());
    assert_eq!(store.list_assets().unwrap(), vec![logo]);

    let packed = store.pack(false).unwrap();

    // explode: the asset lands under its content hash
    let exploded = tempfile::tempdir().unwrap();
    xsvg_store_log::unpack_to(&packed, exploded.path()).unwrap();
    let reopened = LogStore::open(exploded.path()).unwrap();
    assert_eq!(
        reopened.get_asset(&logo).unwrap().unwrap(),
        b"\x89PNG logo bytes"
    );

    // open packed in place: same answer, and a put lands in the file
    let home = tempfile::tempdir().unwrap();
    let file = home.path().join("deck.xsvgproj");
    std::fs::write(&file, &packed).unwrap();
    let mut in_place = LogStore::open_packed(&file, &home.path().join("cache")).unwrap();
    assert_eq!(
        in_place.get_asset(&logo).unwrap().unwrap(),
        b"\x89PNG logo bytes"
    );
    let photo = in_place.put_asset(b"JFIF photo").unwrap();
    drop(in_place);
    let again = LogStore::open_packed(&file, &home.path().join("cache")).unwrap();
    assert_eq!(again.list_assets().unwrap(), {
        let mut v = vec![logo, photo];
        v.sort();
        v
    });
}

#[test]
fn a_mailed_copy_brings_its_pictures() {
    // §2: import_archive unions assets the way it unions pieces.
    let mine = tempfile::tempdir().unwrap();
    let mut repo = Repo::new(1);
    edit(&mut repo, 0);
    let mut author = LogStore::open(mine.path()).unwrap();
    author.append_batch(&batch_of(&repo, None)).unwrap();
    author.publish().unwrap();
    let sent = author.pack(false).unwrap();

    let theirs = tempfile::tempdir().unwrap();
    xsvg_store_log::unpack_to(&sent, theirs.path()).unwrap();
    let mut them = LogStore::open(theirs.path()).unwrap();
    let pic = them.put_asset(b"their picture").unwrap();
    let returned = them.pack(false).unwrap();

    let added = author.import_archive(&returned).unwrap();
    assert_eq!(added, 1, "one new asset, no new pieces");
    assert_eq!(author.get_asset(&pic).unwrap().unwrap(), b"their picture");
    assert_eq!(
        author.import_archive(&returned).unwrap(),
        0,
        "union is idempotent"
    );
    assert!(author.quarantined().is_empty());
}

#[test]
fn an_asset_is_named_by_its_content_not_its_entry() {
    // A hostile or corrupted archive calls its asset something else: the
    // bytes are stored under their true hash, the lie is reported.
    let dir = tempfile::tempdir().unwrap();
    let mut repo = Repo::new(1);
    edit(&mut repo, 0);
    let mut store = LogStore::open(dir.path()).unwrap();
    store.append_batch(&batch_of(&repo, None)).unwrap();
    store.publish().unwrap();
    let mut entries = xsvg_store_log::read_archive(&store.pack(false).unwrap());
    let bytes = b"honest bytes".to_vec();
    let truth = xsvg_store_log::full_hash(&bytes);
    entries.push((format!("assets/{}", "ab".repeat(32)), bytes.clone()));
    entries.push(("assets/../../escape".into(), b"path bytes".to_vec()));
    let forged = xsvg_store_log::write_archive(&entries);

    store.import_archive(&forged).unwrap();
    assert_eq!(store.get_asset(&truth).unwrap().unwrap(), bytes);
    assert!(
        store
            .get_asset(&xsvg_store::parse_asset_hex(&"ab".repeat(32)).unwrap())
            .unwrap()
            .is_none(),
        "the claimed name holds nothing"
    );
    assert!(
        !dir.path().join("escape").exists()
            && !dir.path().parent().unwrap().join("escape").exists()
    );
    assert_eq!(store.quarantined().len(), 2, "both lies reported");

    // unpack_to re-derives too
    let exploded = tempfile::tempdir().unwrap();
    xsvg_store_log::unpack_to(&forged, exploded.path()).unwrap();
    let ex = LogStore::open(exploded.path()).unwrap();
    assert_eq!(ex.get_asset(&truth).unwrap().unwrap(), bytes);
}

#[test]
fn liveness_spans_the_whole_history() {
    // §2.1: an image that was inserted and then deleted is still one undo
    // away, so its asset is live; a put that nothing ever referenced is a
    // GC candidate. Both survive compaction into a baseline.
    let dir = tempfile::tempdir().unwrap();
    let mut store = LogStore::open(dir.path()).unwrap();
    let used = store.put_asset(b"used").unwrap();
    let deleted = store.put_asset(b"deleted").unwrap();
    let orphan = store.put_asset(b"orphan").unwrap();

    let mut repo = Repo::new(1);
    edit(&mut repo, 0);
    insert_image(&mut repo, &used);
    insert_image(&mut repo, &deleted);
    let img = *repo
        .dom
        .children(repo.dom.children(DOC_NODE)[0])
        .last()
        .unwrap();
    repo.commit_with("remove", Origin::User, None, |dom, _| {
        let parent = dom.parent_of(img).unwrap();
        let kids = dom.children(parent);
        let at = kids.iter().position(|&k| k == img).unwrap();
        let payload = RawNode::Element {
            name: RawName::local("image"),
            attrs: dom.attrs_of(img),
        };
        vec![Op::RemoveNode {
            id: img,
            parent,
            prev: at.checked_sub(1).map(|i| kids[i]),
            payload,
        }]
    });
    store.append_batch(&batch_of(&repo, None)).unwrap();

    // pending only
    let live = store.referenced_assets().unwrap();
    assert_eq!(live, [used, deleted].into_iter().collect());
    assert_eq!(store.unreferenced_assets().unwrap(), vec![orphan]);

    // published segments
    store.publish().unwrap();
    assert_eq!(
        store.referenced_assets().unwrap(),
        [used, deleted].into_iter().collect()
    );

    // compacted: compaction DISCARDS the ops it folds (Store.md §6.2), and
    // the deleted image was mentioned only there — it is no longer one undo
    // away in this store, so it becomes a candidate. The used one is in the
    // baseline's tree and stays live.
    let frontier = store.frontier().unwrap();
    let state = repo.dom.clone();
    let hash = state.content_hash(true);
    store
        .compact(&frontier, encode_snapshot(&state), hash)
        .unwrap();
    assert_eq!(
        store.referenced_assets().unwrap(),
        [used].into_iter().collect()
    );
    let mut want = vec![deleted, orphan];
    want.sort();
    assert_eq!(store.unreferenced_assets().unwrap(), want);
}
