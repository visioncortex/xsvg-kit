use kurbo::{flatten, BezPath, PathEl, Point};
use wasm_bindgen::prelude::*;

/// Independent contours separated by a NaN pair. Walk each curve once.
#[wasm_bindgen(js_name = pathOutline)]
pub fn path_outline(d: &str, tolerance: f64) -> Option<Vec<f64>> {
    let path = BezPath::from_svg(d).ok()?;
    if !tolerance.is_finite() || tolerance <= 0.0 {
        return None;
    }
    let mut coords = Vec::new();
    let mut start = Point::ORIGIN;
    flatten(path.elements().iter().copied(), tolerance, |el| {
        let point = match el {
            PathEl::MoveTo(p) => {
                if !coords.is_empty() {
                    coords.extend([f64::NAN; 2]);
                }
                start = p;
                p
            }
            PathEl::LineTo(p) => p,
            PathEl::ClosePath => start,
            _ => unreachable!("flatten emits only line segments"),
        };
        coords.extend([point.x, point.y]);
    });
    Some(coords)
}
