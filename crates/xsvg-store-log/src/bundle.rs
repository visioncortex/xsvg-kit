//! A bundle: one root document plus the islands it may link, in one
//! `.xsvgproj` or one store directory (`docs/Islands.md` §6).
//!
//! Every member is an ordinary [`LogStore`] — own pieces, own private
//! working set, own site clock — so publish, union, compaction and salvage
//! need no new rules. The bundle adds only the container shape (`docs/<id>/`),
//! bundle-level assets, and the reachability answer that generalizes asset
//! liveness to linked documents.

use std::cell::RefCell;
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::rc::Rc;

use crate::archive::{self, read_archive, write_archive, Manifest, MANIFEST_ENTRY};
use crate::asset::AssetStore;
use crate::error::StoreError;
use crate::store::{island_entry, Durability, LogStore, PackedFile, STORE_FORMAT_VERSION};

enum Location {
    /// `<dir>/` is the root store; islands live in `<dir>/docs/<id>/`.
    Directory(PathBuf),
    /// One archive shared by every member; each island's private working set
    /// goes to `cache_root/<island id>/` like the root's.
    Packed {
        file: Rc<RefCell<PackedFile>>,
        cache_root: PathBuf,
    },
}

pub struct Bundle {
    location: Location,
    durability: Durability,
    root: LogStore,
    islands: BTreeMap<u128, LogStore>,
}

/// What the root reaches, transitively, through any attribute value in any
/// commit of any reachable member (`docs/Islands.md` §6).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Reach {
    pub assets: BTreeSet<[u8; 32]>,
    pub islands: BTreeSet<u128>,
    /// Islands referenced from a reachable member but absent from the bundle
    /// — a link that renders as upstream's "not resolved" marker.
    pub missing: BTreeSet<u128>,
}

impl Bundle {
    /// Open or create the exploded bundle at `dir`: the root store at `dir`
    /// itself, islands discovered under `dir/docs/<id>/`.
    pub fn open(dir: &Path) -> Result<Self, StoreError> {
        Self::open_durable(dir, Durability::Normal)
    }

    pub fn open_durable(dir: &Path, durability: Durability) -> Result<Self, StoreError> {
        let root = LogStore::open_durable(dir, durability)?;
        let mut islands = BTreeMap::new();
        if let Ok(read) = std::fs::read_dir(dir.join(archive::DOCS_PREFIX)) {
            for entry in read.flatten() {
                let Some(id) = entry
                    .file_name()
                    .to_str()
                    .and_then(xsvg_store::parse_doc_hex)
                else {
                    continue;
                };
                if entry.path().is_dir() {
                    islands.insert(id, LogStore::open_durable(&entry.path(), durability)?);
                }
            }
        }
        Ok(Self {
            location: Location::Directory(dir.to_owned()),
            durability,
            root,
            islands,
        })
    }

    /// Open or create a packed bundle — one `.xsvgproj` — with every member's
    /// private working set under `cache_root/<id>/` (`docs/Store.md` §2.4).
    pub fn open_packed(path: &Path, cache_root: &Path) -> Result<Self, StoreError> {
        Self::open_packed_durable(path, cache_root, Durability::Normal)
    }

    pub fn open_packed_durable(
        path: &Path,
        cache_root: &Path,
        durability: Durability,
    ) -> Result<Self, StoreError> {
        let (file, _unmanifested) = PackedFile::read(path)?;
        let root = LogStore::open_in_archive(&file, "", cache_root, durability)?;
        let ids = file.borrow().island_ids();
        let mut islands = BTreeMap::new();
        for id in ids {
            let prefix = island_prefix(id);
            islands.insert(
                id,
                LogStore::open_in_archive(&file, &prefix, cache_root, durability)?,
            );
        }
        Ok(Self {
            location: Location::Packed {
                file,
                cache_root: cache_root.to_owned(),
            },
            durability,
            root,
            islands,
        })
    }

    pub fn root(&self) -> &LogStore {
        &self.root
    }
    pub fn root_mut(&mut self) -> &mut LogStore {
        &mut self.root
    }
    pub fn island(&self, id: u128) -> Option<&LogStore> {
        self.islands.get(&id)
    }
    pub fn island_mut(&mut self, id: u128) -> Option<&mut LogStore> {
        self.islands.get_mut(&id)
    }
    /// Island ids present, sorted.
    pub fn islands(&self) -> Vec<u128> {
        self.islands.keys().copied().collect()
    }
    pub fn document_id(&self) -> u128 {
        self.root.document_id()
    }

    /// Mint a new island — an empty document with its own id — and open it.
    /// The container links it with `xsvg_store::doc_ref(id)` in a `<use>`.
    pub fn create_island(&mut self) -> Result<u128, StoreError> {
        let id = crate::store::mint_doc_id();
        self.open_island(id)?;
        Ok(id)
    }

    /// Open (creating on first use) the island `id`. Used by union paths and
    /// by hosts that learn an id from a link before its pieces arrive.
    pub fn open_island(&mut self, id: u128) -> Result<&mut LogStore, StoreError> {
        if !self.islands.contains_key(&id) {
            let store = match &self.location {
                Location::Directory(dir) => {
                    let sub = dir.join(archive::DOCS_PREFIX).join(xsvg_store::doc_hex(id));
                    std::fs::create_dir_all(&sub)?;
                    LogStore::open_durable_as(&sub, id, self.durability)?
                }
                Location::Packed { file, cache_root } => LogStore::open_in_archive(
                    file,
                    &island_prefix(id),
                    cache_root,
                    self.durability,
                )?,
            };
            self.islands.insert(id, store);
        }
        Ok(self.islands.get_mut(&id).expect("just inserted"))
    }

    /// Serialize the whole bundle as one `.xsvgproj`: manifest, then the
    /// root's entries, then each island's under `docs/<id>/`. Deterministic.
    pub fn pack(&mut self, with_refs: bool) -> Result<Vec<u8>, StoreError> {
        let manifest = Manifest {
            doc: self.root.document_id(),
            store_version: STORE_FORMAT_VERSION as u32,
        };
        let mut out: Vec<archive::Entry> = vec![(MANIFEST_ENTRY.into(), manifest.encode())];
        out.extend(self.root.pack_entries(with_refs, "")?);
        for (id, island) in self.islands.iter_mut() {
            out.extend(island.pack_entries(with_refs, &island_prefix(*id))?);
        }
        Ok(write_archive(&out))
    }

    /// Union an archive into this bundle, member by member: root entries into
    /// the root (a different root document is refused by the root's own
    /// rule), `docs/<id>/…` into the island of that id — created if this
    /// bundle has never seen it. Returns how many pieces and assets were new.
    pub fn import_archive(&mut self, bytes: &[u8]) -> Result<usize, StoreError> {
        let mut root_entries: Vec<archive::Entry> = Vec::new();
        let mut per_island: BTreeMap<u128, Vec<archive::Entry>> = BTreeMap::new();
        for (name, data) in read_archive(bytes) {
            match island_entry(&name) {
                Some((id, rest)) => per_island
                    .entry(id)
                    .or_default()
                    .push((rest.to_owned(), data)),
                None => root_entries.push((name, data)),
            }
        }
        let mut added = self.root.import_archive(&write_archive(&root_entries))?;
        for (id, entries) in per_island {
            // an island archive needs no manifest to union: its id is its prefix
            added += self
                .open_island(id)?
                .import_archive(&write_archive(&entries))?;
        }
        Ok(added)
    }

    /// Everything the root reaches (`docs/Islands.md` §6): its own external
    /// references, then each reachable island's, transitively. Assets are
    /// bundle-level, so the union of every reachable member's asset set is
    /// the liveness set for the bundle's store.
    pub fn reach(&mut self) -> Result<Reach, StoreError> {
        let mut out = Reach::default();
        let mut work: Vec<u128> = Vec::new();
        let seed = self.root.referenced()?;
        out.assets.extend(seed.assets);
        work.extend(seed.docs);
        while let Some(id) = work.pop() {
            if out.islands.contains(&id) || out.missing.contains(&id) {
                continue;
            }
            let Some(island) = self.islands.get_mut(&id) else {
                out.missing.insert(id);
                continue;
            };
            out.islands.insert(id);
            let refs = island.referenced()?;
            out.assets.extend(refs.assets);
            work.extend(refs.docs);
        }
        Ok(out)
    }

    /// Islands present but reached from nowhere — candidates the app may
    /// collect. Never deleted by the kit (they are one undo away for as long
    /// as any history mentions them; and when none does, that is the app's
    /// call).
    pub fn unreachable_islands(&mut self) -> Result<Vec<u128>, StoreError> {
        let reach = self.reach()?;
        Ok(self
            .islands
            .keys()
            .copied()
            .filter(|id| !reach.islands.contains(id))
            .collect())
    }

    /// Assets held at bundle level that no reachable member mentions.
    pub fn unreferenced_assets(&mut self) -> Result<Vec<[u8; 32]>, StoreError> {
        let live = self.reach()?.assets;
        Ok(self
            .root
            .list_assets()?
            .into_iter()
            .filter(|h| !live.contains(h))
            .collect())
    }

    /// Diagnostics from every member, root first.
    pub fn quarantined(&self) -> Vec<(Option<u128>, crate::Quarantined)> {
        let mut out: Vec<_> = self
            .root
            .quarantined()
            .iter()
            .cloned()
            .map(|q| (None, q))
            .collect();
        for (id, island) in &self.islands {
            out.extend(island.quarantined().iter().cloned().map(|q| (Some(*id), q)));
        }
        out
    }
}

/// Assets are bundle-level (`docs/Islands.md` §4): every member's references
/// resolve against the root's store.
impl AssetStore for Bundle {
    fn put(&mut self, bytes: &[u8]) -> Result<[u8; 32], StoreError> {
        self.root.put_asset(bytes)
    }
    fn get(&self, hash: &[u8; 32]) -> Result<Option<Vec<u8>>, StoreError> {
        self.root.get_asset(hash)
    }
    fn has(&self, hash: &[u8; 32]) -> Result<bool, StoreError> {
        self.root.has_asset(hash)
    }
}

pub(crate) fn island_prefix(id: u128) -> String {
    format!("{}{}/", archive::DOCS_PREFIX, xsvg_store::doc_hex(id))
}
