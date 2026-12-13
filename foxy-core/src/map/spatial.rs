//! Scale-independent bounds of source vertices and consecutive edges.
//! Used by both the legacy Mercator renderer and the XYZ hit index.
use std::ops::{Div, Neg, Range, Sub};

pub const CULL_BLOCK_EDGES: usize = 128;
pub type Point = (f64, f64);

#[derive(Clone, Copy, Debug)]
pub struct ProjectedBounds {
    pub min_x: f64,
    pub max_x: f64,
    pub min_y: f64,
    pub max_y: f64,
}

impl ProjectedBounds {
    pub fn of(points: &[Point]) -> Option<Self> {
        let &(x, y) = points.first()?;
        let mut b = Self { min_x: x, max_x: x, min_y: y, max_y: y };
        for &(x, y) in points {
            if !x.is_finite() || !y.is_finite() { return None; }
            b.min_x = b.min_x.min(x);
            b.max_x = b.max_x.max(x);
            b.min_y = b.min_y.min(y);
            b.max_y = b.max_y.max(y);
        }
        Some(b)
    }
}

pub struct CullBlock {
    /// Vertex range, including the shared endpoint of adjacent blocks.
    pub range: Range<usize>,
    pub bounds: ProjectedBounds,
}

pub struct SegmentIndex {
    pub bounds: Option<ProjectedBounds>,
    pub blocks: Vec<CullBlock>,
}

impl SegmentIndex {
    pub fn new(points: &[Point]) -> Self {
        let bounds = ProjectedBounds::of(points);
        let mut blocks = Vec::new();
        if bounds.is_some() && points.len() > CULL_BLOCK_EDGES + 1 {
            for start in (0..points.len() - 1).step_by(CULL_BLOCK_EDGES) {
                let end = (start + CULL_BLOCK_EDGES + 1).min(points.len());
                let bounds = ProjectedBounds::of(&points[start..end]).unwrap();
                blocks.push(CullBlock { range: start..end, bounds });
            }
        }
        Self { bounds, blocks }
    }

    /// Use the same immutable points that constructed the index. Visit in
    /// original order; edges share block endpoints, vertex visits do not.
    /// Missing bounds fail open (the legacy adapter can have invalid points).
    /// A true callback stops traversal. Overlap must be conservative.
    pub fn visit_candidates(&self, points: &[Point], edges: bool,
        mut overlaps: impl FnMut(ProjectedBounds) -> bool,
        mut visit: impl FnMut(usize, &[Point]) -> bool,
    ) -> bool {
        if points.is_empty() || (edges && points.len() < 2) { return false; }
        if self.bounds.is_some_and(|b| !overlaps(b)) { return false; }
        if self.blocks.is_empty() { return visit(0, points); }
        for block in &self.blocks {
            if !overlaps(block.bounds) { continue; }
            let start = block.range.start + if !edges && block.range.start != 0 { 1 } else { 0 };
            if visit(start, &points[start..block.range.end]) { return true; }
        }
        false
    }
}

/// Query in logical screen pixels (or cursor-relative pixels). The supplied
/// transform must be axis-aligned and monotonic, possibly inverting Y.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct QueryRect {
    pub min_x: f64,
    pub max_x: f64,
    pub min_y: f64,
    pub max_y: f64,
}

impl QueryRect {
    pub fn around((x, y): Point, r: f64) -> Self {
        Self { min_x: x-r, max_x: x+r, min_y: y-r, max_y: y+r }
    }

    /// Normalize drag direction; reject invalid coordinates before min/max.
    pub fn from_corners(a: Point, b: Point) -> Option<Self> {
        if ![a.0,a.1,b.0,b.1].iter().all(|v| v.is_finite()) { return None; }
        Some(Self { min_x:a.0.min(b.0),max_x:a.0.max(b.0),
            min_y:a.1.min(b.1),max_y:a.1.max(b.1) })
    }

    pub fn is_valid(self) -> bool {
        [self.min_x,self.max_x,self.min_y,self.max_y].iter().all(|v| v.is_finite())
            && self.min_x <= self.max_x && self.min_y <= self.max_y
    }

    pub fn contains(self, x: f64, y: f64) -> bool {
        point_in_rect(x,y,self.min_x,self.max_x,self.min_y,self.max_y)
    }

    /// Exact containment for an axis-aligned monotonic transform, without
    /// the conservative padding used only for candidate culling.
    pub fn contains_bounds(self, b: ProjectedBounds, transform: &impl Fn(Point) -> Point) -> bool {
        let (ax,ay) = transform((b.min_x,b.min_y));
        let (bx,by) = transform((b.max_x,b.max_y));
        self.contains(ax,ay) && self.contains(bx,by)
    }

    pub fn intersects_segment(self, a: Point, b: Point) -> bool {
        self.is_valid() && [a.0,a.1,b.0,b.1].iter().all(|v| v.is_finite())
            && segment_intersects_rect(a.0,a.1,b.0,b.1,self.min_x,self.max_x,self.min_y,self.max_y)
    }

    fn overlaps(self, b: ProjectedBounds, transform: &impl Fn(Point) -> Point,
        padding: impl FnOnce(f64) -> f64,
    ) -> bool {
        let (ax, ay) = transform((b.min_x, b.min_y));
        let (bx, by) = transform((b.max_x, b.max_y));
        if ![ax, ay, bx, by, self.min_x, self.max_x, self.min_y, self.max_y]
            .iter().all(|v| v.is_finite()) { return true; }
        let pad = padding(ax.abs().max(ay.abs()).max(bx.abs()).max(by.abs()));
        ax.min(bx) <= self.max_x + pad && ax.max(bx) >= self.min_x - pad
            && ay.min(by) <= self.max_y + pad && ay.max(by) >= self.min_y - pad
    }

    /// Preserve Iced's original conservative f32 allowance verbatim.
    pub fn overlaps_legacy(self, b: ProjectedBounds, transform: &impl Fn(Point) -> Point) -> bool {
        self.overlaps(b, transform, |m| 1.0 + 8.0 * f32::EPSILON as f64 * m)
    }

    /// f64 screen transform; allow tiny roundoff in the final edge test.
    /// This padding only admits candidates, never widens the hit radius.
    pub fn overlaps_precise(self, b: ProjectedBounds, transform: &impl Fn(Point) -> Point) -> bool {
        self.overlaps(b, transform, |m| 1e-7 + 16.0 * f64::EPSILON * m)
    }
}

/// Inclusive point membership, shared by the f32 Iced and f64 XYZ paths.
pub fn point_in_rect<T: PartialOrd>(x: T, y: T, min_x: T, max_x: T, min_y: T, max_y: T) -> bool {
    x >= min_x && x <= max_x && y >= min_y && y <= max_y
}

/// Liang-Barsky clipping, including tangencies and degenerate segments.
/// The caller checks finite coordinates. Keep arithmetic in the adapter's
/// native precision; the legacy f32 entry point below retains its old guard.
fn segment_intersects_rect<T>(ax: T, ay: T, bx: T, by: T,
    min_x: T, max_x: T, min_y: T, max_y: T) -> bool
where T: Copy + PartialOrd + From<u8> + Neg<Output=T> + Sub<Output=T> + Div<Output=T> {
    let zero = T::from(0);
    let dx = bx - ax;
    let dy = by - ay;
    let mut enter = zero;
    let mut exit = T::from(1);
    for (p,q) in [(-dx,ax-min_x),(dx,max_x-ax),(-dy,ay-min_y),(dy,max_y-ay)] {
        if p == zero {
            if q < zero { return false; }
        } else {
            let r = q / p;
            if p < zero { if r > enter { enter = r; } }
            else if r < exit { exit = r; }
            if enter > exit { return false; }
        }
    }
    true
}

pub fn line_intersects_rect_f32(ax: f32, ay: f32, bx: f32, by: f32,
    min_x: f32, max_x: f32, min_y: f32, max_y: f32) -> bool {
    [ax,ay,bx,by].iter().all(|v| v.is_finite())
        && segment_intersects_rect(ax,ay,bx,by,min_x,max_x,min_y,max_y)
}

#[cfg(test)]
mod rectangle_tests {
    use super::*;

    #[test]
    fn normalized_rect_accepts_boundaries_degenerate_edges_and_crossings() {
        let r = QueryRect::from_corners((20.0,20.0),(0.0,0.0)).unwrap();
        assert!(r.is_valid());
        assert!(r.contains(20.0,0.0));
        assert!(r.intersects_segment((-10.0,10.0),(30.0,10.0)));
        assert!(r.intersects_segment((30.0,0.0),(-10.0,0.0)));
        assert!(r.intersects_segment((-10.0,-10.0),(0.0,0.0)));
        assert!(r.intersects_segment((20.0,20.0),(20.0,20.0)));
        assert!(!r.intersects_segment((20.01,20.0),(20.01,20.0)));
        assert!(!r.intersects_segment((-10.0,25.0),(30.0,25.0)));
        assert!(!r.intersects_segment((f64::NAN,0.0),(0.0,0.0)));
        assert!(QueryRect::from_corners((f64::NAN,0.0),(0.0,0.0)).is_none());
        assert!(!QueryRect::around((0.0,0.0),-1.0).is_valid());
        assert!(QueryRect::around((0.0,0.0),0.0).intersects_segment((-1.0,0.0),(1.0,0.0)));
    }

    #[test]
    fn legacy_f32_and_precise_f64_use_same_inclusive_clipping_on_exact_inputs() {
        let r = QueryRect::from_corners((0.0,0.0),(20.0,20.0)).unwrap();
        for ax in [-10,0,10,20,30] {
            for ay in [-10,0,10,20,30] {
                for bx in [-10,0,10,20,30] {
                    for by in [-10,0,10,20,30] {
                        assert_eq!(r.intersects_segment((ax as f64,ay as f64),(bx as f64,by as f64)),
                            line_intersects_rect_f32(ax as f32,ay as f32,bx as f32,by as f32,0.0,20.0,0.0,20.0));
                    }
                }
            }
        }
    }
}
