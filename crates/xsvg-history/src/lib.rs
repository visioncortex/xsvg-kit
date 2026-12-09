//! In-memory commit DAG, refs, undo groups, replay planning.
//!
//! Normative design: `docs/History.md` (semantics) and `docs/Format.md` §4–§6
//! (what persists). This crate is sans-I/O: the on-disk store follows it.

mod dag;
mod repo;

pub use dag::{Commit, CommitMeta, Head, History, Origin, RefKind, ReplayPlan};
pub use repo::{DocObserver, FidelityError, Repo};
