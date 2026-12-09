//! Fuzz target `op_decode` — docs/Testing.md §2.1.
//!
//! Contract: `decode_op` never panics on any input; on success the value
//! re-encodes canonically (encode → decode → equal).

#![no_main]

use libfuzzer_sys::fuzz_target;
use xsvg_edit::{decode_op, encode_op};

fuzz_target!(|data: &[u8]| {
    if let Ok(op) = decode_op(data) {
        let re = encode_op(&op);
        let again = decode_op(&re).expect("re-encode of a decoded op must decode");
        assert_eq!(again, op, "canonical round-trip");
    }
});
