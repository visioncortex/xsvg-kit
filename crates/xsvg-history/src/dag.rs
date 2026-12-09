//! The commit DAG, refs, HEAD, undo groups, replay planning — `docs/History.md`.

use std::collections::{BTreeMap, HashMap};

use serde::{Deserialize, Serialize};
use xsvg_dom::NodeId;
use xsvg_edit::Op;
pub use xsvg_edit::Origin;

pub type CommitId = NodeId;

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct CommitMeta {
    pub label: String,
    pub origin: Origin,
    /// Consecutive commits on the same line sharing a non-null key form one
    /// undo group (`docs/History.md` §1).
    pub coalesce_key: Option<u64>,
    pub created_at_ms: i64,
}

#[derive(Clone, Debug)]
pub struct Commit {
    pub id: CommitId,
    /// First parent — the timeline pointer. `None` only for the root commit.
    pub parent: Option<CommitId>,
    /// Additional parents; empty until merge ships (`docs/Format.md` §4).
    pub extra_parents: Vec<CommitId>,
    pub meta: CommitMeta,
    pub ops: Vec<Op>,
    /// Content hash of the document state this commit produced (ids included) —
    /// the fidelity pin every checkout verifies against (`docs/Format.md` §4.1).
    pub state_hash: Option<xsvg_dom::ContentHash>,
}

#[derive(Clone, PartialEq, Eq, Debug)]
pub enum RefKind {
    Branch,
    Tag,
}

/// Where the user is: a position, plus the branch it is on (if any).
/// `commit == None` means the empty pre-root state.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct Head {
    pub branch: Option<String>,
    pub commit: Option<CommitId>,
}

/// A checkout plan: inverse-apply `backward` (each commit's ops reversed and
/// inverted), then forward-apply `forward`, in the given order.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ReplayPlan {
    pub backward: Vec<CommitId>,
    pub forward: Vec<CommitId>,
}

impl ReplayPlan {
    pub fn is_empty(&self) -> bool {
        self.backward.is_empty() && self.forward.is_empty()
    }

    pub fn cost(&self) -> usize {
        self.backward.len() + self.forward.len()
    }
}

pub struct History {
    commits: HashMap<CommitId, Commit>,
    refs: BTreeMap<String, (RefKind, CommitId)>,
    head: Head,
    /// Monotone counter for auto/<n> fork-preservation names.
    auto_counter: u32,
}

impl Default for History {
    fn default() -> Self {
        Self::new()
    }
}

impl History {
    /// A fresh history: `main` exists but points nowhere until the first commit
    /// (`docs/Format.md` §5: `main` is created at document creation).
    pub fn new() -> Self {
        Self {
            commits: HashMap::new(),
            refs: BTreeMap::new(),
            head: Head {
                branch: Some("main".into()),
                commit: None,
            },
            auto_counter: 0,
        }
    }

    /// Reconstruct a history from persisted parts (`docs/History.md` §5 — the
    /// DocLoader glue): arbitrary DAG shape, no append invariants. `auto/<n>`
    /// numbering resumes past any persisted auto refs.
    pub fn from_parts(
        commits: Vec<Commit>,
        refs: Vec<(String, RefKind, CommitId)>,
        head: Head,
    ) -> Self {
        let auto_counter = refs
            .iter()
            .filter_map(|(n, _, _)| n.strip_prefix("auto/")?.parse::<u32>().ok())
            .map(|n| n + 1)
            .max()
            .unwrap_or(0);
        Self {
            commits: commits.into_iter().map(|c| (c.id, c)).collect(),
            refs: refs.into_iter().map(|(n, k, c)| (n, (k, c))).collect(),
            head,
            auto_counter,
        }
    }

    // ------------------------------------------------------------------ reads

    pub fn head(&self) -> &Head {
        &self.head
    }

    pub fn commit(&self, id: CommitId) -> Option<&Commit> {
        self.commits.get(&id)
    }

    pub fn commit_count(&self) -> usize {
        self.commits.len()
    }

    /// All commit ids, unordered (persistence sweeps; sort by Lamport if order
    /// matters).
    pub fn commit_ids(&self) -> impl Iterator<Item = CommitId> + '_ {
        self.commits.keys().copied()
    }

    pub fn ref_target(&self, name: &str) -> Option<CommitId> {
        self.refs.get(name).map(|(_, c)| *c)
    }

    pub fn refs(&self) -> impl Iterator<Item = (&str, &RefKind, CommitId)> {
        self.refs.iter().map(|(n, (k, c))| (n.as_str(), k, *c))
    }

    /// First-parent walk from `from` (inclusive) back to the root.
    pub fn log(&self, from: CommitId) -> Vec<CommitId> {
        let mut out = Vec::new();
        let mut cur = Some(from);
        while let Some(c) = cur {
            out.push(c);
            cur = self.commits.get(&c).and_then(|c| c.parent);
        }
        out
    }

    /// The undo group ending at `tip`: `tip` plus preceding first-parent commits
    /// sharing its non-null coalesce key (`docs/History.md` §1). A `None` key is
    /// a group of one.
    pub fn undo_group(&self, tip: CommitId) -> Vec<CommitId> {
        let mut group = vec![tip];
        let Some(key) = self.commits[&tip].meta.coalesce_key else {
            return group;
        };
        let mut cur = self.commits[&tip].parent;
        while let Some(c) = cur {
            let commit = &self.commits[&c];
            if commit.meta.coalesce_key != Some(key) {
                break;
            }
            group.push(c);
            cur = commit.parent;
        }
        group
    }

    // ----------------------------------------------------------------- writes

    /// Append a commit at the current head position (its `parent` must equal the
    /// head commit). Handles fork-on-edit (`docs/History.md` §2.2): if head is on
    /// a branch but *behind* its tip, the old tip is preserved as `auto/<n>`
    /// before the branch ref moves. Returns the preserved ref name, if any.
    pub fn append(&mut self, commit: Commit) -> Option<String> {
        assert_eq!(commit.parent, self.head.commit, "append must extend HEAD");
        assert!(
            !self.commits.contains_key(&commit.id),
            "duplicate commit id"
        );
        let id = commit.id;
        self.commits.insert(id, commit);

        let mut preserved = None;
        match self.head.branch.clone() {
            Some(branch) => {
                let tip = self.ref_target(&branch);
                if tip != self.head.commit {
                    // mid-undo edit: preserve the abandoned tip
                    if let Some(tip) = tip {
                        let name = format!("auto/{}", self.auto_counter);
                        self.auto_counter += 1;
                        self.refs.insert(name.clone(), (RefKind::Branch, tip));
                        preserved = Some(name);
                    }
                }
                self.refs.insert(branch, (RefKind::Branch, id));
            }
            None => {
                // detached: stay detached (docs/History.md §2.3)
            }
        }
        self.head.commit = Some(id);
        preserved
    }

    /// Undo one group: move head back, return the commits to inverse-apply
    /// (in application order: newest first). `None` at the root.
    pub fn plan_undo(&mut self) -> Option<Vec<CommitId>> {
        let at = self.head.commit?;
        let group = self.undo_group(at);
        let oldest = *group.last().unwrap();
        self.head.commit = self.commits[&oldest].parent;
        Some(group)
    }

    /// Redo one group toward the current branch tip. `None` when detached, at
    /// the tip, or the tip is not a descendant of head along first parents.
    pub fn plan_redo(&mut self) -> Option<Vec<CommitId>> {
        let branch = self.head.branch.as_deref()?;
        let tip = self.ref_target(branch)?;
        if Some(tip) == self.head.commit {
            return None;
        }
        // Walk tip → head.commit collecting the chain; the redo step is the
        // oldest group in that chain.
        let mut chain = Vec::new();
        let mut cur = Some(tip);
        loop {
            match cur {
                Some(c) if Some(c) == self.head.commit => break,
                Some(c) => {
                    chain.push(c);
                    cur = self.commits[&c].parent;
                }
                None => {
                    if self.head.commit.is_some() {
                        return None; // head not on this line
                    }
                    break;
                }
            }
        }
        // Oldest-first group at the bottom of the chain.
        let oldest = *chain.last()?;
        let mut group = vec![oldest];
        if let Some(key) = self.commits[&oldest].meta.coalesce_key {
            for &c in chain.iter().rev().skip(1) {
                if self.commits[&c].meta.coalesce_key == Some(key) {
                    group.push(c);
                } else {
                    break;
                }
            }
        }
        self.head.commit = Some(*group.last().unwrap());
        Some(group) // oldest-first: forward application order
    }

    /// Plan a checkout from the current head position to `target` (a commit id).
    /// Pure first-parent tree walk: up from head to the common ancestor
    /// (backward, newest-first), then down to target (forward, oldest-first).
    /// Updates head (detaches unless `target` is some branch's tip and
    /// `keep_branch` names it).
    pub fn plan_checkout(
        &mut self,
        target: CommitId,
        keep_branch: Option<&str>,
    ) -> Option<ReplayPlan> {
        if !self.commits.contains_key(&target) {
            return None;
        }
        let plan = self.plan_between(self.head.commit, Some(target));
        self.head = Head {
            branch: keep_branch.and_then(|b| (self.ref_target(b).is_some()).then(|| b.to_owned())),
            commit: Some(target),
        };
        Some(plan)
    }

    /// The replay plan between two positions (either may be the pre-root state).
    pub fn plan_between(&self, from: Option<CommitId>, to: Option<CommitId>) -> ReplayPlan {
        // Ancestor chains (self-inclusive), pre-root state as the implicit base.
        let chain = |start: Option<CommitId>| -> Vec<CommitId> {
            let mut v = Vec::new();
            let mut cur = start;
            while let Some(c) = cur {
                v.push(c);
                cur = self.commits.get(&c).and_then(|c| c.parent);
            }
            v
        };
        let a = chain(from);
        let b = chain(to);
        // Find lowest common ancestor by set membership.
        let bset: std::collections::HashSet<CommitId> = b.iter().copied().collect();
        let mut backward = Vec::new();
        let mut lca = None;
        for &c in &a {
            if bset.contains(&c) {
                lca = Some(c);
                break;
            }
            backward.push(c);
        }
        let mut forward: Vec<CommitId> =
            b.iter().take_while(|c| Some(**c) != lca).copied().collect();
        forward.reverse(); // oldest-first
        ReplayPlan { backward, forward }
    }

    /// Create or move a branch/tag ref.
    pub fn set_ref(&mut self, name: &str, kind: RefKind, at: CommitId) -> bool {
        if !self.commits.contains_key(&at) {
            return false;
        }
        self.refs.insert(name.to_owned(), (kind, at));
        true
    }

    /// Switch head to a branch tip (like `git checkout <branch>`); returns the
    /// replay plan to get there.
    pub fn checkout_branch(&mut self, name: &str) -> Option<ReplayPlan> {
        let target = self.ref_target(name)?;
        let plan = self.plan_between(self.head.commit, Some(target));
        self.head = Head {
            branch: Some(name.to_owned()),
            commit: Some(target),
        };
        Some(plan)
    }
}
