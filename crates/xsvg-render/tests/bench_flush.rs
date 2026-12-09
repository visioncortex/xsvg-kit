//! Where a render flush's time goes on a large document (docs/Rendering.md
//! §6.1): one attribute moved on one shape of 4,000, per frame. Ignored —
//! a measurement, not an assertion. Run it in the profile in question:
//!
//!   cargo test -p xsvg-render --test bench_flush -- --ignored --nocapture
//!   cargo test --release -p xsvg-render --test bench_flush -- --ignored --nocapture
//!
//! `flush` includes the commit this test makes per frame (a gesture's
//! frames do not commit); the other three are the whole-document stages
//! every flush pays.
use std::time::Instant;
use xsvg_core::test_doubles::{BoxOutliner, Mono, NoShaper};
use xsvg_core::{ParsedDocument, Platform};
use xsvg_dom::{serialize, WhitespaceMode};
use xsvg_history::{Origin, Repo};
use xsvg_render::{RenderState, Seams};

#[test]
#[ignore]
fn where_the_flush_goes() {
    let n = 4000;
    let per = n / 8;
    let mut boards = String::new();
    for b in 0..8 {
        let mut kids = String::new();
        for i in 0..per {
            if i % 20 == 0 {
                if i > 0 {
                    kids.push_str("</g>");
                }
                kids.push_str("<g>");
            }
            kids.push_str(&format!(
                r##"<rect x="{}" y="{}" width="12" height="12" fill="#39c"/>"##,
                (i % 40) * 17,
                (i / 40) * 17
            ));
        }
        boards.push_str(&format!(r##"<g x:artboard="B{b}" x:frame="{} 0 720 405" transform="translate({} 0)">{kids}</g></g>"##, b * 800, b * 800));
    }
    let doc = format!(
        r##"<svg xmlns="http://www.w3.org/2000/svg" xmlns:x="https://xsvg.visioncortex.org" viewBox="0 0 6400 405">{boards}</svg>"##
    );
    let mut repo = Repo::new(1);
    let text = doc.clone();
    repo.commit_with("Import", Origin::Import, None, move |_, clock| {
        xsvg_edit::import_xml(&text, clock).expect("import").1
    });
    let (m, sh, o) = (Mono, NoShaper, BoxOutliner);
    let s = Seams {
        measurer: &m,
        shaper: &sh,
        outliner: &o,
        resolver: None,
    };
    let mut st = RenderState::new();
    st.take_delta(&repo.dom, "fast", &s).unwrap();
    let mut rect = None;
    let mut stack = vec![xsvg_dom::DOC_NODE];
    while let Some(n) = stack.pop() {
        if repo.dom.name_of(n).is_some_and(|nm| nm.local == "rect") {
            rect = Some(n);
            break;
        }
        stack.extend(repo.dom.children(n));
    }
    let rect = rect.unwrap();
    let frames = 30;
    let t = Instant::now();
    for i in 0..frames {
        let (_, _, cs) = repo
            .transact(xsvg_edit::TxnMeta::user("Move"), |tx| {
                tx.set_attr(rect, "x", Some(&format!("{}", 100 + i)))
            })
            .unwrap();
        st.note(&repo.dom, &cs);
        st.take_delta(&repo.dom, "fast", &s).unwrap();
    }
    let flush = t.elapsed().as_secs_f64() * 1e3 / frames as f64;
    let t = Instant::now();
    let mut ser = serialize(&repo.dom, WhitespaceMode::Verbatim);
    for _ in 1..frames {
        ser = serialize(&repo.dom, WhitespaceMode::Verbatim);
    }
    let ser_ms = t.elapsed().as_secs_f64() * 1e3 / frames as f64;
    let t = Instant::now();
    for _ in 0..frames {
        let _ = ParsedDocument::new(&ser.text).unwrap();
    }
    let parse_ms = t.elapsed().as_secs_f64() * 1e3 / frames as f64;
    let platform = Platform::new(&m, &sh, &o);
    let t = Instant::now();
    for _ in 0..frames {
        let _ = platform.session(&ser.text, "fast", true, "").unwrap();
    }
    let session_ms = t.elapsed().as_secs_f64() * 1e3 / frames as f64;
    eprintln!("bytes {} | flush {flush:.2} ms | serialize {ser_ms:.2} | ParsedDocument {parse_ms:.2} | session {session_ms:.2}", ser.text.len());
}
