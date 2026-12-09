//! Anchors by ordinal (xsvg §5.4): the end point of each drawn segment, in
//! order, a closed subpath's closing segment folded — its end IS the first
//! anchor. `M p₀ … C … p₀ Z` is the closed form every path editor writes
//! (SVG's `Z` only draws a line), so that last segment is the closing edge
//! and contributes no anchor of its own; a straight seam `L p₀ Z` folds the
//! same way.
use crate::{Pt, Seg};

/// An anchor: its ordinal, the index of the segment ending at it (an `M`
/// for a subpath's first), its component, its point.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Anchor {
    pub ordinal: usize,
    pub seg: usize,
    pub component: usize,
    pub p: Pt,
}

/// Each closing segment with the index of its subpath's `M`: the last
/// drawn segment when it ends where the subpath starts, before a `Z`.
pub fn closing_segments(segs: &[Seg]) -> Vec<(usize, usize)> {
    let mut out = Vec::new();
    let mut start: Option<usize> = None;
    let mut last: Option<usize> = None;
    for (i, s) in segs.iter().enumerate() {
        match s {
            Seg::M(_) => {
                start = Some(i);
                last = None;
            }
            Seg::Z => {
                if let (Some(st), Some(l)) = (start, last) {
                    if l > st && segs[l].end().unwrap().lands_on(segs[st].end().unwrap()) {
                        out.push((l, st));
                    }
                }
                last = None;
            }
            _ => last = Some(i),
        }
    }
    out
}
pub(crate) fn closing_start(segs: &[Seg], seg: usize) -> Option<usize> {
    closing_segments(segs)
        .into_iter()
        .find(|&(c, _)| c == seg)
        .map(|(_, s)| s)
}

/// The anchors in ordinal order.
pub fn anchors(segs: &[Seg]) -> Vec<Anchor> {
    let mut closing = closing_segments(segs).into_iter().peekable();
    let mut out = Vec::new();
    let mut component = usize::MAX;
    for (i, s) in segs.iter().enumerate() {
        if matches!(s, Seg::M(_)) {
            component = component.wrapping_add(1);
        }
        if let Some(p) = s.end() {
            if closing.next_if(|&(seg, _)| seg == i).is_some() {
                continue;
            }
            out.push(Anchor {
                ordinal: out.len(),
                seg: i,
                component,
                p,
            });
        }
    }
    out
}
/// The segment index of the anchor at `ordinal`.
pub(crate) fn seg_of(segs: &[Seg], ordinal: usize) -> Option<usize> {
    anchors(segs).get(ordinal).map(|a| a.seg)
}
/// The point a segment starts from: the end of the drawn or `M` segment
/// before it (after a `Z`, its subpath's start — but a drawn segment never
/// follows a `Z` without an `M` in well-formed data).
pub(crate) fn from_of(segs: &[Seg], seg: usize) -> Option<Pt> {
    let mut i = seg;
    while i > 0 {
        i -= 1;
        if let Some(p) = segs[i].end() {
            return Some(p);
        }
    }
    None
}
