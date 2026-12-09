//! `cache/pending.log` — the crash-durability boundary (`docs/Store.md` §7.2),
//! the log store's replacement for SQLite's WAL.
//!
//! Frames wrap **the existing persist-batch codec verbatim** (`docs/Format.md`
//! §10): the store mints no new payload format, so the already-fuzzed
//! `PersistBatch` encoding is what lands on disk.
//!
//! ```text
//! frame   = len:u32le  crc32c:u32le  payload
//! payload = the persist-batch encoding (its own version byte leads)
//! ```
//!
//! Recovery reads frames until the first bad length/CRC/decode, truncates
//! there, and continues. **A torn tail is normal, not corruption** — a writer
//! killed mid-append leaves exactly that.

use std::fs::{File, OpenOptions};
use std::io::{Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};

use xsvg_store::{decode_batch, encode_batch, PersistBatch};

use crate::error::StoreError;

const FRAME_HEADER: usize = 8;
/// A frame longer than this is a corrupt length field, not a batch. Batches are
/// debounced gesture groups; even a large paste is orders of magnitude smaller.
const MAX_FRAME: u32 = 64 * 1024 * 1024;

/// What `recover` found, and what it had to throw away to get there.
#[derive(Debug, Default)]
pub struct Recovered {
    pub batches: Vec<PersistBatch>,
    /// Bytes truncated from the log. Non-zero means either a torn tail
    /// (benign) or a damaged frame with acked work behind it (not benign).
    pub discarded: u64,
    /// True when intact-looking bytes followed the damage — i.e. the loss was
    /// not merely a torn tail.
    pub lost_after_damage: bool,
}

pub struct PendingLog {
    path: PathBuf,
    file: File,
}

impl PendingLog {
    pub fn open(path: &Path) -> Result<Self, StoreError> {
        // Never truncate: an existing log is unpublished work to recover.
        let file = OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .open(path)?;
        Ok(Self {
            path: path.to_owned(),
            file,
        })
    }

    /// Append one batch. `sync` fsyncs before returning — the difference
    /// between surviving an app crash and surviving power loss.
    pub fn append(&mut self, batch: &PersistBatch, sync: bool) -> Result<(), StoreError> {
        let payload = encode_batch(batch);
        let len = u32::try_from(payload.len())
            .map_err(|_| StoreError::Corrupt("batch exceeds frame length".into()))?;
        let crc = crc32fast::hash(&payload);

        let mut frame = Vec::with_capacity(FRAME_HEADER + payload.len());
        frame.extend_from_slice(&len.to_le_bytes());
        frame.extend_from_slice(&crc.to_le_bytes());
        frame.extend_from_slice(&payload);

        self.file.seek(SeekFrom::End(0))?;
        self.file.write_all(&frame)?;
        if sync {
            self.file.sync_data()?;
        }
        Ok(())
    }

    /// Read every intact frame, then **truncate the file at the first damaged
    /// one** so the next append starts from a clean boundary.
    ///
    /// `discarded` is how many bytes that threw away. A torn *tail* is normal
    /// (a writer killed mid-append), but a damaged frame in the *middle*
    /// discards acked work behind it — the caller must surface that rather
    /// than let it look like nothing was ever there.
    pub fn recover(&mut self) -> Result<Recovered, StoreError> {
        let mut bytes = Vec::new();
        self.file.seek(SeekFrom::Start(0))?;
        self.file.read_to_end(&mut bytes)?;

        let mut out = Vec::new();
        let mut at = 0usize;
        while at + FRAME_HEADER <= bytes.len() {
            let len = u32::from_le_bytes(bytes[at..at + 4].try_into().unwrap());
            let crc = u32::from_le_bytes(bytes[at + 4..at + 8].try_into().unwrap());
            if len == 0 || len > MAX_FRAME {
                break;
            }
            let start = at + FRAME_HEADER;
            let Some(end) = start
                .checked_add(len as usize)
                .filter(|e| *e <= bytes.len())
            else {
                break; // torn tail: the frame was never fully written
            };
            let payload = &bytes[start..end];
            if crc32fast::hash(payload) != crc {
                break;
            }
            let Ok(batch) = decode_batch(payload) else {
                break;
            };
            out.push(batch);
            at = end;
        }

        let discarded = (bytes.len() - at) as u64;
        // A torn tail is a partial frame at the very end; anything longer than
        // one incomplete frame means whole frames were lost behind the damage.
        let lost_after_damage = discarded > 0 && {
            let tail = &bytes[at..];
            match tail.get(..FRAME_HEADER) {
                None => false, // fewer bytes than a header: a torn tail
                Some(h) => {
                    let len = u32::from_le_bytes(h[0..4].try_into().unwrap()) as usize;
                    // The frame is fully present but rejected (bad CRC/decode),
                    // or more bytes follow it — either way, real loss.
                    len > 0 && len <= MAX_FRAME as usize && tail.len() >= FRAME_HEADER + len
                }
            }
        };

        if at != bytes.len() {
            self.file.set_len(at as u64)?;
            self.file.sync_data()?;
        }
        self.file.seek(SeekFrom::End(0))?;
        Ok(Recovered {
            batches: out,
            discarded,
            lost_after_damage,
        })
    }

    /// Drop everything — used after publishing the log's contents as a segment
    /// (`docs/Store.md` §7.2).
    pub fn clear(&mut self) -> Result<(), StoreError> {
        self.file.set_len(0)?;
        self.file.sync_data()?;
        self.file.seek(SeekFrom::Start(0))?;
        Ok(())
    }

    pub fn path(&self) -> &Path {
        &self.path
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use xsvg_store::{CommitRecord, HeadState};

    fn batch(id: u64) -> PersistBatch {
        PersistBatch {
            document_origin: None,
            commits: vec![CommitRecord {
                id,
                parent: None,
                extra_parents: vec![],
                label: "c".into(),
                origin: 0,
                coalesce_key: None,
                created_at_ms: 0,
                ops: vec![],
                state_hash: None,
            }],
            ref_updates: vec![],
            head: Some(HeadState::Ref("main".into())),
            snapshot: None,
        }
    }

    fn log(dir: &Path) -> PendingLog {
        PendingLog::open(&dir.join("pending.log")).unwrap()
    }

    #[test]
    fn frames_round_trip_across_reopen() {
        let dir = tempfile::tempdir().unwrap();
        {
            let mut l = log(dir.path());
            l.append(&batch(1), true).unwrap();
            l.append(&batch(2), true).unwrap();
        }
        let mut l = log(dir.path());
        let out = l.recover().unwrap();
        assert_eq!(out.batches.len(), 2);
        assert_eq!(out.batches[1].commits[0].id, 2);
        assert_eq!(out.discarded, 0);
    }

    #[test]
    fn a_tail_truncated_at_every_offset_recovers_the_good_prefix() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("pending.log");
        let mut l = PendingLog::open(&path).unwrap();
        l.append(&batch(1), true).unwrap();
        l.append(&batch(2), true).unwrap();
        let full = std::fs::read(&path).unwrap();
        let first_frame = {
            let len = u32::from_le_bytes(full[0..4].try_into().unwrap()) as usize;
            FRAME_HEADER + len
        };

        for cut in 1..full.len() {
            std::fs::write(&path, &full[..cut]).unwrap();
            let mut l = PendingLog::open(&path).unwrap();
            let out = l.recover().unwrap();
            let expected = if cut >= first_frame { 1 } else { 0 };
            assert_eq!(
                out.batches.len(),
                expected,
                "cut at {cut} of {}",
                full.len()
            );
            assert!(!out.lost_after_damage, "a truncated tail is not frame loss");
            // Recovery leaves a clean boundary: appending after it works.
            l.append(&batch(3), true).unwrap();
            let mut l = PendingLog::open(&path).unwrap();
            assert_eq!(
                l.recover().unwrap().batches.len(),
                expected + 1,
                "clean append after cut {cut}"
            );
        }
    }

    #[test]
    fn a_corrupt_crc_stops_recovery_at_that_frame() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("pending.log");
        let mut l = PendingLog::open(&path).unwrap();
        l.append(&batch(1), true).unwrap();
        l.append(&batch(2), true).unwrap();

        let mut bytes = std::fs::read(&path).unwrap();
        let first_len = u32::from_le_bytes(bytes[0..4].try_into().unwrap()) as usize;
        let second = FRAME_HEADER + first_len;
        let last = bytes.len() - 1;
        bytes[last] ^= 0xff; // flip a payload byte of frame 2
        std::fs::write(&path, &bytes).unwrap();

        let mut l = PendingLog::open(&path).unwrap();
        let out = l.recover().unwrap();
        assert_eq!(
            out.batches.len(),
            1,
            "damaged frame and everything after it drops"
        );
        assert!(
            out.lost_after_damage,
            "a whole frame was present and rejected — real loss"
        );
        assert_eq!(
            std::fs::metadata(&path).unwrap().len() as usize,
            second,
            "truncated to the boundary"
        );
    }

    #[test]
    fn absurd_length_fields_do_not_allocate() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("pending.log");
        let mut frame = Vec::new();
        frame.extend_from_slice(&u32::MAX.to_le_bytes());
        frame.extend_from_slice(&0u32.to_le_bytes());
        std::fs::write(&path, &frame).unwrap();
        let mut l = PendingLog::open(&path).unwrap();
        assert!(l.recover().unwrap().batches.is_empty());
    }

    #[test]
    fn clear_empties_the_log() {
        let dir = tempfile::tempdir().unwrap();
        let mut l = log(dir.path());
        l.append(&batch(1), true).unwrap();
        l.clear().unwrap();
        assert!(l.recover().unwrap().batches.is_empty());
    }
}
