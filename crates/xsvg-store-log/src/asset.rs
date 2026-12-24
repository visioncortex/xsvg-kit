//! The `AssetStore` seam (`docs/Assets.md` §2): where an asset's bytes live
//! is the embedding application's decision; the store only records the
//! `xsvg-asset://<blake3-hex>` references inside the tree.
//!
//! [`LogStore`](crate::LogStore) implements the trait as the standalone
//! single-document convention (`assets/` beside the pieces, `assets/*`
//! entries in a packed `.xsvgproj`). An application with a project-wide
//! content-addressed directory implements it once and shares it across
//! documents.

use crate::error::StoreError;

/// Content-addressed byte storage. Identity is BLAKE3-256 of the bytes —
/// `put` is idempotent and a store never trusts a caller's name for content.
pub trait AssetStore {
    /// Store bytes; returns their hash. Storing the same bytes twice is one
    /// asset.
    fn put(&mut self, bytes: &[u8]) -> Result<[u8; 32], StoreError>;
    /// The bytes behind a hash, if held.
    fn get(&self, hash: &[u8; 32]) -> Result<Option<Vec<u8>>, StoreError>;
    /// Whether the hash is held — no byte copy.
    fn has(&self, hash: &[u8; 32]) -> Result<bool, StoreError>;
}
