//! Fuzz target `segment_decode` — docs/Testing.md §2.5.
//!
//! Arbitrary bytes through the store's file codecs (segment, baseline, refs):
//! typed errors, never UB/panic, and a decoded value must re-encode to the
//! same bytes — the property that lets a filename hash stand in for integrity.

#![no_main]

use libfuzzer_sys::fuzz_target;
use xsvg_store_log::{
    decode_baseline, decode_segment, encode_baseline, encode_segment, RefsFile,
};

fuzz_target!(|data: &[u8]| {
    if let Ok(seg) = decode_segment(data) {
        assert_eq!(encode_segment(&seg), data, "segment re-encodes canonically");
    }
    if let Ok(base) = decode_baseline(data) {
        assert_eq!(encode_baseline(&base), data, "baseline re-encodes canonically");
    }
    if let Ok(refs) = RefsFile::decode(data) {
        assert_eq!(refs.encode(), data, "refs re-encode canonically");
    }
});
