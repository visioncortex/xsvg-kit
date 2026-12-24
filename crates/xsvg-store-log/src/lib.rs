//! The xsvg document store: an append-only set of content-addressed commit
//! segments plus a private working set.
//!
//! Normative design: `docs/Store.md` (physical format) over `docs/Format.md`
//! (logical model — ids, ops, commits, refs semantics, linearization).
//!
//! The store is **semantically dumb**: version control for an XML tree, zero
//! graphics knowledge, and no replay of its own — the core materializes state
//! and hands snapshots back.
//!
//! Two representations carry the same piece set: **packed** — one `.xsvgproj`
//! tar file, the document as users know it — and **exploded** — a directory,
//! what a workspace embeds so file-level sync stays conflict-free.
//!
//! ```text
//! <store>/
//!   <site>-<segseq>-<hash>.seg   commit segments   shared, immutable
//!   base-<hash>.seg              baselines         shared, immutable
//!   cache/                       private working set — never shared
//! ```
//!
//! Two properties earn the design: every shared file is immutable, so no
//! transport is ever asked to merge file contents; and the union of any two
//! piece sets replays deterministically, so *any* byte-replicating channel is
//! a sync channel.

mod archive;
mod asset;
mod bundle;
mod error;
mod frontier;
mod io;
mod name;
mod pending;
mod piece;
mod refs;
mod store;

pub use archive::{
    read_archive, read_project_journal, write_archive, ArchiveReader, Entry, Manifest,
    ASSET_PREFIX, DOCS_PREFIX, MANIFEST_CODEC_VERSION, MANIFEST_ENTRY, PROJECT_JOURNAL_ENTRY,
    REFS_ENTRY,
};
pub use asset::AssetStore;
pub use bundle::{Bundle, Reach};
pub use error::{Quarantined, StoreError};
pub use frontier::{split_id, Frontier};
pub use name::{full_hash, hex, piece_hash, PieceName, NAME_HASH_HEX};
pub use pending::PendingLog;
pub use piece::{
    decode_baseline, decode_segment, encode_baseline, encode_segment, Baseline, Segment,
    BASELINE_CODEC_VERSION, SEGMENT_CODEC_VERSION,
};
pub use refs::{RefsFile, EPOCH, REFS_CODEC_VERSION};
pub use store::{unpack_to, Durability, LogStore, PackedFile, STORE_FORMAT_VERSION};
