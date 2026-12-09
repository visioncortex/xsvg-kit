//! Fuzz target `xml_import` — the XML boundary (docs/Testing.md §2).
//!
//! Arbitrary text as a document: `import_xml` never panics; anything that
//! imports must serialize, reimport, and reach the identical content model
//! (the round-trip half of docs/Dom.md §5.2, on adversarial input instead of
//! the curated corpus).

#![no_main]

use libfuzzer_sys::fuzz_target;
use xsvg_dom::{serialize, WhitespaceMode};
use xsvg_edit::{import_xml, SiteClock};

fuzz_target!(|text: &str| {
    let Ok((dom, ops)) = import_xml(text, &mut SiteClock::new(1)) else {
        return; // typed error is fine; panicking is the bug
    };
    assert_eq!(ops.len() + 1, dom.node_count());
    let ser = serialize(&dom, WhitespaceMode::Verbatim);
    let (again, _) = import_xml(&ser.text, &mut SiteClock::new(2))
        .expect("serialized output of a valid import must reparse");
    assert_eq!(
        dom.content_hash(false),
        again.content_hash(false),
        "import → serialize → import must be model-lossless"
    );
});
