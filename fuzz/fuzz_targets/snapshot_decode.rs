//! Fuzz target `snapshot_decode` — docs/Testing.md §2.2.
//!
//! Snapshots decode through total-apply, so this also exercises apply on
//! arbitrary insert streams; on success the state must re-encode to a snapshot
//! that reproduces the same structural hash.

#![no_main]

use libfuzzer_sys::fuzz_target;
use xsvg_store::{decode_snapshot, encode_snapshot};

fuzz_target!(|data: &[u8]| {
    if let Ok(dom) = decode_snapshot(data) {
        let re = encode_snapshot(&dom);
        let again = decode_snapshot(&re).expect("re-encoded snapshot decodes");
        assert_eq!(
            again.structural_hash(true),
            dom.structural_hash(true),
            "snapshot canonical round-trip"
        );
    }
});
