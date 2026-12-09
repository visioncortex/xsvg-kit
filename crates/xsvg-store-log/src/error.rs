//! Store errors — `docs/Store.md` §10 (refusal gates), §11 (salvage).

/// A piece that failed to decode or verify, kept for reporting. Quarantine,
/// never delete: it may be the only copy of someone's work mid-repair
/// (`docs/Store.md` §4.2).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Quarantined {
    pub name: String,
    pub reason: String,
}

#[derive(Debug)]
pub enum StoreError {
    Io(std::io::Error),
    /// The directory/archive is not an xsvg store.
    NotAnXsvgDocument,
    /// Pieces disagree about which document they belong to (`§3.1`).
    DocumentMismatch {
        expected: u128,
        found: u128,
    },
    /// Written by a newer implementation — refuse, never guess (`§10`).
    FutureCodec {
        kind: &'static str,
        version: u8,
    },
    FutureEpoch(i64),
    Corrupt(String),
}

impl From<std::io::Error> for StoreError {
    fn from(e: std::io::Error) -> Self {
        StoreError::Io(e)
    }
}

impl core::fmt::Display for StoreError {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        match self {
            StoreError::Io(e) => write!(f, "io error: {e}"),
            StoreError::NotAnXsvgDocument => write!(f, "not an xsvg document store"),
            StoreError::DocumentMismatch { expected, found } => {
                write!(
                    f,
                    "piece belongs to document {found:032x}, store is {expected:032x}"
                )
            }
            StoreError::FutureCodec { kind, version } => {
                write!(f, "{kind} codec version {version} is newer than this build")
            }
            StoreError::FutureEpoch(v) => write!(f, "op epoch {v} is newer than this build"),
            StoreError::Corrupt(m) => write!(f, "corrupt store: {m}"),
        }
    }
}

impl std::error::Error for StoreError {}
