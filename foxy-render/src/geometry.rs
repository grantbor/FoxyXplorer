//! Display-only geometry preparation, independent of GUI and raster storage.
//! World points are normalized Web Mercator; clipping takes screen points.
//! Never use these simplified or clipped paths as editable source geometry.
use foxy_core::map::xyz::{Camera, Viewport};

pub type Point = (f64, f64);

#[derive(Clone, Copy, Debug)]
pub struct Bounds { pub min_x: f64, pub min_y: f64, pub max_x: f64, pub max_y: f64 }
impl Bounds {
    #[inline]
    pub fn of(points: &[Point]) -> Option<Self> {
        let &(x,y) = points.first()?;
        let mut b = Self { min_x: x, min_y: y, max_x: x, max_y: y };
        for &(x,y) in points {
            b.min_x = b.min_x.min(x); b.max_x = b.max_x.max(x);
            b.min_y = b.min_y.min(y); b.max_y = b.max_y.max(y);
        }
        Some(b)
    }
    #[inline]
    pub fn intersects(self, b: Self) -> bool {
        self.min_x <= b.max_x && self.max_x >= b.min_x && self.min_y <= b.max_y && self.max_y >= b.min_y
    }
    #[inline]
    pub fn contains(self, (x,y): Point) -> bool {
        x >= self.min_x && x <= self.max_x && y >= self.min_y && y <= self.max_y
    }
}

#[inline]
pub fn project(lat: f64, lon: f64) -> Option<Point> {
    Camera::from_lat_lon(lat, lon, 0.0).map(Camera::world_position)
}

/// Project one source segment without joining across invalid points or the
/// antimeridian. Runs keep source order; no editable vertex is modified.
pub struct ProjectedSegment {
    pub runs: Vec<Vec<Point>>,
    pub broken: bool,
    pub skipped: usize,
}

pub fn project_segment(segment: impl IntoIterator<Item = (f64, f64)>) -> ProjectedSegment {
    // No phantom line between the two sides of the Mercator
    // world, or across an unprojectable vertex. Broken polygons
    // are drawn only as open lines in this experiment.
    let mut run: Vec<Point> = Vec::new();
    let mut runs = Vec::new();
    let mut broken = false;
    let mut skipped = 0;
    for (lat, lon) in segment {
        match project(lat, lon) {
            Some(q) => {
                if run.last().is_some_and(|last| (last.0 - q.0).abs() > 0.5) {
                    runs.push(std::mem::take(&mut run)); broken = true;
                }
                run.push(q);
            }
            None => { skipped += 1; broken = true; if !run.is_empty() { runs.push(std::mem::take(&mut run)); } }
        }
    }
    if !run.is_empty() { runs.push(run); }
    ProjectedSegment { runs, broken, skipped }
}

// S3.4: simplify only display paths of open, non-grid tracks. Use f64 world
// coordinates (no loss of precision at high zoom). A screen-space tolerance
// is converted with the current scale and physical DPI, not a fixed number
// of metres. Neither the source geometry nor the segment boundaries change.
pub const TRACK_LOD_PX: f64 = 0.75;
// Bound the worst-case work and recursion depth of Douglas-Peucker. Each
// chunk shares an endpoint with the next; there is still just one draw path
// per part. Chunk boundaries may retain a few otherwise unnecessary points.
const LOD_CHUNK_EDGES: usize = 255;

fn segment_distance2(p: Point, a: Point, b: Point) -> f64 {
    let (dx, dy) = (b.0 - a.0, b.1 - a.1);
    let (px, py) = (p.0 - a.0, p.1 - a.1);
    let length2 = dx * dx + dy * dy;
    if length2 == 0.0 { return px * px + py * py; }
    let t = ((px * dx + py * dy) / length2).clamp(0.0, 1.0);
    (px - t * dx).powi(2) + (py - t * dy).powi(2)
}

// The first point has already been appended by the caller. Append the
// remaining retained points in order, always including the last point.
fn append_simplified(points: &[Point], tolerance2: f64, out: &mut Vec<Point>) {
    let last = points.len() - 1;
    let mut furthest = None;
    let mut max_dist = tolerance2;
    for i in 1..last {
        let d = segment_distance2(points[i], points[0], points[last]);
        if d > max_dist { max_dist = d; furthest = Some(i); }
    }
    if let Some(i) = furthest {
        append_simplified(&points[..=i], tolerance2, out);
        append_simplified(&points[i..], tolerance2, out);
    } else {
        out.push(points[last]);
    }
}

pub fn simplify_track(points: &[Point], tolerance: f64, out: &mut Vec<Point>) {
    out.clear();
    if points.len() <= 2 || !tolerance.is_finite() || tolerance <= 0.0 {
        out.extend_from_slice(points);
        return;
    }
    out.push(points[0]);
    for start in (0..points.len()-1).step_by(LOD_CHUNK_EDGES) {
        let end = (start + LOD_CHUNK_EDGES).min(points.len()-1);
        append_simplified(&points[start..=end], tolerance * tolerance, out);
    }
}

/// Extra clipping margin for line caps and joins.
pub const GRID_CLIP_PAD: f64 = 8.0;

/// Liang-Barsky clipping in f64 logical screen coordinates. The extra margin
/// places artificial caps outside the visible viewport. Return the original
/// endpoints' inclusion flags so consecutive edges retain their real joins.
pub fn clip_grid_edge(a: Point, b: Point, v: Viewport) -> Option<(Point, Point, bool, bool)> {
    let (dx, dy) = (b.0 - a.0, b.1 - a.1);
    let mut lo = 0.0_f64;
    let mut hi = 1.0_f64;
    for (p, q) in [(-dx, a.0 + GRID_CLIP_PAD), (dx, v.w + GRID_CLIP_PAD - a.0),
                   (-dy, a.1 + GRID_CLIP_PAD), (dy, v.h + GRID_CLIP_PAD - a.1)] {
        if p == 0.0 {
            if q < 0.0 { return None; }
        } else if p < 0.0 {
            lo = lo.max(q / p);
        } else {
            hi = hi.min(q / p);
        }
        if lo > hi { return None; }
    }
    let at = |t: f64| (a.0 + dx * t, a.1 + dy * t);
    Some((if lo == 0.0 { a } else { at(lo) }, if hi == 1.0 { b } else { at(hi) }, lo == 0.0, hi == 1.0))
}

// Clip only the polygon fill in f64. The clip boundary is outside the
// displayed tile. The outline uses the original ring, not artificial edges.
pub fn clip_polygon_fill(mut points: Vec<Point>, v: Viewport) -> Vec<Point> {
    for (axis, limit, lower) in [(0,0.0,true),(0,v.w,false),(1,0.0,true),(1,v.h,false)] {
        let coord = |p: Point| if axis == 0 { p.0 } else { p.1 };
        let inside = |p: Point| if lower { coord(p) >= limit } else { coord(p) <= limit };
        let Some(mut a) = points.last().copied() else { break; };
        let mut output = Vec::new();
        for b in points {
            let (ai,bi) = (inside(a),inside(b));
            if ai != bi {
                let t = (limit-coord(a))/(coord(b)-coord(a));
                output.push(if axis == 0 { (limit,a.1+(b.1-a.1)*t) }
                            else { (a.0+(b.0-a.0)*t,limit) });
            }
            if bi { output.push(b); }
            a = b;
        }
        points = output;
    }
    points
}

const TILE_BLOCK_EDGES: usize = 128;
pub struct EdgeBlock { pub start: usize, pub end: usize, pub bounds: Bounds }

/// Bounds of consecutive open-path edges, with a shared endpoint between
/// blocks. These blocks are culling aids, not independently drawn paths.
pub fn build_edge_blocks(points: &[Point], blocks: &mut Vec<EdgeBlock>) {
    blocks.clear();
    if points.len() <= TILE_BLOCK_EDGES + 1 { return; }
    let edges = points.len()-1;
    for start in (0..edges).step_by(TILE_BLOCK_EDGES) {
        let end = (start+TILE_BLOCK_EDGES).min(edges);
        let bounds = Bounds::of(&points[start..=end]).expect("nonempty edge block");
        blocks.push(EdgeBlock { start,end,bounds });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn track_lod_preserves_endpoints_and_bounds_error_in_original_order() {
        // A path with jitter, reversals, a closed excursion and more than
        // one chunk. Verify each removed point against the corresponding
        // retained segment, not just against some nearby unrelated segment.
        let mut points: Vec<Point> = (0..1200).map(|i| {
            let x = i as f64 * 0.1;
            (x + (x * 0.4).sin() * 5.0, (x * 0.2).sin() * 9.0 + (x * 17.0).sin() * 0.2)
        }).collect();
        points.extend([(120.0, 0.0), (150.0, 40.0), (120.0, 0.0)]);
        let mut out = Vec::new();
        let tol = 0.75;
        simplify_track(&points, tol, &mut out);
        assert_eq!(out.first(), points.first());
        assert_eq!(out.last(), points.last());
        assert!(out.len() < points.len() / 4);
        assert!(out.contains(&(150.0, 40.0)));
        let mut start = 0;
        for (i, pair) in out.windows(2).enumerate() {
            let end = if i == out.len()-2 { points.len()-1 } else {
                start + 1 + points[start+1..].iter().position(|p| *p == pair[1]).unwrap()
            };
            assert!(points[start..=end].iter().all(|&p| segment_distance2(p, pair[0], pair[1]) <= tol * tol + 1e-12));
            start = end;
        }
        assert_eq!(start, points.len()-1);
    }
    #[test]
    fn track_lod_handles_empty_duplicate_and_backtracking_paths() {
        let mut out = Vec::new();
        simplify_track(&[], 0.75, &mut out); assert!(out.is_empty());
        let same = [(0.0, 0.0); 12];
        simplify_track(&same, 0.75, &mut out); assert_eq!(out, vec![same[0],same[11]]);
        let looped = [(0.0, 0.0), (5.0, 0.0), (0.0, 0.0)];
        simplify_track(&looped, 0.75, &mut out); assert_eq!(out.as_slice(), &looped);
        let reversed = [(0.0, 0.0), (3.0, 0.0), (1.0, 0.0)];
        simplify_track(&reversed, 0.75, &mut out); assert_eq!(out.as_slice(), &reversed);
        simplify_track(&looped, 0.0, &mut out); assert_eq!(out.as_slice(), &looped);
    }
    #[test]
    fn projection_keeps_runs_and_rejects_invalid_vertices() {
        let source = [(54.0, 179.0), (54.0, -179.0), (54.0, -178.0),
            (f64::NAN, 0.0), (54.0, 83.0), (54.0, 83.000_000_01)];
        let result = project_segment(source);
        assert!(result.broken);
        assert_eq!(result.skipped, 1);
        assert_eq!(result.runs.iter().map(Vec::len).collect::<Vec<_>>(), vec![1,2,2]);
        assert_eq!(result.runs[1][0], project(54.0, -179.0).unwrap());
        assert_ne!(result.runs[2][0], result.runs[2][1]);
        let valid = project_segment([(54.0, 83.0), (54.0, 84.0)]);
        assert!(!valid.broken);
        assert_eq!(valid.skipped, 0);
        assert_eq!(valid.runs.len(), 1);
    }

    #[test]
    fn edge_blocks_cover_each_edge_once_and_reuse_output() {
        let points: Vec<_> = (0..=300).map(|i| (f64::from(i), f64::from(i % 7))).collect();
        let mut blocks = Vec::new();
        build_edge_blocks(&points, &mut blocks);
        assert_eq!(blocks.iter().map(|b| (b.start,b.end)).collect::<Vec<_>>(),
            vec![(0,128),(128,256),(256,300)]);
        for b in &blocks {
            assert!(points[b.start..=b.end].iter().all(|&p| b.bounds.contains(p)));
        }
        build_edge_blocks(&points[..2], &mut blocks);
        assert!(blocks.is_empty());
    }

    #[test]
    fn clipping_keeps_source_endpoint_flags_and_polygon_inside_view() {
        let v = Viewport::new(100.0, 100.0, 1.25).unwrap();
        let (a,b,starts,ends) = clip_grid_edge((-20.0, 20.0), (50.0, 20.0), v).unwrap();
        assert!((a.0 + 8.0).abs() < 1e-10);
        assert_eq!((b,starts,ends), ((50.0,20.0),false,true));
        assert!(clip_grid_edge((-20.0,5.0),(-20.0,90.0),v).is_none());
        let ring = vec![(-10.0,-10.0),(110.0,-10.0),(110.0,110.0),(-10.0,110.0)];
        let clipped = clip_polygon_fill(ring.clone(), v);
        assert_eq!(clipped.len(), 4);
        assert!(clipped.iter().all(|&(x,y)| (0.0..=100.0).contains(&x) && (0.0..=100.0).contains(&y)));
        assert_eq!(ring[0], (-10.0,-10.0));
    }

    #[test]
    fn lod_disabled_or_nonfinite_keeps_every_source_point() {
        let points = [(0.0,0.0),(0.5,0.000_000_001),(1.0,0.0)];
        let mut out = vec![(9.0,9.0)];
        for tolerance in [0.0,-1.0,f64::NAN,f64::INFINITY] {
            simplify_track(&points,tolerance,&mut out);
            assert_eq!(out.as_slice(), &points);
        }
    }
}
