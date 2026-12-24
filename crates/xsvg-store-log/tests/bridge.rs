//! Persist-bridge round-trip, native side (`docs/Testing.md` §5.3).
//!
//! Ignored by default: needs `scripts/bridge-roundtrip.mjs` to have produced
//! `target/bridge-roundtrip/{batch.bin,expected.json}` from the NODEJS WASM
//! build first. `npm run test:bridge --prefix packages/wasm` chains both.

use xsvg_dom::{hex, Dom, NodeId};
use xsvg_edit::apply_all;
use xsvg_store::{decode_batch, HeadState};
use xsvg_store_log::{Frontier, LogStore};

#[test]
#[ignore = "requires the nodejs-wasm artifact (npm run test:bridge)"]
fn wasm_batch_survives_the_native_store() {
    let dir =
        std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../target/bridge-roundtrip");
    let bytes = std::fs::read(dir.join("batch.bin")).expect("run bridge-roundtrip.mjs first");
    let expected: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(dir.join("expected.json")).unwrap()).unwrap();

    // The wasm-produced bytes decode natively…
    let batch = decode_batch(&bytes).expect("wasm bytes decode natively");
    assert_eq!(
        batch.commits.len() as u64,
        expected["commits"].as_u64().unwrap()
    );

    // …survive a real store on disk…
    let tmp = tempfile::tempdir().unwrap();
    let path = tmp.path().join("bridge.xsvgstore");
    {
        let mut store = LogStore::open(&path).unwrap();
        store.append_batch(&batch).unwrap();
        store.publish().unwrap();
    }

    // …and the reloaded document materializes to the wasm side's exact SHA-1.
    let mut store = LogStore::open(&path).unwrap();
    let packed = tmp.path().join("moved.xsvgproj");
    std::fs::write(&packed, store.pack(false).unwrap()).unwrap();
    let mut transferred = LogStore::open_packed(&packed, &tmp.path().join("new-cache")).unwrap();
    let provenance = transferred.load().unwrap().document_origin.unwrap();
    assert_eq!(
        serde_json::to_value(provenance).unwrap(),
        expected["origin"]
    );
    let loaded = store.load().unwrap();
    assert_eq!(loaded.head, Some(HeadState::Ref("main".into())));
    let mut dom = Dom::new();
    for rec in &loaded.commits {
        apply_all(&mut dom, &rec.to_commit().unwrap().ops);
    }
    assert_eq!(
        hex(&dom.content_hash(true)),
        expected["sha1"].as_str().unwrap()
    );

    // Deep integrity: every persisted commit's own pin reproduces from the files.
    let all = store.commits_above(&Frontier::new()).unwrap();
    let by_id: std::collections::HashMap<u64, _> = all.iter().map(|r| (r.id, r)).collect();
    for rec in &all {
        let mut chain = Vec::new();
        let mut cur = Some(rec.id);
        while let Some(id) = cur {
            chain.push(by_id[&id]);
            cur = by_id[&id].parent;
        }
        chain.reverse();
        let mut dom = Dom::new();
        for r in &chain {
            apply_all(&mut dom, &r.to_commit().unwrap().ops);
        }
        let _ = NodeId::unpack(rec.id);
        assert_eq!(dom.content_hash(true), rec.state_hash.unwrap());
    }
}
