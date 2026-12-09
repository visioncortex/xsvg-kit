//! Fuzz target `store_ingest` — docs/Testing.md §2.7.
//!
//! An arbitrary *directory* as a store: grammar-matching and non-matching
//! files, mixed valid/corrupt/truncated pieces, torn `pending.log` tails.
//! Load must quarantine what it cannot decode and salvage the union of the
//! rest — never panic, never UB. Slow per-exec (touches disk); nightly-CI
//! time-boxed.

#![no_main]

use libfuzzer_sys::fuzz_target;
use xsvg_store_log::{Frontier, LogStore};

// Scatter the fuzzer's bytes across the file names a store actually reads, so
// the target exercises the name grammar, the piece decoders, the hash check,
// and pending-log recovery in one exec.
fuzz_target!(|data: &[u8]| {
    let dir = tempfile::tempdir().expect("tempdir");
    let root = dir.path();
    let chunk = data.len() / 4 + 1;
    let part = |i: usize| -> &[u8] {
        let start = (i * chunk).min(data.len());
        let end = ((i + 1) * chunk).min(data.len());
        &data[start..end]
    };

    // A well-formed name whose content is arbitrary (hash mismatch or junk).
    let _ = std::fs::write(root.join("00000001-00000000-0102030405060708.seg"), part(0));
    // A baseline slot.
    let _ = std::fs::write(root.join("base-0102030405060708.seg"), part(1));
    // A name that must be ignored outright.
    let _ = std::fs::write(root.join("not-a-piece.txt"), part(2));
    // Private state: a torn/corrupt pending log and refs file.
    let _ = std::fs::create_dir_all(root.join("cache"));
    let _ = std::fs::write(root.join("cache/pending.log"), part(3));
    let _ = std::fs::write(root.join("cache/refs.bin"), part(0));

    match LogStore::open(root) {
        Err(_) => {} // typed error, no panic — exactly the contract
        Ok(mut store) => {
            let _ = store.load();
            let _ = store.commits_above(&Frontier::new());
            let _ = store.frontier();
            let _ = store.publish();
        }
    }
});
