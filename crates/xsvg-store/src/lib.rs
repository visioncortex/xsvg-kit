//! Persistence wire types and codecs — the I/O-free half of the store.
//!
//! Normative design: `docs/Format.md` §6 (snapshots), §10 (persist bridge);
//! `docs/Store.md` §7.2 for how a batch becomes a durable frame.
//! `xsvg-store-log` executes these against the on-disk piece set
//! (`docs/Store.md`); the wasm persist bridge ships the same bytes over
//! Tauri IPC.

mod batch;
mod debounce;
mod loaded;
pub mod project;
pub mod raster;
mod refs;
mod snapshot;

pub use batch::{
    decode_batch, encode_batch, origin_from_wire, origin_to_wire, BatchError, BatchExportCache,
    CommitRecord, DocumentOrigin, HeadState, OriginKind, PersistBatch, RefUpdate, SnapshotRecord,
    SourceFormat, BATCH_CODEC_VERSION,
};
pub use debounce::Debouncer;
pub use loaded::LoadedDoc;
pub use refs::{
    asset_hex, asset_ref, asset_refs_in, doc_hex, doc_ref, doc_refs_in, dom_asset_refs, dom_refs,
    op_asset_refs, op_refs, parse_asset_hex, parse_asset_ref, parse_doc_hex, parse_doc_ref, Refs,
    ASSET_HEX_LEN, ASSET_SCHEME, DOC_HEX_LEN, DOC_SCHEME,
};
pub use snapshot::{decode_snapshot, encode_snapshot, SnapshotError, SNAPSHOT_CODEC_VERSION};
