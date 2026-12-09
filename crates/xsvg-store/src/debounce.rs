//! Group-commit debouncer — `docs/Format.md` §10.
//!
//! Pure logic, time injected: accumulate commit records between flushes. The
//! **hybrid policy**: a discrete commit (no coalesce key — a delete, a paste,
//! a drag's release-commit) makes the batch due IMMEDIATELY; coalesce-key runs
//! (per-keystroke typing commits, docs/Transactions.md §3) debounce on
//! count/time — a crash-window tail of a typing burst is a few characters,
//! a lost discrete edit is an action. The bridge/app layer owns the actual
//! timer (it must arm a wakeup at first_pending + window, not only check on
//! commit); this owns the policy so it is testable headlessly.

use crate::batch::{CommitRecord, HeadState, PersistBatch, RefUpdate, SnapshotRecord};

pub struct Debouncer {
    max_commits: usize,
    max_elapsed_ms: i64,
    pending: PersistBatch,
    first_pending_at_ms: Option<i64>,
    /// A pending commit without a coalesce key — flush now, not later.
    has_discrete: bool,
}

impl Debouncer {
    pub fn new(max_commits: usize, max_elapsed_ms: i64) -> Self {
        Self {
            max_commits,
            max_elapsed_ms,
            pending: PersistBatch::default(),
            first_pending_at_ms: None,
            has_discrete: false,
        }
    }

    pub fn push_commit(&mut self, c: CommitRecord, now_ms: i64) {
        self.first_pending_at_ms.get_or_insert(now_ms);
        if c.coalesce_key.is_none() {
            self.has_discrete = true;
        }
        self.pending.commits.push(c);
    }

    pub fn push_ref(&mut self, r: RefUpdate, now_ms: i64) {
        self.first_pending_at_ms.get_or_insert(now_ms);
        // Last write per ref name wins within a batch.
        self.pending.ref_updates.retain(|u| u.name != r.name);
        self.pending.ref_updates.push(r);
    }

    pub fn set_head(&mut self, h: HeadState, now_ms: i64) {
        self.first_pending_at_ms.get_or_insert(now_ms);
        self.pending.head = Some(h);
    }

    pub fn set_snapshot(&mut self, s: SnapshotRecord, now_ms: i64) {
        self.first_pending_at_ms.get_or_insert(now_ms);
        self.pending.snapshot = Some(s);
    }

    /// Should the caller flush now? Discrete commits: immediately. Gesture
    /// frames: on count or window.
    pub fn due(&self, now_ms: i64) -> bool {
        if self.pending.is_empty() {
            return false;
        }
        if self.has_discrete {
            return true;
        }
        if self.pending.commits.len() >= self.max_commits {
            return true;
        }
        match self.first_pending_at_ms {
            Some(t0) => now_ms - t0 >= self.max_elapsed_ms,
            None => false,
        }
    }

    /// Take the pending batch (empties the debouncer).
    pub fn take(&mut self) -> PersistBatch {
        self.first_pending_at_ms = None;
        self.has_discrete = false;
        std::mem::take(&mut self.pending)
    }

    pub fn pending_commits(&self) -> usize {
        self.pending.commits.len()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn commit(id: u64, coalesce: Option<u64>) -> CommitRecord {
        CommitRecord {
            id,
            parent: None,
            extra_parents: vec![],
            label: String::new(),
            origin: 0,
            coalesce_key: coalesce,
            created_at_ms: 0,
            ops: vec![],
            state_hash: None,
        }
    }

    #[test]
    fn gesture_frames_flush_on_count_or_time() {
        let mut d = Debouncer::new(3, 100);
        d.push_commit(commit(1, Some(7)), 0);
        assert!(!d.due(50));
        assert!(d.due(100)); // time
        d.push_commit(commit(2, Some(7)), 60);
        d.push_commit(commit(3, Some(7)), 70);
        assert!(d.due(71)); // count
        let batch = d.take();
        assert_eq!(batch.commits.len(), 3);
        assert!(!d.due(1000)); // empty again
    }

    #[test]
    fn discrete_commits_are_due_immediately() {
        let mut d = Debouncer::new(100, 10_000);
        // a lone discrete edit: due the moment it lands
        d.push_commit(commit(1, None), 5);
        assert!(d.due(5), "no waiting on a delete/paste/property change");
        d.take();
        // gesture frames wait…
        d.push_commit(commit(2, Some(9)), 10);
        d.push_commit(commit(3, Some(9)), 11);
        assert!(!d.due(12));
        // …until a discrete edit joins the batch — then everything flushes now
        d.push_commit(commit(4, None), 13);
        assert!(d.due(13));
        assert_eq!(d.take().commits.len(), 3);
        // and the flag resets with take()
        d.push_commit(commit(5, Some(9)), 20);
        assert!(!d.due(21));
    }

    #[test]
    fn ref_updates_dedupe_by_name() {
        let mut d = Debouncer::new(10, 100);
        d.push_ref(
            RefUpdate {
                name: "main".into(),
                kind: 0,
                commit: Some(1),
            },
            0,
        );
        d.push_ref(
            RefUpdate {
                name: "main".into(),
                kind: 0,
                commit: Some(2),
            },
            1,
        );
        d.push_ref(
            RefUpdate {
                name: "auto/0".into(),
                kind: 0,
                commit: Some(1),
            },
            2,
        );
        let batch = d.take();
        assert_eq!(batch.ref_updates.len(), 2);
        assert_eq!(batch.ref_updates[0].commit, Some(2));
    }
}

#[cfg(test)]
mod more_tests {
    use super::*;

    #[test]
    fn head_snapshot_and_accessors_trigger_the_clock() {
        let mut d = Debouncer::new(10, 100);
        assert!(!d.due(1_000_000), "empty debouncer is never due");
        assert_eq!(d.pending_commits(), 0);
        d.set_head(HeadState::Ref("main".into()), 50);
        assert!(!d.due(100));
        assert!(d.due(150), "head-only batches age out too");
        d.set_snapshot(
            SnapshotRecord {
                commit: 1,
                state: vec![1],
            },
            60,
        );
        let batch = d.take();
        assert!(batch.head.is_some() && batch.snapshot.is_some() && batch.commits.is_empty());
        assert!(!batch.is_empty());
    }
}
