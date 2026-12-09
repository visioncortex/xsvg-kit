//! Fuzz target `lifecycle` — docs/Testing.md §2.6.
//!
//! The end-to-end story, fuzzed: arbitrary interleavings of
//!   mutate → undo/redo/branch/checkout → persist (± snapshot) → reopen →
//!   mutate more → persist again …
//! against one store, then recover EVERY persisted commit from its pieces
//! and prove each matches its recorded SHA-1 fidelity pin. Also verifies that
//! `load()` materializes the persisted head exactly.
//!
//! This target crosses every layer boundary at once — where batch boundaries ×
//! fork-on-edit × snapshot cadence × detached heads interact.

#![no_main]

use std::collections::{HashMap, HashSet};

use arbitrary::Arbitrary;
use libfuzzer_sys::fuzz_target;
use xsvg_dom::{Dom, NodeId, RawName, RawNode, DOC_NODE};
use xsvg_edit::{apply_all, Anchor, Op, SiteClock};
use xsvg_history::{Origin, Repo};
use xsvg_store::{
    encode_snapshot, decode_snapshot, CommitRecord, HeadState, PersistBatch, RefUpdate,
    SnapshotRecord,
};
use xsvg_store_log::{Frontier, LogStore};

#[derive(Arbitrary, Debug)]
enum Act {
    Edit { kind: u8, a: u8, b: u8 },
    Undo,
    Redo,
    Branch(u8),
    CheckoutBranch(u8),
    CheckoutRecorded(u8),
    Persist { with_snapshot: bool },
    Reopen,
    /// Interchange boundary: export .xsvg text, reimport, content must match.
    ExportReimport,
}

// ---------------------------------------------------------------- edit driver

fn all_nodes(dom: &Dom, want_text: bool) -> Vec<NodeId> {
    let mut out = Vec::new();
    let mut stack = vec![DOC_NODE];
    while let Some(n) = stack.pop() {
        if n != DOC_NODE {
            let is_text = dom.text_of(n).is_some();
            if is_text == want_text && (is_text || dom.is_element(n)) {
                out.push(n);
            }
        }
        let mut kids = dom.children(n);
        kids.reverse();
        stack.extend(kids);
    }
    out
}

fn pick(list: &[NodeId], r: u8) -> Option<NodeId> {
    if list.is_empty() { None } else { Some(list[r as usize % list.len()]) }
}

fn current_anchor(dom: &Dom, node: NodeId) -> Anchor {
    let parent = dom.parent_of(node).unwrap();
    let siblings = dom.children(parent);
    let idx = siblings.iter().position(|&c| c == node).unwrap();
    Anchor { parent, prev: if idx == 0 { None } else { Some(siblings[idx - 1]) } }
}

fn post_order(dom: &Dom, root: NodeId) -> Vec<NodeId> {
    let mut out = Vec::new();
    for c in dom.children(root) {
        out.extend(post_order(dom, c));
    }
    out.push(root);
    out
}

fn remove_op(dom: &Dom, id: NodeId) -> Op {
    let anchor = current_anchor(dom, id);
    let payload = if let Some(name) = dom.name_of(id) {
        RawNode::Element { name, attrs: dom.attrs_of(id) }
    } else if let Some(t) = dom.text_of(id) {
        RawNode::Text(t.to_owned())
    } else {
        RawNode::Comment(String::new())
    };
    Op::RemoveNode { id, parent: anchor.parent, prev: anchor.prev, payload }
}

/// One valid transaction's ops, model-based (same shape a Txn builder emits).
fn edit_ops(dom: &Dom, clock: &mut SiteClock, kind: u8, a: u8, b: u8) -> Vec<Op> {
    let Some(root) = dom.children(DOC_NODE).first().copied() else {
        return vec![Op::InsertNode {
            id: clock.mint(),
            parent: DOC_NODE,
            prev: None,
            payload: RawNode::Element { name: RawName::local("svg"), attrs: vec![] },
        }];
    };
    let elements = all_nodes(dom, false);
    let texts = all_nodes(dom, true);
    match kind % 6 {
        0 => {
            let parent = pick(&elements, a).unwrap_or(root);
            vec![Op::InsertNode {
                id: clock.mint(),
                parent,
                prev: pick(&dom.children(parent), b),
                payload: RawNode::Element {
                    name: RawName::local(if b % 2 == 0 { "g" } else { "rect" }),
                    attrs: vec![(RawName::local("x"), (a % 50).to_string())],
                },
            }]
        }
        1 => {
            let parent = pick(&elements, a).unwrap_or(root);
            vec![Op::InsertNode {
                id: clock.mint(),
                parent,
                prev: pick(&dom.children(parent), b),
                payload: RawNode::Text(format!("t{}", b % 10)),
            }]
        }
        2 => {
            let Some(el) = pick(&elements, a) else { return vec![] };
            let name = RawName::local("fill");
            let old = dom.attr(el, &name).map(str::to_owned);
            let new = if b % 5 == 0 { None } else { Some(format!("c{}", b % 8)) };
            if old == new { return vec![] }
            vec![Op::SetAttr { id: el, name, new, old }]
        }
        3 => {
            let Some(t) = pick(&texts, a) else { return vec![] };
            let s = dom.text_of(t).unwrap();
            let mut at = (b as usize) % (s.len() + 1);
            while !s.is_char_boundary(at) { at -= 1 }
            let mut end = (at + (a as usize % 3)).min(s.len());
            while !s.is_char_boundary(end) { end -= 1 }
            vec![Op::SpliceText {
                id: t,
                at: at as u32,
                removed: s[at..end].to_owned(),
                inserted: format!("i{}", a % 10),
            }]
        }
        4 => {
            let removable: Vec<NodeId> =
                elements.iter().chain(texts.iter()).copied().filter(|&n| n != root).collect();
            let Some(target) = pick(&removable, a) else { return vec![] };
            post_order(dom, target).into_iter().map(|id| remove_op(dom, id)).collect()
        }
        _ => {
            let movable: Vec<NodeId> =
                elements.iter().chain(texts.iter()).copied().filter(|&n| n != root).collect();
            let Some(node) = pick(&movable, a) else { return vec![] };
            let Some(parent) = pick(&elements, b) else { return vec![] };
            if dom.is_self_or_ancestor(node, parent) { return vec![] }
            let siblings: Vec<NodeId> =
                dom.children(parent).into_iter().filter(|&c| c != node).collect();
            vec![Op::MoveNode {
                id: node,
                from: current_anchor(dom, node),
                to: Anchor { parent, prev: pick(&siblings, a ^ b) },
            }]
        }
    }
}

// ------------------------------------------------------------- persistence

fn head_state(repo: &Repo) -> Option<HeadState> {
    let head = repo.history.head();
    HeadState::of(
        head.branch.as_deref(),
        head.commit.map(|c| c.pack()),
        head.branch.as_deref().and_then(|b| repo.history.ref_target(b)).map(|c| c.pack()),
    )
}

/// Flush everything not yet persisted (full-history sweep — commits only ever
/// accumulate, so ancestors always land with or before their descendants).
fn build_batch(repo: &Repo, persisted: &HashSet<u64>, with_snapshot: bool) -> PersistBatch {
    let mut ids: Vec<NodeId> =
        repo.history.commit_ids().filter(|c| !persisted.contains(&c.pack())).collect();
    ids.sort_by(|a, b| a.lamport_cmp(*b));
    let commits =
        ids.iter().map(|c| CommitRecord::from_commit(repo.history.commit(*c).unwrap())).collect();
    let snapshot = match (with_snapshot, repo.history.head().commit) {
        (true, Some(at)) => {
            Some(SnapshotRecord { commit: at.pack(), state: encode_snapshot(&repo.dom) })
        }
        _ => None,
    };
    PersistBatch {
        document_origin: None,
        commits,
        ref_updates: repo
            .history
            .refs()
            .map(|(n, _, c)| RefUpdate { name: n.to_owned(), kind: 0, commit: Some(c.pack()) })
            .collect(),
        head: head_state(repo),
        snapshot,
    }
}

// ------------------------------------------------------------------ the run

fuzz_target!(|actions: Vec<Act>| {
    if actions.len() > 48 {
        return;
    }
    let dir = tempfile::tempdir().expect("tempdir");
    let path = dir.path().join("doc.xsvgstore");
    let mut store = Some(LogStore::open(&path).expect("open"));
    let mut repo = Repo::with_snapshot_cadence(1, 5);
    let mut recorded: Vec<NodeId> = Vec::new();
    let mut persisted: HashSet<u64> = HashSet::new();

    for act in &actions {
        match act {
            Act::Edit { kind, a, b } => {
                let (kind, a, b) = (*kind, *a, *b);
                let id = repo.commit_with("e", Origin::User, None, move |dom, clock| {
                    edit_ops(dom, clock, kind, a, b)
                });
                recorded.push(id);
            }
            Act::Undo => {
                repo.undo().expect("undo fidelity");
            }
            Act::Redo => {
                repo.redo().expect("redo fidelity");
            }
            Act::Branch(i) => {
                repo.branch(&format!("b{}", i % 4));
            }
            Act::CheckoutBranch(i) => {
                let _ = repo.checkout_branch(&format!("b{}", i % 4)).expect("branch fidelity");
            }
            Act::CheckoutRecorded(i) => {
                if !recorded.is_empty() {
                    let c = recorded[*i as usize % recorded.len()];
                    repo.checkout(c, None).expect("checkout fidelity");
                }
            }
            Act::Persist { with_snapshot } => {
                let batch = build_batch(&repo, &persisted, *with_snapshot);
                if !batch.is_empty() {
                    store.as_mut().unwrap().append_batch(&batch).expect("append");
                    for c in &batch.commits {
                        persisted.insert(c.id);
                    }
                }
            }
            Act::Reopen => {
                // Publish on the way out half the time, so both the pending-log
                // path and the segment path are exercised across reopens.
                if recorded.len() % 2 == 0 {
                    store.as_mut().unwrap().publish().expect("publish");
                }
                drop(store.take());
                store = Some(LogStore::open(&path).expect("reopen"));
            }
            Act::ExportReimport => {
                let ser = xsvg_dom::serialize(&repo.dom, xsvg_dom::WhitespaceMode::Verbatim);
                let (again, _) =
                    xsvg_edit::import_xml(&ser.text, &mut xsvg_edit::SiteClock::new(9))
                        .expect("export must reimport");
                assert_eq!(
                    repo.dom.content_hash(false),
                    again.content_hash(false),
                    "export/import is a clean interchange boundary"
                );
            }
        }
    }

    // ---- recovery: EVERY persisted version must come back, SHA-1-verified ----
    let mut store = store.unwrap();
    let records = store.commits_above(&Frontier::new()).expect("sweep");
    assert_eq!(records.len(), persisted.len(), "no persisted commit may vanish");
    let by_id: HashMap<u64, &CommitRecord> = records.iter().map(|r| (r.id, r)).collect();
    for rec in &records {
        let mut chain = Vec::new();
        let mut cur = Some(rec.id);
        while let Some(id) = cur {
            let r = by_id.get(&id).expect("ancestry fully persisted");
            chain.push(*r);
            cur = r.parent;
        }
        chain.reverse();
        let mut dom = Dom::new();
        for r in &chain {
            apply_all(&mut dom, &r.to_commit().expect("ops decode").ops);
        }
        assert_eq!(
            dom.content_hash(true),
            rec.state_hash.expect("pin recorded"),
            "commit {} must reproduce its SHA-1 from the store",
            rec.id
        );
    }

    // ---- load(): the persisted head materializes exactly (snapshot path too) ----
    let loaded = store.load().expect("load");
    let head_commit = match &loaded.head {
        Some(HeadState::Detached(c)) => Some(*c),
        Some(HeadState::Ref(name)) => {
            loaded.refs.iter().find(|r| &r.name == name).and_then(|r| r.commit)
        }
        Some(HeadState::RefAt { commit, .. }) => *commit,
        None => None,
    };
    if let Some(hc) = head_commit.filter(|c| persisted.contains(c)) {
        let mut dom = match &loaded.snapshot {
            Some(s) => decode_snapshot(&s.state).expect("snapshot decodes"),
            None => Dom::new(),
        };
        // loaded.commits may extend ABOVE an undone head (the redo tail loads
        // with the doc) — materialize the head state by stopping at it.
        if loaded.snapshot.as_ref().map(|s| s.commit) != Some(hc) {
            for c in &loaded.commits {
                apply_all(&mut dom, &c.to_commit().expect("decode").ops);
                if c.id == hc {
                    break;
                }
            }
        }
        assert_eq!(
            dom.content_hash(true),
            by_id[&hc].state_hash.expect("pin"),
            "load() must materialize the persisted head exactly"
        );
    }
});
