//! External references a tree can carry (`docs/Assets.md` §1,
//! `docs/Islands.md` §3): their grammar, and the scan of a value or a whole
//! tree. Part of the document format; the history-wide scan over ops is
//! `xsvg-store`'s (`op_refs`). I/O-free and wasm-safe.
//!
//! Two grammars, one scan:
//!
//! - `xsvg-asset://` + 64 lowercase hex — BLAKE3-256 of immutable bytes;
//! - `xsvg-doc://` + 32 lowercase hex (+ optional `#fragment`) — a document
//!   id, a LIVE link to another document's current state.

use std::collections::BTreeSet;

use crate::{Dom, DOC_NODE};

pub const ASSET_SCHEME: &str = "xsvg-asset://";
/// Hex digits in an asset reference: BLAKE3-256.
pub const ASSET_HEX_LEN: usize = 64;
pub const DOC_SCHEME: &str = "xsvg-doc://";
/// Hex digits in a document reference: the 128-bit document id.
pub const DOC_HEX_LEN: usize = 32;

fn hex_of(bytes: &[u8]) -> String {
    let mut s = String::with_capacity(bytes.len() * 2);
    for b in bytes {
        s.push_str(&format!("{b:02x}"));
    }
    s
}

fn nib(c: u8) -> Option<u8> {
    match c {
        b'0'..=b'9' => Some(c - b'0'),
        b'a'..=b'f' => Some(c - b'a' + 10),
        _ => None,
    }
}

/// Lowercase hex of an asset hash.
pub fn asset_hex(hash: &[u8; 32]) -> String {
    hex_of(hash)
}

/// The reference for an asset hash — what a verb writes into `href`.
pub fn asset_ref(hash: &[u8; 32]) -> String {
    format!("{ASSET_SCHEME}{}", asset_hex(hash))
}

/// Exactly 64 lowercase hex digits → the hash. Uppercase is NOT accepted:
/// producers emit lowercase, and one spelling per asset keeps string
/// equality and hash equality the same relation.
pub fn parse_asset_hex(hex: &str) -> Option<[u8; 32]> {
    if hex.len() != ASSET_HEX_LEN {
        return None;
    }
    let mut out = [0u8; 32];
    for (i, pair) in hex.as_bytes().chunks(2).enumerate() {
        out[i] = (nib(pair[0])? << 4) | nib(pair[1])?;
    }
    Some(out)
}

/// A whole attribute value that IS an asset reference. Anything else —
/// surrounding whitespace included — is a plain URL the kit leaves alone.
pub fn parse_asset_ref(value: &str) -> Option<[u8; 32]> {
    parse_asset_hex(value.strip_prefix(ASSET_SCHEME)?)
}

/// Every well-formed asset reference inside a longer value
/// (`url(xsvg-asset://…)` in a `style`), in order of appearance.
pub fn asset_refs_in(value: &str) -> Vec<[u8; 32]> {
    let mut out = Vec::new();
    let mut rest = value;
    while let Some(at) = rest.find(ASSET_SCHEME) {
        let after = &rest[at + ASSET_SCHEME.len()..];
        if after.len() >= ASSET_HEX_LEN {
            if let Some(h) = parse_asset_hex(&after[..ASSET_HEX_LEN]) {
                out.push(h);
            }
        }
        rest = after;
    }
    out
}

/// Lowercase hex of a document id (`docs/Store.md` §3.1 spelling).
pub fn doc_hex(id: u128) -> String {
    format!("{id:032x}")
}

/// The live link to a document — what `createDrawing` writes into `href`.
pub fn doc_ref(id: u128) -> String {
    format!("{DOC_SCHEME}{}", doc_hex(id))
}

/// Exactly 32 lowercase hex digits → the document id.
pub fn parse_doc_hex(hex: &str) -> Option<u128> {
    if hex.len() != DOC_HEX_LEN || !hex.bytes().all(|c| nib(c).is_some()) {
        return None;
    }
    u128::from_str_radix(hex, 16).ok()
}

/// A whole value that IS a document reference, with an optional `#fragment`
/// (one element of the island by id, upstream §4.2). Returns the id and the
/// fragment without its `#`.
pub fn parse_doc_ref(value: &str) -> Option<(u128, Option<&str>)> {
    let rest = value.strip_prefix(DOC_SCHEME)?;
    let (hex, frag) = match rest.split_once('#') {
        Some((h, f)) => (h, (!f.is_empty()).then_some(f)),
        None => (rest, None),
    };
    Some((parse_doc_hex(hex)?, frag))
}

/// Every well-formed document reference inside a longer value, in order.
pub fn doc_refs_in(value: &str) -> Vec<u128> {
    let mut out = Vec::new();
    let mut rest = value;
    while let Some(at) = rest.find(DOC_SCHEME) {
        let after = &rest[at + DOC_SCHEME.len()..];
        if after.len() >= DOC_HEX_LEN {
            if let Some(id) = parse_doc_hex(&after[..DOC_HEX_LEN]) {
                out.push(id);
            }
        }
        rest = after;
    }
    out
}

/// Everything a tree or a history reaches outside itself.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Refs {
    pub assets: BTreeSet<[u8; 32]>,
    pub docs: BTreeSet<u128>,
}

impl Refs {
    pub fn scan(&mut self, value: &str) {
        // cheap reject before either scan — most attribute values are short numbers
        if value.len() >= DOC_SCHEME.len() + DOC_HEX_LEN {
            self.assets.extend(asset_refs_in(value));
            self.docs.extend(doc_refs_in(value));
        }
    }
}

/// References a materialized tree mentions — a baseline's state, or the live
/// document.
pub fn dom_refs(dom: &Dom, out: &mut Refs) {
    let mut stack = vec![DOC_NODE];
    while let Some(id) = stack.pop() {
        for (_, v) in dom.attrs_of(id) {
            out.scan(&v);
        }
        stack.extend(dom.children(id));
    }
}

/// Asset-only view of [`dom_refs`].
pub fn dom_asset_refs(dom: &Dom, out: &mut BTreeSet<[u8; 32]>) {
    let mut r = Refs::default();
    dom_refs(dom, &mut r);
    out.extend(r.assets);
}

#[cfg(test)]
mod tests {
    use super::*;

    fn h(b: u8) -> [u8; 32] {
        [b; 32]
    }

    #[test]
    fn the_asset_reference_round_trips_and_is_lowercase() {
        let r = asset_ref(&h(0xab));
        assert_eq!(r, format!("xsvg-asset://{}", "ab".repeat(32)));
        assert_eq!(parse_asset_ref(&r), Some(h(0xab)));
    }

    #[test]
    fn only_the_exact_asset_grammar_is_a_reference() {
        let r = asset_ref(&h(1));
        assert_eq!(
            parse_asset_ref(&r.to_uppercase()),
            None,
            "uppercase is not a reference"
        );
        assert_eq!(
            parse_asset_ref(&format!(" {r}")),
            None,
            "whitespace is not a reference"
        );
        assert_eq!(parse_asset_ref(&r[..r.len() - 1]), None, "63 digits");
        assert_eq!(parse_asset_ref(&format!("{r}0")), None, "65 digits");
        assert_eq!(parse_asset_ref("https://example.com/a.png"), None);
        assert_eq!(parse_asset_ref("data:image/png;base64,AAAA"), None);
        assert_eq!(parse_asset_ref("xsvg-asset://"), None);
        assert_eq!(
            parse_asset_ref(&format!("xsvg-asset://{}", "zz".repeat(32))),
            None
        );
    }

    #[test]
    fn asset_references_are_found_inside_longer_values() {
        let a = asset_ref(&h(1));
        let b = asset_ref(&h(2));
        let style = format!("fill:url({a});stroke:url({b});x:url({})", "0".repeat(10));
        assert_eq!(asset_refs_in(&style), vec![h(1), h(2)]);
        assert_eq!(asset_refs_in(&a), vec![h(1)]);
        assert!(asset_refs_in("nothing here").is_empty());
        // a truncated tail after a good one does not lose the good one
        assert_eq!(asset_refs_in(&format!("{a} xsvg-asset://abc")), vec![h(1)]);
    }

    #[test]
    fn the_doc_reference_round_trips_with_an_optional_fragment() {
        let id = 0x0123_4567_89ab_cdef_0123_4567_89ab_cdefu128;
        let r = doc_ref(id);
        assert_eq!(r, "xsvg-doc://0123456789abcdef0123456789abcdef");
        assert_eq!(parse_doc_ref(&r), Some((id, None)));
        assert_eq!(
            parse_doc_ref(&format!("{r}#icon")),
            Some((id, Some("icon")))
        );
        assert_eq!(parse_doc_ref(&format!("{r}#")), Some((id, None)));
        assert_eq!(parse_doc_ref(&r.to_uppercase()), None);
        assert_eq!(parse_doc_ref(&r[..r.len() - 1]), None);
        assert_eq!(parse_doc_ref(&format!("{r}0")), None);
        assert_eq!(parse_doc_ref("logo.xsvg"), None);
        assert_eq!(
            parse_doc_ref(&asset_ref(&h(1))),
            None,
            "an asset is not a document"
        );
        assert_eq!(doc_refs_in(&format!("a {r} b {r}#x")), vec![id, id]);
    }
}
