//! Path geometry for the editor (xsvg-kit docs/Editing.md §8): SVG path
//! data parsed into absolute segments and written back, a path's anchors
//! addressed by ORDINAL — on-curve points in order, a closed subpath's end
//! folded into its first, xsvg §5.4's convention for `x:corners` — their
//! curve handles, and the edit operations Direct Select performs: move,
//! transform and remove anchors; set, pull, smooth, mirror and retract
//! handles; reshape a segment; carry parts or the whole through an affine.
//! Pure: `d` in, `d` out, no document. The kit's hit tests and overlays
//! read `path_info`; its gestures write through `edit_path`.

use serde::{Deserialize, Serialize};

mod anchors;
mod handles;
mod info;
mod ops;
mod segs;
mod shapes;
#[cfg(test)]
mod tests;
#[cfg(test)]
mod tests_curves;

pub use anchors::{anchors, closing_segments, Anchor};
pub use handles::{
    anchor_handles, corner_anchor, handle_anchor, is_mirrored, is_smooth, nearest_t, point_at,
    pull_handles, reshape_segment, set_handle, smooth_anchor, split_segment, HandleKey, HandleRef,
};
pub use info::{path_info, AnchorInfo, ComponentInfo, IndexedPath, PathInfo, PieceInfo};
pub use ops::{edit_path, move_anchors, remove_anchors, transform_anchors, PathOp, Side};
pub use segs::{
    arc_to_cubics, bounds, format, parse, subpaths, transform_path, Arc, Matrix, Rect, Seg,
};
pub use shapes::{shape_to_d, shape_to_path};

/// A point, in the path's own space.
#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Pt {
    pub x: f64,
    pub y: f64,
}
impl Pt {
    pub const fn new(x: f64, y: f64) -> Pt {
        Pt { x, y }
    }
    /// Whether a subpath's last point lands on its start, so the segment
    /// ending here is the closing one and adds no anchor (xsvg §5.4). The
    /// tolerance is the compiler's (`xsvg-core` `compile/corners.rs`), which
    /// numbers the same anchors for `x:corners`; a looser one here would
    /// fold a seam the compiler counts, shifting every ordinal after it.
    pub(crate) fn lands_on(self, start: Pt) -> bool {
        (self.x - start.x).hypot(self.y - start.y) <= 1e-9
    }
    pub(crate) fn same(self, o: Pt) -> bool {
        (self.x - o.x).abs() < 1e-6 && (self.y - o.y).abs() < 1e-6
    }
    pub(crate) fn dist(self, o: Pt) -> f64 {
        (self.x - o.x).hypot(self.y - o.y)
    }
}
