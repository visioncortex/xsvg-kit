//! A basic shape as path data, from its attributes.
use crate::segs::{format, parse};
use crate::{Pt, Seg};

const KAPPA: f64 = 0.552_284_749_830_793_6;

/// `rect`, `circle`, `ellipse`, `line`, `polyline`, `polygon` (and `path`
/// itself) as segments; none for any other element.
pub fn shape_to_path(name: &str, attrs: &[(String, String)]) -> Option<Vec<Seg>> {
    let get = |k: &str| attrs.iter().find(|(n, _)| n == k).map(|(_, v)| v.as_str());
    let n = |k: &str| {
        get(k)
            .and_then(|v| v.trim().parse::<f64>().ok())
            .filter(|v| v.is_finite())
            .unwrap_or(0.0)
    };
    match name {
        "path" => Some(parse(get("d").unwrap_or(""))),
        "line" => Some(vec![
            Seg::M(Pt::new(n("x1"), n("y1"))),
            Seg::L(Pt::new(n("x2"), n("y2"))),
        ]),
        "polyline" | "polygon" => {
            let v: Vec<f64> = get("points")
                .unwrap_or("")
                .split(|c: char| c.is_whitespace() || c == ',')
                .filter(|t| !t.is_empty())
                .filter_map(|t| t.parse().ok())
                .collect();
            let mut out = Vec::new();
            let mut i = 0;
            while i + 1 < v.len() {
                let p = Pt::new(v[i], v[i + 1]);
                out.push(if i == 0 { Seg::M(p) } else { Seg::L(p) });
                i += 2;
            }
            if name == "polygon" && !out.is_empty() {
                out.push(Seg::Z);
            }
            Some(out)
        }
        "circle" | "ellipse" => {
            let (cx, cy) = (n("cx"), n("cy"));
            let (rx, ry) = if name == "circle" {
                (n("r"), n("r"))
            } else {
                (n("rx"), n("ry"))
            };
            let (kx, ky) = (rx * KAPPA, ry * KAPPA);
            Some(vec![
                Seg::M(Pt::new(cx + rx, cy)),
                Seg::C(
                    Pt::new(cx + rx, cy + ky),
                    Pt::new(cx + kx, cy + ry),
                    Pt::new(cx, cy + ry),
                ),
                Seg::C(
                    Pt::new(cx - kx, cy + ry),
                    Pt::new(cx - rx, cy + ky),
                    Pt::new(cx - rx, cy),
                ),
                Seg::C(
                    Pt::new(cx - rx, cy - ky),
                    Pt::new(cx - kx, cy - ry),
                    Pt::new(cx, cy - ry),
                ),
                Seg::C(
                    Pt::new(cx + kx, cy - ry),
                    Pt::new(cx + rx, cy - ky),
                    Pt::new(cx + rx, cy),
                ),
                Seg::Z,
            ])
        }
        "rect" => {
            let (x, y, w, h) = (n("x"), n("y"), n("width"), n("height"));
            let mut rx = if get("rx").is_some() {
                n("rx")
            } else if get("ry").is_some() {
                n("ry")
            } else {
                0.0
            };
            let mut ry = if get("ry").is_some() { n("ry") } else { rx };
            rx = rx.max(0.0).min(w / 2.0);
            ry = ry.max(0.0).min(h / 2.0);
            if rx == 0.0 || ry == 0.0 {
                return Some(vec![
                    Seg::M(Pt::new(x, y)),
                    Seg::L(Pt::new(x + w, y)),
                    Seg::L(Pt::new(x + w, y + h)),
                    Seg::L(Pt::new(x, y + h)),
                    Seg::Z,
                ]);
            }
            let (kx, ky) = (rx * KAPPA, ry * KAPPA);
            Some(vec![
                Seg::M(Pt::new(x + rx, y)),
                Seg::L(Pt::new(x + w - rx, y)),
                Seg::C(
                    Pt::new(x + w - rx + kx, y),
                    Pt::new(x + w, y + ry - ky),
                    Pt::new(x + w, y + ry),
                ),
                Seg::L(Pt::new(x + w, y + h - ry)),
                Seg::C(
                    Pt::new(x + w, y + h - ry + ky),
                    Pt::new(x + w - rx + kx, y + h),
                    Pt::new(x + w - rx, y + h),
                ),
                Seg::L(Pt::new(x + rx, y + h)),
                Seg::C(
                    Pt::new(x + rx - kx, y + h),
                    Pt::new(x, y + h - ry + ky),
                    Pt::new(x, y + h - ry),
                ),
                Seg::L(Pt::new(x, y + ry)),
                Seg::C(
                    Pt::new(x, y + ry - ky),
                    Pt::new(x + rx - kx, y),
                    Pt::new(x + rx, y),
                ),
                Seg::Z,
            ])
        }
        _ => None,
    }
}
/// The same, as path data.
pub fn shape_to_d(name: &str, attrs: &[(String, String)]) -> Option<String> {
    shape_to_path(name, attrs).map(|s| format(&s))
}
