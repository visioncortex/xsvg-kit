//! Segments: SVG path data as absolute `M L C Q A Z`, every relative,
//! `H`/`V` and shorthand form resolved at parse (what every editor holds);
//! formatted back at full precision; carried through an affine (an arc
//! survives a similarity as an arc, otherwise it becomes cubics); bounds.
use crate::Pt;

/// An elliptical arc, SVG's endpoint form.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Arc {
    pub rx: f64,
    pub ry: f64,
    pub rot: f64,
    pub large: bool,
    pub sweep: bool,
    pub p: Pt,
}

/// One absolute segment.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Seg {
    M(Pt),
    L(Pt),
    /// A cubic: its two controls and its end.
    C(Pt, Pt, Pt),
    /// A quadratic: its one control and its end.
    Q(Pt, Pt),
    A(Arc),
    Z,
}
impl Seg {
    /// The segment's end point; none for `Z`.
    pub fn end(&self) -> Option<Pt> {
        match *self {
            Seg::M(p) | Seg::L(p) | Seg::C(_, _, p) | Seg::Q(_, p) => Some(p),
            Seg::A(a) => Some(a.p),
            Seg::Z => None,
        }
    }
    pub fn is_drawn(&self) -> bool {
        !matches!(self, Seg::M(_) | Seg::Z)
    }
    pub fn kind(&self) -> &'static str {
        match self {
            Seg::M(_) => "M",
            Seg::L(_) => "L",
            Seg::C(..) => "C",
            Seg::Q(..) => "Q",
            Seg::A(_) => "A",
            Seg::Z => "Z",
        }
    }
}

/// An affine `[a b c d e f]`, SVG's matrix order.
pub type Matrix = [f64; 6];
pub(crate) fn apply(m: &Matrix, p: Pt) -> Pt {
    Pt::new(
        m[0] * p.x + m[2] * p.y + m[4],
        m[1] * p.x + m[3] * p.y + m[5],
    )
}
pub(crate) fn apply_vector(m: &Matrix, v: Pt) -> Pt {
    Pt::new(m[0] * v.x + m[2] * v.y, m[1] * v.x + m[3] * v.y)
}

/// An axis-aligned rect.
#[derive(Clone, Copy, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct Rect {
    pub x: f64,
    pub y: f64,
    pub width: f64,
    pub height: f64,
}

// ------------------------------------------------------------ parse

fn tokens(d: &str) -> Vec<String> {
    let b = d.as_bytes();
    let mut out = Vec::new();
    let mut i = 0;
    while i < b.len() {
        let c = b[i] as char;
        if c.is_ascii_alphabetic() {
            if "MmLlHhVvCcSsQqTtAaZz".contains(c) {
                out.push(c.to_string());
            }
            i += 1;
            continue;
        }
        if c.is_ascii_digit() || c == '.' || c == '-' || c == '+' {
            let start = i;
            i += 1; // the sign or first digit
            while i < b.len() && (b[i] as char).is_ascii_digit() {
                i += 1;
            }
            if i < b.len() && b[i] == b'.' {
                i += 1;
                while i < b.len() && (b[i] as char).is_ascii_digit() {
                    i += 1;
                }
            }
            if i < b.len() && (b[i] == b'e' || b[i] == b'E') {
                let mut j = i + 1;
                if j < b.len() && (b[j] == b'-' || b[j] == b'+') {
                    j += 1;
                }
                if j < b.len() && (b[j] as char).is_ascii_digit() {
                    while j < b.len() && (b[j] as char).is_ascii_digit() {
                        j += 1;
                    }
                    i = j;
                }
            }
            let t = &d[start..i];
            if t.parse::<f64>().is_ok() {
                out.push(t.to_string());
            }
            continue;
        }
        i += 1;
    }
    out
}

/// Path data as absolute segments, as the kit's parser has always read it:
/// relatives, `H`/`V`, `S`/`T` resolved; an arc's one-digit flags may be
/// glued to each other and to the number after them ("0 0110 10"); a
/// malformed tail is dropped.
pub fn parse(d: &str) -> Vec<Seg> {
    let mut tokens = tokens(d);
    let mut out = Vec::new();
    let mut i = 0usize;
    let mut cur = Pt::default();
    let mut start = Pt::default();
    let mut last_c: Option<Pt> = None;
    let mut last_q: Option<Pt> = None;
    let mut cmd = ' ';
    let is_cmd = |t: &str| t.len() == 1 && t.as_bytes()[0].is_ascii_alphabetic();
    while i < tokens.len() {
        if is_cmd(&tokens[i]) {
            cmd = tokens[i].chars().next().unwrap();
            i += 1;
            if cmd == 'Z' || cmd == 'z' {
                out.push(Seg::Z);
                cur = start;
                last_c = None;
                last_q = None;
                continue;
            }
        } else if cmd == ' ' {
            return out;
        }
        let rel = cmd.is_ascii_lowercase();
        let c = cmd.to_ascii_uppercase();
        // a number, or the end of the data
        macro_rules! num {
            () => {{
                if i >= tokens.len() || is_cmd(&tokens[i]) {
                    return out;
                }
                let v: f64 = tokens[i].parse().unwrap_or(f64::NAN);
                i += 1;
                if !v.is_finite() {
                    return out;
                }
                v
            }};
        }
        macro_rules! pt {
            () => {{
                let x = num!();
                let y = num!();
                if rel {
                    Pt::new(cur.x + x, cur.y + y)
                } else {
                    Pt::new(x, y)
                }
            }};
        }
        match c {
            'M' => {
                let p = pt!();
                out.push(Seg::M(p));
                cur = p;
                start = p;
                cmd = if rel { 'l' } else { 'L' };
                last_c = None;
                last_q = None;
            }
            'L' => {
                let p = pt!();
                out.push(Seg::L(p));
                cur = p;
                last_c = None;
                last_q = None;
            }
            'H' => {
                let x = num!();
                let p = Pt::new(if rel { cur.x + x } else { x }, cur.y);
                out.push(Seg::L(p));
                cur = p;
                last_c = None;
                last_q = None;
            }
            'V' => {
                let y = num!();
                let p = Pt::new(cur.x, if rel { cur.y + y } else { y });
                out.push(Seg::L(p));
                cur = p;
                last_c = None;
                last_q = None;
            }
            'C' => {
                let c1 = pt!();
                let c2 = pt!();
                let p = pt!();
                out.push(Seg::C(c1, c2, p));
                cur = p;
                last_c = Some(c2);
                last_q = None;
            }
            'S' => {
                let c1 = match last_c {
                    Some(lc) => Pt::new(2.0 * cur.x - lc.x, 2.0 * cur.y - lc.y),
                    None => cur,
                };
                let c2 = pt!();
                let p = pt!();
                out.push(Seg::C(c1, c2, p));
                cur = p;
                last_c = Some(c2);
                last_q = None;
            }
            'Q' => {
                let cq = pt!();
                let p = pt!();
                out.push(Seg::Q(cq, p));
                cur = p;
                last_q = Some(cq);
                last_c = None;
            }
            'T' => {
                let cq = match last_q {
                    Some(lq) => Pt::new(2.0 * cur.x - lq.x, 2.0 * cur.y - lq.y),
                    None => cur,
                };
                let p = pt!();
                out.push(Seg::Q(cq, p));
                cur = p;
                last_q = Some(cq);
                last_c = None;
            }
            'A' => {
                let rx = num!();
                let ry = num!();
                let rot = num!();
                // a flag is one digit and may be glued to what follows
                let flag = |tokens: &mut Vec<String>, i: &mut usize| -> Option<bool> {
                    let t = tokens.get(*i)?.clone();
                    if is_cmd(&t) {
                        return None;
                    }
                    let b = t.as_bytes();
                    if t.len() > 1 && (b[0] == b'0' || b[0] == b'1') && b[1] != b'.' {
                        tokens[*i] = t[1..].to_string();
                        return Some(b[0] == b'1');
                    }
                    *i += 1;
                    Some(t.parse::<f64>().unwrap_or(0.0) != 0.0)
                };
                let Some(large) = flag(&mut tokens, &mut i) else {
                    return out;
                };
                let Some(sweep) = flag(&mut tokens, &mut i) else {
                    return out;
                };
                let p = pt!();
                out.push(Seg::A(Arc {
                    rx: rx.abs(),
                    ry: ry.abs(),
                    rot,
                    large,
                    sweep,
                    p,
                }));
                cur = p;
                last_c = None;
                last_q = None;
            }
            _ => return out,
        }
    }
    out
}

// ----------------------------------------------------------- format

/// Shortest round-trip decimal, with negative zero normalised.
/// Geometry edits preserve f64 precision; callers choose output rounding.
pub(crate) fn num(n: f64) -> String {
    if n == 0.0 {
        "0".to_string()
    } else {
        n.to_string()
    }
}

fn pt(p: Pt) -> String {
    format!("{},{}", num(p.x), num(p.y))
}
/// Absolute segments as path data: `M0,0 L10,0 C0,10 10,10 10,0 Z`.
pub fn format(segs: &[Seg]) -> String {
    segs.iter()
        .map(|s| match *s {
            Seg::M(p) => format!("M{}", pt(p)),
            Seg::L(p) => format!("L{}", pt(p)),
            Seg::C(c1, c2, p) => format!("C{} {} {}", pt(c1), pt(c2), pt(p)),
            Seg::Q(c, p) => format!("Q{} {}", pt(c), pt(p)),
            Seg::A(a) => format!(
                "A{},{} {} {} {} {}",
                num(a.rx),
                num(a.ry),
                num(a.rot),
                a.large as u8,
                a.sweep as u8,
                pt(a.p)
            ),
            Seg::Z => "Z".to_string(),
        })
        .collect::<Vec<_>>()
        .join(" ")
}

// ------------------------------------------------------------- arcs

/// An arc in centre-parameter form (SVG's endpoint form resolved, the
/// radii scaled up when the ends are too far apart for them): the centre,
/// the radii, the axis, the start angle `t1` and the signed sweep `dt`.
#[derive(Clone, Copy, Debug)]
pub(crate) struct ArcFrame {
    pub cx: f64,
    pub cy: f64,
    pub rx: f64,
    pub ry: f64,
    pub cos: f64,
    pub sin: f64,
    pub t1: f64,
    pub dt: f64,
}
impl ArcFrame {
    /// The point at the angle `t` (from the axis, on the ellipse).
    pub fn at(&self, t: f64) -> Pt {
        Pt::new(
            self.cx + self.rx * t.cos() * self.cos - self.ry * t.sin() * self.sin,
            self.cy + self.rx * t.cos() * self.sin + self.ry * t.sin() * self.cos,
        )
    }
    /// The derivative at the angle `t`.
    pub fn deriv(&self, t: f64) -> Pt {
        Pt::new(
            -self.rx * t.sin() * self.cos - self.ry * t.cos() * self.sin,
            -self.rx * t.sin() * self.sin + self.ry * t.cos() * self.cos,
        )
    }
}
/// The arc from `from` in centre-parameter form; none for a degenerate
/// arc (a zero radius, or ends that coincide), which SVG draws as a line.
pub(crate) fn arc_frame(from: Pt, a: &Arc) -> Option<ArcFrame> {
    let (mut rx, mut ry) = (a.rx, a.ry);
    if rx == 0.0 || ry == 0.0 || (from.x == a.p.x && from.y == a.p.y) {
        return None;
    }
    let phi = a.rot.to_radians();
    let (cos, sin) = (phi.cos(), phi.sin());
    let dx = (from.x - a.p.x) / 2.0;
    let dy = (from.y - a.p.y) / 2.0;
    let x1 = cos * dx + sin * dy;
    let y1 = -sin * dx + cos * dy;
    let lambda = x1 * x1 / (rx * rx) + y1 * y1 / (ry * ry);
    if lambda > 1.0 {
        rx *= lambda.sqrt();
        ry *= lambda.sqrt();
    }
    let sign = if a.large == a.sweep { -1.0 } else { 1.0 };
    let n = rx * rx * ry * ry - rx * rx * y1 * y1 - ry * ry * x1 * x1;
    let den = rx * rx * y1 * y1 + ry * ry * x1 * x1;
    let coef = sign * (n / den).max(0.0).sqrt();
    let cxp = coef * rx * y1 / ry;
    let cyp = -coef * ry * x1 / rx;
    let cx = cos * cxp - sin * cyp + (from.x + a.p.x) / 2.0;
    let cy = sin * cxp + cos * cyp + (from.y + a.p.y) / 2.0;
    let ang = |ux: f64, uy: f64, vx: f64, vy: f64| {
        let d = ((ux * vx + uy * vy) / (ux.hypot(uy) * vx.hypot(vy)))
            .clamp(-1.0, 1.0)
            .acos();
        if ux * vy - uy * vx < 0.0 {
            -d
        } else {
            d
        }
    };
    let t1 = ang(1.0, 0.0, (x1 - cxp) / rx, (y1 - cyp) / ry);
    let mut dt = ang(
        (x1 - cxp) / rx,
        (y1 - cyp) / ry,
        (-x1 - cxp) / rx,
        (-y1 - cyp) / ry,
    );
    if !a.sweep && dt > 0.0 {
        dt -= std::f64::consts::TAU;
    }
    if a.sweep && dt < 0.0 {
        dt += std::f64::consts::TAU;
    }
    Some(ArcFrame {
        cx,
        cy,
        rx,
        ry,
        cos,
        sin,
        t1,
        dt,
    })
}

/// An arc from `from` as cubics, the standard centre-parameter conversion,
/// one cubic per quarter turn at most. A degenerate arc (a zero radius, or
/// ends that coincide) is the line between its ends, as SVG draws it.
pub fn arc_to_cubics(from: Pt, a: &Arc) -> Vec<(Pt, Pt, Pt)> {
    let Some(f) = arc_frame(from, a) else {
        return vec![(from, a.p, a.p)];
    };
    let count = ((f.dt.abs() / std::f64::consts::FRAC_PI_2).ceil() as usize).max(1);
    let step = f.dt / count as f64;
    let alpha = 4.0 / 3.0 * (step / 4.0).tan();
    (0..count)
        .map(|k| {
            let t0 = f.t1 + k as f64 * step;
            let t2 = t0 + step;
            let p0 = f.at(t0);
            let p3 = if k == count - 1 { a.p } else { f.at(t2) };
            let d0 = f.deriv(t0);
            let d3 = f.deriv(t2);
            (
                Pt::new(p0.x + alpha * d0.x, p0.y + alpha * d0.y),
                Pt::new(p3.x - alpha * d3.x, p3.y - alpha * d3.y),
                p3,
            )
        })
        .collect()
}

/// The path under an affine. A similarity keeps an arc an arc (radii
/// scaled, the axis turned, the sweep flipped by a reflection); anything
/// else turns it into cubics first.
pub fn transform_path(segs: &[Seg], m: &Matrix) -> Vec<Seg> {
    let det = m[0] * m[3] - m[1] * m[2];
    let sx = m[0].hypot(m[1]);
    let sy = m[2].hypot(m[3]);
    let similarity = (m[0] * m[2] + m[1] * m[3]).abs()
        < 1e-9 * if sx * sy == 0.0 { 1.0 } else { sx * sy }
        && (sx - sy).abs() < 1e-9 * if sx == 0.0 { 1.0 } else { sx };
    let mut out = Vec::with_capacity(segs.len());
    let mut cur = Pt::default();
    let mut start = cur;
    for s in segs {
        match *s {
            Seg::Z => {
                out.push(Seg::Z);
                cur = start;
            }
            Seg::A(a) => {
                if similarity {
                    let ax = apply_vector(
                        m,
                        Pt::new(a.rot.to_radians().cos(), a.rot.to_radians().sin()),
                    );
                    out.push(Seg::A(Arc {
                        rx: a.rx * sx,
                        ry: a.ry * sx,
                        rot: ax.y.atan2(ax.x).to_degrees(),
                        large: a.large,
                        sweep: if det < 0.0 { !a.sweep } else { a.sweep },
                        p: apply(m, a.p),
                    }));
                } else {
                    for (c1, c2, p) in arc_to_cubics(cur, &a) {
                        out.push(Seg::C(apply(m, c1), apply(m, c2), apply(m, p)));
                    }
                }
                cur = a.p;
            }
            Seg::M(p) => {
                out.push(Seg::M(apply(m, p)));
                cur = p;
                start = p;
            }
            Seg::L(p) => {
                out.push(Seg::L(apply(m, p)));
                cur = p;
            }
            Seg::C(c1, c2, p) => {
                out.push(Seg::C(apply(m, c1), apply(m, c2), apply(m, p)));
                cur = p;
            }
            Seg::Q(c, p) => {
                out.push(Seg::Q(apply(m, c), apply(m, p)));
                cur = p;
            }
        }
    }
    out
}

/// The components (subpaths), each from its `M`; segments before any `M`
/// are dropped.
pub fn subpaths(segs: &[Seg]) -> Vec<Vec<Seg>> {
    let mut out: Vec<Vec<Seg>> = Vec::new();
    for s in segs {
        match s {
            Seg::M(_) => out.push(vec![*s]),
            _ => {
                if let Some(last) = out.last_mut() {
                    last.push(*s);
                }
            }
        }
    }
    out
}

/// Axis-aligned bounds, curves sampled (an arc as its cubics): tight
/// enough for a selection box.
pub fn bounds(segs: &[Seg]) -> Option<Rect> {
    let (mut x0, mut y0, mut x1, mut y1) = (
        f64::INFINITY,
        f64::INFINITY,
        f64::NEG_INFINITY,
        f64::NEG_INFINITY,
    );
    let mut add = |p: Pt| {
        x0 = x0.min(p.x);
        y0 = y0.min(p.y);
        x1 = x1.max(p.x);
        y1 = y1.max(p.y);
    };
    let mut cubic = |a: Pt, c1: Pt, c2: Pt, b: Pt| {
        for i in 1..=16 {
            let t = i as f64 / 16.0;
            let u = 1.0 - t;
            add(Pt::new(
                u * u * u * a.x + 3.0 * u * u * t * c1.x + 3.0 * u * t * t * c2.x + t * t * t * b.x,
                u * u * u * a.y + 3.0 * u * u * t * c1.y + 3.0 * u * t * t * c2.y + t * t * t * b.y,
            ));
        }
    };
    let mut cur = Pt::default();
    let mut start = cur;
    for s in segs {
        match *s {
            Seg::Z => cur = start,
            Seg::M(p) => {
                cubic(p, p, p, p);
                cur = p;
                start = p;
            }
            Seg::L(p) => {
                cubic(cur, cur, p, p);
                cur = p;
            }
            Seg::C(c1, c2, p) => {
                cubic(cur, c1, c2, p);
                cur = p;
            }
            Seg::Q(c, p) => {
                cubic(
                    cur,
                    Pt::new(
                        cur.x + 2.0 / 3.0 * (c.x - cur.x),
                        cur.y + 2.0 / 3.0 * (c.y - cur.y),
                    ),
                    Pt::new(p.x + 2.0 / 3.0 * (c.x - p.x), p.y + 2.0 / 3.0 * (c.y - p.y)),
                    p,
                );
                cur = p;
            }
            Seg::A(a) => {
                for (c1, c2, p) in arc_to_cubics(cur, &a) {
                    cubic(cur, c1, c2, p);
                    cur = p;
                }
                cur = a.p;
            }
        }
    }
    (x0 <= x1).then_some(Rect {
        x: x0,
        y: y0,
        width: x1 - x0,
        height: y1 - y0,
    })
}
