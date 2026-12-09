//! The curve-keeping boolean algebra as its own wasm module (docs/Editing.md
//! §15). `xsvg-path-ops` is the engine behind an editor's *Convert to path*
//! of an `<x:boolean>`, and its README is explicit about why it must not be
//! linked into the module that holds the document: the engine can panic
//! (about once in three million cases) and a near-coincident pair that
//! slips its pre-check grows memory without bound. So this module is built
//! on its own, its linear memory capped at link time (`.cargo/config.toml`),
//! and the host runs it in a Worker under a timeout: an abort or a stall
//! costs one conversion, which falls back to the flattened path the
//! compiler already gave.
//!
//! One export, [`combine`]: the core's `booleanOperands` answer in, the
//! curve-keeping `d` out — or nothing, when the flattened path is the answer.

use serde::Deserialize;
use wasm_bindgen::prelude::*;
use xsvg_path_ops::{combine_checked, Op, Operand};

#[wasm_bindgen(getter_with_clone)]
pub struct SimplifiedPath {
    pub d: String,
    pub removed: usize,
}

/// Fit a sampled freehand stroke to editable cubic path data.
#[wasm_bindgen]
pub fn fit_stroke(xy: &[f64], tolerance: f64) -> Option<String> {
    xsvg_path_ops::fit_stroke(xy, tolerance)
}

/// Simplify smooth cubic runs using VTracer's default fitting tolerance.
#[wasm_bindgen]
pub fn simplify(d: &str) -> Option<SimplifiedPath> {
    let (d, removed) = xsvg_path_ops::simplify_path(d, 2.5)?;
    Some(SimplifiedPath { d, removed })
}

/// The core's `booleanOperands` answer (xsvg `BooleanOperands`), as the
/// kit's wasm serialises it.
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Input {
    op: String,
    operands: Vec<InputOperand>,
    flat: Option<String>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct InputOperand {
    paths: Vec<String>,
    even_odd: bool,
}

/// The curve-keeping result of the boolean whose operands, op and flattened
/// result `input` carries (JSON `{ op, operands: [{ paths, evenOdd }], flat }`,
/// the kit's `booleanOperands`): absolute path data at three decimals, every
/// Bézier the operation did not cut as authored, a cut one as exact
/// sub-curves, holes wound against their outers. `None` when the flattened
/// path is the answer: the engine declined the input, its result failed the
/// sampled gate against `flat`, the region is empty, or the curves say
/// nothing `flat` does not. A panic in the engine traps the module; the
/// host treats that as `None` too.
pub fn combine_json(input: &str) -> Option<String> {
    let input: Input = serde_json::from_str(input).ok()?;
    let op = Op::parse(&input.op)?;
    let operands: Vec<Operand> = input
        .operands
        .iter()
        .map(|o| Operand {
            paths: o.paths.iter().map(String::as_str).collect(),
            even_odd: o.even_odd,
        })
        .collect();
    let curved = combine_checked(&operands, op, input.flat.as_deref())?;
    if curved.is_empty() || input.flat.as_deref() == Some(curved.as_str()) {
        return None;
    }
    Some(curved)
}

/// [`combine_json`] at the wasm boundary.
#[wasm_bindgen]
pub fn combine(input: &str) -> Option<String> {
    combine_json(input)
}

#[cfg(test)]
mod tests {
    use super::combine_json;

    const RECT: &str = "M10 10 L110 10 L110 60 L10 60 Z";
    const CIRCLE: &str = "M140 35 C140 51.569 126.569 65 110 65 C93.431 65 80 51.569 80 35 C80 18.431 93.431 5 110 5 C126.569 5 140 18.431 140 35 Z";

    /// The compiler's flattened union, as a polygon: the rect and the circle
    /// as a 24-gon, both wound the same way, one region under nonzero.
    fn flat_union() -> String {
        let mut d = String::from(RECT);
        for i in 0..24 {
            let a = i as f64 * std::f64::consts::TAU / 24.0;
            let (x, y) = (110.0 + 30.0 * a.cos(), 35.0 + 30.0 * a.sin());
            d.push_str(&format!(
                "{}{x:.3} {y:.3}",
                if i == 0 { " M" } else { " L" }
            ));
        }
        d.push_str(" Z");
        d
    }

    fn input(op: &str, flat: Option<&str>) -> String {
        serde_json::json!({
            "op": op,
            "operands": [
                { "paths": [RECT], "evenOdd": false },
                { "paths": [CIRCLE], "evenOdd": false },
            ],
            "flat": flat,
        })
        .to_string()
    }

    #[test]
    fn a_union_keeps_the_uncut_quarter_cubics_to_the_bit() {
        let d = combine_json(&input("union", Some(&flat_union()))).expect("curves");
        assert!(d.contains("C126.569 5 140 18.431 140 35"), "{d}");
        assert!(d.contains("C140 51.569 126.569 65 110 65"), "{d}");
        assert!(d.contains("L110 60") || d.contains("L10 60"), "{d}");
    }

    #[test]
    fn without_the_flattened_path_to_gate_against_there_is_no_answer() {
        assert_eq!(combine_json(&input("union", None)), None);
    }

    #[test]
    fn the_flattened_path_answers_when_it_already_is_the_answer() {
        let d = combine_json(&input("union", Some(&flat_union()))).unwrap();
        assert_eq!(combine_json(&input("union", Some(&d))), None);
    }

    #[test]
    fn an_unknown_op_or_malformed_input_is_nothing() {
        assert_eq!(combine_json(&input("xor", Some(&flat_union()))), None);
        assert_eq!(combine_json("{"), None);
    }
}
