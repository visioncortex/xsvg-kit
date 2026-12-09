//! What a document-open hands the core — `docs/Format.md` §10.

use serde::{Deserialize, Serialize};

use crate::batch::{CommitRecord, HeadState, RefUpdate, SnapshotRecord};

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct LoadedDoc {
    pub document_origin: Option<crate::DocumentOrigin>,
    pub schema_version: i64,
    pub epoch: i64,
    pub head: Option<HeadState>,
    pub refs: Vec<RefUpdate>,
    /// Nearest snapshot at-or-below head on its ancestry, if any.
    pub snapshot: Option<SnapshotRecord>,
    /// Commits above the snapshot on head's first-parent chain, oldest first.
    /// Deeper/branch history hydrates lazily (`docs/History.md` §5).
    pub commits: Vec<CommitRecord>,
}
