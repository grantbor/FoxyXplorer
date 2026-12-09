use iced::widget::canvas::{self, Cache, Geometry, Path as CanvasPath};
use std::cell::{OnceCell, Ref, RefCell};
use std::collections::{HashMap, HashSet};
use std::ops::Range;
use std::sync::{Arc, Weak};
use crate::domain::{Track, TrackSegment};
use iced::{Color, Point, Rectangle, Renderer, Theme};
use crate::util::geo::merc_of;
use crate::{App, Message};

// Cache bounds in the same coordinate system as the projected vertices. Blocks
// contain consecutive EDGES, sharing one endpoint with the neighboring block.
// This also retains a crossing edge whose two endpoints are off screen.
const CULL_BLOCK_EDGES: usize = 128;

#[derive(Clone, Copy, Debug)]
struct ProjectedBounds {
    min_x: f64,
    max_x: f64,
    min_y: f64,
    max_y: f64,
}

impl ProjectedBounds {
    fn of(points: &[(f64, f64)]) -> Option<Self> {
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

#[derive(Clone, Copy)]
struct CullView {
    cx: f64,
    cy: f64,
    scale: f64,
    hw: f64,
    hh: f64,
    margin: f64,
}

impl CullView {
    fn overlaps(self, b: ProjectedBounds) -> bool {
        // Use the same transform as the renderer, including its f32 rounding.
        // Invalid inputs must never be a reason to discard a path.
        if !self.scale.is_finite() || self.scale <= 0.0 || !self.margin.is_finite() {
            return true;
        }
        let left = (self.hw + (b.min_x - self.cx) / self.scale) as f32 as f64;
        let right = (self.hw + (b.max_x - self.cx) / self.scale) as f32 as f64;
        let top = (self.hh - (b.max_y - self.cy) / self.scale) as f32 as f64;
        let bottom = (self.hh - (b.min_y - self.cy) / self.scale) as f32 as f64;
        if ![left, right, top, bottom, self.hw, self.hh].iter().all(|v| v.is_finite()) {
            return true;
        }
        left <= 2.0 * self.hw + self.margin && right >= -self.margin
            && top <= 2.0 * self.hh + self.margin && bottom >= -self.margin
    }
}

// Only ordinary, unselected solid lines use LOD. The tolerance is in
// logical screen pixels; the uniform Mercator transform converts it to metres.
const LOD_ERROR_PX: f64 = 0.25;

fn lod_tolerance_squared(scale: f64) -> Option<f64> {
    let error = scale * LOD_ERROR_PX;
    let squared = error * error;
    (scale > 0.0 && squared.is_finite() && squared > 0.0).then_some(squared)
}

// Maximum squared distance to the finite chord, not its infinite supporting
// line. Do not collapse a closed excursion to a zero-length chord. Fail open
// on non-finite arithmetic (even if the original coordinates were finite).
fn chord_error_squared(points: &[(f64, f64)]) -> f64 {
    let (ax, ay) = points[0];
    let (bx, by) = points[points.len() - 1];
    let (dx, dy) = (bx - ax, by - ay);
    let length2 = dx * dx + dy * dy;
    if !length2.is_finite() || length2 <= 0.0 { return f64::INFINITY; }
    let mut error: f64 = 0.0;
    for &(x, y) in &points[1..points.len() - 1] {
        let (vx, vy) = (x - ax, y - ay);
        let t = (vx * dx + vy * dy) / length2;
        if !t.is_finite() { return f64::INFINITY; }
        let t = t.clamp(0.0, 1.0);
        let (ex, ey) = (vx - t * dx, vy - t * dy);
        let d2 = ex * ex + ey * ey;
        if !d2.is_finite() { return f64::INFINITY; }
        error = error.max(d2);
    }
    error
}

// A balanced, scale-independent subdivision of one culling block. Each
// interior node stores the maximum deviation of ALL original vertices from
// its chord. A midpoint identifies the node without extra pointers. Build
// lazily on the first ordinary draw of the block, then skip entire subtrees
// at suitable scales. Build O(n log n), depth <= log2(128); storage O(n).
struct LodTree {
    errors: Vec<f64>,
}

impl LodTree {
    fn new(points: &[(f64, f64)]) -> Self {
        let mut errors = vec![0.0; points.len()];
        fn build(points: &[(f64, f64)], errors: &mut [f64], start: usize, end: usize) {
            if end - start <= 1 { return; }
            let mid = start + (end - start) / 2;
            let error = chord_error_squared(&points[start..=end]);
            errors[mid] = error;
            // Exactly straight chords are acceptable at every positive tolerance.
            if error == 0.0 { return; }
            build(points, errors, start, mid);
            build(points, errors, mid, end);
        }
        if points.len() >= 2 { build(points, &mut errors, 0, points.len() - 1); }
        Self { errors }
    }

    // Emit only the tail, so adjacent blocks share their endpoint exactly
    // once in the same path. A rejected chord descends to original edges.
    fn visit_tail(&self, offset: usize, tolerance2: f64, emit: &mut impl FnMut(usize)) {
        fn visit(errors: &[f64], start: usize, end: usize, offset: usize,
            tolerance2: f64, emit: &mut impl FnMut(usize)) {
            if end - start <= 1 {
                emit(offset + end);
                return;
            }
            let mid = start + (end - start) / 2;
            if errors[mid] <= tolerance2 {
                emit(offset + end);
            } else {
                visit(errors, start, mid, offset, tolerance2, emit);
                visit(errors, mid, end, offset, tolerance2, emit);
            }
        }
        if self.errors.len() >= 2 {
            visit(&self.errors, 0, self.errors.len() - 1, offset, tolerance2, emit);
        }
    }
}

struct CullBlock {
    range: Range<usize>,
    bounds: ProjectedBounds,
    lod: OnceCell<LodTree>,
}

struct SegmentCull {
    bounds: Option<ProjectedBounds>,
    blocks: Vec<CullBlock>,
    lod: OnceCell<LodTree>, // short segments have no separate culling blocks
}

impl SegmentCull {
    fn new(points: &[(f64, f64)]) -> Self {
        let bounds = ProjectedBounds::of(points);
        let mut blocks = Vec::new();
        if bounds.is_some() && points.len() > CULL_BLOCK_EDGES + 1 {
            for start in (0..points.len() - 1).step_by(CULL_BLOCK_EDGES) {
                let end = (start + CULL_BLOCK_EDGES + 1).min(points.len());
                // The complete segment has already been checked for finiteness.
                let bounds = ProjectedBounds::of(&points[start..end]).unwrap();
                blocks.push(CullBlock { range: start..end, bounds, lod: OnceCell::new() });
            }
        }
        Self { bounds, blocks, lod: OnceCell::new() }
    }

    fn visible_ranges(&self, len: usize, view: CullView, whole_path: bool) -> Vec<Range<usize>> {
        if len < 2 { return Vec::new(); }
        if self.bounds.is_some_and(|b| !view.overlaps(b)) { return Vec::new(); }
        // Closed polygons and patterned strokes retain their complete path if
        // potentially visible. Never alter winding, closure or dash phase.
        if whole_path || self.blocks.is_empty() { return vec![0..len]; }
        let mut runs: Vec<Range<usize>> = Vec::new();
        for block in &self.blocks {
            if !view.overlaps(block.bounds) { continue; }
            if let Some(last) = runs.last_mut() {
                if last.end - 1 == block.range.start {
                    last.end = block.range.end;
                    continue;
                }
            }
            runs.push(block.range.clone());
        }
        runs
    }

    fn visit_indices(&self, points: &[(f64, f64)], run: Range<usize>,
        tolerance2: Option<f64>, mut emit: impl FnMut(usize)) {
        if run.len() < 2 { return; }
        let Some(tolerance2) = tolerance2.filter(|v| v.is_finite() && *v > 0.0) else {
            run.for_each(emit);
            return;
        };
        if self.bounds.is_none() {
            run.for_each(emit);
            return;
        }
        if self.blocks.is_empty() {
            // A short segment has one cached tree, for its complete range.
            if run.start != 0 || run.end != points.len() {
                run.for_each(emit);
                return;
            }
            emit(0);
            self.lod.get_or_init(|| LodTree::new(points)).visit_tail(0, tolerance2, &mut emit);
            return;
        }
        // visible_ranges returns runs aligned to original culling blocks.
        // Do not approximate arbitrary partial ranges using a whole block.
        if run.start % CULL_BLOCK_EDGES != 0 ||
            (run.end != points.len() && (run.end - 1) % CULL_BLOCK_EDGES != 0) {
            run.for_each(emit);
            return;
        }
        let first = run.start / CULL_BLOCK_EDGES;
        let last = (run.end - 2) / CULL_BLOCK_EDGES;
        emit(run.start);
        for block in &self.blocks[first..=last] {
            let tree = block.lod.get_or_init(|| LodTree::new(&points[block.range.clone()]));
            tree.visit_tail(block.range.start, tolerance2, &mut emit);
        }
    }
}

// Derived geometry only. A weak reference identifies the exact geometry
// version without retaining it. Metadata-only edits keep this identity;
// SharedSegments' copy-on-write detaches it before any mutable access.
struct ProjectedTrack {
    source: Weak<Vec<TrackSegment>>,
    segments: Vec<Vec<(f64, f64)>>,
    culling: Vec<SegmentCull>,
    vertices: usize,
}

#[derive(Default)]
struct ProjectionCache {
    tracks: HashMap<u64, ProjectedTrack>,
}

impl ProjectionCache {
    fn retain_current(&mut self, tracks: &[Arc<Track>], inspected: Option<u64>) {
        let current: HashSet<_> = tracks.iter()
            .filter(|t| t.visible || inspected == Some(t.id))
            .map(|t| (t.id, t.segments.identity()))
            .collect();
        self.tracks.retain(|id, entry| current.contains(&(*id, entry.source.as_ptr())));
    }

    // Return the projected segments and the number of newly projected vertices.
    // Keep f64 until the existing screen transform: no rounding or simplification.
    fn get(&mut self, track: &Arc<Track>) -> (&[Vec<(f64, f64)>], usize, &[SegmentCull]) {
        let mut rebuilt = 0;
        let entry = self.tracks.entry(track.id).or_insert_with(|| ProjectedTrack {
            source: Weak::new(), segments: Vec::new(), culling: Vec::new(), vertices: 0,
        });
        if entry.source.as_ptr() != track.segments.identity() {
            let segments: Vec<Vec<_>> = track.segments.iter().map(|segment| {
                segment.points.iter().map(|p| merc_of(p.lon, p.lat)).collect()
            }).collect();
            rebuilt = segments.iter().map(Vec::len).sum();
            let culling = segments.iter().map(|seg| SegmentCull::new(seg)).collect();
            *entry = ProjectedTrack { source: track.segments.downgrade(), segments, culling, vertices: rebuilt };
        }
        (&entry.segments, rebuilt, &entry.culling)
    }

    fn stats(&self) -> (usize, usize, usize) {
        let vertices: usize = self.tracks.values().map(|entry| entry.vertices).sum();
        (self.tracks.len(), vertices, vertices.saturating_mul(std::mem::size_of::<(f64, f64)>()))
    }
}

// A query rectangle in the caller's coordinate system (screen pixels or
// cursor-relative pixels). Use the caller's original transform, preserving
// its rounding and exact final hit tests.
#[derive(Clone, Copy)]
pub(crate) struct QueryRect {
    pub(crate) min_x: f64,
    pub(crate) max_x: f64,
    pub(crate) min_y: f64,
    pub(crate) max_y: f64,
}

impl QueryRect {
    pub(crate) fn around(p: Point, radius: f32) -> Self {
        let (x, y, r) = (p.x as f64, p.y as f64, radius as f64);
        Self { min_x: x - r, max_x: x + r, min_y: y - r, max_y: y + r }
    }

    fn overlaps(self, b: ProjectedBounds, transform: &impl Fn((f64, f64)) -> (f64, f64)) -> bool {
        let (ax, ay) = transform((b.min_x, b.min_y));
        let (bx, by) = transform((b.max_x, b.max_y));
        if ![ax, ay, bx, by, self.min_x, self.max_x, self.min_y, self.max_y]
            .iter().all(|v| v.is_finite()) { return true; }
        // Conservative rounding allowance for the existing f32 edge tests,
        // including cancellation when the endpoints are far off screen.
        let pad = 1.0 + 8.0 * f32::EPSILON as f64 * ax.abs().max(ay.abs()).max(bx.abs()).max(by.abs());
        ax.min(bx) <= self.max_x + pad && ax.max(bx) >= self.min_x - pad
            && ay.min(by) <= self.max_y + pad && ay.max(by) >= self.min_y - pad
    }

    fn contains(self, x: f64, y: f64) -> bool {
        x >= self.min_x && x <= self.max_x && y >= self.min_y && y <= self.max_y
    }
}

// Reuse the spatial blocks of the render cache, but always query ORIGINAL
// vertices and edges, never LOD. Visit in original segment/point order.
// A true callback result stops traversal. Shared endpoints are visited only
// once for point queries; edge queries keep them to retain crossing edges.
fn visit_spatial_candidates(
    segments: &[Vec<(f64, f64)>], culling: &[SegmentCull], rect: QueryRect,
    transform: &impl Fn((f64, f64)) -> (f64, f64), edges: bool,
    mut visit: impl FnMut(usize, usize, &[(f64, f64)]) -> bool,
) -> bool {
    for (si, (points, cull)) in segments.iter().zip(culling).enumerate() {
        if points.is_empty() || (edges && points.len() < 2) { continue; }
        if cull.bounds.is_some_and(|b| !rect.overlaps(b, transform)) { continue; }
        if cull.blocks.is_empty() {
            if visit(si, 0, points) { return true; }
            continue;
        }
        for block in &cull.blocks {
            if !rect.overlaps(block.bounds, transform) { continue; }
            let start = block.range.start + if !edges && block.range.start != 0 { 1 } else { 0 };
            if visit(si, start, &points[start..block.range.end]) { return true; }
        }
    }
    false
}

/// Keep the expensive paths and ordinary diamonds alive while the operator
/// changes only point selection. Existing full invalidations still clear all
/// layers, including previews and derived display colors.
#[derive(Default)]
pub(crate) struct TrackRenderCache {
    lines: Cache,
    markers: Cache,
    selected_markers: Cache,
    decorations: Cache,
    table_crosshair: Cache,
    display_colors: RefCell<Option<HashMap<u64, [u8; 3]>>>,
    projections: RefCell<ProjectionCache>,
}

impl TrackRenderCache {
    pub(crate) fn clear(&self) {
        self.lines.clear();
        self.markers.clear();
        self.clear_point_selection();
        self.clear_decorations();
        *self.display_colors.borrow_mut() = None;
    }

    pub(crate) fn clear_point_selection(&self) {
        self.selected_markers.clear();
        self.table_crosshair.clear();
    }

    pub(crate) fn clear_decorations(&self) {
        self.decorations.clear();
    }

    pub(crate) fn projection_stats(&self) -> (usize, usize, usize) {
        self.projections.borrow().stats()
    }

    pub(crate) fn visit_candidates(
        &self, perf: Option<&crate::perf::Perf>, track: &Arc<Track>, rect: QueryRect,
        transform: &impl Fn((f64, f64)) -> (f64, f64), edges: bool,
        visit: impl FnMut(usize, usize, &[(f64, f64)]) -> bool,
    ) -> bool {
        let mut cache = self.projections.borrow_mut();
        let (segments, rebuilt, culling) = cache.get(track);
        if let Some(perf) = perf { perf.record_projection(rebuilt); }
        visit_spatial_candidates(segments, culling, rect, transform, edges, visit)
    }

    // Containment can be answered from the extrema of each segment in the
    // monotonic map transform, except for invalid coordinates (scan those).
    pub(crate) fn fully_inside(
        &self, perf: Option<&crate::perf::Perf>, track: &Arc<Track>, rect: QueryRect,
        transform: &impl Fn((f64, f64)) -> (f64, f64),
    ) -> bool {
        let mut cache = self.projections.borrow_mut();
        let (segments, rebuilt, culling) = cache.get(track);
        if let Some(perf) = perf { perf.record_projection(rebuilt); }
        let mut has_points = false;
        for (points, cull) in segments.iter().zip(culling) {
            if points.is_empty() { continue; }
            has_points = true;
            if let Some(b) = cull.bounds {
                let (ax, ay) = transform((b.min_x, b.min_y));
                let (bx, by) = transform((b.max_x, b.max_y));
                if !rect.contains(ax, ay) || !rect.contains(bx, by) { return false; }
            } else if !points.iter().all(|&p| { let (x, y) = transform(p); rect.contains(x, y) }) {
                return false;
            }
        }
        has_points
    }

    pub(crate) fn hit_track_line(
        &self, app: &App, p: Point, threshold: f32,
        to_screen: impl Fn((f64, f64)) -> Point,
    ) -> Option<u64> {
        let mut best = None;
        let mut distance = threshold;
        let rect = QueryRect::around(p, threshold);
        let transform = |q| { let q = to_screen(q); (q.x as f64, q.y as f64) };
        for track in &app.tracks {
            if !track.visible { continue; }
            self.visit_candidates(app.perf.as_ref(), track, rect, &transform, true, |_, _, points| {
                for edge in points.windows(2) {
                    let d = crate::util::geo::dist_to_segment(p, to_screen(edge[0]), to_screen(edge[1]));
                    if d < distance { distance = d; best = Some(track.id); }
                }
                false
            });
        }
        best
    }

    fn colors(&self, app: &App) -> Ref<'_, HashMap<u64, [u8; 3]>> {
        {
            let mut colors = self.display_colors.borrow_mut();
            colors.get_or_insert_with(|| app.track_display_mode.colors(&app.tracks));
        }
        Ref::map(self.display_colors.borrow(), |colors| colors.as_ref().unwrap())
    }
}

fn show_point_markers(visible: bool, is_area: bool, editing: bool,
    track_selected: bool, table_open: bool) -> bool {
    visible && !is_area && ((editing && track_selected) || table_open)
}

// TrackList is authoritative for its own track, with one-based sections;
// other tracks keep the map's zero-based selection. Do not scan every vertex
// to build the selected layer, and keep drawing order deterministic.
fn selected_marker_indices(
    map: &HashSet<(u64, usize, usize)>,
    table: Option<(u64, &HashSet<(usize, usize)>)>,
) -> HashMap<u64, Vec<(usize, usize)>> {
    let mut by_track: HashMap<u64, Vec<(usize, usize)>> = HashMap::new();
    for &(id, segment, point) in map {
        if table.is_some_and(|(table_id, _)| id == table_id) { continue; }
        by_track.entry(id).or_default().push((segment, point));
    }
    if let Some((id, points)) = table {
        by_track.insert(id, points.iter().filter_map(|&(section, point)|
            section.checked_sub(1).map(|segment| (segment, point))).collect());
    }
    for points in by_track.values_mut() {
        points.sort_unstable();
    }
    by_track
}

fn draw_point_marker(frame: &mut canvas::Frame, bounds: Rectangle, sp: Point,
    color: Color, fill: Color) {
    if !sp.x.is_finite() || !sp.y.is_finite()
        || sp.x < -10.0 || sp.x > bounds.width + 10.0
        || sp.y < -10.0 || sp.y > bounds.height + 10.0 {
        return;
    }
    let r = 8.0;
    let diamond = CanvasPath::new(|p| {
        p.move_to(Point::new(sp.x, sp.y - r));
        p.line_to(Point::new(sp.x + r, sp.y));
        p.line_to(Point::new(sp.x, sp.y + r));
        p.line_to(Point::new(sp.x - r, sp.y));
        p.close();
    });
    frame.fill(&diamond, fill);
    frame.stroke(&diamond, canvas::Stroke::default().with_color(color).with_width(2.0));
}

pub struct TrackProgram<'a> {
    pub app: &'a App,
}

/// One consistent set of area units for circle and ruler: m² below 0.1 km², km² above.
fn format_area(area_m2: f64) -> String {
    if area_m2 >= 100_000.0 {
        format!("{:.2} {}", area_m2 / 1_000_000.0, crate::t!("msg_0262"))
    } else {
        format!("{:.0} {}", area_m2, crate::t!("msg_0261"))
    }
}

#[cfg(test)]
mod area_format_tests {
    use super::format_area;

    #[test]
    fn area_uses_square_meters_or_square_kilometers_only() {
        assert_eq!(format_area(20_000.0), "20000 м²");
        assert_eq!(format_area(99_999.0), "99999 м²");
        assert_eq!(format_area(100_000.0), "0.10 км²");
        assert_eq!(format_area(332_956.0), "0.33 км²");
        assert_eq!(format_area(1_000_000.0), "1.00 км²");
        assert_eq!(format_area(2_500_000.0), "2.50 км²");
    }
}

// Only the two edges in this segment touch a dragged point. In particular,
// do not connect points across separate track segments.
fn adjacent_point_edges(index: usize, point_count: usize) -> [Option<(usize, usize)>; 2] {
    if index >= point_count {
        return [None, None];
    }
    [
        index.checked_sub(1).map(|prev| (prev, index)),
        (index + 1 < point_count).then_some((index, index + 1)),
    ]
}

/// From -> to follows track order, just like the ruler tool.
/// Declination is the same current value already used for the ruler readout.
fn magnetic_segment_measurement(
    from: (f64, f64), // lon, lat
    to: (f64, f64),   // lon, lat
    declination: f64,
) -> Option<(f64, f64)> { // distance in meters, magnetic azimuth in degrees
    if ![from.0, from.1, to.0, to.1, declination]
        .iter()
        .all(|value| value.is_finite())
    {
        return None;
    }
    let distance = crate::domain::haversine_m(from.1, from.0, to.1, to.0);
    let bearing = crate::util::geo::true_bearing(from.1, from.0, to.1, to.0);
    if !distance.is_finite() || distance < 0.001 || !bearing.is_finite() {
        return None;
    }
    Some((distance, (bearing - declination).rem_euclid(360.0)))
}

#[cfg(test)]
mod selected_point_measurement_tests {
    use super::{adjacent_point_edges, magnetic_segment_measurement};

    #[test]
    fn only_immediate_neighbors_within_one_segment() {
        assert_eq!(adjacent_point_edges(2, 5), [Some((1, 2)), Some((2, 3))]);
        assert_eq!(adjacent_point_edges(0, 5), [None, Some((0, 1))]);
        assert_eq!(adjacent_point_edges(4, 5), [Some((3, 4)), None]);
        assert_eq!(adjacent_point_edges(0, 1), [None, None]);
        assert_eq!(adjacent_point_edges(5, 5), [None, None]);
    }

    #[test]
    fn magnetic_azimuth_follows_track_direction_and_declination() {
        let (distance, azimuth) = magnetic_segment_measurement((0.0, 0.0), (0.01, 0.0), 10.0).unwrap();
        // Haversine uses a spherical Earth radius of 6,371 km.
        assert!((distance - 1111.949).abs() < 1.0);
        assert!((azimuth - 80.0).abs() < 1e-5);

        let (_, north_azimuth) = magnetic_segment_measurement((0.0, 0.0), (0.0, 0.01), 10.0).unwrap();
        assert!((north_azimuth - 350.0).abs() < 1e-5);
    }

    #[test]
    fn coincident_and_invalid_points_are_not_labeled() {
        assert!(magnetic_segment_measurement((1.0, 2.0), (1.0, 2.0), 0.0).is_none());
        assert!(magnetic_segment_measurement((f64::NAN, 2.0), (1.0, 3.0), 0.0).is_none());
    }
}

// Cursor coordinates are measured in the same Web Mercator projection as the map.
// Preview values never enter a track or the ruler's fixed-point list.
fn pending_segment_measurement(
    last: (f64, f64), // lon, lat
    cursor: Point,
    viewport: iced::Size,
    center: (f64, f64), // Mercator x, y
    scale: f64,
    declination: f64,
) -> Option<(f64, f64)> {
    if ![cursor.x as f64, cursor.y as f64, viewport.width as f64,
        viewport.height as f64, center.0, center.1, scale]
        .iter().all(|v| v.is_finite())
        || scale <= 0.0 || viewport.width <= 0.0 || viewport.height <= 0.0
    {
        return None;
    }
    let mx = center.0 + (cursor.x as f64 - viewport.width as f64 / 2.0) * scale;
    let my = center.1 - (cursor.y as f64 - viewport.height as f64 / 2.0) * scale;
    let (lon, lat) = crate::util::geo::lonlat_of(mx, my);
    magnetic_segment_measurement(last, (lon, lat), declination)
}

#[cfg(test)]
mod pending_segment_tests {
    use super::pending_segment_measurement;
    use iced::{Point, Size};

    #[test]
    fn cursor_position_controls_distance_and_magnetic_direction() {
        let size = Size::new(800.0, 600.0);
        let (cx, cy) = crate::util::geo::merc_of(0.0, 0.0);
        let (_, east_az) = pending_segment_measurement(
            (0.0, 0.0), Point::new(500.0, 300.0), size,
            (cx, cy), 10.0, 10.0,
        ).unwrap();
        assert!((east_az - 80.0).abs() < 1e-5);

        let (distance, north_az) = pending_segment_measurement(
            (0.0, 0.0), Point::new(400.0, 200.0), size,
            (cx, cy), 10.0, 10.0,
        ).unwrap();
        assert!((distance - 1000.0).abs() < 3.0);
        assert!((north_az - 350.0).abs() < 1e-5);
    }

    #[test]
    fn coincident_and_invalid_cursor_positions_are_ignored() {
        let size = Size::new(800.0, 600.0);
        let center = crate::util::geo::merc_of(0.0, 0.0);
        assert!(pending_segment_measurement(
            (0.0, 0.0), Point::new(400.0, 300.0), size, center, 10.0, 0.0,
        ).is_none());
        assert!(pending_segment_measurement(
            (0.0, 0.0), Point::new(500.0, 300.0), size, center, 0.0, 0.0,
        ).is_none());
        assert!(pending_segment_measurement(
            (0.0, 0.0), Point::new(f32::NAN, 300.0), size, center, 10.0, 0.0,
        ).is_none());
    }
}

// Вспомогательная функция для создания пунктирной линии
/// Паттерн (dash/gap/dash/gap/...) для каждого стиля линии.
/// Пустой слайс = сплошная линия.
fn line_style_pattern(style: &crate::domain::LineStyle) -> &'static [f32] {
    use crate::domain::LineStyle;
    match style {
        LineStyle::Solid      => &[],
        LineStyle::Dash       => &[10.0, 8.0],
        LineStyle::Dot        => &[2.0, 6.0],
        LineStyle::DashDot    => &[10.0, 6.0, 2.0, 6.0],
        LineStyle::DashDotDot => &[10.0, 6.0, 2.0, 6.0, 2.0, 6.0],
    }
}

/// Рисует линию через точки по паттерну чередования [dash, gap, dash, gap, ...].
/// Пустой паттерн = сплошная линия.
fn create_patterned_path(points: &[Point], pattern: &[f32]) -> CanvasPath {
    CanvasPath::new(|p| {
        if pattern.is_empty() {
            let mut first = true;
            for &pt in points {
                if first { p.move_to(pt); first = false; }
                else { p.line_to(pt); }
            }
            return;
        }

        for w in points.windows(2) {
            let p1 = w[0];
            let p2 = w[1];
            let dx = p2.x - p1.x;
            let dy = p2.y - p1.y;
            let dist = (dx * dx + dy * dy).sqrt();
            if dist == 0.0 { continue; }

            let dir_x = dx / dist;
            let dir_y = dy / dist;

            let mut d = 0.0;
            let mut idx = 0;
            // Чётные индексы в паттерне — рисуем, нечётные — пропускаем.
            let mut is_dash = true;

            while d < dist {
                let seg_len = pattern[idx % pattern.len()];
                let d_end = (d + seg_len).min(dist);

                if is_dash {
                    p.move_to(Point::new(p1.x + dir_x * d, p1.y + dir_y * d));
                    p.line_to(Point::new(p1.x + dir_x * d_end, p1.y + dir_y * d_end));
                }

                d = d_end;
                idx += 1;
                is_dash = !is_dash;
            }
        }
    })
}
// 
fn draw_crosshair(frame: &mut canvas::Frame, pt: Point) {
    let circle = CanvasPath::circle(pt, 16.0);
    frame.stroke(&circle, canvas::Stroke::default().with_color(Color::WHITE).with_width(3.0));
    frame.stroke(&circle, canvas::Stroke::default().with_color(Color::from_rgb(1.0, 0.2, 0.2)).with_width(2.0));
    
    let c1 = CanvasPath::line(Point::new(pt.x - 24.0, pt.y), Point::new(pt.x + 24.0, pt.y));
    let c2 = CanvasPath::line(Point::new(pt.x, pt.y - 24.0), Point::new(pt.x, pt.y + 24.0));
    
    let white_cross = canvas::Stroke::default().with_color(Color::WHITE).with_width(3.0);
    frame.stroke(&c1, white_cross);
    frame.stroke(&c2, white_cross);

    let red_cross = canvas::Stroke::default().with_color(Color::from_rgb(1.0, 0.2, 0.2)).with_width(1.5);
    frame.stroke(&c1, red_cross);
    frame.stroke(&c2, red_cross);
}

// Common live preview for Draw Track and Ruler. The pending edge is dashed;
// its distance and magnetic azimuth are recomputed from the mouse position.
fn draw_pending_segment(
    frame: &mut canvas::Frame,
    last_geo: (f64, f64),
    last_screen: Point,
    cursor: Point,
    bounds: Rectangle,
    app: &App,
    color: Color,
) {
    let length_px = (cursor.x - last_screen.x).hypot(cursor.y - last_screen.y);
    if !length_px.is_finite() || length_px < 1.0 { return; }

    let dash = create_patterned_path(&[last_screen, cursor], &[9.0, 6.0]);
    frame.stroke(&dash, canvas::Stroke::default().with_color(color).with_width(2.0));

    // A very short preview has no room for a readable measurement label.
    if length_px < 12.0 { return; }
    let Some((distance, azimuth)) = pending_segment_measurement(
        last_geo, cursor, bounds.size(), (app.cx, app.cy), app.scale, app.declination,
    ) else { return };

    let text = if distance >= 1000.0 {
        format!("{:.2} {}, {:.0}°", distance / 1000.0, crate::t!("msg_0259"), azimuth)
    } else {
        format!("{:.0} {}, {:.0}°", distance, crate::t!("msg_0258"), azimuth)
    };
    let box_h = 21.0;
    let box_w = text.chars().count() as f32 * 7.5 + 12.0;
    let mid_x = (last_screen.x + cursor.x) / 2.0;
    let mid_y = (last_screen.y + cursor.y) / 2.0;
    let label_x = if bounds.width >= box_w + 8.0 {
        mid_x.clamp(box_w / 2.0 + 4.0, bounds.width - box_w / 2.0 - 4.0)
    } else { bounds.width / 2.0 };
    let label_y = if bounds.height >= box_h + 8.0 {
        mid_y.clamp(box_h / 2.0 + 4.0, bounds.height - box_h / 2.0 - 4.0)
    } else { bounds.height / 2.0 };
    let bg = Rectangle {
        x: label_x - box_w / 2.0,
        y: label_y - box_h / 2.0,
        width: box_w,
        height: box_h,
    };
    frame.fill_rectangle(bg.position(), bg.size(), Color::from_rgba8(0, 0, 0, 0.85));
    frame.stroke(
        &CanvasPath::rectangle(bg.position(), bg.size()),
        canvas::Stroke::default().with_color(color).with_width(1.5),
    );
    frame.fill_text(canvas::Text {
        content: text,
        position: Point::new(label_x, label_y),
        color: Color::WHITE,
        size: iced::Pixels(14.0),
        align_x: iced::widget::text::Alignment::Center,
        align_y: iced::alignment::Vertical::Center,
        ..Default::default()
    });
}

/// Draw an edited area's contour with the same styling as a saved polygon.
fn draw_edited_area(frame: &mut canvas::Frame, points: &[Point], props: &crate::domain::TrackProps) {
    if points.len() < 3 { return; }
    let mut ring = points.to_vec();
    if ring.first() != ring.last() { ring.push(ring[0]); }
    if props.fill_type != crate::domain::FillType::None {
        let path = CanvasPath::new(|p| {
            p.move_to(ring[0]);
            for &pt in ring.iter().skip(1) { p.line_to(pt); }
            p.close();
        });
        let alpha = if props.fill_type == crate::domain::FillType::Solid { 1.0 } else { 0.3 };
        frame.fill(&path, Color::from_rgba8(props.fill_color[0], props.fill_color[1], props.fill_color[2], alpha));
    }
    let path = create_patterned_path(&ring, line_style_pattern(&props.line_style));
    let color = Color::from_rgb8(props.line_color[0], props.line_color[1], props.line_color[2]);
    frame.stroke(&path, canvas::Stroke::default().with_color(color).with_width(props.line_width.max(1.0)));
}

/// Unified label style for draft and stored Areas.
fn draw_area_info(frame: &mut canvas::Frame, bounds: Rectangle, center: Point,
    name: &str, line1: &str, line2: &str) {
    let width = (name.chars().count().max(line1.chars().count()).max(line2.chars().count()) as f32 * 8.0 + 18.0)
        .min((bounds.width - 10.0).max(0.0));
    let height = 62.0;
    let left = (center.x - width / 2.0)
        .clamp(5.0, (bounds.width - width - 5.0).max(5.0));
    let top = (center.y - height - 2.0)
        .clamp(5.0, (bounds.height - height - 5.0).max(5.0));
    frame.fill_rectangle(Point::new(left, top), iced::Size::new(width, height),
        Color::from_rgba8(0, 0, 0, 0.82));
    frame.fill_rectangle(Point::new(left + 8.0, top + 22.0),
        iced::Size::new((width - 16.0).max(0.0), 1.0),
        Color::from_rgba8(255, 255, 255, 0.35));
    for (content, y) in [(name, top + 12.0), (line1, top + 33.0), (line2, top + 51.0)] {
        frame.fill_text(canvas::Text {
            content: content.to_string(),
            position: Point::new(left + width / 2.0, y),
            color: Color::WHITE,
            size: iced::Pixels(13.0),
            align_x: iced::widget::text::Alignment::Center,
            align_y: iced::alignment::Vertical::Center,
            ..Default::default()
        });
    }
}

/// The same label is used for draft and stored circles.
fn draw_circle_info(frame: &mut canvas::Frame, bounds: Rectangle, center: Point,
    name: &str, draft: &crate::circle::CircleDraft) {
    let radius_text = if draft.radius_m >= 1000.0 {
        format!("{:.2} {}", draft.radius_m / 1000.0, crate::t!("msg_0259"))
    } else {
        format!("{:.0} {}", draft.radius_m, crate::t!("msg_0258"))
    };
    let area_text = format_area(draft.area_m2());
    let line1 = crate::tf!("msg_0630", value = radius_text);
    let line2 = crate::tf!("msg_0631", value = area_text);
    draw_area_info(frame, bounds, center, name, &line1, &line2);
}

impl<'a> canvas::Program<Message> for TrackProgram<'a> {
    type State = ();

    fn draw(
        &self,
        _state: &Self::State,
        renderer: &Renderer,
        _theme: &Theme,
        bounds: Rectangle,
        _cursor: iced::mouse::Cursor,
    ) -> Vec<Geometry> {
        let app = self.app;
        let started = app.perf.as_ref().map(|_| std::time::Instant::now());
        let cache = &app.tracks_cache;
        let display_colors = cache.colors(app);
        let display_color = |t: &crate::domain::Track| {
            let [r, g, b] = display_colors.get(&t.id).copied().unwrap_or(t.props.line_color);
            Color::from_rgb8(r, g, b)
        };
        let hw_f = bounds.width as f64 / 2.0;
        let hh_f = bounds.height as f64 / 2.0;
        let to_screen = |mx: f64, my: f64| -> Point {
            Point::new(
                (hw_f + (mx - app.cx) / app.scale) as f32,
                (hh_f - (my - app.cy) / app.scale) as f32,
            )
        };
        let table = match &app.modal {
            Some(crate::Modal::TrackList(state)) => Some(state),
            _ => None,
        };
        let draw_markers_for = |t: &crate::domain::Track| {
            show_point_markers(t.visible, t.area.is_some(),
                app.active_tool == crate::Tool::SelectPoints,
                app.selection.tracks.contains(&t.id),
                table.is_some_and(|state| state.track_id == t.id))
        };

        let lines_started = app.perf.as_ref().map(|_| std::time::Instant::now());
        let mut lines_rebuilt = false;
        let mut line_points = 0usize;
        let mut line_points_before_lod = 0usize;
        let lines = cache.lines.draw(renderer, bounds.size(), |frame| {
            lines_rebuilt = true;
            let mut projections = cache.projections.borrow_mut();
            projections.retain_current(&app.tracks, app.track_inspection.as_ref().map(|i| i.track_id));
            // ==========================================
            // ПРОХОД 1: Рисуем линии треков
            // ==========================================
            for t in &app.tracks {
                if app.area_edit.as_ref().is_some_and(|edit| edit.track_id == t.id) { continue; }
                let inspected = app.track_inspection.as_ref().is_some_and(|i| i.track_id == t.id);
                if !t.visible && !inspected { continue; }
                // During preview the original is NOT drawn: gaps remain gaps.
                if inspected && app.track_inspection.as_ref().is_some_and(|i| i.preview_segments.is_some()) {
                    continue;
                }
                let color = display_color(t);
                let width = t.props.line_width.max(1.0);
                let is_polygon = t.props.poly_type == crate::domain::PolyType::Polygon;
                let line_pattern = line_style_pattern(&t.props.line_style);
                let selected_track = app.selection.tracks.contains(&t.id);
                // Point markers and inspection refer to exact source vertices;
                // keep those paths (and all selected tracks/areas) full detail.
                let tolerance2 = if !is_polygon && line_pattern.is_empty()
                    && !selected_track && !inspected && !draw_markers_for(t) && t.area.is_none() {
                    lod_tolerance_squared(app.scale)
                } else { None };

                let (segments, rebuilt, culling) = projections.get(t);
                if let Some(perf) = &app.perf { perf.record_projection(rebuilt); }
                // Leave room for antialiasing, joins and the white selection
                // outline. Cuts are at original vertices beyond this margin.
                let cull_view = CullView { cx: app.cx, cy: app.cy, scale: app.scale,
                    hw: hw_f, hh: hh_f, margin: 16.0 + 8.0 * (width as f64 + 2.0) };
                for (seg, cull) in segments.iter().zip(culling) {
                    let runs = cull.visible_ranges(seg.len(), cull_view, is_polygon || !line_pattern.is_empty());
                    if runs.is_empty() { continue; }
                    let before_lod: usize = runs.iter().map(|run| run.len()).sum();
                    if app.perf.is_some() {
                        line_points_before_lod = line_points_before_lod.saturating_add(before_lod);
                    }
                    if !is_polygon && line_pattern.is_empty() {
                        // A single stroke preserves draw order and selection
                        // outline. Each disjoint run starts its own subpath.
                        let mut emitted = 0usize;
                        let path = CanvasPath::new(|p| {
                            for run in &runs {
                                let mut first = true;
                                cull.visit_indices(seg, run.clone(), tolerance2, |index| {
                                    let (mx, my) = seg[index];
                                    let point = to_screen(mx, my);
                                    if first { p.move_to(point); first = false; }
                                    else { p.line_to(point); }
                                    emitted += 1;
                                });
                            }
                        });
                        if app.perf.is_some() { line_points = line_points.saturating_add(emitted); }
                        if app.selection.tracks.contains(&t.id) {
                            frame.stroke(&path, canvas::Stroke::default().with_color(Color::WHITE).with_width(width + 2.0));
                        }
                        frame.stroke(&path, canvas::Stroke::default().with_color(color).with_width(width));
                        continue;
                    }

                    if app.perf.is_some() { line_points = line_points.saturating_add(before_lod); }
                    let screen_pts: Vec<Point> = seg.iter().map(|&(mx, my)| to_screen(mx, my)).collect();

                    // Заливка для полигона
                    if is_polygon && t.props.fill_type != crate::domain::FillType::None {
                        let path = CanvasPath::new(|p| {
                            let mut first = true;
                            for &pt in &screen_pts {
                                if first { p.move_to(pt); first = false; }
                                else { p.line_to(pt); }
                            }
                            p.close();
                        });
                        let alpha = if t.props.fill_type == crate::domain::FillType::Solid { 1.0 } else { 0.3 };
                        let [r, g, b] = display_colors.get(&t.id).copied().unwrap_or(t.props.fill_color);
                        let fill_c = Color::from_rgba8(r, g, b, alpha);
                        frame.fill(&path, fill_c);
                    }

                    // Путь для линии
                    let mut stroke_pts = screen_pts;
                    if is_polygon && stroke_pts.len() >= 2 {
                        stroke_pts.push(stroke_pts[0]);
                    }

                    let path = if !line_pattern.is_empty() {
                        create_patterned_path(&stroke_pts, line_pattern)
                    } else {
                        CanvasPath::new(|p| {
                            let mut first = true;
                            for &pt in &stroke_pts {
                                if first { p.move_to(pt); first = false; }
                                else { p.line_to(pt); }
                            }
                        })
                    };

                    // Обводка выделенного трека
                    if app.selection.tracks.contains(&t.id) {
                        frame.stroke(&path, canvas::Stroke::default().with_color(Color::WHITE).with_width(width + 2.0));
                    }
                    // Сам трек
                    frame.stroke(&path, canvas::Stroke::default().with_color(color).with_width(width));
                }
            }

            // ------------------------------------------
            // GPX diagnostic overlay: red intervals are suspected, not proven.
            // The preview draws ONLY retained segments, never a bridge across a gap.
            // ------------------------------------------
            if let Some(inspect) = &app.track_inspection {
                if let Some(track) = app.tracks.iter().find(|t| t.id == inspect.track_id) {
                    if let Some(preview) = &inspect.preview_segments {
                        let color = Color::from_rgb8(0x4a, 0x9e, 0xbb);
                        for segment in preview {
                            let pts: Vec<_> = segment.points.iter().map(|p| {
                                let (mx, my) = merc_of(p.lon, p.lat);
                                to_screen(mx, my)
                            }).collect();
                            if pts.len() >= 2 {
                                let path = create_patterned_path(&pts, &[]);
                                frame.stroke(&path, canvas::Stroke::default().with_color(color).with_width(3.0));
                            }
                            if let Some(&a) = pts.first() {
                                frame.fill(&CanvasPath::circle(a, 4.0), color);
                            }
                            if let Some(&z) = pts.last() {
                                frame.fill(&CanvasPath::circle(z, 4.0), color);
                            }
                        }
                    } else {
                        // Highlight suspicious position jumps, including those
                        // where there is no defensible interval to propose cutting.
                        // Mark endpoints only: no misleading connection is drawn.
                        for (jump_index, jump) in inspect.report.severe_jumps.iter().enumerate() {
                            let Some(segment) = track.segments.get(jump.segment) else { continue };
                            if jump.to_index == 0 || jump.to_index >= segment.points.len() { continue; }
                            let jump_color = if inspect.focused_jump == Some(jump_index) {
                                Color::from_rgb8(0xff, 0x60, 0x20)
                            } else { Color::from_rgb8(0xf0, 0xb3, 0x37) };
                            for point in [&segment.points[jump.to_index - 1], &segment.points[jump.to_index]] {
                                let (mx, my) = merc_of(point.lon, point.lat);
                                let p = to_screen(mx, my);
                                frame.stroke(&CanvasPath::circle(p, 7.0),
                                    canvas::Stroke::default().with_color(jump_color).with_width(2.0));
                            }
                        }
                        // Review-only quality episodes are outlined, not crossed
                        // out: weak positioning alone is not a delete instruction.
                        for (i, ep) in inspect.report.quality.episodes.iter().enumerate() {
                            if ep.verdict != crate::domain::quality::Verdict::Review { continue; }
                            let Some(segment)=track.segments.get(ep.segment) else { continue; };
                            if ep.start>ep.end || ep.end>=segment.points.len() { continue; }
                            let points:Vec<_>=segment.points[ep.start..=ep.end].iter().map(|p| {
                                let (mx,my)=merc_of(p.lon,p.lat);
                                to_screen(mx,my)
                            }).collect();
                            let color=if inspect.focused_quality == Some(i) {
                                Color::from_rgb8(0xff,0xbf,0x35)
                            } else { Color::from_rgb8(0xdf,0x9b,0x44) };
                            if points.len()>=2 {
                                frame.stroke(&create_patterned_path(&points,&[]),
                                    canvas::Stroke::default().with_color(color).with_width(2.0));
                            }
                        }
                        for (index, region) in inspect.report.ranges.iter().enumerate() {
                            let Some(segment) = track.segments.get(region.segment) else { continue };
                            let points: Vec<_> = segment.points[region.start..=region.end]
                                .iter().map(|p| {
                                    let (mx, my) = merc_of(p.lon, p.lat);
                                    to_screen(mx, my)
                                }).collect();
                            let color = if inspect.focused == Some(index) {
                                Color::from_rgb8(0xff, 0xa0, 0x30)
                            } else { Color::from_rgb8(0xf0, 0x48, 0x48) };
                            if points.len() >= 2 {
                                let path = create_patterned_path(&points, &[]);
                                frame.stroke(&path, canvas::Stroke::default().with_color(Color::WHITE).with_width(6.0));
                                frame.stroke(&path, canvas::Stroke::default().with_color(color).with_width(4.0));
                            }
                            for p in [points.first(), points.last()].into_iter().flatten() {
                                frame.fill(&CanvasPath::circle(*p, 5.0), color);
                            }
                        }
                    }
                    // A second-pass finding refers to the first preview's
                    // segments, NOT to source indexes or to the final output.
                    // Outline the focused candidate even after it was checked
                    // for removal, without adding a connecting segment.
                    if let (Some((is_review, index)), Some(second), Some(first)) = (
                        inspect.second_focused, &inspect.second_report, &inspect.first_pass_segments,
                    ) {
                        let area = if is_review {
                            second.quality.episodes.get(index).and_then(|ep| {
                                (ep.verdict == crate::domain::quality::Verdict::Review)
                                    .then_some((ep.segment, ep.start, ep.end))
                            })
                        } else {
                            second.ranges.get(index)
                                .map(|r| (r.segment, r.start, r.end))
                        };
                        if let Some((segment, start, end)) = area {
                            if let Some(points) = first.get(segment).map(|s| &s.points) {
                                if start <= end && end < points.len() {
                                    let pts: Vec<_> = points[start..=end].iter().map(|pt| {
                                        let (mx, my) = merc_of(pt.lon, pt.lat);
                                        to_screen(mx, my)
                                    }).collect();
                                    let color = Color::from_rgb8(0xff, 0xb0, 0x38);
                                    if pts.len() >= 2 {
                                        frame.stroke(&create_patterned_path(&pts, &[]),
                                            canvas::Stroke::default().with_color(color).with_width(4.0));
                                    }
                                    for pt in [pts.first(), pts.last()].into_iter().flatten() {
                                        frame.fill(&CanvasPath::circle(*pt, 6.0), color);
                                    }
                                }
                            }
                        }
                    }
                }
            }

        });

        // The white marker layer is independent of point selection. In
        // particular a click in a 30k-row TrackList does not project 30k fixes.
        if let (Some(perf), Some(started)) = (&app.perf, lines_started) {
            if lines_rebuilt {
                perf.track_lines.record(started.elapsed());
                perf.line_points.set(Some(line_points));
                perf.line_points_before_lod.set(Some(line_points_before_lod));
            }
        }
        let markers = cache.markers.draw(renderer, bounds.size(), |frame| {
            let mut projections = cache.projections.borrow_mut();
            for t in &app.tracks {
                if !draw_markers_for(t) { continue; }
                let color = display_color(t);
                let (segments, rebuilt, _) = projections.get(t);
                if let Some(perf) = &app.perf { perf.record_projection(rebuilt); }
                for seg in segments {
                    for &(mx, my) in seg {
                        draw_point_marker(frame, bounds, to_screen(mx, my), color, Color::WHITE);
                    }
                }
            }
        });
        let selected = cache.selected_markers.draw(renderer, bounds.size(), |frame| {
            let by_track = selected_marker_indices(&app.selection.points,
                table.map(|state| (state.track_id, &state.selected_points)));
            let fill = Color::from_rgb8(0x2a, 0x7f, 0xff);
            for t in &app.tracks {
                if !draw_markers_for(t) { continue; }
                let Some(points) = by_track.get(&t.id) else { continue; };
                let color = display_color(t);
                for &(segment, point) in points {
                    let Some(pt) = t.segments.get(segment).and_then(|s| s.points.get(point))
                        else { continue; };
                    let (mx, my) = merc_of(pt.lon, pt.lat);
                    draw_point_marker(frame, bounds, to_screen(mx, my), color, fill);
                }
            }
        });

        let decorations = cache.decorations.draw(renderer, bounds.size(), |frame| {
            let edit_track = app.area_edit.as_ref().and_then(|edit|
                app.tracks.iter().find(|t| t.id == edit.track_id));
            let edit_props = edit_track.map(|t| &t.props);
            // ==========================================
            // ИЗМЕРЕНИЯ ПРИ ПЕРЕТАСКИВАНИИ ОДНОЙ ТОЧКИ
            // ==========================================
            // A temporary overlay: no new track data or selection state.
            if app.active_tool == crate::Tool::SelectPoints
                && app.moving_points
                && app.selection.points.len() == 1
            {
                if let Some(&(track_id, seg_idx, pt_idx)) = app.selection.points.iter().next() {
                    if let Some(track) = app.tracks.iter().find(|t| t.id == track_id && t.visible) {
                        if let Some(segment) = track.segments.get(seg_idx) {
                            for (from_idx, to_idx) in adjacent_point_edges(pt_idx, segment.points.len())
                                .into_iter().flatten()
                            {
                                let from = &segment.points[from_idx];
                                let to = &segment.points[to_idx];
                                let Some((distance, azimuth)) = magnetic_segment_measurement(
                                    (from.lon, from.lat), (to.lon, to.lat), app.declination,
                                ) else { continue };

                                let (mx1, my1) = merc_of(from.lon, from.lat);
                                let (mx2, my2) = merc_of(to.lon, to.lat);
                                let a = to_screen(mx1, my1);
                                let b = to_screen(mx2, my2);
                                let dx = b.x - a.x;
                                let dy = b.y - a.y;
                                let len = dx.hypot(dy);
                                if !len.is_finite() || len < 1.0 { continue; }
                                // Avoid labels for edges wholly outside the viewport.
                                if a.x.max(b.x) < 0.0 || a.x.min(b.x) > bounds.width
                                    || a.y.max(b.y) < 0.0 || a.y.min(b.y) > bounds.height
                                {
                                    continue;
                                }

                                let text = if distance >= 1000.0 {
                                    format!("{:.2} {} · {:.0}°M", distance / 1000.0, crate::t!("msg_0259"), azimuth)
                                } else {
                                    format!("{:.0} {} · {:.0}°M", distance, crate::t!("msg_0258"), azimuth)
                                };

                                // Highlight the measured edge so that the labels
                                // remain unambiguous on busy maps.
                                let line = CanvasPath::line(a, b);
                                let accent = Color::from_rgb8(0x2a, 0x7f, 0xff);
                                frame.stroke(&line, canvas::Stroke::default().with_color(Color::WHITE).with_width(4.0));
                                frame.stroke(&line, canvas::Stroke::default().with_color(accent).with_width(2.5));

                                let box_w = text.chars().count() as f32 * 7.4 + 16.0;
                                let box_h = 23.0;
                                // Place the label just aside from the edge, not
                                // on top of the dragged point or its diamond.
                                let label_x = (a.x + b.x) / 2.0 - dy / len * 20.0;
                                let label_y = (a.y + b.y) / 2.0 + dx / len * 20.0;
                                let label_x = if bounds.width >= box_w + 8.0 {
                                    label_x.clamp(box_w / 2.0 + 4.0, bounds.width - box_w / 2.0 - 4.0)
                                } else { bounds.width / 2.0 };
                                let label_y = if bounds.height >= box_h + 8.0 {
                                    label_y.clamp(box_h / 2.0 + 4.0, bounds.height - box_h / 2.0 - 4.0)
                                } else { bounds.height / 2.0 };
                                let position = Point::new(label_x - box_w / 2.0, label_y - box_h / 2.0);
                                let size = iced::Size::new(box_w, box_h);
                                frame.fill_rectangle(position, size, Color::from_rgba8(0, 0, 0, 0.88));
                                frame.stroke(
                                    &CanvasPath::rectangle(position, size),
                                    canvas::Stroke::default().with_color(accent).with_width(1.5),
                                );
                                frame.fill_text(canvas::Text {
                                    content: text,
                                    position: Point::new(label_x, label_y),
                                    color: Color::WHITE,
                                    size: iced::Pixels(14.0),
                                    align_x: iced::widget::text::Alignment::Center,
                                    align_y: iced::alignment::Vertical::Center,
                                    ..Default::default()
                                });
                            }
                        }
                    }
                }
            }

            // ==========================================
            // РАМКА ВЫДЕЛЕНИЯ
            // ==========================================
            if let (Some(start), Some(end)) = (app.rubber_band_start, app.rubber_band_end) {
                let rect = Rectangle {
                    x: start.x.min(end.x),
                    y: start.y.min(end.y),
                    width: (end.x - start.x).abs(),
                    height: (end.y - start.y).abs(),
                };
                frame.fill_rectangle(rect.position(), rect.size(), Color::from_rgba8(0x2a, 0x7f, 0xff, 0.15));
                let rect_path = CanvasPath::rectangle(rect.position(), rect.size());
                frame.stroke(&rect_path, canvas::Stroke::default().with_color(Color::from_rgb8(0x2a, 0x7f, 0xff)).with_width(1.0));
            }          

            // ==========================================
            // WAYPOINTS
            // ==========================================
            for wp in &app.waypoints {
                if !wp.visible { continue; }
                let (mx, my) = merc_of(wp.lon, wp.lat);
                let pt = to_screen(mx, my);
                
                super::waypoint_label::draw_waypoint_label(
                    frame, pt, &wp.name, wp.bg_color, wp.text_color,
                    app.selection.waypoints.contains(&wp.id),
                );
            }

            // ==========================================
            // ПРИЦЕЛ WAYPOINT (ИЗ ТАБЛИЦЫ/КНОПКИ)
            // ==========================================
            if let Some((lon, lat)) = app.waypoint_crosshair {
                let (mx, my) = merc_of(lon, lat);
                draw_crosshair(frame, to_screen(mx, my));
            }
            if let Some((lon, lat, _)) = app.global_search.marker {
                let (mx, my) = merc_of(lon, lat);
                draw_crosshair(frame, to_screen(mx, my));
            }

            // ==========================================
            // Stored circle measurements and the independent editing preview.
            // ==========================================
            if app.show_area_labels {
                for track in &app.tracks {
                    if !track.visible || app.area_edit.as_ref().is_some_and(|edit| edit.track_id == track.id) { continue; }
                    if let Some(crate::domain::AreaKind::Circle { center_lon, center_lat, radius_m }) = &track.area {
                        let (mx, my) = merc_of(*center_lon, *center_lat);
                        let center = to_screen(mx, my);
                        if center.x < 0.0 || center.x > bounds.width || center.y < 0.0 || center.y > bounds.height { continue; }
                        let mut draft = crate::circle::CircleDraft::new(*center_lon, *center_lat);
                        draft.radius_m = *radius_m;
                        draw_circle_info(frame, bounds, center, &track.name, &draft);
                    }
                }
            }
            if let Some(draft) = &app.circle_draft {
                let ring = draft.ring();
                if ring.len() > 3 {
                    let pts: Vec<Point> = ring.iter().map(|&(lon, lat)| {
                        let (mx, my) = merc_of(lon, lat);
                        to_screen(mx, my)
                    }).collect();
                    let path = CanvasPath::new(|p| {
                        p.move_to(pts[0]);
                        for &pt in pts.iter().skip(1) { p.line_to(pt); }
                        p.close();
                    });
                    let color = edit_props.map(|p| Color::from_rgb8(p.line_color[0], p.line_color[1], p.line_color[2]))
                        .unwrap_or(Color::from_rgb8(0x2a, 0x7f, 0xff));
                    if let Some(props) = edit_props {
                        draw_edited_area(frame, &pts, props);
                    } else {
                        frame.fill(&path, Color::from_rgba8(42, 127, 255, 0.12));
                        frame.stroke(&path, canvas::Stroke::default().with_color(color).with_width(2.2));
                    }
                    let (mx, my) = merc_of(draft.center_lon, draft.center_lat);
                    let center = to_screen(mx, my);
                    frame.fill(&CanvasPath::circle(center, 4.0), Color::WHITE);
                    frame.stroke(&CanvasPath::circle(center, 4.0),
                        canvas::Stroke::default().with_color(color).with_width(1.5));

                    let draft_name = crate::tf!("msg_0633", id = app.next_id);
                    let name = edit_track.map_or(draft_name.as_str(), |t| t.name.as_str());
                    draw_circle_info(frame, bounds, center, name, draft);

                    // Once the radius is locked, show where the edge can be grabbed.
                    // The dot is snapped to the outline, not placed at the raw cursor.
                    if draft.fixed && !draft.dragging_edge && app.map_cursor_inside {
                        if let Some(cursor) = app.cursor {
                            if let Some(edge) = draft.edge_hit(cursor, bounds.size(), app.cx, app.cy, app.scale) {
                                let dot = CanvasPath::circle(edge, 5.0);
                                frame.fill(&dot, Color::WHITE);
                                frame.stroke(&dot, canvas::Stroke::default().with_color(color).with_width(2.0));

                                let hint = crate::t!("msg_0634");
                                let hint_w = (hint.chars().count() as f32 * 7.3 + 16.0)
                                    .min((bounds.width - 10.0).max(0.0));
                                let hint_x = (edge.x + 14.0)
                                    .clamp(5.0, (bounds.width - hint_w - 5.0).max(5.0));
                                let hint_y = (if edge.y + 33.0 > bounds.height {
                                    edge.y - 31.0
                                } else {
                                    edge.y + 10.0
                                }).clamp(5.0, (bounds.height - 24.0).max(5.0));
                                frame.fill_rectangle(Point::new(hint_x, hint_y),
                                    iced::Size::new(hint_w, 24.0), Color::from_rgba8(0, 0, 0, 0.85));
                                frame.fill_text(canvas::Text {
                                    content: hint.to_string(),
                                    position: Point::new(hint_x + hint_w / 2.0, hint_y + 12.0),
                                    color: Color::WHITE,
                                    size: iced::Pixels(13.0),
                                    align_x: iced::widget::text::Alignment::Center,
                                    align_y: iced::alignment::Vertical::Center,
                                    ..Default::default()
                                });
                            }
                        }
                    }
                }
            }

            // ==========================================
            // РИСУЕМЫЙ ТРЕК (DrawTrack / Freehand)
            // ==========================================
            if let Some(dt) = &app.drawing_track {
                if !dt.points.is_empty() {
                    let color = Color::from_rgb8(dt.color[0], dt.color[1], dt.color[2]);
                    let is_freehand = app.freehand_is_drawing;
                    
                    let screen_pts: Vec<Point> = dt.points.iter().map(|&(lon, lat)| {
                        let (mx, my) = merc_of(lon, lat);
                        to_screen(mx, my)
                    }).collect();
                    
                    if screen_pts.len() >= 2 {
                        let path = CanvasPath::new(|p| {
                            let mut first = true;
                            for pt in &screen_pts {
                                if first { p.move_to(*pt); first = false; }
                                else { p.line_to(*pt); }
                            }
                        });
                        frame.stroke(&path, canvas::Stroke::default().with_color(color).with_width(2.0));
                    }
                    
                    if !is_freehand {
                        if app.active_tool == crate::Tool::DrawTrack && app.map_cursor_inside {
                            if let (Some(cursor), Some(&last_geo)) = (app.cursor, dt.points.last()) {
                                draw_pending_segment(
                                    frame, last_geo, *screen_pts.last().unwrap(), cursor,
                                    bounds, app, color,
                                );
                            }
                        }
                        for pt in &screen_pts {
                            let circle = CanvasPath::circle(*pt, 5.0);
                            frame.fill(&circle, Color::WHITE);
                            frame.stroke(&circle, canvas::Stroke::default().with_color(color).with_width(1.5));
                        }

                        // ---------- Подписи к сегментам (как в Ruler) ----------
                        let pts = &dt.points;
                        if pts.len() >= 2 {
                            for i in 0..pts.len() - 1 {
                                let (lon1, lat1) = pts[i];
                                let (lon2, lat2) = pts[i + 1];
                                let sp1 = screen_pts[i];
                                let sp2 = screen_pts[i + 1];

                                let dx_px = sp2.x - sp1.x;
                                let dy_px = sp2.y - sp1.y;
                                let screen_dist_px = (dx_px * dx_px + dy_px * dy_px).sqrt();

                                if screen_dist_px > 40.0 {
                                    let dist_m = crate::domain::haversine_m(lat1, lon1, lat2, lon2);
                                    let true_az = crate::util::geo::true_bearing(lat1, lon1, lat2, lon2);
                                    let mut mag_az = true_az - app.declination;
                                    if mag_az < 0.0 { mag_az += 360.0; }
                                    if mag_az >= 360.0 { mag_az -= 360.0; }

                                    let text = if dist_m >= 1000.0 {
                                        format!("{:.2} {}, {:.0}°", dist_m / 1000.0, crate::t!("msg_0259"), mag_az)
                                    } else {
                                        format!("{:.0} {}, {:.0}°", dist_m, crate::t!("msg_0258"), mag_az)
                                    };

                                    let mid_x = (sp1.x + sp2.x) / 2.0;
                                    let mid_y = (sp1.y + sp2.y) / 2.0;

                                    let font_size = 14.0;
                                    let box_h = 21.0;
                                    let box_w = text.chars().count() as f32 * 7.5 + 12.0;

                                    let bg_rect = Rectangle {
                                        x: mid_x - box_w / 2.0,
                                        y: mid_y - box_h - 4.0,
                                        width: box_w,
                                        height: box_h,
                                    };
                                    frame.fill_rectangle(bg_rect.position(), bg_rect.size(), Color::from_rgba8(0, 0, 0, 0.85));
                                    let border = CanvasPath::rectangle(bg_rect.position(), bg_rect.size());
                                    frame.stroke(&border, canvas::Stroke::default().with_color(color).with_width(1.5));
                                    frame.fill_text(canvas::Text {
                                        content: text,
                                        position: Point::new(mid_x, mid_y - box_h / 2.0 - 4.0),
                                        color: Color::WHITE,
                                        size: iced::Pixels(font_size),
                                        align_x: iced::widget::text::Alignment::Center,
                                        align_y: iced::alignment::Vertical::Center,
                                        ..Default::default()
                                    });
                                }
                            }

                            // ---------- Общая плашка «Длина» ----------
                            let mut total_m = 0.0;
                            for w in pts.windows(2) {
                                let (lon1, lat1) = w[0];
                                let (lon2, lat2) = w[1];
                                total_m += crate::domain::haversine_m(lat1, lon1, lat2, lon2);
                            }

                            let len_text = if total_m >= 1000.0 {
                                format!("{} {:.2} {}", crate::t!("msg_0256"), total_m / 1000.0, crate::t!("msg_0259"))
                            } else {
                                format!("{} {:.0} {}", crate::t!("msg_0256"), total_m, crate::t!("msg_0258"))
                            };

                            let font_size = 18.0;
                            let box_h = 28.0;
                            let box_w = len_text.chars().count() as f32 * 9.0 + 16.0;

                            let last = *screen_pts.last().unwrap();
                            let bg_rect = Rectangle {
                                x: last.x - box_w / 2.0,
                                y: last.y + 15.0,
                                width: box_w,
                                height: box_h,
                            };

                            frame.fill_rectangle(bg_rect.position(), bg_rect.size(), Color::from_rgba8(0x2a, 0x7f, 0xff, 0.9));
                            let border = CanvasPath::rectangle(bg_rect.position(), bg_rect.size());
                            frame.stroke(&border, canvas::Stroke::default().with_color(Color::WHITE).with_width(2.0));

                            frame.fill_text(canvas::Text {
                                content: len_text,
                                position: Point::new(last.x, last.y + 15.0 + box_h / 2.0),
                                color: Color::WHITE,
                                size: iced::Pixels(font_size),
                                align_x: iced::widget::text::Alignment::Center,
                                align_y: iced::alignment::Vertical::Center,
                                ..Default::default()
                            });
                        }
                    }
                }
            }
            
            // ==========================================
            // POLYGON AREAS: stored labels and interactive measurement drafts.
            // Stored geometry is already painted in the ordinary track pass.
            // ==========================================
            let mut polygons = Vec::new();
            if app.show_area_labels {
                for track in &app.tracks {
                    if !track.visible || !matches!(&track.area, Some(crate::domain::AreaKind::Polygon))
                        || app.area_edit.as_ref().is_some_and(|edit| edit.track_id == track.id) { continue; }
                    polygons.push((crate::area::vertices(track),
                        Color::from_rgb8(track.color[0], track.color[1], track.color[2]), true, false,
                        track.name.as_str()));
                }
            }
            let draft_polygon_name = crate::tf!("area_polygon_name", id = app.next_id);
            if (app.active_tool == crate::Tool::Polygon || app.area_edit.is_some())
                && !app.ruler_points.is_empty() {
                let color = edit_track
                    .map(|t| Color::from_rgb8(t.color[0], t.color[1], t.color[2]))
                    .unwrap_or(Color::from_rgb8(255, 140, 0));
                let name = edit_track.map_or(draft_polygon_name.as_str(), |t| t.name.as_str());
                polygons.push((app.ruler_points.clone(), color, app.area_edit.is_some(), true, name));
            }
            for (pts, color, closed, preview, name) in polygons {
                if pts.is_empty() { continue; }
                let screen_pts: Vec<Point> = pts.iter().map(|&(lon, lat)| {
                    let (mx, my) = merc_of(lon, lat);
                    to_screen(mx, my)
                }).collect();
                let styled_preview = preview && closed && edit_props.is_some();
                if styled_preview {
                    if let Some(props) = edit_props { draw_edited_area(frame, &screen_pts, props); }
                }
                if preview {
                    for &sp in &screen_pts {
                        let circle = CanvasPath::circle(sp, 4.0);
                        frame.fill(&circle, color);
                        frame.stroke(&circle, canvas::Stroke::default().with_color(Color::WHITE).with_width(1.5));
                    }
                }
                let n = pts.len();
                let edges = if closed && n >= 3 { n } else { n - 1 };
                let dragged_vertex = match app.area_edit.as_ref().and_then(|edit| edit.drag) {
                    Some(crate::area::AreaDrag::Vertex(index)) => Some(index),
                    _ => None,
                };
                let mut total_m = 0.0;
                for i in 0..edges {
                    let j = (i + 1) % n;
                    let (sp1, sp2) = (screen_pts[i], screen_pts[j]);
                    if preview && !styled_preview {
                        frame.stroke(&CanvasPath::line(sp1, sp2),
                            canvas::Stroke::default().with_color(color).with_width(2.0));
                    }
                    let (lon1, lat1) = pts[i];
                    let (lon2, lat2) = pts[j];
                    let dist_m = crate::domain::haversine_m(lat1, lon1, lat2, lon2);
                    total_m += dist_m;
                    // Show all measurements during creation, but only the two
                    // incident edges while dragging a vertex of a closed Area.
                    // Stored Areas and idle editors need only the summary label.
                    if !preview || (closed && !dragged_vertex.is_some_and(|v| v == i || v == j)) {
                        continue;
                    }
                    let screen_dist_px = (sp2.x - sp1.x).hypot(sp2.y - sp1.y);
                    if !screen_dist_px.is_finite() || screen_dist_px <= (if closed { 1.0 } else { 40.0 }) { continue; }
                    let mid_x = (sp1.x + sp2.x) / 2.0;
                    let mid_y = (sp1.y + sp2.y) / 2.0;
                    if closed && (mid_x < 0.0 || mid_x > bounds.width || mid_y < 0.0 || mid_y > bounds.height) { continue; }
                    let Some((_, mag_az)) = magnetic_segment_measurement(pts[i], pts[j], app.declination) else { continue; };
                    let text = if dist_m >= 1000.0 {
                        format!("{:.2} {}, {:.0}°", dist_m / 1000.0, crate::t!("msg_0259"), mag_az)
                    } else {
                        format!("{:.0} {}, {:.0}°", dist_m, crate::t!("msg_0258"), mag_az)
                    };
                    let box_h = 21.0;
                    let box_w = text.chars().count() as f32 * 7.5 + 12.0;
                    let bg_rect = Rectangle {
                        x: mid_x - box_w / 2.0, y: mid_y - box_h - 4.0,
                        width: box_w, height: box_h,
                    };
                    frame.fill_rectangle(bg_rect.position(), bg_rect.size(), Color::from_rgba8(0, 0, 0, 0.85));
                    frame.stroke(&CanvasPath::rectangle(bg_rect.position(), bg_rect.size()),
                        canvas::Stroke::default().with_color(color).with_width(1.5));
                    frame.fill_text(canvas::Text {
                        content: text, position: Point::new(mid_x, mid_y - box_h / 2.0 - 4.0),
                        color: Color::WHITE, size: iced::Pixels(14.0),
                        align_x: iced::widget::text::Alignment::Center,
                        align_y: iced::alignment::Vertical::Center, ..Default::default()
                    });
                }
                // The live dashed edge belongs only to a new open polygon.
                if preview && !closed && app.map_cursor_inside {
                    if let (Some(cursor), Some(&last_geo), Some(&last_screen)) = (app.cursor, pts.last(), screen_pts.last()) {
                        draw_pending_segment(frame, last_geo, last_screen, cursor, bounds, app, color);
                    }
                }
                if n >= 3 {
                    let length_label = if closed { crate::t!("area_perimeter") } else { crate::t!("msg_0256") };
                    let length_text = if total_m > 1000.0 {
                        format!("{} {:.1} {}", length_label, total_m / 1000.0, crate::t!("msg_0259"))
                    } else {
                        format!("{} {:.0} {}", length_label, total_m, crate::t!("msg_0258"))
                    };
                    let area_text = format!("{} {}", crate::t!("msg_0257"), format_area(crate::area::polygon_area_m2(&pts)));
                    // Preserve the open ruler's original label position. For a
                    // closed area all actual vertices contribute equally.
                    let center_count = if closed { n } else { n - 1 };
                    let Some(center) = crate::area::polygon_center(&screen_pts[..center_count]) else { continue; };
                    if !preview && (center.x < 0.0 || center.x > bounds.width || center.y < 0.0 || center.y > bounds.height) { continue; }
                    draw_area_info(frame, bounds, center, name, &length_text, &area_text);
                    if preview && closed {
                        let marker = CanvasPath::circle(center, 4.0);
                        frame.fill(&marker, Color::WHITE);
                        frame.stroke(&marker, canvas::Stroke::default().with_color(color).with_width(1.5));
                    }
                }
            }

        });
        let table_crosshair = cache.table_crosshair.draw(renderer, bounds.size(), |frame| {
            // ==========================================
            // ПРИЦЕЛ ИЗ ТАБЛИЦЫ ТРЕКОВ (TrackList)
            // ==========================================
            if let Some(crate::Modal::TrackList(state)) = &app.modal {
                if let Some((sect, pt_idx)) = state.last_clicked {
                    if let Some(t) = app.tracks.iter().find(|t| t.id == state.track_id) {
                        if sect > 0 && sect <= t.segments.len() {
                            let seg = &t.segments[sect - 1];
                            if pt_idx < seg.points.len() {
                                let pt = &seg.points[pt_idx];
                                let (mx, my) = merc_of(pt.lon, pt.lat);
                                draw_crosshair(frame, to_screen(mx, my));
                            }
                        }
                    }
                }
            }
        });
        if let (Some(perf), Some(started)) = (&app.perf, started) {
            perf.track_draw.record(started.elapsed());
        }
        vec![lines, markers, selected, decorations, table_crosshair]
    }
}

#[cfg(test)]
mod track_render_cache_tests {
    use super::*;

    #[test]
    fn markers_keep_visibility_and_tool_rules() {
        assert!(!show_point_markers(false, false, true, true, true));
        assert!(!show_point_markers(true, true, true, true, true));
        assert!(!show_point_markers(true, false, false, true, false));
        assert!(!show_point_markers(true, false, true, false, false));
        assert!(show_point_markers(true, false, true, true, false));
        assert!(show_point_markers(true, false, false, false, true));
    }

    #[test]
    fn table_overrides_only_its_own_track_and_converts_sections() {
        let map = HashSet::from([(1, 0, 9), (2, 1, 4), (2, 0, 2)]);
        let table = HashSet::from([(2, 8), (1, 3), (0, 0)]);
        let result = selected_marker_indices(&map, Some((1, &table)));
        assert_eq!(result[&1], vec![(0, 3), (1, 8)]);
        assert_eq!(result[&2], vec![(0, 2), (1, 4)]);
        let empty = HashSet::new();
        assert!(selected_marker_indices(&map, Some((1, &empty)))[&1].is_empty());
        assert_eq!(selected_marker_indices(&map, None)[&1], vec![(0, 9)]);
    }
}

#[cfg(test)]
mod projection_cache_tests {
    use super::*;
    use crate::domain::{FileSource, TrackPoint, TrackSegment};

    fn track(id: u64) -> Arc<Track> {
        let point = |lon, lat| TrackPoint { lon, lat, ele: None, time: None, hdop: None, speed_m_s: None };
        Arc::new(Track {
            id, name: String::new(), color: [0; 3], visible: true,
            segments: vec![TrackSegment { points: vec![point(37.1, 55.2), point(37.2, 55.3)] },
                TrackSegment { points: vec![] }, TrackSegment { points: vec![point(-179.0, -70.0)] }].into(),
            source: FileSource::New, props: Default::default(), area: None,
            needs_simplification: false, cached_points: 3, cached_distance_m: 0.0,
        })
    }

    #[test]
    fn projection_reuses_exact_coordinates_and_segment_boundaries() {
        let t = track(1);
        let mut cache = ProjectionCache::default();
        let (segments, rebuilt, _) = cache.get(&t);
        assert_eq!(rebuilt, 3);
        assert_eq!(segments.len(), 3);
        for (projected, original) in segments.iter().zip(&t.segments) {
            assert_eq!(projected.len(), original.points.len());
            for (&(x, y), p) in projected.iter().zip(&original.points) {
                let expected = merc_of(p.lon, p.lat);
                assert_eq!((x.to_bits(), y.to_bits()), (expected.0.to_bits(), expected.1.to_bits()));
            }
        }
        assert_eq!(cache.get(&t).1, 0);
        assert_eq!(cache.stats(), (1, 3, 48));
        assert_eq!(Arc::strong_count(&t), 1);
    }

    #[test]
    fn metadata_edit_preserves_projection_and_spatial_index() {
        let original = track(1);
        let mut edited = original.clone();
        let mut cache = ProjectionCache::default();
        assert_eq!(cache.get(&original).1, 3);
        Arc::make_mut(&mut edited).props.line_color = [3, 5, 7];
        Arc::make_mut(&mut edited).name = "Renamed".into();
        cache.retain_current(std::slice::from_ref(&edited), None);
        assert_eq!(cache.stats(), (1, 3, 48));
        assert_eq!(cache.get(&edited).1, 0);
        assert_eq!(cache.get(&original).1, 0);
        Arc::make_mut(&mut edited).segments[0].points[0].lon += 0.01;
        assert_eq!(cache.get(&edited).1, 3);
        assert_eq!(cache.get(&original).1, 3);
    }

    #[test]
    fn same_id_and_point_count_after_edit_cannot_reuse_old_projection() {
        let mut t = track(1);
        let mut cache = ProjectionCache::default();
        let old = cache.get(&t).0[0][0];
        Arc::make_mut(&mut t).segments[0].points[0].lon += 0.01;
        let (segments, rebuilt, _) = cache.get(&t);
        assert_eq!(rebuilt, 3);
        assert_ne!(segments[0][0], old);
        assert_eq!(segments[0][0], merc_of(37.1 + 0.01, 55.2));
    }

    #[test]
    fn undo_redo_and_replacement_with_same_id_are_safe() {
        let mut t = track(1);
        let undo = t.clone();
        let mut cache = ProjectionCache::default();
        let old = cache.get(&t).0[0][0];
        Arc::make_mut(&mut t).segments[0].points[0].lat += 1.0;
        let edited = cache.get(&t).0[0][0];
        assert_ne!(old, edited);
        assert_eq!(cache.get(&undo).0[0][0], old);
        assert_eq!(cache.get(&t).0[0][0], edited);
        let replacement = track(1);
        assert_eq!(cache.get(&replacement).0[0][0], old);
    }

    #[test]
    fn prune_drops_hidden_removed_and_replaced_tracks_even_if_undo_owns_them() {
        let a = track(1);
        let b = track(2);
        let c = track(3);
        let mut cache = ProjectionCache::default();
        for t in [&a, &b, &c] { cache.get(t); }
        cache.retain_current(&[a.clone(), b.clone()], None);
        assert_eq!(cache.stats(), (2, 6, 96));
        let mut hidden = b.clone();
        Arc::make_mut(&mut hidden).visible = false;
        cache.retain_current(&[a.clone(), hidden.clone()], None);
        assert_eq!(cache.stats(), (1, 3, 48));
        cache.get(&hidden);
        cache.retain_current(&[a.clone(), hidden], Some(2));
        assert_eq!(cache.stats(), (2, 6, 96));
        cache.retain_current(&[track(1)], None);
        assert_eq!(cache.stats(), (0, 0, 0));
    }
}

#[cfg(test)]
mod spatial_culling_tests {
    use super::*;

    fn view() -> CullView {
        CullView { cx: 0.0, cy: 0.0, scale: 1.0, hw: 10.0, hh: 10.0, margin: 0.0 }
    }

    #[test]
    fn culling_preserves_crossing_edges_and_inclusive_boundaries() {
        let crossing = [(-100.0, 0.0), (100.0, 0.0)];
        assert_eq!(SegmentCull::new(&crossing).visible_ranges(2, view(), false), vec![0..2]);
        let boundary = [(10.0, -100.0), (10.0, 100.0)];
        assert_eq!(SegmentCull::new(&boundary).visible_ranges(2, view(), false), vec![0..2]);
        let outside = [(11.0, -100.0), (11.0, 100.0)];
        assert!(SegmentCull::new(&outside).visible_ranges(2, view(), false).is_empty());
        assert_eq!(SegmentCull::new(&outside).visible_ranges(2, CullView { margin: 2.0, ..view() }, false), vec![0..2]);
    }

    #[test]
    fn culling_retains_crossing_edge_at_block_boundary_and_merges_adjacent_blocks() {
        let mut points = vec![(-100.0, 0.0); 4 * CULL_BLOCK_EDGES + 1];
        let boundary = 2 * CULL_BLOCK_EDGES;
        points[boundary] = (100.0, 0.0);
        points[boundary + 1..].fill((100.0, 0.0));
        let runs = SegmentCull::new(&points).visible_ranges(points.len(), view(), false);
        assert_eq!(runs, vec![CULL_BLOCK_EDGES..boundary + 1]);
        let all_visible = CullView { hw: 200.0, ..view() };
        assert_eq!(SegmentCull::new(&points).visible_ranges(points.len(), all_visible, false), vec![0..points.len()]);
    }

    #[test]
    fn culling_does_not_bridge_disjoint_visible_runs() {
        let n = 6 * CULL_BLOCK_EDGES + 1;
        let mut points = vec![(100.0, 100.0); n];
        points[1] = (0.0, 0.0);
        points[n - 2] = (0.0, 0.0);
        let runs = SegmentCull::new(&points).visible_ranges(n, view(), false);
        assert_eq!(runs, vec![0..CULL_BLOCK_EDGES + 1, 5 * CULL_BLOCK_EDGES..n]);
        // Every original edge with a potentially visible bounding box is in
        // exactly one run; no new edge is introduced between the two runs.
        for (i, edge) in points.windows(2).enumerate() {
            if view().overlaps(ProjectedBounds::of(edge).unwrap()) {
                assert_eq!(runs.iter().filter(|r| r.contains(&i) && r.contains(&(i + 1))).count(), 1);
            }
        }
    }

    #[test]
    fn culling_keeps_whole_polygons_and_patterned_paths_if_potentially_visible() {
        let mut polygon = vec![(-100.0, -100.0); 3 * CULL_BLOCK_EDGES];
        polygon.extend([(100.0, -100.0), (100.0, 100.0), (-100.0, 100.0)]);
        let n = polygon.len();
        let cull = SegmentCull::new(&polygon);
        assert_eq!(cull.visible_ranges(n, view(), true), vec![0..n]);
        assert!(cull.visible_ranges(n, CullView { cx: 1000.0, ..view() }, true).is_empty());
    }

    #[test]
    fn culling_fails_open_for_invalid_data_and_ignores_empty_segments() {
        let invalid = [(f64::NAN, 0.0), (100.0, 100.0)];
        assert_eq!(SegmentCull::new(&invalid).visible_ranges(2, view(), false), vec![0..2]);
        let outside = [(100.0, 100.0), (200.0, 200.0)];
        assert_eq!(SegmentCull::new(&outside).visible_ranges(2, CullView { scale: 0.0, ..view() }, false), vec![0..2]);
        assert!(SegmentCull::new(&[]).visible_ranges(0, view(), false).is_empty());
        assert!(SegmentCull::new(&outside[..1]).visible_ranges(1, view(), false).is_empty());
    }
}

#[cfg(test)]
mod render_lod_tests {
    use super::*;

    fn indices(cull: &SegmentCull, points: &[(f64, f64)], run: Range<usize>,
        scale: f64) -> Vec<usize> {
        let mut out = Vec::new();
        cull.visit_indices(points, run, lod_tolerance_squared(scale), |i| out.push(i));
        out
    }

    #[test]
    fn lod_reduces_straight_blocks_and_keeps_shared_endpoints_once() {
        let n = 3 * CULL_BLOCK_EDGES + 17;
        let points: Vec<_> = (0..n).map(|i| (i as f64, i as f64)).collect();
        let cull = SegmentCull::new(&points);
        let got = indices(&cull, &points, 0..n, 10.0);
        assert_eq!(got, vec![0, 128, 256, 384, n - 1]);
        assert!(cull.blocks.iter().all(|block| block.lod.get().is_some()));
        assert_eq!(indices(&cull, &points, 128..257, 10.0), vec![128, 256]);
    }

    #[test]
    fn lod_respects_error_bound_and_increases_detail_when_zooming_in() {
        let points: Vec<_> = (0..1000).map(|i| {
            let x = i as f64;
            (x, 15.0 * (x / 20.0).sin() + 0.7 * x.sin())
        }).collect();
        let cull = SegmentCull::new(&points);
        let coarse = indices(&cull, &points, 0..points.len(), 100.0);
        let fine = indices(&cull, &points, 0..points.len(), 0.1);
        assert!(coarse.len() < fine.len());
        assert!(coarse.len() < points.len() / 4);
        for (scale, retained) in [(100.0, coarse), (0.1, fine)] {
            assert_eq!(retained.first(), Some(&0));
            assert_eq!(retained.last(), Some(&(points.len() - 1)));
            for edge in retained.windows(2) {
                assert!(edge[0] < edge[1]);
                if edge[1] > edge[0] + 1 {
                    assert!(chord_error_squared(&points[edge[0]..=edge[1]])
                        <= lod_tolerance_squared(scale).unwrap());
                }
            }
        }
    }

    #[test]
    fn lod_preserves_excursions_beyond_finite_chord_and_closed_loops() {
        let backtracking = [(0.0, 0.0), (10.0, 0.0), (1.0, 0.0)];
        assert_eq!(indices(&SegmentCull::new(&backtracking), &backtracking, 0..3, 1.0), vec![0, 1, 2]);
        let closed = [(0.0, 0.0), (0.01, 0.01), (0.0, 0.0)];
        assert_eq!(indices(&SegmentCull::new(&closed), &closed, 0..3, 100.0), vec![0, 1, 2]);
    }

    #[test]
    fn lod_disabled_invalid_and_partial_ranges_keep_original_indices() {
        let points = [(0.0, 0.0), (1.0, 0.0), (2.0, 0.0)];
        let cull = SegmentCull::new(&points);
        assert_eq!(indices(&cull, &points, 0..3, 0.0), vec![0, 1, 2]);
        assert_eq!(indices(&cull, &points, 0..3, f64::NAN), vec![0, 1, 2]);
        assert!(cull.lod.get().is_none());
        let invalid = [(0.0, 0.0), (f64::NAN, 1.0), (2.0, 0.0)];
        assert_eq!(indices(&SegmentCull::new(&invalid), &invalid, 0..3, 100.0), vec![0, 1, 2]);
        let long: Vec<_> = (0..300).map(|i| (i as f64, 0.0)).collect();
        assert_eq!(indices(&SegmentCull::new(&long), &long, 1..5, 100.0), vec![1, 2, 3, 4]);
    }

    #[test]
    fn lod_keeps_disjoint_culling_runs_separate_and_builds_only_used_blocks() {
        let n = 6 * CULL_BLOCK_EDGES + 1;
        let mut points = vec![(100.0, 100.0); n];
        points[1] = (0.0, 0.0);
        points[n - 2] = (0.0, 0.0);
        let view = CullView { cx: 0.0, cy: 0.0, scale: 1.0, hw: 10.0, hh: 10.0, margin: 0.0 };
        let cull = SegmentCull::new(&points);
        let runs = cull.visible_ranges(n, view, false);
        assert_eq!(runs, vec![0..129, 640..n]);
        let retained: Vec<_> = runs.into_iter().map(|run| indices(&cull, &points, run, 1.0)).collect();
        assert_eq!(retained[0].first(), Some(&0));
        assert_eq!(retained[0].last(), Some(&128));
        assert_eq!(retained[1].first(), Some(&640));
        assert_eq!(retained[1].last(), Some(&(n - 1)));
        assert!(retained[0].contains(&1) && retained[1].contains(&(n - 2)));
        assert!(cull.blocks[1..5].iter().all(|block| block.lod.get().is_none()));
    }
}

#[cfg(test)]
mod spatial_query_tests {
    use super::*;

    fn rect() -> QueryRect {
        QueryRect { min_x: -5.0, max_x: 5.0, min_y: -5.0, max_y: 5.0 }
    }

    fn index(points: Vec<(f64, f64)>) -> (Vec<Vec<(f64, f64)>>, Vec<SegmentCull>) {
        let cull = SegmentCull::new(&points);
        (vec![points], vec![cull])
    }

    #[test]
    fn point_query_skips_distant_blocks_and_preserves_original_indices() {
        let points = (0..1025).map(|i| (i as f64 - 512.0, 0.0)).collect();
        let (segments, culling) = index(points);
        let mut found = Vec::new();
        let mut candidates = 0;
        visit_spatial_candidates(&segments, &culling, rect(), &|p| p, false, |si, start, pts| {
            candidates += pts.len();
            for (i, &(x, y)) in pts.iter().enumerate() {
                if rect().contains(x, y) { found.push((si, start + i)); }
            }
            false
        });
        assert_eq!(found, (507..=517).map(|i| (0, i)).collect::<Vec<_>>());
        assert!(candidates <= 2 * CULL_BLOCK_EDGES + 1);
    }

    #[test]
    fn edge_query_keeps_crossings_and_never_joins_segments() {
        let mut a = vec![(-100.0, 0.0); 2 * CULL_BLOCK_EDGES + 1];
        a[CULL_BLOCK_EDGES..].fill((100.0, 0.0));
        let segments = vec![a, vec![(-100.0, 0.0)], vec![(100.0, 0.0)]];
        let culling: Vec<_> = segments.iter().map(|p| SegmentCull::new(p)).collect();
        let mut edges = Vec::new();
        visit_spatial_candidates(&segments, &culling, rect(), &|p| p, true, |si, start, pts| {
            for (i, w) in pts.windows(2).enumerate() {
                if crate::util::geo::dist_to_segment(Point::ORIGIN,
                    Point::new(w[0].0 as f32, w[0].1 as f32),
                    Point::new(w[1].0 as f32, w[1].1 as f32)) < 5.0 {
                    edges.push((si, start + i));
                }
            }
            false
        });
        assert_eq!(edges, vec![(0, CULL_BLOCK_EDGES - 1)]);
    }

    #[test]
    fn candidate_queries_fail_open_for_nonfinite_bounds_and_stop_on_match() {
        let segments = vec![vec![(f64::NAN, 0.0), (0.0, 0.0)], vec![(0.0, 0.0)]];
        let culling: Vec<_> = segments.iter().map(|p| SegmentCull::new(p)).collect();
        let mut visited = Vec::new();
        assert!(visit_spatial_candidates(&segments, &culling, rect(), &|p| p, false, |si, _, pts| {
            visited.push(si);
            pts.iter().any(|&(x,y)| rect().contains(x,y))
        }));
        assert_eq!(visited, vec![0]);
    }

    #[test]
    fn candidate_queries_match_full_scan_at_different_scales() {
        let points = (0..4097).map(|i| (i as f64 - 2048.0, (i as f64 * 0.23).sin() * 50.0)).collect();
        let (segments, culling) = index(points);
        for scale in [0.1, 1.0, 10.0, 100.0] {
            let transform = |(x, y): (f64,f64)| ((x / scale) as f32 as f64, (-y / scale) as f32 as f64);
            let expected: Vec<_> = segments[0].iter().enumerate().filter_map(|(i, &p)| {
                let (x,y) = transform(p);
                rect().contains(x,y).then_some(i)
            }).collect();
            let mut actual = Vec::new();
            visit_spatial_candidates(&segments, &culling, rect(), &transform, false, |_, start, pts| {
                for (i, &p) in pts.iter().enumerate() {
                    let (x,y) = transform(p);
                    if rect().contains(x,y) { actual.push(start + i); }
                }
                false
            });
            assert_eq!(actual, expected);
        }
    }
}
