//! `LogStore` — the durable side of the persist bridge over an append-only
//! piece set (`docs/Store.md`).
//!
//! One batch = one CRC-framed, optionally fsynced frame in `cache/pending.log`;
//! acks carry the highest durable commit id. Publishing turns the pending log
//! into an immutable, content-hash-named segment that any file transport can
//! carry, and that unions with any other copy's segments.

use std::cell::RefCell;
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::rc::Rc;

use xsvg_store::{
    CommitRecord, DocumentOrigin, HeadState, LoadedDoc, PersistBatch, SnapshotRecord,
};

use crate::archive::{self, read_archive, write_archive, Manifest, MANIFEST_ENTRY, REFS_ENTRY};
use crate::error::{Quarantined, StoreError};
use crate::frontier::{split_id, Frontier};
use crate::io::write_atomic;
use crate::name::{full_hash, hex, piece_hash, PieceName};
use crate::pending::PendingLog;
use crate::piece::{
    decode_baseline, decode_segment, encode_baseline, encode_segment, Baseline, Segment,
};
use crate::refs::{RefsFile, EPOCH};

/// This spec revision (`docs/Store.md`). Reported as `LoadedDoc.schema_version`
/// so the seam keeps one "what wrote this" integer.
pub const STORE_FORMAT_VERSION: i64 = 1;

const CACHE_DIR: &str = "cache";
const PENDING: &str = "pending.log";
const REFS: &str = "refs.bin";

/// Durability tier (`docs/Store.md` §7.2). `Normal`: acked commits survive app
/// crashes (the OS still owns the page cache). `Full` fsyncs every frame, so
/// acked commits survive power loss too — pair it with the hybrid debounce so
/// only discrete edits pay the cost.
#[derive(Copy, Clone, PartialEq, Eq, Debug, Default)]
pub enum Durability {
    #[default]
    Normal,
    Full,
}

/// Where the shared pieces live (`docs/Store.md` §2). The rest of the store is
/// written against this, so load, publish and compaction are the same code in
/// both representations.
enum Backing {
    /// A directory of loose piece files — what a workspace embeds (§2.2).
    Directory(PathBuf),
    /// One `.xsvgproj` tar (§2.1), shared by every piece set it bundles
    /// (`docs/Islands.md` §6): this store sees the entries under `prefix`
    /// (`""` for the root document, `docs/<id>/` for an island). The archive
    /// is held in memory and rewritten atomically on change: publishes happen
    /// at checkpoint cadence over KB-to-MB documents, so a rewrite is cheaper
    /// than the bookkeeping in-place tar append would need. (§2.1 permits the
    /// append; this is the simpler correct thing first.)
    Packed {
        file: Rc<RefCell<PackedFile>>,
        prefix: String,
    },
}

/// The whole packed archive, minus its manifest (regenerated on every write).
/// Entries a store does not understand — another document's pieces, a future
/// entry family, a hostile name — are **kept verbatim and never
/// materialized**: a writer must not destroy what it cannot read
/// (`docs/Store.md` §10), and an archive-borne name is inert as long as it
/// stays a map key.
pub struct PackedFile {
    path: PathBuf,
    root_doc: Option<u128>,
    entries: BTreeMap<String, Vec<u8>>,
}

impl PackedFile {
    /// Read the archive at `path` (absent = empty). The manifest's document
    /// id, if any, becomes `root_doc`.
    pub fn read(path: &Path) -> Result<(Rc<RefCell<Self>>, bool), StoreError> {
        let raw = match std::fs::read(path) {
            Ok(b) => b,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Vec::new(),
            Err(e) => return Err(e.into()),
        };
        let mut root_doc = None;
        let mut entries = BTreeMap::new();
        for (name, bytes) in read_archive(&raw) {
            if name == MANIFEST_ENTRY {
                root_doc = Some(Manifest::decode(&bytes)?.doc);
                continue;
            }
            entries.insert(name, bytes);
        }
        let had_manifest = root_doc.is_some();
        let raw_nonempty = !raw.is_empty();
        Ok((
            Rc::new(RefCell::new(Self {
                path: path.to_owned(),
                root_doc,
                entries,
            })),
            raw_nonempty && !had_manifest,
        ))
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    pub fn root_doc(&self) -> Option<u128> {
        self.root_doc
    }

    /// Island ids present in the archive (`docs/<id>/…` entries).
    pub fn island_ids(&self) -> Vec<u128> {
        let mut out: Vec<u128> = self
            .entries
            .keys()
            .filter_map(|n| n.strip_prefix(archive::DOCS_PREFIX))
            .filter_map(|rest| rest.split_once('/'))
            .filter_map(|(id, _)| {
                (id.len() == 32)
                    .then(|| u128::from_str_radix(id, 16).ok())
                    .flatten()
            })
            .collect();
        out.sort();
        out.dedup();
        out
    }

    /// Rewrite the archive atomically: manifest first, then every entry.
    fn flush(&self) -> Result<(), StoreError> {
        let manifest = Manifest {
            doc: self.root_doc.unwrap_or(0),
            store_version: STORE_FORMAT_VERSION as u32,
        };
        let mut out: Vec<archive::Entry> = vec![(MANIFEST_ENTRY.into(), manifest.encode())];
        out.extend(self.entries.iter().map(|(k, v)| (k.clone(), v.clone())));
        write_atomic(&self.path, &write_archive(&out))
    }
}

pub struct LogStore {
    backing: Backing,
    cache: PathBuf,
    refs: RefsFile,
    pending: PendingLog,
    /// Commits durable in `pending.log` but not yet published as a segment.
    pending_commits: Vec<CommitRecord>,
    durability: Durability,
    /// Pieces that failed to decode or verify — reported, never deleted.
    quarantined: Vec<Quarantined>,
}

impl LogStore {
    /// Open or create the exploded store at `dir` (`docs/Store.md` §2.2).
    pub fn open(dir: &Path) -> Result<Self, StoreError> {
        Self::open_durable(dir, Durability::Normal)
    }

    pub fn open_durable(dir: &Path, durability: Durability) -> Result<Self, StoreError> {
        Self::open_durable_with(dir, None, durability)
    }

    /// Open an exploded store whose document id is already known — an
    /// island directory the container linked before any piece existed
    /// (`docs/Islands.md` §6). Pieces present in `dir` still win.
    pub(crate) fn open_durable_as(
        dir: &Path,
        doc: u128,
        durability: Durability,
    ) -> Result<Self, StoreError> {
        Self::open_durable_with(dir, Some(doc), durability)
    }

    fn open_durable_with(
        dir: &Path,
        doc_hint: Option<u128>,
        durability: Durability,
    ) -> Result<Self, StoreError> {
        let cache = dir.join(CACHE_DIR);
        std::fs::create_dir_all(&cache)?;

        let refs_path = cache.join(REFS);
        let mut lost_refs: Option<String> = None;
        let existing = match RefsFile::load(&refs_path) {
            Ok(r) => r,
            // Written by a newer build: refuse, never guess (`docs/Store.md` §10).
            Err(e @ (StoreError::FutureCodec { .. } | StoreError::FutureEpoch(_))) => {
                return Err(e)
            }
            // Corrupt private state is *disposable* (I4): losing it costs branch
            // names and the undo position, never commits. Salvage and report.
            Err(e) => {
                lost_refs = Some(e.to_string());
                None
            }
        };
        let refs = match existing {
            Some(r) => r,
            None => {
                // A fresh (or salvaged) working copy. If pieces are already
                // present — a clone that arrived without a cache — adopt their
                // document id rather than minting a new one.
                let doc = match first_piece_doc(dir)? {
                    Some(doc) => doc,
                    None => doc_hint.unwrap_or_else(mint_doc_id),
                };
                let refs = RefsFile::new(
                    doc,
                    claim_site_avoiding(&sites_in_dir(dir))?,
                    entropy_u128(b"install"),
                );
                refs.save(&refs_path)?;
                refs
            }
        };
        if refs.epoch > EPOCH {
            return Err(StoreError::FutureEpoch(refs.epoch));
        }

        let mut store = Self {
            backing: Backing::Directory(dir.to_owned()),
            cache: cache.clone(),
            refs,
            pending: PendingLog::open(&cache.join(PENDING))?,
            pending_commits: Vec::new(),
            durability,
            quarantined: Vec::new(),
        };

        if let Some(reason) = lost_refs {
            store.report(Quarantined {
                name: REFS.into(),
                reason,
            });
        }

        // Recover the pending log and **re-fold its ref/head updates**: a crash
        // between the frame append and the refs save leaves refs.bin behind the
        // log, and the log is the durable one (`docs/Store.md` §7.2). This is
        // also what rebuilds refs after the salvage above, as far as the log
        // still reaches.
        let recovered = store.pending.recover()?;
        if recovered.lost_after_damage {
            // Acked work sat behind the damage. Say so: silence here is
            // indistinguishable from "there was never anything there".
            store.report(Quarantined {
                name: format!("{CACHE_DIR}/{PENDING}"),
                reason: format!(
                    "a damaged frame discarded {} bytes of acked commits behind it",
                    recovered.discarded
                ),
            });
        }
        let dirty = !recovered.batches.is_empty();
        for batch in recovered.batches {
            store.absorb(&batch);
        }
        if dirty {
            store.save_refs()?;
        }
        Ok(store)
    }

    /// Open a **packed** document — one `.xsvgproj` file (`docs/Store.md`
    /// §2.1). Creates it if absent.
    ///
    /// The private working set cannot live inside a file that gets mailed
    /// around, so it goes in host storage keyed by document id (§2.4):
    /// `cache_root/<doc-id>/`. A mailed document therefore never carries its
    /// author's pending edits, undo position, or site claim.
    pub fn open_packed(path: &Path, cache_root: &Path) -> Result<Self, StoreError> {
        Self::open_packed_durable(path, cache_root, Durability::Normal)
    }

    pub fn open_packed_durable(
        path: &Path,
        cache_root: &Path,
        durability: Durability,
    ) -> Result<Self, StoreError> {
        let (file, unmanifested) = PackedFile::read(path)?;
        let mut store = Self::open_in_archive(&file, "", cache_root, durability)?;
        if unmanifested {
            store.report(Quarantined {
                name: MANIFEST_ENTRY.into(),
                reason: "archive has no manifest — treated as a new document".into(),
            });
        }
        Ok(store)
    }

    /// Open the piece set under `prefix` of a shared archive (`""` = the root
    /// document, `docs/<id>/` = an island — `docs/Islands.md` §6). The root
    /// store's document id becomes the manifest's; an island's id is read
    /// from its prefix (`hint`) when it has no pieces yet.
    pub(crate) fn open_in_archive(
        file: &Rc<RefCell<PackedFile>>,
        prefix: &str,
        cache_root: &Path,
        durability: Durability,
    ) -> Result<Self, StoreError> {
        let (doc, seed, taken) = {
            let f = file.borrow();
            let mut seed = None;
            let mut taken = Vec::new();
            let mut piece_doc = None;
            for (name, bytes) in &f.entries {
                let Some(rest) = name.strip_prefix(prefix) else {
                    continue;
                };
                if rest == REFS_ENTRY {
                    seed = Some(bytes.clone());
                } else if let Some(piece) = PieceName::parse(rest) {
                    if let PieceName::Segment { site, .. } = piece {
                        taken.push(site);
                    }
                    if piece_doc.is_none() {
                        piece_doc = if piece.is_baseline() {
                            decode_baseline(bytes).ok().map(|b| b.doc)
                        } else {
                            decode_segment(bytes).ok().map(|s| s.doc)
                        };
                    }
                }
            }
            let doc = if prefix.is_empty() {
                f.root_doc
                    .or(piece_doc)
                    .unwrap_or_else(|| entropy_u128(b"doc"))
            } else {
                // an island's id IS its prefix; pieces are only a cross-check
                prefix
                    .strip_prefix(archive::DOCS_PREFIX)
                    .and_then(|r| r.strip_suffix('/'))
                    .and_then(|h| u128::from_str_radix(h, 16).ok())
                    .or(piece_doc)
                    .unwrap_or_else(|| entropy_u128(b"doc"))
            };
            (doc, seed, taken)
        };
        if prefix.is_empty() {
            file.borrow_mut().root_doc = Some(doc);
        }

        let cache = cache_root.join(format!("{doc:032x}"));
        std::fs::create_dir_all(&cache)?;
        let refs_path = cache.join(REFS);

        let mut lost_refs = None;
        let existing = match RefsFile::load(&refs_path) {
            Ok(r) => r,
            Err(e @ (StoreError::FutureCodec { .. } | StoreError::FutureEpoch(_))) => {
                return Err(e)
            }
            Err(e) => {
                lost_refs = Some(e.to_string());
                None
            }
        };
        let refs = match existing {
            Some(r) => r,
            None => {
                // No local refs: adopt the archive's advisory seed if it has
                // one, so a mailed document arrives with its branch names —
                // but local refs always win when they exist (§2.1).
                let mut refs = seed
                    .as_deref()
                    .and_then(|b| RefsFile::decode(b).ok())
                    .filter(|r| r.doc == doc)
                    .unwrap_or_else(|| RefsFile::new(doc, 0, 0));
                // A seeded copy must never inherit the sender's site or install.
                refs.site = claim_site_avoiding(&taken)?;
                refs.install = entropy_u128(b"install");
                refs.next_segseq = 0;
                refs.save(&refs_path)?;
                refs
            }
        };
        if refs.epoch > EPOCH {
            return Err(StoreError::FutureEpoch(refs.epoch));
        }

        let mut store = Self {
            backing: Backing::Packed {
                file: Rc::clone(file),
                prefix: prefix.to_owned(),
            },
            cache: cache.clone(),
            refs,
            pending: PendingLog::open(&cache.join(PENDING))?,
            pending_commits: Vec::new(),
            durability,
            quarantined: Vec::new(),
        };
        if let Some(reason) = lost_refs {
            store.report(Quarantined {
                name: REFS.into(),
                reason,
            });
        }

        let recovered = store.pending.recover()?;
        if recovered.lost_after_damage {
            store.report(Quarantined {
                name: format!("{CACHE_DIR}/{PENDING}"),
                reason: format!(
                    "a damaged frame discarded {} bytes of acked commits behind it",
                    recovered.discarded
                ),
            });
        }
        let dirty = !recovered.batches.is_empty();
        for batch in recovered.batches {
            store.absorb(&batch);
        }
        if dirty {
            store.save_refs()?;
        }
        Ok(store)
    }

    /// Optional, per-document metadata outside artwork, history and private refs.
    pub fn document_origin(&self) -> Result<Option<DocumentOrigin>, StoreError> {
        let name = origin_name(self.document_id());
        let bytes = match &self.backing {
            Backing::Directory(dir) => match std::fs::read(dir.join(name)) {
                Ok(bytes) => Some(bytes),
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => None,
                Err(e) => return Err(e.into()),
            },
            Backing::Packed { file, prefix } => file
                .borrow()
                .entries
                .get(&format!("{prefix}{name}"))
                .cloned(),
        };
        bytes.as_deref().map(decode_origin).transpose()
    }

    fn set_document_origin(&mut self, origin: &DocumentOrigin) -> Result<(), StoreError> {
        if !origin.valid() {
            return Err(StoreError::Corrupt("invalid origin filename".into()));
        }
        if let Some(old) = self.document_origin()? {
            return if old == *origin {
                Ok(())
            } else {
                Err(StoreError::Corrupt("document origin already set".into()))
            };
        }
        let name = origin_name(self.document_id());
        match &self.backing {
            Backing::Directory(dir) => create_origin(dir, &name, origin).map(|_| ()),
            Backing::Packed { file, prefix } => {
                let key = format!("{prefix}{name}");
                let bytes = serde_json::to_vec(origin).expect("serializable origin");
                let mut archive = file.borrow_mut();
                archive.entries.insert(key.clone(), bytes);
                if let Err(error) = archive.flush() {
                    archive.entries.remove(&key);
                    return Err(error);
                }
                Ok(())
            }
        }
    }

    /// Serialize this store's piece set as a `.xsvgproj` archive (§2.1) —
    /// "share as file". `with_refs` includes the advisory refs seed so branch
    /// names travel; never include it when the recipient should start clean.
    ///
    /// Deterministic: the same piece set always produces the same bytes.
    pub fn pack(&mut self, with_refs: bool) -> Result<Vec<u8>, StoreError> {
        let manifest = Manifest {
            doc: self.refs.doc,
            store_version: STORE_FORMAT_VERSION as u32,
        };
        let mut out: Vec<archive::Entry> = vec![(MANIFEST_ENTRY.into(), manifest.encode())];
        out.extend(self.pack_entries(with_refs, "")?);
        Ok(write_archive(&out))
    }

    /// This store's entries for an archive, each name under `under`: the
    /// optional refs seed, every piece, every asset. A bundle composes the
    /// root's (`under = ""`) with each island's (`under = docs/<id>/`).
    pub(crate) fn pack_entries(
        &mut self,
        with_refs: bool,
        under: &str,
    ) -> Result<Vec<archive::Entry>, StoreError> {
        let mut out: Vec<archive::Entry> = Vec::new();
        if let Some(origin) = self.document_origin()? {
            out.push((
                format!("{under}{}", origin_name(self.document_id())),
                serde_json::to_vec(&origin).expect("serializable origin"),
            ));
        }
        if with_refs {
            // The seed carries names, not identity: strip the site claim and
            // install id so a recipient cannot inherit them (§3.2).
            let mut seed = self.refs.clone();
            seed.site = 0;
            seed.install = 0;
            seed.next_segseq = 0;
            out.push((format!("{under}{REFS_ENTRY}"), seed.encode()));
        }
        for piece in self.pieces()? {
            let name = piece.to_filename();
            let bytes = self.read_piece(&piece)?;
            out.push((format!("{under}{name}"), bytes));
        }
        for hash in self.list_assets()? {
            if let Some(bytes) = self.get_asset(&hash)? {
                out.push((
                    format!("{under}{}{}", archive::ASSET_PREFIX, hex(&hash)),
                    bytes,
                ));
            }
        }
        Ok(out)
    }

    /// Union an archive's pieces into this store (§2.3): the merge path for a
    /// mailed copy of a document you already have. Returns how many pieces
    /// were new.
    ///
    /// Pieces from a different document are ignored and reported — this is a
    /// union, not an import.
    pub fn import_archive(&mut self, bytes: &[u8]) -> Result<usize, StoreError> {
        let mut added = 0;
        for (name, data) in read_archive(bytes) {
            if name == origin_name(self.document_id()) {
                match decode_origin(&data).and_then(|origin| self.set_document_origin(&origin)) {
                    Ok(()) => {}
                    Err(StoreError::Corrupt(reason)) => self.quarantine(&name, reason),
                    Err(e) => return Err(e),
                }
                continue;
            }
            // Assets union like pieces (the mailed copy brings its pictures).
            // Content-addressed: the entry is stored under its OWN hash; a
            // name that disagrees is reported, never believed.
            if let Some(claimed) = name.strip_prefix(archive::ASSET_PREFIX) {
                let hash = full_hash(&data);
                if claimed != hex(&hash) {
                    self.quarantine(&name, "asset name does not match its content".into());
                }
                if !self.has_asset(&hash)? {
                    self.put_asset(&data)?;
                    added += 1;
                }
                continue;
            }
            let Some(piece) = PieceName::parse(&name) else {
                continue;
            };
            if piece_hash(&data) != piece.hash() {
                self.quarantine(&name, "content does not match the name's hash".into());
                continue;
            }
            let doc = if piece.is_baseline() {
                decode_baseline(&data).map(|b| b.doc)
            } else {
                decode_segment(&data).map(|s| s.doc)
            };
            match doc {
                Ok(d) if d == self.refs.doc => {}
                Ok(d) => {
                    self.quarantine(&name, format!("document {d:032x}"));
                    continue;
                }
                Err(e) => {
                    self.quarantine(&name, e.to_string());
                    continue;
                }
            }
            // Immutable and content-addressed: an existing piece with this name
            // is bit-identical, so re-adding it is a no-op.
            if !self.pieces()?.contains(&piece) {
                self.write_piece(&piece, data)?;
                added += 1;
            }
        }
        Ok(added)
    }

    pub fn document_id(&self) -> u128 {
        self.refs.doc
    }

    pub fn site(&self) -> u32 {
        self.refs.site
    }

    pub fn quarantined(&self) -> &[Quarantined] {
        &self.quarantined
    }

    /// The store's location: the directory, or the `.xsvgproj` file.
    pub fn path(&self) -> PathBuf {
        match &self.backing {
            Backing::Directory(dir) => dir.clone(),
            Backing::Packed { file, .. } => file.borrow().path.clone(),
        }
    }

    /// True when this store is one packed `.xsvgproj` file rather than a
    /// directory (`docs/Store.md` §2).
    pub fn is_packed(&self) -> bool {
        matches!(self.backing, Backing::Packed { .. })
    }

    // ------------------------------------------------------------------ write

    /// Apply one persist batch durably. Returns the highest commit id in the
    /// batch (the durability ack), or `None` if it carried no commits.
    pub fn append_batch(&mut self, batch: &PersistBatch) -> Result<Option<u64>, StoreError> {
        if batch.is_empty() {
            return Ok(None);
        }
        if let Some(origin) = &batch.document_origin {
            self.set_document_origin(origin)?;
        }
        self.pending
            .append(batch, self.durability == Durability::Full)?;

        if let Some(s) = &batch.snapshot {
            // Local acceleration only — deletable at will (`docs/Store.md` §7.4).
            write_atomic(&self.snapshot_path(s.commit), &s.state)?;
        }
        let ack = self.absorb(batch);
        self.save_refs()?;
        Ok(ack)
    }

    /// Fold a batch into in-memory state. Returns the batch's ack.
    fn absorb(&mut self, batch: &PersistBatch) -> Option<u64> {
        let mut ack = None;
        for c in &batch.commits {
            ack = Some(ack.map_or(c.id, |a: u64| a.max(c.id)));
            self.pending_commits.push(c.clone());
        }
        for r in &batch.ref_updates {
            self.refs.apply_ref(r);
        }
        if let Some(head) = &batch.head {
            self.refs.head = Some(head.clone());
        }
        ack
    }

    /// Publish pending commits as immutable segments and clear the log
    /// (`docs/Store.md` §7.2). Returns the segments written — empty when
    /// everything pending was already durable on disk.
    ///
    /// Commits are grouped by **authoring** site, since a segment carries one
    /// site's contiguous stream (§4.2). That also makes re-emission (§6.3 rule
    /// 3) fall out: hand foreign commits back through [`Self::append_batch`]
    /// and they publish under their own author's site, not this copy's.
    pub fn publish(&mut self) -> Result<Vec<PieceName>, StoreError> {
        let mine = self.refs.site;
        // Index first: it tells us not just *whether* a pending commit is
        // already durable but whether the durable one is the *same* commit.
        let (durable, baseline) = self.index_inner(false)?;
        let covered = baseline.map(|b| b.frontier).unwrap_or_default();

        let mut by_site: BTreeMap<u32, Vec<CommitRecord>> = BTreeMap::new();
        let mut collisions: Vec<u64> = Vec::new();
        for c in &self.pending_commits {
            if covered.covers(c.id) {
                continue; // folded into a baseline already
            }
            match durable.get(&c.id) {
                Some(existing) if existing == c => {} // already published
                // Our local commit and a published one share an id but not
                // their content: another working copy is minting from our site
                // (`docs/Store.md` §3.2). Report rather than let one silently
                // win — and keep ours, since dropping it would be the data loss
                // the collision was only supposed to threaten.
                Some(_) => collisions.push(c.id),
                None => by_site.entry(split_id(c.id).0).or_default().push(c.clone()),
            }
        }
        let collided = !collisions.is_empty();
        let retained_ids: std::collections::BTreeSet<u64> = collisions.iter().copied().collect();
        for id in collisions {
            self.report(Quarantined {
                name: format!("{:08x}", split_id(id).0),
                reason: format!(
                    "local commit {id:016x} collides with a different published commit; \
                     the local one is retained unpublished"
                ),
            });
        }

        // A contested site must not mint further ids — check before writing.
        self.detect_site_duplication(mine)?;
        if collided && self.refs.site == mine {
            let taken = self.taken_sites()?;
            self.refs.site = claim_site_avoiding(&taken)?;
            self.refs.install = entropy_u128(b"install");
            self.refs.next_segseq = 0;
            self.save_refs()?;
        }

        let mut written = Vec::new();
        for (site, mut commits) in by_site {
            commits.sort_by_key(|c| split_id(c.id).1);
            commits.dedup_by_key(|c| c.id);

            // Never reuse a (site, segseq) already on disk: a segment is
            // immutable, and two segments sharing the pair would be the
            // signature of a duplicated working copy.
            let segseq = self.next_segseq_for(site)?;
            let segment = Segment {
                doc: self.refs.doc,
                site,
                segseq,
                install: self.refs.install,
                commits,
                meta: BTreeMap::new(),
            };
            let bytes = encode_segment(&segment);
            let name = PieceName::Segment {
                site,
                segseq,
                hash: piece_hash(&bytes),
            };
            self.write_piece(&name, bytes)?;
            if site == self.refs.site {
                self.refs.next_segseq = segseq + 1;
            }
            written.push(name);
        }

        if !written.is_empty() {
            self.save_refs()?;
        }

        // Everything pending is durable in a segment now (or already was) —
        // except commits we refused to publish because their ids are taken by
        // different published commits. Those must NOT go out with the log:
        // rewrite it to hold exactly them, so they survive reopen and stay
        // available for recovery under a re-rolled site.
        let retained: Vec<CommitRecord> = self
            .pending_commits
            .iter()
            .filter(|c| retained_ids.contains(&c.id))
            .cloned()
            .collect();
        self.pending.clear()?;
        if !retained.is_empty() {
            self.pending.append(
                &PersistBatch {
                    commits: retained.clone(),
                    ..Default::default()
                },
                true,
            )?;
        }
        self.pending_commits = retained;
        Ok(written)
    }

    /// One past the highest `segseq` on disk for `site`, never below this
    /// copy's own cursor.
    fn next_segseq_for(&self, site: u32) -> Result<u32, StoreError> {
        let mut next = if site == self.refs.site {
            self.refs.next_segseq
        } else {
            0
        };
        for piece in self.pieces()? {
            if let PieceName::Segment {
                site: s, segseq, ..
            } = piece
            {
                if s == site {
                    next = next.max(segseq + 1);
                }
            }
        }
        Ok(next)
    }

    /// Write a baseline covering `frontier` and delete the segments it fully
    /// covers (`docs/Store.md` §6.2). The caller supplies the materialized
    /// state — the store is semantically dumb and cannot replay.
    ///
    /// **Discards history by design.** Never call it implicitly.
    pub fn compact(
        &mut self,
        frontier: &Frontier,
        state: Vec<u8>,
        state_hash: [u8; 20],
    ) -> Result<PieceName, StoreError> {
        let baseline = Baseline {
            doc: self.refs.doc,
            frontier: frontier.clone(),
            state,
            state_hash,
            meta: BTreeMap::new(),
        };
        let bytes = encode_baseline(&baseline);
        let name = PieceName::Baseline {
            hash: piece_hash(&bytes),
        };
        self.write_piece(&name, bytes)?;

        // Delete segments *fully* covered. Partially covered segments stay put
        // (immutability); their covered commits die at load via the coverage
        // rule. Older baselines dominated by this one go too.
        let mut doomed = Vec::new();
        for piece in self.pieces()? {
            let Ok(bytes) = self.read_piece(&piece) else {
                continue;
            };
            match piece {
                PieceName::Segment { .. } => {
                    let Ok(seg) = decode_segment(&bytes) else {
                        continue;
                    };
                    if seg.commits.iter().all(|c| frontier.covers(c.id)) {
                        doomed.push(piece);
                    }
                }
                PieceName::Baseline { .. } if piece != name => {
                    let Ok(old) = decode_baseline(&bytes) else {
                        continue;
                    };
                    if frontier.dominates(&old.frontier) {
                        doomed.push(piece);
                    }
                }
                _ => {}
            }
        }
        for piece in doomed {
            self.remove_piece(&piece)?;
        }
        Ok(name)
    }

    // ------------------------------------------------------------------- read

    /// Document open (`docs/Store.md` §8; `docs/Format.md` §10): refs, head,
    /// the nearest usable snapshot, and the commits above it, oldest first.
    ///
    /// For an undo-position head (`RefAt`) the walk starts at the branch tip so
    /// the redo tail loads too; consumers materialize the head state by
    /// replaying up to the head position — commits above it are history, not
    /// state.
    pub fn load(&mut self) -> Result<LoadedDoc, StoreError> {
        let (index, baseline) = self.index()?;

        let by_ref = |name: &str| self.refs.commit_of(name);
        let (walk_from, head_position): (Option<u64>, Option<u64>) = match &self.refs.head {
            Some(HeadState::Detached(c)) => (Some(*c), Some(*c)),
            Some(HeadState::Ref(name)) => (by_ref(name), by_ref(name)),
            Some(HeadState::RefAt { name, commit }) => (by_ref(name), *commit),
            // No head yet: fall back to the Lamport-greatest commit so a clone
            // that arrived without a cache still opens at the tip.
            None => {
                let tip = index
                    .values()
                    .max_by_key(|c| {
                        let (site, seq) = split_id(c.id);
                        (seq, site)
                    })
                    .map(|c| c.id);
                (tip, tip)
            }
        };

        let mut chain: Vec<CommitRecord> = Vec::new();
        let mut snapshot: Option<SnapshotRecord> = None;
        let mut cursor = walk_from;
        let mut incomplete: Option<u64> = None;
        let mut at_or_below_head = head_position == walk_from;
        while let Some(id) = cursor {
            at_or_below_head = at_or_below_head || Some(id) == head_position;

            // A baseline has already folded this commit in: its state is the
            // starting point and the walk stops here.
            if let Some(base) = &baseline {
                if base.frontier.covers(id) {
                    snapshot = Some(SnapshotRecord {
                        commit: id,
                        state: base.state.clone(),
                    });
                    break;
                }
            }
            if at_or_below_head {
                if let Some(state) = self.read_snapshot(id)? {
                    snapshot = Some(SnapshotRecord { commit: id, state });
                    break;
                }
            }
            // A commit the refs still name but no readable piece supplies —
            // quarantined, never delivered, or compacted away by another copy.
            // Salvage: stop here and open to the best loadable state rather
            // than refusing the whole document (`docs/Store.md` §11).
            let Some(row) = index.get(&id) else {
                incomplete = Some(id);
                break;
            };
            cursor = row.parent;
            chain.push(row.clone());
        }
        chain.reverse(); // oldest first

        if let Some(id) = incomplete {
            // Loud, because the document will look truncated: the reachable
            // suffix replays onto whatever base survived, and total apply
            // (`docs/Format.md` §9.2) degrades ops whose targets are missing.
            self.report(Quarantined {
                name: format!("commit {id:016x}"),
                reason: "history is incomplete — this commit is not available in any \
                         readable piece; the document opened to the best loadable state"
                    .into(),
            });
        }

        Ok(LoadedDoc {
            document_origin: self.document_origin()?,
            schema_version: STORE_FORMAT_VERSION,
            epoch: self.refs.epoch,
            head: self.refs.head.clone(),
            refs: self.refs.refs.clone(),
            snapshot,
            commits: chain,
        })
    }

    /// All commits not covered by `frontier`, in canonical Lamport order —
    /// the publish/backup/re-emission primitive (`docs/Store.md` §5).
    pub fn commits_above(&mut self, frontier: &Frontier) -> Result<Vec<CommitRecord>, StoreError> {
        let (index, _) = self.index()?;
        let mut out: Vec<CommitRecord> = index
            .into_values()
            .filter(|c| !frontier.covers(c.id))
            .collect();
        out.sort_by_key(|c| {
            let (site, seq) = split_id(c.id);
            (seq, site)
        });
        Ok(out)
    }

    /// The winning baseline's recorded state hash, when a load started from a
    /// baseline rather than a local snapshot (`docs/Store.md` §6.1).
    ///
    /// The store cannot check it itself — verifying means hashing a
    /// materialized DOM, and the store is semantically dumb. The consumer that
    /// decodes the snapshot MUST compare against this and raise the usual
    /// `FidelityError` on mismatch (`docs/Format.md` §4.1), exactly as it does
    /// for a commit's own pin.
    pub fn baseline_fidelity_pin(&mut self) -> Result<Option<[u8; 20]>, StoreError> {
        Ok(self.index()?.1.map(|b| b.state_hash))
    }

    /// The frontier of everything currently known — pieces on disk plus the
    /// pending log.
    pub fn frontier(&mut self) -> Result<Frontier, StoreError> {
        let (index, baseline) = self.index()?;
        let mut f = baseline.map(|b| b.frontier).unwrap_or_default();
        for id in index.keys() {
            f.observe(*id);
        }
        Ok(f)
    }

    // ---------------------------------------------------------------- interns

    /// Union every piece into `id → commit`, plus the winning baseline.
    ///
    /// Order-independent and idempotent by construction: pieces are immutable,
    /// commits dedupe by id, and the baseline winner is chosen deterministically
    /// (`docs/Store.md` §6.3, §8).
    fn index(&mut self) -> Result<(BTreeMap<u64, CommitRecord>, Option<Baseline>), StoreError> {
        self.index_inner(true)
    }

    /// `include_pending = false` yields only what is durable in shared pieces —
    /// the view `publish` needs to tell "already written" from "not yet".
    fn index_inner(
        &mut self,
        include_pending: bool,
    ) -> Result<(BTreeMap<u64, CommitRecord>, Option<Baseline>), StoreError> {
        let mut segments: Vec<Segment> = Vec::new();
        let mut baselines: Vec<(Baseline, [u8; 32])> = Vec::new();

        for piece in self.pieces()? {
            let name = piece.to_filename();
            let bytes = match self.read_piece(&piece) {
                Ok(b) => b,
                Err(e) => {
                    self.quarantine(&name, format!("unreadable: {e}"));
                    continue;
                }
            };
            if piece_hash(&bytes) != piece.hash() {
                self.quarantine(&name, "content does not match the name's hash".into());
                continue;
            }
            if piece.is_baseline() {
                match decode_baseline(&bytes) {
                    Ok(b) if b.doc == self.refs.doc => baselines.push((b, full_hash(&bytes))),
                    Ok(b) => self.quarantine(&name, format!("document {:032x}", b.doc)),
                    Err(e) => self.quarantine(&name, e.to_string()),
                }
            } else {
                match decode_segment(&bytes) {
                    Ok(s) if s.doc == self.refs.doc => segments.push(s),
                    Ok(s) => self.quarantine(&name, format!("document {:032x}", s.doc)),
                    Err(e) => self.quarantine(&name, e.to_string()),
                }
            }
        }

        // Baseline winner: greatest total coverage, ties by full hash
        // (`docs/Store.md` §6.3 rule 1). Losers stay on disk.
        let baseline = baselines
            .into_iter()
            .max_by(|(a, ha), (b, hb)| {
                a.frontier
                    .total()
                    .cmp(&b.frontier.total())
                    .then_with(|| ha.cmp(hb))
            })
            .map(|(b, _)| b);
        let covered = baseline
            .as_ref()
            .map(|b| b.frontier.clone())
            .unwrap_or_default();

        // Deterministic merge order, so which side of a genuine id collision
        // wins never depends on directory enumeration.
        segments.sort_by_key(|s| (s.site, s.segseq, s.install));

        let mut index: BTreeMap<u64, CommitRecord> = BTreeMap::new();
        let mut conflicts: Vec<(u32, u32, u64)> = Vec::new();
        for seg in &segments {
            for c in &seg.commits {
                if covered.covers(c.id) {
                    continue;
                }
                match index.get(&c.id) {
                    None => {
                        index.insert(c.id, c.clone());
                    }
                    // Same id, same content: the ordinary resurrected-piece
                    // case — idempotent, nothing to say.
                    Some(seen) if seen == c => {}
                    // Same id, DIFFERENT content: two working copies minted ids
                    // from one site counter (`docs/Store.md` §3.2, §8 step 3).
                    // Keep the first in the deterministic order, report the
                    // other — the site claim is re-rolled before we publish.
                    Some(_) => conflicts.push((seg.site, seg.segseq, c.id)),
                }
            }
        }
        for (site, segseq, id) in conflicts {
            self.report(Quarantined {
                name: format!("{site:08x}-{segseq:08}"),
                reason: format!("commit id {id:016x} collides with a different commit"),
            });
        }
        if include_pending {
            for c in &self.pending_commits {
                if !covered.covers(c.id) {
                    index.entry(c.id).or_insert_with(|| c.clone());
                }
            }
        }
        Ok((index, baseline))
    }

    /// Grammar-matching pieces, sorted by name so scans are reproducible
    /// (union is order-independent regardless — this only makes diagnostics
    /// stable). Anything that does not match the grammar is ignored by design.
    fn pieces(&self) -> Result<Vec<PieceName>, StoreError> {
        let mut out = Vec::new();
        match &self.backing {
            Backing::Directory(dir) => {
                for entry in std::fs::read_dir(dir)? {
                    let name = entry?.file_name();
                    let Some(name) = name.to_str() else { continue };
                    if let Some(piece) = PieceName::parse(name) {
                        out.push(piece);
                    }
                }
            }
            Backing::Packed { file, prefix } => {
                out.extend(
                    file.borrow()
                        .entries
                        .keys()
                        .filter_map(|n| n.strip_prefix(prefix.as_str()))
                        .filter_map(PieceName::parse),
                );
            }
        }
        out.sort_by_key(|p| p.to_filename());
        Ok(out)
    }

    /// Sites already visible in this store — never claim one of these.
    fn taken_sites(&self) -> Result<Vec<u32>, StoreError> {
        Ok(self
            .pieces()?
            .into_iter()
            .filter_map(|p| match p {
                PieceName::Segment { site, .. } => Some(site),
                PieceName::Baseline { .. } => None,
            })
            .collect())
    }

    fn read_piece(&self, piece: &PieceName) -> Result<Vec<u8>, StoreError> {
        match &self.backing {
            Backing::Directory(dir) => Ok(std::fs::read(dir.join(piece.to_filename()))?),
            Backing::Packed { file, prefix } => file
                .borrow()
                .entries
                .get(&format!("{prefix}{}", piece.to_filename()))
                .cloned()
                .ok_or_else(|| StoreError::Corrupt("piece vanished from the archive".into())),
        }
    }

    fn write_piece(&mut self, piece: &PieceName, bytes: Vec<u8>) -> Result<(), StoreError> {
        match &mut self.backing {
            Backing::Directory(dir) => write_atomic(&dir.join(piece.to_filename()), &bytes),
            Backing::Packed { file, prefix } => {
                file.borrow_mut()
                    .entries
                    .insert(format!("{prefix}{}", piece.to_filename()), bytes);
                self.flush_archive()
            }
        }
    }

    fn remove_piece(&mut self, piece: &PieceName) -> Result<(), StoreError> {
        match &mut self.backing {
            Backing::Directory(dir) => {
                std::fs::remove_file(dir.join(piece.to_filename()))?;
                Ok(())
            }
            Backing::Packed { file, prefix } => {
                file.borrow_mut()
                    .entries
                    .remove(&format!("{prefix}{}", piece.to_filename()));
                self.flush_archive()
            }
        }
    }

    /// Rewrite the packed file atomically. No-op for a directory backing.
    fn flush_archive(&mut self) -> Result<(), StoreError> {
        let Backing::Packed { file, .. } = &self.backing else {
            return Ok(());
        };
        file.borrow().flush()
    }

    /// Another working copy is minting ids from our site. Claim a fresh one
    /// rather than keep colliding (`docs/Store.md` §3.2).
    ///
    /// The two signals, both checked before every publish:
    ///
    /// - an own-site segment at or beyond our `segseq` cursor — someone else
    ///   published there, which is what a folder copied *with its cache* does
    ///   as soon as the two copies' pieces meet;
    /// - an own-site segment written by a different install — two copies drew
    ///   the same random u32.
    ///
    /// Note the honest limit: a duplicated cache is undetectable while the two
    /// copies stay apart, because they are byte-identical. What the check
    /// guarantees is that the collision cannot survive their *union*, and that
    /// no further ids are minted from a contested site.
    fn detect_site_duplication(&mut self, mine: u32) -> Result<(), StoreError> {
        let mut duplicated = false;
        for piece in self.pieces()? {
            let PieceName::Segment { site, segseq, .. } = piece else {
                continue;
            };
            if site != mine {
                continue;
            }
            if segseq >= self.refs.next_segseq {
                duplicated = true;
                break;
            }
            if let Ok(seg) = self.read_piece(&piece).and_then(|b| decode_segment(&b)) {
                if seg.install != self.refs.install {
                    duplicated = true;
                    break;
                }
            }
        }
        if duplicated {
            let taken = self.taken_sites()?;
            self.refs.site = claim_site_avoiding(&taken)?;
            self.refs.install = entropy_u128(b"install");
            self.refs.next_segseq = 0;
            self.save_refs()?;
        }
        Ok(())
    }

    fn snapshot_path(&self, commit: u64) -> PathBuf {
        self.cache.join(format!("snap-{commit:016x}.bin"))
    }

    fn read_snapshot(&self, commit: u64) -> Result<Option<Vec<u8>>, StoreError> {
        match std::fs::read(self.snapshot_path(commit)) {
            Ok(b) => Ok(Some(b)),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
            Err(e) => Err(e.into()),
        }
    }

    fn save_refs(&self) -> Result<(), StoreError> {
        self.refs.save(&self.cache.join(REFS))
    }

    fn quarantine(&mut self, name: &str, reason: String) {
        self.report(Quarantined {
            name: name.to_owned(),
            reason,
        });
    }

    /// Record a finding. Diagnostics **accumulate** across operations and are
    /// deduped, so a later read never erases what an earlier publish found;
    /// the host clears them once it has surfaced them.
    fn report(&mut self, entry: Quarantined) {
        if !self.quarantined.contains(&entry) {
            self.quarantined.push(entry);
        }
    }

    /// Drop the diagnostics report — call after surfacing it to the user.
    pub fn clear_diagnostics(&mut self) {
        self.quarantined.clear();
    }

    // ----------------------------------------------------------------- assets

    /// Content-addressed asset put/get (`docs/Format.md` §8). A standalone
    /// single-document host MAY keep assets beside the store like this; an
    /// embedding application (stylus) supplies its own project-wide
    /// `AssetStore` instead (`docs/Store.md` §9).
    pub fn put_asset(&mut self, bytes: &[u8]) -> Result<[u8; 32], StoreError> {
        let hash = full_hash(bytes);
        match &mut self.backing {
            Backing::Directory(dir) => {
                let dir = dir.join("assets");
                std::fs::create_dir_all(&dir)?;
                let path = dir.join(hex(&hash));
                if !path.exists() {
                    write_atomic(&path, bytes)?;
                }
            }
            Backing::Packed { file, prefix } => {
                file.borrow_mut().entries.insert(
                    format!("{prefix}{}{}", archive::ASSET_PREFIX, hex(&hash)),
                    bytes.to_vec(),
                );
                self.flush_archive()?;
            }
        }
        Ok(hash)
    }

    pub fn get_asset(&self, hash: &[u8]) -> Result<Option<Vec<u8>>, StoreError> {
        match &self.backing {
            Backing::Directory(dir) => match std::fs::read(dir.join("assets").join(hex(hash))) {
                Ok(b) => Ok(Some(b)),
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
                Err(e) => Err(e.into()),
            },
            Backing::Packed { file, prefix } => Ok(file
                .borrow()
                .entries
                .get(&format!("{prefix}{}{}", archive::ASSET_PREFIX, hex(hash)))
                .cloned()),
        }
    }

    pub fn has_asset(&self, hash: &[u8]) -> Result<bool, StoreError> {
        match &self.backing {
            Backing::Directory(dir) => Ok(dir.join("assets").join(hex(hash)).is_file()),
            Backing::Packed { file, prefix } => Ok(file.borrow().entries.contains_key(&format!(
                "{prefix}{}{}",
                archive::ASSET_PREFIX,
                hex(hash)
            ))),
        }
    }

    /// Every asset this store holds, sorted. Only names that are a full
    /// lowercase hash count — anything else under `assets/` is not ours.
    pub fn list_assets(&self) -> Result<Vec<[u8; 32]>, StoreError> {
        let mut out = Vec::new();
        match &self.backing {
            Backing::Directory(dir) => {
                if let Ok(read) = std::fs::read_dir(dir.join("assets")) {
                    for entry in read.flatten() {
                        if let Some(h) = entry
                            .file_name()
                            .to_str()
                            .and_then(xsvg_store::parse_asset_hex)
                        {
                            out.push(h);
                        }
                    }
                }
            }
            Backing::Packed { file, prefix } => out.extend(
                file.borrow()
                    .entries
                    .keys()
                    .filter_map(|n| n.strip_prefix(prefix.as_str()))
                    .filter_map(|n| n.strip_prefix(archive::ASSET_PREFIX))
                    .filter_map(xsvg_store::parse_asset_hex),
            ),
        }
        out.sort();
        Ok(out)
    }

    /// The assets any reachable state mentions (`docs/Assets.md` §2.1):
    /// every attribute value in every op of every segment (pending log
    /// included), plus every baseline's materialized tree. History may
    /// reference an asset from any commit — a deleted image is one undo
    /// away — so this is the liveness set for garbage collection.
    pub fn referenced_assets(&mut self) -> Result<BTreeSet<[u8; 32]>, StoreError> {
        Ok(self.referenced()?.assets)
    }

    /// Every external reference any reachable state mentions — assets AND
    /// islands (`docs/Islands.md` §6) — over the same history walk.
    pub fn referenced(&mut self) -> Result<xsvg_store::Refs, StoreError> {
        let (commits, baseline) = self.index()?;
        let mut out = xsvg_store::Refs::default();
        for c in commits.values() {
            for bytes in &c.ops {
                if let Ok(op) = xsvg_edit::decode_op(bytes) {
                    xsvg_store::op_refs(&op, &mut out);
                }
            }
        }
        if let Some(b) = baseline {
            if let Ok(dom) = xsvg_store::decode_snapshot(&b.state) {
                xsvg_store::dom_refs(&dom, &mut out);
            }
        }
        Ok(out)
    }

    /// Held but referenced from nowhere in history — the GC **candidates**.
    /// Collecting them is the application's decision (a project-wide store
    /// serves many documents); the kit never deletes an asset on its own.
    pub fn unreferenced_assets(&mut self) -> Result<Vec<[u8; 32]>, StoreError> {
        let live = self.referenced_assets()?;
        Ok(self
            .list_assets()?
            .into_iter()
            .filter(|h| !live.contains(h))
            .collect())
    }
}

impl crate::AssetStore for LogStore {
    fn put(&mut self, bytes: &[u8]) -> Result<[u8; 32], StoreError> {
        self.put_asset(bytes)
    }
    fn get(&self, hash: &[u8; 32]) -> Result<Option<Vec<u8>>, StoreError> {
        self.get_asset(hash)
    }
    fn has(&self, hash: &[u8; 32]) -> Result<bool, StoreError> {
        self.has_asset(hash)
    }
}

/// The document id carried by any piece already in `dir` — so a clone that
/// arrived without a cache adopts the document rather than minting a new id.
fn first_piece_doc(dir: &Path) -> Result<Option<u128>, StoreError> {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return Ok(None);
    };
    let mut origin_doc = None;
    for entry in entries {
        let entry = entry?;
        let name = entry.file_name();
        let Some(name) = name.to_str() else { continue };
        if let Some(id) = name
            .strip_prefix("origin-")
            .and_then(|n| n.strip_suffix(".json"))
            .and_then(xsvg_store::parse_doc_hex)
        {
            origin_doc = Some(id);
        }
        let Some(piece) = PieceName::parse(name) else {
            continue;
        };
        let Ok(bytes) = std::fs::read(entry.path()) else {
            continue;
        };
        let doc = if piece.is_baseline() {
            decode_baseline(&bytes).ok().map(|b| b.doc)
        } else {
            decode_segment(&bytes).ok().map(|s| s.doc)
        };
        if let Some(doc) = doc {
            return Ok(Some(doc));
        }
    }
    Ok(origin_doc)
}

fn origin_name(doc: u128) -> String {
    format!("origin-{doc:032x}.json")
}

/// Publish a complete record once, including when two writers race.
fn create_origin(dir: &Path, name: &str, origin: &DocumentOrigin) -> Result<bool, StoreError> {
    let mut tmp = tempfile::NamedTempFile::new_in(dir)?;
    serde_json::to_writer(tmp.as_file_mut(), origin).map_err(|e| StoreError::Io(e.into()))?;
    tmp.as_file().sync_all()?;
    let path = dir.join(name);
    match tmp.persist_noclobber(&path) {
        Ok(_) => {
            crate::io::sync_dir(dir)?;
            Ok(true)
        }
        Err(e) if e.error.kind() == std::io::ErrorKind::AlreadyExists => {
            if decode_origin(&std::fs::read(path)?)? == *origin {
                Ok(false)
            } else {
                Err(StoreError::Corrupt("document origin already set".into()))
            }
        }
        Err(e) => Err(e.error.into()),
    }
}

fn decode_origin(bytes: &[u8]) -> Result<DocumentOrigin, StoreError> {
    serde_json::from_slice::<DocumentOrigin>(bytes)
        .ok()
        .filter(DocumentOrigin::valid)
        .ok_or_else(|| StoreError::Corrupt("invalid document origin".into()))
}

/// Explode a `.xsvgproj` into a store directory (`docs/Store.md` §2.3) — what
/// dropping a document into a workspace does.
///
/// Only grammar-matching pieces and assets are written, and each is written
/// under a name **derived from its own content hash**, never from the entry
/// name in the archive. A hostile archive therefore cannot place a byte
/// outside `dir`, whatever it calls its entries.
pub fn unpack_to(bytes: &[u8], dir: &Path) -> Result<usize, StoreError> {
    std::fs::create_dir_all(dir)?;
    let mut written = 0;
    let entries = read_archive(bytes);
    let root_doc = entries
        .first()
        .filter(|(name, _)| name == MANIFEST_ENTRY)
        .and_then(|(_, data)| Manifest::decode(data).ok())
        .map(|manifest| manifest.doc);
    for (name, data) in entries {
        let island = island_entry(&name);
        let owner = island.map(|(id, _)| id).or(root_doc);
        if let Some(id) = owner {
            let filename = origin_name(id);
            if island.map_or(name.as_str(), |(_, rest)| rest) == filename {
                if let Ok(origin) = decode_origin(&data) {
                    let destination = match island {
                        Some(_) => dir.join(archive::DOCS_PREFIX).join(xsvg_store::doc_hex(id)),
                        None => dir.to_owned(),
                    };
                    std::fs::create_dir_all(&destination)?;
                    written += usize::from(create_origin(&destination, &filename, &origin)?);
                }
                continue;
            }
        }
        // An island's pieces land in its own store directory, `docs/<id>/`
        // (`docs/Islands.md` §6) — the id re-derived as 32 hex digits, the
        // piece name from its content, so the archive names nothing on disk.
        if let Some((id, rest)) = island_entry(&name) {
            if let Some(piece) = PieceName::parse(rest) {
                if piece_hash(&data) != piece.hash() {
                    continue;
                }
                let sub = dir.join(archive::DOCS_PREFIX).join(xsvg_store::doc_hex(id));
                std::fs::create_dir_all(&sub)?;
                write_atomic(&sub.join(piece.to_filename()), &data)?;
                written += 1;
            }
            continue;
        }
        if let Some(piece) = PieceName::parse(&name) {
            if piece_hash(&data) != piece.hash() {
                continue; // never materialize a piece whose name lies
            }
            write_atomic(&dir.join(piece.to_filename()), &data)?;
            written += 1;
        } else if name.starts_with(archive::ASSET_PREFIX) {
            let assets = dir.join("assets");
            std::fs::create_dir_all(&assets)?;
            // Re-derive the name: content addressing, not the sender's word.
            write_atomic(&assets.join(hex(&full_hash(&data))), &data)?;
            written += 1;
        }
    }
    Ok(written)
}

/// Split a `docs/<32 hex>/<rest>` archive entry into its island id and the
/// name under that island. Anything else under `docs/` is not an island entry.
pub(crate) fn island_entry(name: &str) -> Option<(u128, &str)> {
    let rest = name.strip_prefix(archive::DOCS_PREFIX)?;
    let (id, rest) = rest.split_once('/')?;
    Some((xsvg_store::parse_doc_hex(id)?, rest))
}

/// A fresh 128-bit document id (`docs/Store.md` §3.1).
pub(crate) fn mint_doc_id() -> u128 {
    entropy_u128(b"doc")
}

/// Sites visible as loose piece files in `dir` — used before a store exists.
fn sites_in_dir(dir: &Path) -> Vec<u32> {
    let mut taken = Vec::new();
    if let Ok(entries) = std::fs::read_dir(dir) {
        for entry in entries.flatten() {
            if let Some(PieceName::Segment { site, .. }) =
                entry.file_name().to_str().and_then(PieceName::parse)
            {
                taken.push(site);
            }
        }
    }
    taken
}

/// Claim a random site, avoiding any already visible (`docs/Store.md` §3.2).
/// Site 0 is reserved for the creation import.
fn claim_site_avoiding(taken: &[u32]) -> Result<u32, StoreError> {
    for attempt in 0..64u8 {
        let site = (entropy_u128(&[b's', attempt]) as u32) | 1; // never 0
        if !taken.contains(&site) {
            return Ok(site);
        }
    }
    Err(StoreError::Corrupt("could not claim a free site".into()))
}

/// Best-effort entropy without a `rand` dependency: time, process id, and an
/// address, hashed. Site/install/document ids only need to be
/// collision-unlikely — collisions are *detected* (`docs/Store.md` §3.2), not
/// assumed away.
fn entropy_u128(domain: &[u8]) -> u128 {
    use std::time::{SystemTime, UNIX_EPOCH};
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    let counter = {
        use std::sync::atomic::{AtomicU64, Ordering};
        static N: AtomicU64 = AtomicU64::new(0);
        N.fetch_add(1, Ordering::Relaxed)
    };
    let stack = &counter as *const _ as usize as u64;

    let mut h = blake3::Hasher::new();
    h.update(domain);
    h.update(&nanos.to_le_bytes());
    h.update(&counter.to_le_bytes());
    h.update(&stack.to_le_bytes());
    h.update(&std::process::id().to_le_bytes());
    u128::from_le_bytes(h.finalize().as_bytes()[..16].try_into().unwrap())
}

#[cfg(test)]
mod tests {
    use super::*;
    use xsvg_store::RefUpdate;

    fn id(site: u32, seq: u32) -> u64 {
        (site as u64) << 32 | seq as u64
    }

    fn commit(id: u64, parent: Option<u64>) -> CommitRecord {
        CommitRecord {
            id,
            parent,
            extra_parents: vec![],
            label: format!("c{id}"),
            origin: 0,
            coalesce_key: None,
            created_at_ms: 0,
            ops: vec![],
            state_hash: None,
        }
    }

    /// A batch authored by the store's own site, so `publish` picks it up.
    fn batch(store: &LogStore, seq: u32, parent: Option<u32>) -> PersistBatch {
        let site = store.site();
        PersistBatch {
            document_origin: None,
            commits: vec![commit(id(site, seq), parent.map(|p| id(site, p)))],
            ref_updates: vec![RefUpdate {
                name: "main".into(),
                kind: 0,
                commit: Some(id(site, seq)),
            }],
            head: Some(HeadState::Ref("main".into())),
            snapshot: None,
        }
    }

    #[test]
    fn open_creates_a_store_and_reopen_keeps_identity() {
        let dir = tempfile::tempdir().unwrap();
        let (doc, site) = {
            let s = LogStore::open(dir.path()).unwrap();
            (s.document_id(), s.site())
        };
        let s = LogStore::open(dir.path()).unwrap();
        assert_eq!(s.document_id(), doc);
        assert_eq!(s.site(), site, "the site claim is stable across reopen");
        assert!(dir.path().join("cache/refs.bin").exists());
    }

    #[test]
    fn batches_survive_reopen_before_publishing() {
        let dir = tempfile::tempdir().unwrap();
        let mut s = LogStore::open(dir.path()).unwrap();
        let b = batch(&s, 1, None);
        assert_eq!(s.append_batch(&b).unwrap(), Some(b.commits[0].id));

        let mut s = LogStore::open(dir.path()).unwrap();
        let doc = s.load().unwrap();
        assert_eq!(
            doc.commits.len(),
            1,
            "pending commits load like published ones"
        );
        assert_eq!(doc.head, Some(HeadState::Ref("main".into())));
        assert_eq!(doc.schema_version, STORE_FORMAT_VERSION);
    }

    #[test]
    fn publishing_writes_one_immutable_segment_and_clears_the_log() {
        let dir = tempfile::tempdir().unwrap();
        let mut s = LogStore::open(dir.path()).unwrap();
        s.append_batch(&batch(&s, 1, None)).unwrap();
        s.append_batch(&batch(&s, 2, Some(1))).unwrap();
        let names = s.publish().unwrap();
        assert_eq!(names.len(), 1, "one site, one segment");
        let name = names[0];

        let path = dir.path().join(name.to_filename());
        assert!(path.exists());
        assert_eq!(
            piece_hash(&std::fs::read(&path).unwrap()),
            name.hash(),
            "the name is the integrity check"
        );
        assert_eq!(
            std::fs::metadata(dir.path().join("cache/pending.log"))
                .unwrap()
                .len(),
            0
        );

        let mut s = LogStore::open(dir.path()).unwrap();
        assert_eq!(s.load().unwrap().commits.len(), 2);
        assert!(s.publish().unwrap().is_empty(), "nothing new to publish");
    }

    #[test]
    fn load_is_order_independent_and_idempotent() {
        let dir = tempfile::tempdir().unwrap();
        let mut s = LogStore::open(dir.path()).unwrap();
        for seq in 1..=3 {
            s.append_batch(&batch(&s, seq, (seq > 1).then(|| seq - 1)))
                .unwrap();
            s.publish().unwrap();
        }
        let first = s.load().unwrap();
        assert_eq!(s.load().unwrap(), first, "idempotent");

        // Re-open (a fresh scan, arbitrary directory order) sees the same state.
        let mut again = LogStore::open(dir.path()).unwrap();
        assert_eq!(again.load().unwrap().commits, first.commits);
    }

    #[test]
    fn a_resurrected_segment_changes_nothing() {
        let dir = tempfile::tempdir().unwrap();
        let mut s = LogStore::open(dir.path()).unwrap();
        s.append_batch(&batch(&s, 1, None)).unwrap();
        let name = s.publish().unwrap()[0];
        let before = s.load().unwrap();

        // A sloppy transport hands the same piece back under a second name is
        // impossible (names are content hashes) — but a *copy* of the file is
        // exactly what undelete does.
        let bytes = std::fs::read(dir.path().join(name.to_filename())).unwrap();
        std::fs::write(dir.path().join(name.to_filename()), &bytes).unwrap();
        assert_eq!(s.load().unwrap(), before);
    }

    #[test]
    fn foreign_and_damaged_pieces_are_quarantined_not_fatal() {
        let dir = tempfile::tempdir().unwrap();
        let mut s = LogStore::open(dir.path()).unwrap();
        s.append_batch(&batch(&s, 1, None)).unwrap();
        s.publish().unwrap();

        // Junk under a well-formed name: hash mismatch.
        std::fs::write(
            dir.path().join("00000001-00000000-0102030405060708.seg"),
            b"junk",
        )
        .unwrap();
        // Ignored entirely: does not match the grammar.
        std::fs::write(dir.path().join(".DS_Store"), b"junk").unwrap();

        let doc = s.load().unwrap();
        assert_eq!(doc.commits.len(), 1, "the good piece still loads");
        assert_eq!(s.quarantined().len(), 1);
        assert!(s.quarantined()[0].reason.contains("hash"));
    }

    #[test]
    fn compaction_folds_history_and_load_starts_from_the_baseline() {
        let dir = tempfile::tempdir().unwrap();
        let mut s = LogStore::open(dir.path()).unwrap();
        for seq in 1..=3 {
            s.append_batch(&batch(&s, seq, (seq > 1).then(|| seq - 1)))
                .unwrap();
        }
        s.publish().unwrap();
        let site = s.site();

        let mut frontier = Frontier::new();
        frontier.observe(id(site, 2)); // fold commits 1..=2
        s.compact(&frontier, b"STATE".to_vec(), [9u8; 20]).unwrap();

        let doc = s.load().unwrap();
        assert_eq!(doc.snapshot.as_ref().unwrap().state, b"STATE");
        assert_eq!(doc.snapshot.as_ref().unwrap().commit, id(site, 2));
        assert_eq!(doc.commits.len(), 1, "only the uncovered tail replays");
        assert_eq!(doc.commits[0].id, id(site, 3));
    }

    #[test]
    fn compaction_equivalence_over_the_visible_commit_set() {
        let dir = tempfile::tempdir().unwrap();
        let mut s = LogStore::open(dir.path()).unwrap();
        for seq in 1..=4 {
            s.append_batch(&batch(&s, seq, (seq > 1).then(|| seq - 1)))
                .unwrap();
        }
        s.publish().unwrap();
        let all = s.commits_above(&Frontier::new()).unwrap();

        let mut frontier = Frontier::new();
        frontier.observe(id(s.site(), 2));
        s.compact(&frontier, b"STATE".to_vec(), [9u8; 20]).unwrap();

        let after = s.commits_above(&Frontier::new()).unwrap();
        assert_eq!(
            after,
            all[2..],
            "covered commits are gone; the rest are untouched"
        );
    }

    #[test]
    fn the_deterministic_baseline_winner_survives_concurrent_compaction() {
        let dir = tempfile::tempdir().unwrap();
        let mut s = LogStore::open(dir.path()).unwrap();
        for seq in 1..=3 {
            s.append_batch(&batch(&s, seq, (seq > 1).then(|| seq - 1)))
                .unwrap();
        }
        s.publish().unwrap();
        let site = s.site();

        // Two copies compacted to different depths; both baselines land here.
        let mut shallow = Frontier::new();
        shallow.observe(id(site, 1));
        let mut deep = Frontier::new();
        deep.observe(id(site, 2));
        s.compact(&shallow, b"SHALLOW".to_vec(), [1u8; 20]).unwrap();
        s.compact(&deep, b"DEEP".to_vec(), [2u8; 20]).unwrap();

        let doc = s.load().unwrap();
        assert_eq!(
            doc.snapshot.as_ref().unwrap().state,
            b"DEEP",
            "greatest coverage wins, deterministically"
        );
    }

    #[test]
    fn a_clone_without_a_cache_adopts_the_document_and_opens_at_the_tip() {
        let src = tempfile::tempdir().unwrap();
        let mut s = LogStore::open(src.path()).unwrap();
        s.append_batch(&batch(&s, 1, None)).unwrap();
        s.append_batch(&batch(&s, 2, Some(1))).unwrap();
        s.publish().unwrap();
        let doc_id = s.document_id();

        // Copy only the shared pieces — exactly what a transport replicates.
        let dst = tempfile::tempdir().unwrap();
        for entry in std::fs::read_dir(src.path()).unwrap() {
            let entry = entry.unwrap();
            if entry
                .file_name()
                .to_str()
                .and_then(PieceName::parse)
                .is_some()
            {
                std::fs::copy(entry.path(), dst.path().join(entry.file_name())).unwrap();
            }
        }

        let mut clone = LogStore::open(dst.path()).unwrap();
        assert_eq!(
            clone.document_id(),
            doc_id,
            "the document id travels with its pieces"
        );
        assert_ne!(
            clone.site(),
            s.site(),
            "a fresh working copy claims its own site"
        );
        let loaded = clone.load().unwrap();
        assert_eq!(
            loaded.commits.len(),
            2,
            "history without refs still opens at the tip"
        );
        assert!(
            loaded.head.is_none(),
            "refs are private — they did not travel"
        );
    }

    #[test]
    fn two_copies_union_by_dropping_their_segments_together() {
        let a = tempfile::tempdir().unwrap();
        let mut sa = LogStore::open(a.path()).unwrap();
        sa.append_batch(&batch(&sa, 1, None)).unwrap();
        sa.publish().unwrap();

        // A second working copy of the same document, editing concurrently.
        let b = tempfile::tempdir().unwrap();
        for entry in std::fs::read_dir(a.path()).unwrap() {
            let entry = entry.unwrap();
            if entry
                .file_name()
                .to_str()
                .and_then(PieceName::parse)
                .is_some()
            {
                std::fs::copy(entry.path(), b.path().join(entry.file_name())).unwrap();
            }
        }
        let mut sb = LogStore::open(b.path()).unwrap();
        sb.append_batch(&batch(&sb, 1, None)).unwrap();
        let b_name = sb.publish().unwrap()[0];

        // The transport delivers B's new segment to A. No merge, no conflict:
        // a differently-named immutable file lands in the directory.
        std::fs::copy(
            b.path().join(b_name.to_filename()),
            a.path().join(b_name.to_filename()),
        )
        .unwrap();

        let merged = sa.commits_above(&Frontier::new()).unwrap();
        assert_eq!(merged.len(), 2, "union of both sites' commits");
        assert_ne!(merged[0].id, merged[1].id);
    }

    #[test]
    fn a_duplicated_working_copy_is_caught_when_its_pieces_meet_the_original() {
        let a = tempfile::tempdir().unwrap();
        let mut sa = LogStore::open(a.path()).unwrap();
        sa.append_batch(&batch(&sa, 1, None)).unwrap();
        sa.publish().unwrap();
        let contested = sa.site();

        // The failure this guards: the whole folder copied *including* the
        // cache, so two working copies share one site and one segseq cursor.
        // While they stay apart they are byte-identical and nothing is
        // detectable — the guarantee is that the collision cannot survive
        // their union.
        let b = tempfile::tempdir().unwrap();
        let dst = b.path().join("copy");
        copy_tree(a.path(), &dst);
        let mut sb = LogStore::open(&dst).unwrap();
        assert_eq!(sb.site(), contested, "the copy starts out sharing the site");
        let mut b_edit = batch(&sb, 2, Some(1));
        b_edit.commits[0].label = "drawn in the copy".into();
        sb.append_batch(&b_edit).unwrap();
        let b_seg = sb.publish().unwrap()[0];

        // Both copies published at the same (site, segseq), and — the real
        // damage — minted *different* commits at the same id. A transport
        // delivers B's piece to A.
        std::fs::copy(
            dst.join(b_seg.to_filename()),
            a.path().join(b_seg.to_filename()),
        )
        .unwrap();

        let mut a_edit = batch(&sa, 2, Some(1));
        a_edit.commits[0].label = "drawn in the original".into();
        sa.append_batch(&a_edit).unwrap();
        sa.publish().unwrap();
        assert_ne!(
            sa.site(),
            contested,
            "the contested site is abandoned, not reused"
        );
        assert!(
            sa.quarantined()
                .iter()
                .any(|q| q.reason.contains("collides")),
            "the colliding commit id is surfaced rather than silently resolved: {:?}",
            sa.quarantined()
        );

        // The document still opens — a collision degrades, it does not brick.
        assert!(!sa.load().unwrap().commits.is_empty());
    }

    fn copy_tree(from: &Path, to: &Path) {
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

    #[test]
    fn assets_are_content_addressed_and_idempotent() {
        let dir = tempfile::tempdir().unwrap();
        let mut s = LogStore::open(dir.path()).unwrap();
        let hash = s.put_asset(b"PNG").unwrap();
        assert_eq!(
            s.put_asset(b"PNG").unwrap(),
            hash,
            "same bytes, same address"
        );
        assert_eq!(s.get_asset(&hash).unwrap().unwrap(), b"PNG");
        assert_eq!(s.get_asset(&[0u8; 32]).unwrap(), None);
    }

    #[test]
    fn full_durability_fsyncs_every_frame() {
        let dir = tempfile::tempdir().unwrap();
        let mut s = LogStore::open_durable(dir.path(), Durability::Full).unwrap();
        s.append_batch(&batch(&s, 1, None)).unwrap();
        let mut s = LogStore::open(dir.path()).unwrap();
        assert_eq!(s.load().unwrap().commits.len(), 1);
    }
}
