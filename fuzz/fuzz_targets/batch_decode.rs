//! Fuzz target `batch_decode` — docs/Testing.md §2.2.

#![no_main]

use libfuzzer_sys::fuzz_target;
use xsvg_store::{decode_batch, encode_batch};

fuzz_target!(|data: &[u8]| {
    if let Ok(batch) = decode_batch(data) {
        let re = encode_batch(&batch);
        assert_eq!(decode_batch(&re).expect("re-encode decodes"), batch);
    }
});
