//! `Repo` — the integration point tying `Dom` + `History` + `SiteClock`.
//!
//! Executes replay plans against the document, owns the in-memory snapshot
//! policy, and **verifies every arrival**: each commit records the content
//! hash of the state it produced, and undo/redo/checkout re-derive and compare
//! it (`docs/History.md` §3, `docs/Format.md` §4.1) — git-checkout-grade
//! fidelity, not hope. [`Repo::transact`] is THE user edit path (validated
//! `Txn` builder + commit + ChangeSet notification); `commit_with` is the
//! low-level raw-op path for harnesses.

use xsvg_dom::{hex, ContentHash, Dom, NodeId};
use xsvg_edit::{apply_all, apply_inverse, ChangeSet, EditError, Op, SiteClock, Txn, TxnMeta};

use crate::dag::{Commit, CommitId, CommitMeta, History, Origin, RefKind, ReplayPlan};

/// Commit + replay notifications — the render layer's feed
/// (`docs/Transactions.md` §4: events fire on commit and on replay only).
pub trait DocObserver {
    fn on_change(&mut self, cs: &ChangeSet);
}

impl<F: FnMut(&ChangeSet)> DocObserver for F {
    fn on_change(&mut self, cs: &ChangeSet) {
        self(cs)
    }
}

/// The materialized state after a travel did not match the hash recorded when
/// the commit was made. This is a bug or corruption — never ignorable.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FidelityError {
    pub at: CommitId,
    pub expected: String,
    pub got: String,
}

impl core::fmt::Display for FidelityError {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        write!(
            f,
            "fidelity violation at commit {:?}: expected state {} got {}",
            self.at, self.expected, self.got
        )
    }
}

impl std::error::Error for FidelityError {}

pub struct Repo {
    pub dom: Dom,
    pub history: History,
    pub clock: SiteClock,
    snapshots: Vec<(CommitId, Dom)>,
    snapshot_every_ops: usize,
    ops_since_snapshot: usize,
    observers: Vec<Box<dyn DocObserver>>,
}

impl Repo {
    pub fn new(site: u32) -> Self {
        Self::with_snapshot_cadence(site, 500)
    }

    pub fn with_snapshot_cadence(site: u32, snapshot_every_ops: usize) -> Self {
        Self {
            dom: Dom::new(),
            history: History::new(),
            clock: SiteClock::new(site),
            snapshots: Vec::new(),
            snapshot_every_ops,
            ops_since_snapshot: 0,
            observers: Vec::new(),
        }
    }

    /// Reconstruct a repo from persisted parts: build the DAG, materialize the
    /// head state (forward replay of its first-parent chain), verify the SHA-1
    /// pin, and Lamport-bump the clock past everything observed
    /// (`docs/Format.md` §2, `docs/History.md` §5).
    pub fn load(
        site: u32,
        commits: Vec<Commit>,
        refs: Vec<(String, crate::dag::RefKind, CommitId)>,
        head: crate::dag::Head,
    ) -> Result<Self, FidelityError> {
        let mut clock = SiteClock::new(site);
        for c in &commits {
            clock.observe(c.id);
            for op in &c.ops {
                clock.observe(op.target());
            }
        }
        let history = History::from_parts(commits, refs, head);
        let mut dom = Dom::new();
        if let Some(at) = history.head().commit {
            let mut chain = history.log(at);
            chain.reverse();
            for c in chain {
                apply_all(&mut dom, &history.commit(c).unwrap().ops);
            }
        }
        let repo = Self {
            dom,
            history,
            clock,
            snapshots: Vec::new(),
            snapshot_every_ops: 500,
            ops_since_snapshot: 0,
            observers: Vec::new(),
        };
        repo.verify_position()?;
        Ok(repo)
    }

    pub fn observe(&mut self, observer: impl DocObserver + 'static) {
        self.observers.push(Box::new(observer));
    }

    fn notify(&mut self, cs: &ChangeSet) {
        if cs.is_empty() {
            return;
        }
        for o in &mut self.observers {
            o.on_change(cs);
        }
    }

    /// THE user edit path (`docs/Transactions.md`): run `f` as a validated
    /// transaction (eager apply, rollback on error), commit it with the SHA-1
    /// fidelity pin, and notify observers with the net ChangeSet. An empty
    /// transaction (no effective ops) commits nothing and returns `None`.
    pub fn transact<R>(
        &mut self,
        meta: TxnMeta,
        f: impl FnOnce(&mut Txn<'_>) -> Result<R, EditError>,
    ) -> Result<(R, Option<CommitId>, ChangeSet), EditError> {
        let id = self.clock.mint(); // the commit id is the txn's first op id
        let (r, ops) = Txn::execute(&mut self.dom, &mut self.clock, f)?;
        match self.commit_applied(id, meta, ops) {
            Some((id, cs)) => Ok((r, Some(id), cs)),
            None => Ok((r, None, ChangeSet::default())),
        }
    }

    /// Mint a commit id up front — the owned-txn path (`docs/Transactions.md`
    /// §1): JS handles apply ops eagerly across several builder calls, then
    /// seal them with [`Repo::commit_applied`].
    pub fn mint_commit_id(&mut self) -> CommitId {
        self.clock.mint()
    }

    /// Seal ops that are ALREADY APPLIED to the document as one commit —
    /// the tail of every edit path. Empty ops commit nothing (`None`).
    /// The caller guarantees no history travel happened since the ops applied.
    pub fn commit_applied(
        &mut self,
        id: CommitId,
        meta: TxnMeta,
        ops: Vec<Op>,
    ) -> Option<(CommitId, ChangeSet)> {
        if ops.is_empty() {
            return None;
        }
        let n_ops = ops.len();
        let cs = ChangeSet::from_ops(&self.dom, &ops);
        let commit = Commit {
            id,
            parent: self.history.head().commit,
            extra_parents: Vec::new(),
            meta: CommitMeta {
                label: meta.label,
                origin: meta.origin,
                coalesce_key: meta.coalesce_key,
                created_at_ms: meta.at_ms,
            },
            ops,
            state_hash: Some(self.dom.content_hash(true)),
        };
        self.history.append(commit);
        self.ops_since_snapshot += n_ops;
        if self.ops_since_snapshot >= self.snapshot_every_ops {
            self.snapshots.push((id, self.dom.clone()));
            self.ops_since_snapshot = 0;
        }
        self.notify(&cs);
        Some((id, cs))
    }

    /// Commit a transaction: the commit id is minted **first** (it is the op id
    /// of the transaction's first op — `docs/Format.md` §4); `build` reads the
    /// current document and mints node ids, returning the ops to apply. The
    /// resulting state's content hash is recorded on the commit.
    pub fn commit_with(
        &mut self,
        label: &str,
        origin: Origin,
        coalesce_key: Option<u64>,
        build: impl FnOnce(&Dom, &mut SiteClock) -> Vec<Op>,
    ) -> CommitId {
        let id = self.clock.mint();
        let ops = build(&self.dom, &mut self.clock);
        apply_all(&mut self.dom, &ops);
        let n_ops = ops.len();
        let commit = Commit {
            id,
            parent: self.history.head().commit,
            extra_parents: Vec::new(),
            meta: CommitMeta {
                label: label.to_owned(),
                origin,
                coalesce_key,
                created_at_ms: 0, // timestamps are supplied by the app layer (M3+)
            },
            ops,
            state_hash: Some(self.dom.content_hash(true)),
        };
        self.history.append(commit);
        self.ops_since_snapshot += n_ops;
        if self.ops_since_snapshot >= self.snapshot_every_ops {
            self.snapshots.push((id, self.dom.clone()));
            self.ops_since_snapshot = 0;
        }
        id
    }

    /// Undo one group; verifies the arrived-at state against its commit's
    /// recorded hash. Returns the undone commit ids (newest-first), `None` at
    /// the root.
    pub fn undo(&mut self) -> Result<Option<Vec<CommitId>>, FidelityError> {
        let Some(group) = self.history.plan_undo() else {
            return Ok(None);
        };
        let mut effective = Vec::new();
        for &c in &group {
            let ops = self.history.commit(c).unwrap().ops.clone();
            effective.extend(ops.iter().rev().map(|o| o.invert()));
            apply_inverse(&mut self.dom, &ops);
        }
        self.verify_position()?;
        let cs = ChangeSet::from_ops(&self.dom, &effective);
        self.notify(&cs);
        Ok(Some(group))
    }

    /// Redo one group toward the current branch tip; verifies on arrival.
    pub fn redo(&mut self) -> Result<Option<Vec<CommitId>>, FidelityError> {
        let Some(group) = self.history.plan_redo() else {
            return Ok(None);
        };
        let mut effective = Vec::new();
        for &c in &group {
            let ops = self.history.commit(c).unwrap().ops.clone();
            effective.extend(ops.iter().cloned());
            apply_all(&mut self.dom, &ops);
        }
        self.verify_position()?;
        let cs = ChangeSet::from_ops(&self.dom, &effective);
        self.notify(&cs);
        Ok(Some(group))
    }

    /// Checkout an arbitrary commit — the git-checkout guarantee: picks the
    /// cheaper path (inverse walk vs nearest snapshot + forward replay), then
    /// **proves** the materialized state matches the hash recorded when the
    /// commit was made. Detaches head unless `keep_branch` names a branch.
    /// Returns `Ok(false)` for an unknown commit.
    pub fn checkout(
        &mut self,
        target: CommitId,
        keep_branch: Option<&str>,
    ) -> Result<bool, FidelityError> {
        let Some(walk_plan) = self.history.plan_checkout(target, keep_branch) else {
            return Ok(false);
        };
        // Nearest snapshot on target's ancestry.
        let snapshot = self
            .snapshots
            .iter()
            .rev()
            .filter_map(|(sc, dom)| {
                let fwd = self.history.plan_between(Some(*sc), Some(target));
                fwd.backward
                    .is_empty()
                    .then_some((fwd.forward.len(), *sc, dom))
            })
            .min_by_key(|(cost, _, _)| *cost);

        let effective = match snapshot {
            Some((snap_cost, snap_commit, snap_dom)) if snap_cost < walk_plan.cost() => {
                self.dom = snap_dom.clone();
                xsvg_dom::touch(); // a whole Dom swapped in: no raw mutator ran
                let fwd = self.history.plan_between(Some(snap_commit), Some(target));
                self.execute(&fwd);
                // Snapshot restore replaces wholesale — the delta the renderer
                // needs is the walk plan's, computed against the SAME arrival
                // state (both paths land on `target` byte-identically).
                self.effective_ops(&walk_plan)
            }
            _ => {
                let eff = self.effective_ops(&walk_plan);
                self.execute(&walk_plan);
                eff
            }
        };
        self.verify_position()?;
        let cs = ChangeSet::from_ops(&self.dom, &effective);
        self.notify(&cs);
        Ok(true)
    }

    pub fn checkout_branch(&mut self, name: &str) -> Result<bool, FidelityError> {
        let Some(plan) = self.history.checkout_branch(name) else {
            return Ok(false);
        };
        let effective = self.effective_ops(&plan);
        self.execute(&plan);
        self.verify_position()?;
        let cs = ChangeSet::from_ops(&self.dom, &effective);
        self.notify(&cs);
        Ok(true)
    }

    /// The op stream a plan applies, in application order (backward commits
    /// inverted+reversed, then forward commits verbatim).
    fn effective_ops(&self, plan: &ReplayPlan) -> Vec<Op> {
        let mut out = Vec::new();
        for &c in &plan.backward {
            let ops = &self.history.commit(c).unwrap().ops;
            out.extend(ops.iter().rev().map(|o| o.invert()));
        }
        for &c in &plan.forward {
            out.extend(self.history.commit(c).unwrap().ops.iter().cloned());
        }
        out
    }

    /// Create a branch at the current head position.
    pub fn branch(&mut self, name: &str) -> bool {
        match self.history.head().commit {
            Some(c) => self.history.set_ref(name, RefKind::Branch, c),
            None => false,
        }
    }

    /// Verify the current document against the hash recorded at the head
    /// commit. Also usable as an integrity probe at any time.
    pub fn verify_position(&self) -> Result<(), FidelityError> {
        let Some(at) = self.history.head().commit else {
            return Ok(());
        };
        let Some(expected) = self.history.commit(at).and_then(|c| c.state_hash) else {
            return Ok(()); // legacy/foreign commit without a recorded hash
        };
        let got: ContentHash = self.dom.content_hash(true);
        if got != expected {
            return Err(FidelityError {
                at,
                expected: hex(&expected),
                got: hex(&got),
            });
        }
        Ok(())
    }

    fn execute(&mut self, plan: &ReplayPlan) {
        for &c in &plan.backward {
            let ops = self.history.commit(c).unwrap().ops.clone();
            apply_inverse(&mut self.dom, &ops);
        }
        for &c in &plan.forward {
            let ops = self.history.commit(c).unwrap().ops.clone();
            apply_all(&mut self.dom, &ops);
        }
    }

    pub fn head_commit(&self) -> Option<NodeId> {
        self.history.head().commit
    }
}
