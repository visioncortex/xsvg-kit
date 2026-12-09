//! Ops, apply, codec, and canonical linearization for xsvg documents.
//!
//! Normative design: `docs/Transactions.md` (op semantics) and `docs/Format.md`
//! §3 (encoding), §9 (linearization + total apply). M1 scope — the transaction
//! builder (`Txn`/`Document`) arrives in M5, the history DAG in M2.

mod apply;
mod changeset;
mod clock;
mod codec;
mod import;
mod linearize;
mod op;
pub mod oracle;
mod txn;

pub use apply::{apply, apply_all, apply_inverse, Applied};
pub use changeset::{ChangeSet, NodeChange};
pub use clock::SiteClock;
pub use codec::{decode_op, encode_op, CodecError, OP_CODEC_VERSION};
pub use import::{import_xml, ImportError, MAX_NESTING_DEPTH};
pub use linearize::linearize;
pub use op::{Anchor, Op};
pub use txn::{EditError, Origin, Pos, Txn, TxnMeta};
