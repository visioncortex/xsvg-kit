//! `cache/refs.bin` — refs, HEAD, the site claim, and counters
//! (`docs/Store.md` §7.3).
//!
//! **Refs are private.** Branch names, tags, and the undo position never travel
//! with the shared pieces: sharing mutable names conflicts, and the commit DAG
//! is enough to rediscover structure. Losing `cache/` loses local branch names
//! and the undo position — never commits.

use std::collections::BTreeMap;
use std::path::Path;

use serde::{Deserialize, Serialize};
use xsvg_store::{HeadState, RefUpdate};

use crate::error::StoreError;
use crate::io::write_atomic;

pub const REFS_CODEC_VERSION: u8 = 1;
/// Op-vocabulary epoch this build understands (`docs/Format.md` §3.2).
pub const EPOCH: i64 = 1;

#[derive(Clone, PartialEq, Eq, Debug, Serialize, Deserialize)]
pub struct RefsFile {
    pub doc: u128,
    pub epoch: i64,
    pub head: Option<HeadState>,
    /// `RefUpdate` reused as the row type; `commit` is always `Some` here
    /// (a delete removes the row).
    pub refs: Vec<RefUpdate>,
    /// This working copy's claimed site (`docs/Store.md` §3.2).
    pub site: u32,
    /// Random per-working-copy id, published in segments so two copies that
    /// drew the same site detect the collision.
    pub install: u128,
    /// Next segment sequence number this site will publish.
    pub next_segseq: u32,
    /// Free-form application metadata — never semantic.
    pub app: BTreeMap<String, String>,
}

impl RefsFile {
    pub fn new(doc: u128, site: u32, install: u128) -> Self {
        Self {
            doc,
            epoch: EPOCH,
            head: None,
            refs: Vec::new(),
            site,
            install,
            next_segseq: 0,
            app: BTreeMap::new(),
        }
    }

    /// Apply one ref update (`None` commit deletes).
    pub fn apply_ref(&mut self, update: &RefUpdate) {
        self.refs.retain(|r| r.name != update.name);
        if update.commit.is_some() {
            self.refs.push(update.clone());
        }
    }

    pub fn commit_of(&self, name: &str) -> Option<u64> {
        self.refs
            .iter()
            .find(|r| r.name == name)
            .and_then(|r| r.commit)
    }

    pub fn encode(&self) -> Vec<u8> {
        let out = vec![REFS_CODEC_VERSION];
        postcard::to_extend(self, out).expect("postcard encode of RefsFile cannot fail")
    }

    pub fn decode(bytes: &[u8]) -> Result<Self, StoreError> {
        let (&version, rest) = bytes
            .split_first()
            .ok_or_else(|| StoreError::Corrupt("empty refs".into()))?;
        if version > REFS_CODEC_VERSION {
            return Err(StoreError::FutureCodec {
                kind: "refs",
                version,
            });
        }
        if version != REFS_CODEC_VERSION {
            return Err(StoreError::Corrupt(format!(
                "unknown refs codec version {version}"
            )));
        }
        let refs: RefsFile =
            postcard::from_bytes(rest).map_err(|_| StoreError::Corrupt("malformed refs".into()))?;
        if refs.epoch > EPOCH {
            return Err(StoreError::FutureEpoch(refs.epoch));
        }
        Ok(refs)
    }

    /// Durable write: temp + rename, so a crash never leaves a half-written
    /// refs file (`docs/Store.md` §4.2 discipline, applied to private state).
    pub fn save(&self, path: &Path) -> Result<(), StoreError> {
        write_atomic(path, &self.encode())
    }

    pub fn load(path: &Path) -> Result<Option<Self>, StoreError> {
        match std::fs::read(path) {
            Ok(bytes) => Self::decode(&bytes).map(Some),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
            Err(e) => Err(e.into()),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn round_trips_through_disk() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("refs.bin");
        assert_eq!(
            RefsFile::load(&path).unwrap(),
            None,
            "absent is not an error"
        );

        let mut refs = RefsFile::new(7, 3, 9);
        refs.apply_ref(&RefUpdate {
            name: "main".into(),
            kind: 0,
            commit: Some(42),
        });
        refs.head = Some(HeadState::RefAt {
            name: "main".into(),
            commit: Some(41),
        });
        refs.save(&path).unwrap();

        assert_eq!(RefsFile::load(&path).unwrap().unwrap(), refs);
    }

    #[test]
    fn apply_ref_replaces_and_deletes() {
        let mut refs = RefsFile::new(1, 1, 1);
        refs.apply_ref(&RefUpdate {
            name: "main".into(),
            kind: 0,
            commit: Some(1),
        });
        refs.apply_ref(&RefUpdate {
            name: "main".into(),
            kind: 0,
            commit: Some(2),
        });
        assert_eq!(refs.refs.len(), 1);
        assert_eq!(refs.commit_of("main"), Some(2));
        refs.apply_ref(&RefUpdate {
            name: "main".into(),
            kind: 0,
            commit: None,
        });
        assert!(refs.refs.is_empty());
        assert_eq!(refs.commit_of("main"), None);
    }

    #[test]
    fn refuses_the_future_and_fails_typed_on_junk() {
        assert!(matches!(RefsFile::decode(&[]), Err(StoreError::Corrupt(_))));
        assert!(matches!(
            RefsFile::decode(&[REFS_CODEC_VERSION + 1, 0]),
            Err(StoreError::FutureCodec { kind: "refs", .. })
        ));
        let mut future = RefsFile::new(1, 1, 1);
        future.epoch = EPOCH + 1;
        assert!(matches!(
            RefsFile::decode(&future.encode()),
            Err(StoreError::FutureEpoch(_))
        ));
    }
}
