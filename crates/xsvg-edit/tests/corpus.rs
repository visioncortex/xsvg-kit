//! Corpus parity — docs/Testing.md §4, the M4 exit gate.
//!
//! For every ../xsvg/dataset/*.xsvg file:
//!   1. model round-trip: parse → serialize → parse ≡ (content hash, id-free)
//!   2. compile parity: keyed compiles of original vs serialized are
//!      **byte-equal** (keys assigned by document order on each side, so
//!      identity attrs and generated def ids line up; sourcemap on — this is
//!      strictly stronger than a sourcemap-off compare)
//!   3. fragment-span parity: every top-level span our serializer reports
//!      fragment-compiles to the exact byte-verbatim slice of the full compile
//!      of OUR text (v1's invariant, exercised against the kit serializer)

use std::collections::HashMap;
use std::path::PathBuf;

use xsvg_core::test_doubles::{BoxOutliner, BoxShaper, Mono};
use xsvg_core::{compile_fragment_keyed_impl, compile_keyed_impl, NodeKeys};
use xsvg_dom::{serialize, WhitespaceMode};
use xsvg_edit::{import_xml, SiteClock};

struct MapKeys(HashMap<usize, String>);
impl NodeKeys for MapKeys {
    fn key(&self, s: usize) -> Option<String> {
        self.0.get(&s).cloned()
    }
}

/// Keys for every element by document order — identical logical assignment on
/// both sides of the parity compare.
fn keys_by_doc_order(input: &str) -> MapKeys {
    let doc = roxmltree::Document::parse(input).unwrap();
    MapKeys(
        doc.descendants()
            .filter(|n| n.is_element())
            .enumerate()
            .map(|(i, n)| (n.range().start, format!("n{i}")))
            .collect(),
    )
}

fn dataset() -> Vec<PathBuf> {
    let dir = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../../xsvg/dataset");
    let mut files: Vec<PathBuf> = std::fs::read_dir(&dir)
        .expect("sibling ../xsvg checkout with dataset/")
        .filter_map(|e| e.ok())
        .map(|e| e.path())
        .filter(|p| p.extension().is_some_and(|x| x == "xsvg"))
        .collect();
    files.sort();
    assert!(
        files.len() >= 40,
        "dataset should be dozens of files, got {}",
        files.len()
    );
    files
}

fn compile_keyed(text: &str) -> String {
    let keys = keys_by_doc_order(text);
    compile_keyed_impl(
        text,
        "balanced",
        true,
        &keys,
        &Mono,
        &BoxShaper,
        &BoxOutliner,
    )
    .unwrap_or_else(|e| panic!("compile failed: {e}"))
}

#[test]
fn corpus_round_trip_and_compile_parity() {
    let mut checked = 0;
    for path in dataset() {
        let original = std::fs::read_to_string(&path).unwrap();
        let name = path.file_name().unwrap().to_string_lossy().to_string();

        // 1. model round-trip
        let (dom, ops) = import_xml(&original, &mut SiteClock::new(1))
            .unwrap_or_else(|e| panic!("{name}: import failed: {e}"));
        assert_eq!(
            ops.len() + 1,
            dom.node_count(),
            "{name}: one insert per node"
        );
        let ser = serialize(&dom, WhitespaceMode::Verbatim);
        let (dom2, _) = import_xml(&ser.text, &mut SiteClock::new(2)).unwrap_or_else(|e| {
            panic!(
                "{name}: reparse of serialized text failed: {e}\n{}",
                ser.text
            )
        });
        assert_eq!(
            dom.content_hash(false),
            dom2.content_hash(false),
            "{name}: parse→serialize→parse must be model-lossless"
        );

        // 2. compile parity, byte-equal
        let a = compile_keyed(&original);
        let b = compile_keyed(&ser.text);
        if a != b {
            let at = a
                .bytes()
                .zip(b.bytes())
                .position(|(x, y)| x != y)
                .unwrap_or(a.len().min(b.len()));
            let lo = at.saturating_sub(80);
            panic!(
                "{name}: compile parity broke at byte {at}:\n original: …{}…\nserialized: …{}…",
                &a[lo..(at + 80).min(a.len())],
                &b[lo..(at + 80).min(b.len())],
            );
        }

        // 3. fragment-span parity against OUR text. With x:layer/x:order the
        // full compile RESTACKS top-level children (Incremental.md §4): each
        // fragment stays byte-verbatim but its placement moves — so the
        // in-document-order cursor check only applies to non-restacked docs.
        let keys = keys_by_doc_order(&ser.text);
        let full = compile_keyed(&ser.text);
        let restacked = original.contains("x:layer") || original.contains("x:order");
        let mut cursor = 0;
        for (nid, span) in &ser.top_level {
            let frag = compile_fragment_keyed_impl(
                &ser.text,
                "balanced",
                true,
                span.start,
                &keys,
                &Mono,
                &BoxShaper,
                &BoxOutliner,
            )
            .unwrap_or_else(|e| panic!("{name}: fragment at {span:?} ({nid:?}): {e}"));
            if restacked {
                assert!(
                    full.contains(&frag),
                    "{name}: fragment {nid:?} not byte-verbatim anywhere in full compile"
                );
            } else {
                let at = full[cursor..]
                    .find(&frag)
                    .unwrap_or_else(|| panic!("{name}: fragment {nid:?} not verbatim in order"));
                cursor += at + frag.len();
            }
        }
        // …and the starts table covers every element the keys table does
        assert_eq!(
            ser.starts.len(),
            keys.0.len(),
            "{name}: starts must cover every element"
        );
        checked += 1;
    }
    println!("corpus parity: {checked} files");
}

/// Regression (found by the xml_import fuzzer): roxmltree leaves a literal CR
/// un-normalized when it directly precedes a character reference, so a CR can
/// enter the model from raw text; serializing it raw would let the reparse
/// normalize it to LF. CR must round-trip as &#13; — and attribute whitespace
/// as char refs too (attribute-value normalization).
#[test]
fn cr_and_attr_whitespace_round_trip() {
    for input in [
        "<_>\r&#33;</_>",
        "<_>&#13;tail</_>",
        "<_ a=\"x&#10;y&#9;z&#13;w\"/>",
    ] {
        let (dom, _) = import_xml(input, &mut SiteClock::new(1)).unwrap();
        let ser = serialize(&dom, WhitespaceMode::Verbatim);
        let (again, _) = import_xml(&ser.text, &mut SiteClock::new(2)).unwrap();
        assert_eq!(
            dom.content_hash(false),
            again.content_hash(false),
            "round-trip of {input:?} via {:?}",
            ser.text
        );
    }
}
