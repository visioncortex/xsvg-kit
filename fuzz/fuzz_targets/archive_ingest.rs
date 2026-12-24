//! Fuzz target `archive_ingest` — docs/Testing.md §2.6.
//!
//! **The highest-exposure input in the repo**: a `.xsvgproj` arrives by email
//! from anyone. Arbitrary bytes go through tar header parsing, entry decoding,
//! the name grammar, the piece hash check, and both consumers (open-packed and
//! explode-to-directory).
//!
//! The security property under test is structural rather than defensive:
//! entry names are data, never paths. `unpack_to` derives every filename it
//! writes from the content hash, so traversal, absolute paths, and symlink
//! entries have nothing to traverse — but only fuzzing proves no path escapes.

#![no_main]

use libfuzzer_sys::fuzz_target;
use xsvg_store_log::{read_archive, unpack_to, Frontier, LogStore};

fuzz_target!(|data: &[u8]| {
    // 1. The decoder alone: never panics, never over-reads a lying size field.
    let entries = read_archive(data);
    for (name, _) in &entries {
        // Anything the grammar accepts must round-trip to the same name, or
        // the store could be pointed at a file it did not name.
        if let Some(piece) = xsvg_store_log::PieceName::parse(name) {
            assert_eq!(&piece.to_filename(), name);
        }
    }

    let tmp = match tempfile::tempdir() {
        Ok(t) => t,
        Err(_) => return,
    };
    let root = tmp.path();

    // 2. Explode into a directory. Nothing may land outside `store/`.
    let store_dir = root.join("store");
    let _ = unpack_to(data, &store_dir);
    for entry in walk(root) {
        assert!(
            entry.starts_with(&store_dir),
            "an archive entry escaped the store directory: {}",
            entry.display()
        );
    }

    // 3. Open it as a packed document and drive the read paths.
    let doc = root.join("in.xsvgproj");
    if std::fs::write(&doc, data).is_err() {
        return;
    }
    if let Ok(mut store) = LogStore::open_packed(&doc, &root.join("cache")) {
        let _ = store.load();
        let _ = store.commits_above(&Frontier::new());
        let _ = store.frontier();
        let _ = store.pack(true);
    }
});

fn walk(dir: &std::path::Path) -> Vec<std::path::PathBuf> {
    let mut out = Vec::new();
    let mut stack = vec![dir.to_path_buf()];
    while let Some(d) = stack.pop() {
        let Ok(read) = std::fs::read_dir(&d) else { continue };
        for entry in read.flatten() {
            let path = entry.path();
            if entry.file_type().map(|t| t.is_dir()).unwrap_or(false) {
                stack.push(path);
            } else {
                out.push(path);
            }
        }
    }
    out
}
