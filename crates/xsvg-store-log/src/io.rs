//! Durable file placement — `docs/Store.md` §4.2.
//!
//! Everything shared is written temp-then-rename so no observer (reader, git,
//! file sync) ever sees a partial piece. The temp prefix is excluded by the
//! name grammar, so an interrupted write is invisible rather than corrupt.

use std::fs::{File, OpenOptions};
use std::io::Write;
use std::path::Path;

use crate::error::StoreError;
use crate::name::TMP_PREFIX;

/// Write `bytes` to `path` atomically: temp file in the same directory, fsync
/// the data, rename over the target, fsync the directory.
pub fn write_atomic(path: &Path, bytes: &[u8]) -> Result<(), StoreError> {
    let dir = path.parent().unwrap_or_else(|| Path::new("."));
    let file_name = path
        .file_name()
        .and_then(|n| n.to_str())
        .ok_or_else(|| StoreError::Corrupt(format!("bad path {}", path.display())))?;
    let tmp = dir.join(format!("{TMP_PREFIX}{file_name}"));

    {
        let mut f = OpenOptions::new()
            .write(true)
            .create(true)
            .truncate(true)
            .open(&tmp)?;
        f.write_all(bytes)?;
        f.sync_data()?;
    }
    std::fs::rename(&tmp, path)?;
    sync_dir(dir)?;
    Ok(())
}

/// fsync a directory so a rename is durable, not just visible. Best-effort on
/// platforms that refuse to open directories for sync.
pub fn sync_dir(dir: &Path) -> Result<(), StoreError> {
    match File::open(dir) {
        Ok(f) => {
            let _ = f.sync_all();
            Ok(())
        }
        Err(e) if e.kind() == std::io::ErrorKind::PermissionDenied => Ok(()),
        Err(e) => Err(e.into()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn atomic_write_leaves_no_temp_behind() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("base-0102030405060708.seg");
        write_atomic(&path, b"hello").unwrap();
        assert_eq!(std::fs::read(&path).unwrap(), b"hello");

        let leftovers: Vec<_> = std::fs::read_dir(dir.path())
            .unwrap()
            .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
            .filter(|n| n.starts_with(TMP_PREFIX))
            .collect();
        assert!(
            leftovers.is_empty(),
            "temp files must not survive: {leftovers:?}"
        );
    }

    #[test]
    fn atomic_write_overwrites_in_place() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("refs.bin");
        write_atomic(&path, b"first").unwrap();
        write_atomic(&path, b"second").unwrap();
        assert_eq!(std::fs::read(&path).unwrap(), b"second");
    }
}
