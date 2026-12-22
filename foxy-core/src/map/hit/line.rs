//! Read-only line picking on source geometry. Indices refer to the current
//! source allocation, not to an LOD path, display marker or raster tile.
use std::collections::{HashMap, HashSet};
use std::mem::size_of;
use std::sync::{Arc, Weak};
use crate::domain::{PolyType, Track, TrackSegment, Waypoint};
use super::area::{area_by_contains, ring_contains_by};
use super::vertex::{VertexRef, VertexHit, VertexQueryResult, TRACK_VERTEX_HIT_RADIUS_PX};
use super::marquee::{MarqueeMode, ObjectMarqueeResult, VertexMarqueeResult};
use crate::map::spatial::{CullBlock, Point, ProjectedBounds, QueryRect, SegmentIndex};
use crate::map::xyz::{Projection, project_source_segment, project_world, source_run_can_close};

pub const TRACK_LINE_HIT_RADIUS_PX: f64 = 15.0;

/// Shared strict nearest ranking. Equal distances keep the first candidate.
/// Legacy Iced submits its original f32 distance widened exactly to f64.
pub struct NearestHit<T> {
    limit: f64,
    best: Option<T>,
}

impl<T> NearestHit<T> {
    pub fn new(radius: f64) -> Self { Self { limit: radius, best: None } }
    pub fn consider(&mut self, distance: f64, candidate: T) {
        if distance >= 0.0 && distance < self.limit {
            self.limit = distance;
            self.best = Some(candidate);
        }
    }
    pub fn finish(self) -> Option<T> { self.best }
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct SegmentProjection {
    pub t: f64,
    pub position: Point,
    pub distance_px: f64,
}

/// Nearest point on a finite edge in logical pixels, including its ends.
/// A zero-length edge is treated as its start; bad inputs are not hits.
/// This is the f64 XYZ version; Iced keeps its existing f32 calculation.
pub fn nearest_on_segment(p: Point, a: Point, b: Point) -> Option<SegmentProjection> {
    if ![p.0,p.1,a.0,a.1,b.0,b.1].iter().all(|v| v.is_finite()) { return None; }
    let (dx, dy) = (b.0-a.0, b.1-a.1);
    let l2 = dx*dx + dy*dy;
    if !l2.is_finite() { return None; }
    let t = if l2 == 0.0 { 0.0 } else {
        let t = ((p.0-a.0)*dx + (p.1-a.1)*dy) / l2;
        if !t.is_finite() { return None; }
        t.clamp(0.0, 1.0)
    };
    let position = if t == 0.0 { a } else if t == 1.0 { b } else { (a.0+t*dx, a.1+t*dy) };
    let distance_px = (p.0-position.0).hypot(p.1-position.1);
    distance_px.is_finite().then_some(SegmentProjection { t, position, distance_px })
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum LineElement {
    /// Original edge from `start` to `start + 1`; t is in [0,1].
    Edge { start: usize, t: f64 },
    /// Implicit renderer closure, from the last original vertex to the first.
    /// No source vertex is manufactured; explicit saved closures remain Edge.
    ClosingEdge { start: usize, end: usize, t: f64 },
    /// A one-point run, displayed by Slint as a marker. Not an edge.
    Singleton { point: usize },
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct TrackLineHit {
    pub track_id: u64,
    pub segment: usize,
    pub element: LineElement,
    pub distance_px: f64,
    pub screen_position: Point,
    pub world_position: Point,
}

/// A line result tied to the source version at query time. Use before a
/// delayed edit rather than treating an old edge index as a permanent ID.
/// This does not grant edit permission or establish session identity.
#[derive(Debug, Clone)]
pub struct CheckedLineHit {
    hit: TrackLineHit,
    source: Weak<Vec<TrackSegment>>,
}

impl CheckedLineHit {
    pub fn hit(&self) -> TrackLineHit { self.hit }

    pub fn is_current(&self, track: &Track) -> bool {
        if !track.visible || track.id != self.hit.track_id
            || self.source.as_ptr() != track.segments.identity() { return false; }
        let Some(segment) = track.segments.get(self.hit.segment) else { return false; };
        let len = segment.points.len();
        match self.hit.element {
            LineElement::Edge { start,.. } => start.checked_add(1).is_some_and(|end| end < len),
            LineElement::ClosingEdge { start,end,.. } => start < len && end < len
                && (track.area.is_some() || track.props.poly_type == PolyType::Polygon),
            LineElement::Singleton { point } => point < len,
        }
    }
}

/// Retained CPU-side index storage only. Capacity-based estimate includes
/// point, run, block vectors and approximate HashMap buckets; excludes source
/// geometry, Weak control blocks, allocator overhead and temporary queries.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct LineIndexMemory {
    pub tracks: usize,
    pub runs: usize,
    pub vertices: usize,
    pub blocks: usize,
    pub estimated_bytes: usize,
}

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct LineQueryStats {
    /// Source points visited during new projections, including invalid ones.
    pub projected_vertices: usize,
    pub candidate_edges: usize,
    pub candidate_singletons: usize,
    /// Original vertices tested by vertex or rectangle queries.
    pub candidate_vertices: usize,
}

#[derive(Debug, Default, Clone, Copy, PartialEq)]
pub struct LineQueryResult {
    pub hit: Option<TrackLineHit>,
    pub stats: LineQueryStats,
}

struct IndexedRun {
    segment: usize,
    first: usize,
    points: Vec<Point>,
    spatial: SegmentIndex,
    can_close: bool,
}

struct IndexedTrack {
    source: Weak<Vec<TrackSegment>>,
    runs: Vec<IndexedRun>,
    skipped: usize,
}

/// One scale-independent entry per queried source track ID. The weak source
/// identity detects copy-on-write edits and does not keep Undo data alive.
/// The caller supplies the complete current session on every query. Hidden
/// entries may be reused when shown again; removed or changed entries are
/// pruned. No background work, raster state or GUI dependencies.
#[derive(Default)]
pub struct TrackLineIndex {
    tracks: HashMap<u64, IndexedTrack>,
}

impl TrackLineIndex {
    pub fn clear(&mut self) { self.tracks = HashMap::new(); }
    pub fn cached_tracks(&self) -> usize { self.tracks.len() }

    pub fn memory(&self) -> LineIndexMemory {
        let mut memory = LineIndexMemory {
            tracks: self.tracks.len(),
            estimated_bytes: self.tracks.capacity().saturating_mul(size_of::<(u64,IndexedTrack)>() + 1),
            ..Default::default()
        };
        for track in self.tracks.values() {
            memory.runs += track.runs.len();
            memory.estimated_bytes += track.runs.capacity() * size_of::<IndexedRun>();
            for run in &track.runs {
                memory.vertices += run.points.len();
                memory.blocks += run.spatial.blocks.len();
                memory.estimated_bytes += run.points.capacity() * size_of::<Point>()
                    + run.spatial.blocks.capacity() * size_of::<CullBlock>();
            }
        }
        memory
    }

    pub fn retain_current(&mut self, tracks: &[Arc<Track>]) {
        let current: HashMap<_,_> = tracks.iter().map(|t| (t.id,t.segments.identity())).collect();
        self.tracks.retain(|id, entry| current.get(id).is_some_and(|p| *p == entry.source.as_ptr()));
    }

    fn get(&mut self, track: &Track, stats: &mut LineQueryStats) -> &IndexedTrack {
        self.tracks.entry(track.id).or_insert_with(|| {
            let mut runs = Vec::new();
            let mut skipped = 0;
            for (segment, source) in track.segments.iter().enumerate() {
                stats.projected_vertices += source.points.len();
                let projected = project_source_segment(source.points.iter().map(|p| (p.lat,p.lon)));
                skipped += projected.skipped;
                for run in projected.runs {
                    let spatial = SegmentIndex::new(&run.points);
                    let can_close = source_run_can_close(&run.points, projected.broken);
                    runs.push(IndexedRun { segment, first: run.first, points: run.points, spatial, can_close });
                }
            }
            IndexedTrack { source: track.segments.downgrade(), runs, skipped }
        })
    }

    /// Nearest visible source line or Slint singleton marker, strictly within
    /// 15 logical pixels. Ties follow session / segment / source point order.
    /// Include the implicit closing edge only when the renderer closes this run.
    /// Caller checks viewport ownership. Results must be revalidated before
    /// editing source indices.
    pub fn hit_line(&mut self, tracks: &[Arc<Track>], projection: Projection, pointer: Point) -> LineQueryResult {
        self.query_line(tracks, projection, pointer, |_| true)
    }

    fn query_line(&mut self, tracks: &[Arc<Track>], projection: Projection, pointer: Point,
        mut eligible: impl FnMut(&Track) -> bool) -> LineQueryResult {
        self.retain_current(tracks);
        let mut stats = LineQueryStats::default();
        if !pointer.0.is_finite() || !pointer.1.is_finite() {
            return LineQueryResult { hit: None, stats };
        }
        let mut nearest = NearestHit::new(TRACK_LINE_HIT_RADIUS_PX);
        for track in tracks {
            if !track.visible || !eligible(track) { continue; }
            if let Some(hit) = self.query_track_line(track, projection, pointer, &mut stats) {
                nearest.consider(hit.distance_px, hit);
            }
        }
        LineQueryResult { hit: nearest.finish(), stats }
    }

    fn query_track_line(&mut self, track: &Track, projection: Projection, pointer: Point,
        stats: &mut LineQueryStats) -> Option<TrackLineHit> {
        let indexed = self.get(track, stats);
        let transform = |p| projection.world_to_screen(p);
        let rect = QueryRect::around(pointer, TRACK_LINE_HIT_RADIUS_PX);
        let mut nearest = NearestHit::new(TRACK_LINE_HIT_RADIUS_PX);
        for run in &indexed.runs {
            if run.points.len() == 1 {
                run.spatial.visit_candidates(&run.points, false,
                    |b| rect.overlaps_precise(b, &transform), |_, points| {
                        stats.candidate_singletons += 1;
                        let world = points[0];
                        let screen = transform(world);
                        let distance = (pointer.0-screen.0).hypot(pointer.1-screen.1);
                        nearest.consider(distance, TrackLineHit {
                            track_id: track.id, segment: run.segment,
                            element: LineElement::Singleton { point: run.first }, distance_px: distance,
                            screen_position: screen, world_position: world,
                        });
                        false
                    });
                continue;
            }
            let mut visit_edge = |a: Point, b: Point, start: usize, end: Option<usize>| {
                stats.candidate_edges += 1;
                let Some(q) = nearest_on_segment(pointer, transform(a), transform(b)) else { return; };
                let element = match end {
                    Some(end) => LineElement::ClosingEdge { start, end, t: q.t },
                    None => LineElement::Edge { start, t: q.t },
                };
                nearest.consider(q.distance_px, TrackLineHit {
                    track_id: track.id, segment: run.segment, element, distance_px: q.distance_px,
                    screen_position: q.position, world_position: interpolate_edge(a,b,q.t),
                });
            };
            run.spatial.visit_candidates(&run.points, true,
                |b| rect.overlaps_precise(b, &transform), |start, points| {
                    for (i, edge) in points.windows(2).enumerate() {
                        visit_edge(edge[0],edge[1],run.first+start+i,None);
                    }
                    false
                });
            if closes(track,run) {
                let a = *run.points.last().unwrap();
                let b = run.points[0];
                // An explicit closing vertex already contributes its saved edge.
                if a != b && ProjectedBounds::of(&[a,b]).is_some_and(|bounds| rect.overlaps_precise(bounds,&transform)) {
                    visit_edge(a,b,run.first+run.points.len()-1,Some(run.first));
                }
            }
        }
        nearest.finish()
    }

    /// All visible source tracks/areas at this pointer, once per ID.
    /// Use the same spatial index, hit radius and ring semantics as desktop
    /// nearest picking. Lines precede interiors and each keeps session order.
    pub fn hits_at(&mut self, tracks: &[Arc<Track>], projection: Projection, pointer: Point) -> Vec<u64> {
        self.retain_current(tracks);
        if !pointer.0.is_finite() || !pointer.1.is_finite() { return Vec::new(); }
        let mut stats = LineQueryStats::default();
        let mut lines = Vec::new();
        let mut interiors = Vec::new();
        for t in tracks.iter().filter(|t| t.visible) {
            if self.query_track_line(t, projection, pointer, &mut stats).is_some() {
                lines.push(t.id);
            } else if t.area.is_some() && self.query_track_interior(t, projection, pointer, &mut stats) {
                interiors.push(t.id);
            }
        }
        lines.extend(interiors);
        lines
    }

    /// Capture the source identity atomically with a read-only hit query.
    /// A caller must revalidate before a delayed edit (and check permissions).
    pub fn checked_hit_line(&mut self, tracks: &[Arc<Track>], projection: Projection,
        pointer: Point) -> Option<CheckedLineHit> {
        let hit = self.hit_line(tracks,projection,pointer).hit?;
        let source = self.tracks.get(&hit.track_id)?.source.clone();
        Some(CheckedLineHit { hit,source })
    }

    /// Nearest source line in the same explicit edit scope as hit_vertex.
    /// Keep the full session index so selecting only a few tracks does not
    /// evict the other cached geometry.
    pub fn checked_hit_line_in(&mut self, tracks: &[Arc<Track>], selected: &HashSet<u64>,
        projection: Projection, pointer: Point) -> Option<CheckedLineHit> {
        let hit = self.query_line(tracks, projection, pointer,
            |t| t.area.is_none() && selected.contains(&t.id)).hit?;
        let source = self.tracks.get(&hit.track_id)?.source.clone();
        Some(CheckedLineHit { hit, source })
    }

    /// Vertex tool click: selected, visible tracks without Area only. Strict
    /// radius and deterministic ties (session / segment / source order).
    pub fn hit_vertex(&mut self, tracks: &[Arc<Track>], selected: &HashSet<u64>,
        projection: Projection, pointer: Point) -> VertexQueryResult {
        self.query_vertex(tracks,projection,pointer,TRACK_VERTEX_HIT_RADIUS_PX,
            |t| selected.contains(&t.id))
    }

    /// Split-menu anchor: nearest recorded vertex of the identified visible
    /// non-Area track, even when both endpoints of the hit edge are distant.
    /// Not the nearest interpolated point on a line (use hit_line for that).
    pub fn nearest_track_vertex(&mut self, tracks: &[Arc<Track>], track_id: u64,
        projection: Projection, pointer: Point) -> VertexQueryResult {
        self.query_vertex(tracks,projection,pointer,f64::INFINITY,|t| t.id == track_id)
    }

    fn query_vertex(&mut self, tracks: &[Arc<Track>], projection: Projection, pointer: Point,
        radius: f64, mut eligible: impl FnMut(&Track) -> bool) -> VertexQueryResult {
        self.retain_current(tracks);
        let mut stats = LineQueryStats::default();
        if !pointer.0.is_finite() || !pointer.1.is_finite() {
            return VertexQueryResult { hit:None,stats };
        }
        let transform = |p| projection.world_to_screen(p);
        let mut nearest = NearestHit::new(radius);
        for track in tracks {
            if !track.visible || track.area.is_some() || !eligible(track) { continue; }
            let indexed = self.get(track,&mut stats);
            for run in &indexed.runs {
                // On an unlimited query the first run may need a full scan;
                // subsequent runs can use the best distance found so far.
                let rect = nearest.limit.is_finite().then(|| QueryRect::around(pointer,nearest.limit));
                run.spatial.visit_candidates(&run.points,false,
                    |b| rect.is_none_or(|r| r.overlaps_precise(b,&transform)), |start,points| {
                        for (i,&world) in points.iter().enumerate() {
                            stats.candidate_vertices += 1;
                            let screen = transform(world);
                            let d = (pointer.0-screen.0).hypot(pointer.1-screen.1);
                            let vertex = VertexRef { track_id:track.id,segment:run.segment,point:run.first+start+i };
                            nearest.consider(d,(vertex,d,screen,world));
                        }
                        false
                    });
            }
        }
        let hit = nearest.finish().and_then(|(vertex,d,screen,world)| {
            let source = self.tracks.get(&vertex.track_id)?.source.clone();
            Some(VertexHit::new(vertex,d,screen,world,source))
        });
        VertexQueryResult { hit,stats }
    }

    /// Source vertices within inclusive rectangle bounds. If there are any
    /// selected track IDs, search only those; otherwise all visible non-Area
    /// tracks. Selection is not mutated and shared block endpoints occur once.
    pub fn vertices_in_rect(&mut self, tracks: &[Arc<Track>], selected: &HashSet<u64>,
        projection: Projection, rect: QueryRect) -> VertexMarqueeResult {
        self.retain_current(tracks);
        let mut result = VertexMarqueeResult::default();
        if !rect.is_valid() { return result; }
        let transform = |p| projection.world_to_screen(p);
        for track in tracks {
            if !track.visible || track.area.is_some() || (!selected.is_empty() && !selected.contains(&track.id)) { continue; }
            let indexed = self.get(track,&mut result.stats);
            for run in &indexed.runs {
                run.spatial.visit_candidates(&run.points,false,
                    |b| rect.overlaps_precise(b,&transform), |start,points| {
                        for (i,&world) in points.iter().enumerate() {
                            result.stats.candidate_vertices += 1;
                            let (x,y) = transform(world);
                            if rect.contains(x,y) {
                                result.vertices.push(VertexRef { track_id:track.id,segment:run.segment,point:run.first+start+i });
                            }
                        }
                        false
                    });
            }
        }
        result
    }

    /// Normal marquee needs all source vertices inside; Alt marquee needs a
    /// vertex or a displayed edge intersecting the rectangle. Interiors alone
    /// do not count, even for filled Areas. Return IDs in session order; the
    /// adapter intersects these with its selection on a subtractive gesture.
    /// Invalid source coordinates prevent full containment, but do not prevent
    /// picking other valid runs in intersection mode.
    pub fn objects_in_rect(&mut self, tracks: &[Arc<Track>], waypoints: &[Arc<Waypoint>],
        projection: Projection, rect: QueryRect, mode: MarqueeMode) -> ObjectMarqueeResult {
        self.query_objects_in_rect(tracks, waypoints, projection, rect, mode, None)
    }

    /// Alt subtraction only needs currently selected objects. Keep the whole
    /// session for cache retention; do not build indexes for unrelated tracks.
    pub fn selected_objects_in_rect(&mut self, tracks: &[Arc<Track>], waypoints: &[Arc<Waypoint>],
        projection: Projection, rect: QueryRect, selected_tracks: &HashSet<u64>,
        selected_waypoints: &HashSet<u64>) -> ObjectMarqueeResult {
        self.query_objects_in_rect(tracks, waypoints, projection, rect, MarqueeMode::Intersects,
            Some((selected_tracks, selected_waypoints)))
    }

    fn query_objects_in_rect(&mut self, tracks: &[Arc<Track>], waypoints: &[Arc<Waypoint>],
        projection: Projection, rect: QueryRect, mode: MarqueeMode,
        only: Option<(&HashSet<u64>, &HashSet<u64>)>) -> ObjectMarqueeResult {
        let mut result = ObjectMarqueeResult::default();
        if !rect.is_valid() { return result; }
        self.retain_current(tracks);
        let transform = |p| projection.world_to_screen(p);
        for w in waypoints {
            if !w.visible || only.is_some_and(|(_, ids)| !ids.contains(&w.id)) { continue; }
            if let Some(world) = project_world(w.lat,w.lon) {
                let (x,y) = transform(world);
                if rect.contains(x,y) { result.waypoints.push(w.id); }
            }
        }
        for track in tracks {
            if !track.visible || only.is_some_and(|(ids, _)| !ids.contains(&track.id)) { continue; }
            let indexed = self.get(track,&mut result.stats);
            let hit = match mode {
                MarqueeMode::Contained => indexed.skipped == 0 && !indexed.runs.is_empty()
                    && indexed.runs.iter().all(|run| run.spatial.bounds.is_some_and(|b| rect.contains_bounds(b,&transform))),
                MarqueeMode::Intersects => indexed.runs.iter().any(|run| run_intersects(track,run,rect,&transform,&mut result.stats)),
            };
            if hit { result.tracks.push(track.id); }
        }
        result
    }

    /// Legacy interior policy: only visible AreaKind objects, last in session
    /// first, independent of fill style. Iced uses the first stored segment;
    /// XYZ additionally rejects rings which are not actually closed on screen.
    pub fn hit_area_interior(&mut self, tracks: &[Arc<Track>], projection: Projection, pointer: Point) -> Option<u64> {
        self.retain_current(tracks);
        self.query_area_interior(tracks,projection,pointer)
    }

    fn query_area_interior(&mut self, tracks: &[Arc<Track>], projection: Projection, pointer: Point) -> Option<u64> {
        if !pointer.0.is_finite() || !pointer.1.is_finite() { return None; }
        let mut stats = LineQueryStats::default();
        area_by_contains(tracks, |track| self.query_track_interior(track, projection, pointer, &mut stats))
    }

    fn query_track_interior(&mut self, track: &Track, projection: Projection, pointer: Point,
        stats: &mut LineQueryStats) -> bool {
        let transform = |p| projection.world_to_screen(p);
        let rect = QueryRect::around(pointer,0.0);
        let indexed = self.get(track, stats);
        indexed.runs.iter().any(|run| run.segment == 0 && run.can_close
            && run.spatial.bounds.is_some_and(|b| rect.overlaps_precise(b,&transform))
            && ring_contains_by(run.points.len(), |i| transform(run.points[i]), pointer))
    }

    /// Object picking: an outline (including another track) always wins over
    /// the interior of an Area. WPT/grid/Wiki priorities are composed later.
    pub fn hit_track(&mut self, tracks: &[Arc<Track>], projection: Projection, pointer: Point) -> Option<TrackHit> {
        if let Some(hit) = self.hit_line(tracks,projection,pointer).hit {
            return Some(TrackHit::Line(hit));
        }
        // hit_line already pruned against exactly this source snapshot.
        self.query_area_interior(tracks,projection,pointer).map(|track_id| TrackHit::AreaInterior { track_id })
    }
}

fn closes(track: &Track, run: &IndexedRun) -> bool {
    run.can_close && (track.area.is_some() || track.props.poly_type == PolyType::Polygon)
}

fn run_intersects(track: &Track, run: &IndexedRun, rect: QueryRect,
    transform: &impl Fn(Point) -> Point, stats: &mut LineQueryStats) -> bool {
    if run.spatial.bounds.is_some_and(|b| !rect.overlaps_precise(b,transform)) { return false; }
    if run.points.len() == 1 {
        stats.candidate_vertices += 1;
        let (x,y) = transform(run.points[0]);
        return rect.contains(x,y);
    }
    // Testing the finite edges includes their endpoints, so no separate
    // vertex pass is needed. Stop at the first intersection.
    if run.spatial.visit_candidates(&run.points,true,
        |b| rect.overlaps_precise(b,transform), |_,points| {
            points.windows(2).any(|w| {
                stats.candidate_edges += 1;
                rect.intersects_segment(transform(w[0]),transform(w[1]))
            })
        }) { return true; }
    if closes(track,run) {
        let a = *run.points.last().unwrap();
        let b = run.points[0];
        if a != b && ProjectedBounds::of(&[a,b]).is_some_and(|bounds| rect.overlaps_precise(bounds,transform)) {
            stats.candidate_edges += 1;
            return rect.intersects_segment(transform(a),transform(b));
        }
    }
    false
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum TrackHit {
    Line(TrackLineHit),
    AreaInterior { track_id: u64 },
}

pub(super) fn interpolate_edge(a: Point, b: Point, t: f64) -> Point {
    if t == 0.0 { a } else if t == 1.0 { b } else { (a.0+(b.0-a.0)*t, a.1+(b.1-a.1)*t) }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::domain::{FileSource, TrackPoint};
    use crate::map::xyz::{Camera, MAX_CAMERA_ZOOM, Viewport, project_world};

    fn track(id: u64, visible: bool, segments: Vec<Vec<Point>>) -> Arc<Track> {
        Arc::new(Track { id, name: format!("T{id}"), color: [0,0,0], visible,
            segments: segments.into_iter().map(|points| TrackSegment {
                points: points.into_iter().map(|(lat,lon)| TrackPoint {
                    lat, lon, ele: None, time: None, hdop: None, speed_m_s: None,
                }).collect(),
            }).collect(), source: FileSource::New, props: Default::default(),
            area: None, needs_simplification: false, cached_points: 0, cached_distance_m: 0.0 })
    }

    fn projection(lat: f64, lon: f64, zoom: f64, dpi: f64) -> Projection {
        Camera::from_lat_lon(lat,lon,zoom).unwrap().projection(Viewport::new(800.0,600.0,dpi).unwrap())
    }

    #[test]
    fn index_memory_counts_retained_runs_and_releases_storage_on_clear() {
        let mut tracks = vec![track(1,true,vec![(0..1001).map(|i| (0.0,i as f64 * 0.00001)).collect()])];
        let p = projection(0.0,0.0,13.0,1.0);
        let mut index = TrackLineIndex::default();
        assert_eq!(index.memory(),LineIndexMemory::default());
        index.hit_line(&tracks,p,(400.0,300.0));
        let memory = index.memory();
        assert_eq!((memory.tracks,memory.runs,memory.vertices,memory.blocks),(1,1,1001,8));
        assert!(memory.estimated_bytes >= 1001 * size_of::<Point>());
        Arc::make_mut(&mut tracks[0]).name = "renamed".into();
        assert_eq!(index.hit_line(&tracks,p,(400.0,300.0)).stats.projected_vertices,0);
        assert_eq!(index.memory(),memory);
        tracks.clear();
        index.retain_current(&tracks);
        assert_eq!(index.memory().vertices,0);
        index.clear();
        assert_eq!(index.memory(),LineIndexMemory::default());
    }

    #[test]
    fn checked_line_rejects_stale_geometry_visibility_id_and_removed_closure() {
        let mut tracks = vec![track(42,true,vec![vec![(0.0,-0.01),(0.0,0.01)]])];
        let p = projection(0.0,0.0,13.0,1.0);
        let mut index = TrackLineIndex::default();
        let old = index.checked_hit_line(&tracks,p,(400.0,300.0)).unwrap();
        assert!(old.is_current(&tracks[0]));
        Arc::make_mut(&mut tracks[0]).name = "metadata".into();
        assert!(old.is_current(&tracks[0]));
        Arc::make_mut(&mut tracks[0]).visible = false;
        assert!(!old.is_current(&tracks[0]));
        Arc::make_mut(&mut tracks[0]).visible = true;
        let mut different_id = (*tracks[0]).clone();
        different_id.id = 43;
        assert!(!old.is_current(&different_id));
        Arc::make_mut(&mut tracks[0]).segments[0].points[0].lon -= 0.001;
        assert!(!old.is_current(&tracks[0]));
        let current = index.checked_hit_line(&tracks,p,(400.0,300.0)).unwrap();
        assert!(current.is_current(&tracks[0]));
        assert!(!old.is_current(&tracks[0]));
        tracks[0] = track(42,true,vec![vec![(-0.01,0.0),(0.0,0.02),(0.01,0.0)]]);
        Arc::make_mut(&mut tracks[0]).props.poly_type = PolyType::Polygon;
        let closing = index.checked_hit_line(&tracks,p,(400.0,300.0)).unwrap();
        assert!(matches!(closing.hit().element,LineElement::ClosingEdge { .. }));
        assert!(closing.is_current(&tracks[0]));
        Arc::make_mut(&mut tracks[0]).props.poly_type = PolyType::Line;
        assert!(!closing.is_current(&tracks[0]));
    }

    #[test]
    fn finite_edge_projection_clamps_and_handles_zero_length() {
        let a = (0.0,0.0); let b = (10.0,0.0);
        assert_eq!(nearest_on_segment((4.0,3.0),a,b).unwrap(), SegmentProjection {
            t: 0.4, position: (4.0,0.0), distance_px: 3.0,
        });
        assert_eq!(nearest_on_segment((-3.0,4.0),a,b).unwrap().t,0.0);
        assert_eq!(nearest_on_segment((13.0,4.0),a,b).unwrap().t,1.0);
        assert_eq!(nearest_on_segment((3.0,4.0),a,a).unwrap().distance_px,5.0);
        assert!(nearest_on_segment((0.0,0.0),(f64::NAN,0.0),b).is_none());
        assert!(nearest_on_segment((f64::INFINITY,0.0),a,b).is_none());
    }

    #[test]
    fn long_crossing_edge_and_strict_radius_independent_of_dpi() {
        let tracks = [track(99,true,vec![vec![(0.0,-0.5),(0.0,0.5)]])];
        let mut index = TrackLineIndex::default();
        for zoom in [10.0,13.0,MAX_CAMERA_ZOOM] {
            for dpi in [1.0,1.25,2.0] {
                let p = projection(0.0,0.0,zoom,dpi);
                let hit = index.hit_line(&tracks,p,(400.0,314.5)).hit.unwrap();
                assert_eq!(hit.track_id,99);
                assert_eq!(hit.segment,0);
                assert_eq!(hit.distance_px,14.5);
                let LineElement::Edge { start,t } = hit.element else { panic!("expected source edge"); };
                assert_eq!(start,0);
                assert!((t-0.5).abs()<1e-10);
                assert!((hit.world_position.0-0.5).abs()<1e-12);
                assert!(index.hit_line(&tracks,p,(400.0,315.0)).hit.is_none());
            }
        }
        assert_eq!(index.hit_line(&tracks,projection(0.0,0.0,13.0,1.0),(400.0,300.0)).stats.projected_vertices,0);
    }

    #[test]
    fn session_order_nearest_visibility_and_ties() {
        let mut tracks = vec![track(7,false,vec![vec![(0.0,-0.01),(0.0,0.01)]]),
            track(90,true,vec![vec![(0.001,-0.01),(0.001,0.01)]]),
            track(2,true,vec![vec![(0.0,-0.01),(0.0,0.01)]]),
            track(1,true,vec![vec![(0.0,-0.01),(0.0,0.01)]])];
        let p = projection(0.0,0.0,13.0,1.0);
        let mut index = TrackLineIndex::default();
        let q = index.hit_line(&tracks,p,(400.0,300.0));
        assert_eq!(q.hit.unwrap().track_id,2);
        assert_eq!(q.stats.projected_vertices,6);
        tracks.swap(2,3);
        let q = index.hit_line(&tracks,p,(400.0,300.0));
        assert_eq!(q.hit.unwrap().track_id,1);
        assert_eq!(q.stats.projected_vertices,0);
        Arc::make_mut(&mut tracks[0]).visible = true;
        let q = index.hit_line(&tracks,p,(400.0,300.0));
        assert_eq!(q.hit.unwrap().track_id,7);
        assert_eq!(q.stats.projected_vertices,2);
    }

    #[test]
    fn source_breaks_keep_indices_and_do_not_create_phantom_edges() {
        let p = projection(0.0,0.0,13.0,1.0);
        let mut index = TrackLineIndex::default();
        let gaps = [track(1,true,vec![vec![(0.0,-179.0),(0.0,179.0)],
            vec![(0.0,-0.02),(f64::NAN,0.0),(0.0,0.02)],
            vec![(0.0,-0.1)],vec![(0.0,0.1)]])];
        assert!(index.hit_line(&gaps,p,(400.0,300.0)).hit.is_none());
        let source = [track(1,true,vec![vec![],vec![(0.0,-179.0),(0.0,179.0),
            (f64::NAN,0.0),(0.0,-0.02),(0.0,0.02)]])];
        let hit = index.hit_line(&source,p,(400.0,300.0)).hit.unwrap();
        assert_eq!(hit.segment,1);
        assert!(matches!(hit.element, LineElement::Edge { start:3, .. }));
        assert_eq!(source[0].segments[1].points.len(),5);
        assert!(source[0].segments[1].points[2].lat.is_nan());
    }

    #[test]
    fn singleton_is_not_an_edge_and_duplicate_vertices_are_valid_edges() {
        let p = projection(0.0,0.0,13.0,1.0);
        let mut index = TrackLineIndex::default();
        let singleton = [track(1,true,vec![vec![(f64::NAN,0.0),(0.0,0.0)]])];
        let hit = index.hit_line(&singleton,p,(400.0,300.0)).hit.unwrap();
        assert_eq!(hit.element,LineElement::Singleton { point:1 });
        let duplicate = [track(1,true,vec![vec![(0.0,0.0),(0.0,0.0)]])];
        let hit = index.hit_line(&duplicate,p,(400.0,300.0)).hit.unwrap();
        assert_eq!(hit.element,LineElement::Edge { start:0,t:0.0 });
        assert!(index.hit_line(&duplicate,p,(f64::NAN,300.0)).hit.is_none());
        assert!(index.hit_line(&[],p,(400.0,300.0)).hit.is_none());
    }

    #[test]
    fn block_boundary_keeps_the_crossing_edge_and_original_index() {
        let mut points = vec![(0.0,-0.1); 257];
        points[128..].fill((0.0,0.1));
        let tracks = [track(1,true,vec![points])];
        let mut index = TrackLineIndex::default();
        let p = projection(0.0,0.0,13.0,1.0);
        let q = index.hit_line(&tracks,p,(400.0,300.0));
        assert!(matches!(q.hit.unwrap().element,LineElement::Edge { start:127,.. }));
        assert_eq!(q.stats.candidate_edges,128);
    }

    #[test]
    fn geometry_identity_changes_but_metadata_and_camera_do_not_rebuild() {
        let mut tracks = vec![track(1,true,vec![vec![(0.0,-0.01),(0.0,0.01)]])];
        let mut index = TrackLineIndex::default();
        let p = projection(0.0,0.0,13.0,1.0);
        assert_eq!(index.hit_line(&tracks,p,(400.0,300.0)).stats.projected_vertices,2);
        let original = tracks[0].clone();
        let edit = Arc::make_mut(&mut tracks[0]);
        edit.name = "metadata".into();
        edit.props.line_width = 8.0;
        let q = index.hit_line(&tracks,projection(0.0,0.0,14.0,2.0),(400.0,300.0));
        assert_eq!(q.stats.projected_vertices,0);
        assert!(q.hit.is_some());
        Arc::make_mut(&mut tracks[0]).visible = false;
        assert!(index.hit_line(&tracks,p,(400.0,300.0)).hit.is_none());
        Arc::make_mut(&mut tracks[0]).visible = true;
        assert_eq!(index.hit_line(&tracks,p,(400.0,300.0)).stats.projected_vertices,0);
        for pt in &mut Arc::make_mut(&mut tracks[0]).segments[0].points { pt.lat = 1.0; }
        let q = index.hit_line(&tracks,p,(400.0,300.0));
        assert_eq!(q.stats.projected_vertices,2);
        assert!(q.hit.is_none());
        assert_eq!(original.segments[0].points[0].lat,0.0);
        tracks[0] = original;
        assert!(index.hit_line(&tracks,p,(400.0,300.0)).hit.is_some());
        assert_eq!(index.cached_tracks(),1);
        index.hit_line(&[],p,(400.0,300.0));
        assert_eq!(index.cached_tracks(),0);
        assert_eq!(index.hit_line(&tracks,p,(400.0,300.0)).stats.projected_vertices,2);
        index.clear();
        assert_eq!(index.cached_tracks(),0);
    }

    // Independent full traversal of valid ordinary source edges. This tests
    // candidate culling and source order without consulting the index.
    fn full_scan(track: &Track, p: Projection, pointer: Point) -> Option<(usize,SegmentProjection)> {
        let mut best = None;
        let mut limit = TRACK_LINE_HIT_RADIUS_PX;
        for (i,w) in track.segments[0].points.windows(2).enumerate() {
            let a = p.world_to_screen(project_world(w[0].lat,w[0].lon).unwrap());
            let b = p.world_to_screen(project_world(w[1].lat,w[1].lon).unwrap());
            let q = nearest_on_segment(pointer,a,b).unwrap();
            if q.distance_px < limit { limit = q.distance_px; best = Some((i,q)); }
        }
        best
    }

    #[test]
    fn large_index_matches_full_scan_and_only_projects_once() {
        let points = (0..100_001).map(|i| {
            let lon = (i as f64-50_000.0)*0.0002;
            (0.0004*(i as f64*0.017).sin(),lon)
        }).collect();
        let tracks = [track(1,true,vec![points])];
        let mut index = TrackLineIndex::default();
        for (i,(lon,zoom,pointer)) in [(0.0,13.0,(400.0,300.0)),
            (-4.0,13.0,(390.0,305.0)),(4.0,15.0,(420.0,280.0)),
            (0.0,13.0,(400.0,350.0))].into_iter().enumerate() {
            let p = projection(0.0,lon,zoom,1.25);
            let got = index.hit_line(&tracks,p,pointer);
            assert_eq!(got.stats.projected_vertices,if i==0 {100_001} else {0});
            assert!(got.stats.candidate_edges <= 256, "{:?}",got.stats);
            let expected = full_scan(&tracks[0],p,pointer);
            match (got.hit,expected) {
                (Some(hit),Some((start,q))) => {
                    assert_eq!(hit.element,LineElement::Edge {start,t:q.t});
                    assert_eq!(hit.distance_px,q.distance_px);
                    assert_eq!(hit.screen_position,q.position);
                }
                (None,None) => {},
                pair => panic!("index differs from full scan: {pair:?}"),
            }
        }
    }

    #[test]
    fn implicit_closure_is_a_distinct_edge_and_style_change_reuses_index() {
        let triangle = vec![(0.0,-0.02),(0.0,0.02),(0.04,0.02)];
        let mut tracks = [track(1,true,vec![triangle.clone()])];
        let mut index = TrackLineIndex::default();
        let p = projection(0.02,0.0,13.0,1.25);
        let a = project_world(triangle[2].0,triangle[2].1).unwrap();
        let b = project_world(triangle[0].0,triangle[0].1).unwrap();
        let pointer = p.world_to_screen(interpolate_edge(a,b,0.5));
        assert!(index.hit_line(&tracks,p,pointer).hit.is_none());
        Arc::make_mut(&mut tracks[0]).props.poly_type = PolyType::Polygon;
        let q = index.hit_line(&tracks,p,pointer);
        assert_eq!(q.stats.projected_vertices,0);
        let hit = q.hit.unwrap();
        assert!(matches!(hit.element, LineElement::ClosingEdge { start:2,end:0,t } if (t-0.5).abs()<1e-10));
        assert!(hit.distance_px < 1e-7);
        assert_eq!(tracks[0].segments[0].points.len(),3);
        assert_eq!(super::super::area_vertices(&tracks[0]).len(),3);
        let first = tracks[0].segments[0].points[0].clone();
        Arc::make_mut(&mut tracks[0]).segments[0].points.push(first);
        let q = index.hit_line(&tracks,p,pointer);
        assert_eq!(q.stats.projected_vertices,4);
        assert!(matches!(q.hit.unwrap().element, LineElement::Edge { start:2,.. }));
        assert_eq!(super::super::area_vertices(&tracks[0]).len(),3);
    }

    #[test]
    fn broken_or_world_crossing_rings_do_not_invent_closures_or_interiors() {
        let mut tracks = [track(1,true,vec![vec![(0.0,-0.02),(0.0,0.02),(0.04,0.02),(f64::NAN,0.0)]])];
        let mut index = TrackLineIndex::default();
        Arc::make_mut(&mut tracks[0]).area = Some(crate::domain::AreaKind::Polygon);
        let p = projection(0.02,0.0,13.0,1.0);
        let a = project_world(0.04,0.02).unwrap();
        let b = project_world(0.0,-0.02).unwrap();
        let pointer = p.world_to_screen(interpolate_edge(a,b,0.5));
        assert!(index.hit_line(&tracks,p,pointer).hit.is_none());
        assert!(index.hit_area_interior(&tracks,p,(450.0,350.0)).is_none());
        // Each stored edge spans < half a world, but the implicit closing
        // chord would span almost the whole world. No closing edge is drawn.
        tracks[0] = track(1,true,vec![vec![(0.0,-170.0),(20.0,0.0),(0.0,170.0)]]);
        Arc::make_mut(&mut tracks[0]).area = Some(crate::domain::AreaKind::Polygon);
        let p = projection(0.0,0.0,13.0,1.0);
        assert!(index.hit_track(&tracks,p,(400.0,300.0)).is_none());
        assert!(index.hit_area_interior(&tracks,p,p.world_to_screen(project_world(5.0,0.0).unwrap())).is_none());
    }

    fn area_track(id:u64, half:f64) -> Arc<Track> {
        let mut t = track(id,true,vec![vec![(-half,-half),(-half,half),(half,half),(half,-half)]]);
        Arc::make_mut(&mut t).area = Some(crate::domain::AreaKind::Polygon);
        t
    }

    #[test]
    fn all_hits_include_overlapping_lines_and_area_interiors_but_not_hidden_tracks() {
        let tracks = vec![
            area_track(90,0.04), area_track(2,0.03),
            track(3,true,vec![vec![(0.0,-0.01),(0.0,0.01)],vec![(0.0,0.0)]]),
            track(4,true,vec![vec![(-0.01,0.0),(0.01,0.0)]]),
            track(5,false,vec![vec![(0.0,-0.01),(0.0,0.01)]]),
        ];
        let p = projection(0.0,0.0,13.0,1.25);
        let mut index = TrackLineIndex::default();
        assert_eq!(index.hits_at(&tracks,p,(400.0,300.0)),vec![3,4,90,2]);
        assert!(index.hits_at(&tracks,p,(f64::NAN,300.0)).is_empty());
        assert!(matches!(index.hit_track(&tracks,p,(400.0,300.0)), Some(TrackHit::Line(h)) if h.track_id == 3));
    }

    #[test]
    fn area_interior_is_reverse_order_visible_and_independent_of_fill_but_line_wins() {
        use crate::domain::{AreaKind,FillType};
        let mut tracks = vec![area_track(90,0.04),area_track(2,0.03),area_track(8,0.02)];
        let t = Arc::make_mut(&mut tracks[2]);
        t.area = None;
        t.props.poly_type = PolyType::Polygon;
        t.props.fill_type = FillType::Solid;
        let p = projection(0.0,0.0,13.0,1.25);
        let pointer = (400.0,300.0);
        let mut index = TrackLineIndex::default();
        assert_eq!(index.hit_track(&tracks,p,pointer),Some(TrackHit::AreaInterior { track_id:2 }));
        assert_eq!(tracks[1].props.fill_type,FillType::None);
        Arc::make_mut(&mut tracks[1]).visible = false;
        assert_eq!(index.hit_track(&tracks,p,pointer),Some(TrackHit::AreaInterior { track_id:90 }));
        Arc::make_mut(&mut tracks[1]).visible = true;
        tracks.swap(0,1);
        assert_eq!(index.hit_track(&tracks,p,pointer),Some(TrackHit::AreaInterior { track_id:90 }));
        tracks.push(track(4,true,vec![vec![(0.0,-0.02),(0.0,0.02)]]));
        assert!(matches!(index.hit_track(&tracks,p,pointer),Some(TrackHit::Line(h)) if h.track_id==4));
        assert_eq!(tracks[0].area,Some(AreaKind::Polygon));
        assert!(index.hit_area_interior(&tracks,p,(f64::NAN,300.0)).is_none());
    }

    #[test]
    fn concave_area_and_first_segment_policy_match_legacy() {
        let outline = vec![(-0.04,-0.04),(-0.04,0.04),(0.04,0.04),(0.04,0.01),
            (0.0,0.01),(0.0,-0.01),(0.04,-0.01),(0.04,-0.04)];
        let mut tracks = [track(1,true,vec![outline,vec![(0.01,-0.005),(0.01,0.005),(0.03,0.005),(0.03,-0.005)]])];
        Arc::make_mut(&mut tracks[0]).area = Some(crate::domain::AreaKind::Polygon);
        let p = projection(0.0,0.0,13.0,1.0);
        let mut index = TrackLineIndex::default();
        let inside = p.world_to_screen(project_world(-0.02,0.0).unwrap());
        let notch = p.world_to_screen(project_world(0.02,0.0).unwrap());
        assert_eq!(index.hit_area_interior(&tracks,p,inside),Some(1));
        // The extra segment fills the notch but Iced uses only the first
        // stored ring for the Area interior target.
        assert_eq!(index.hit_area_interior(&tracks,p,notch),None);
    }

    #[test]
    fn saved_circle_is_picked_by_its_actual_stored_contour() {
        use crate::domain::AreaKind;
        let ring = super::super::circle_ring(0.0,0.0,1000.0);
        let mut tracks = [track(7,true,vec![ring.iter().map(|&(lon,lat)| (lat,lon)).collect()])];
        Arc::make_mut(&mut tracks[0]).area = Some(AreaKind::Circle {center_lon:0.0,center_lat:0.0,radius_m:1000.0});
        let p = projection(0.0,0.0,13.0,2.0);
        let mut index = TrackLineIndex::default();
        assert_eq!(index.hit_track(&tracks,p,(400.0,300.0)),Some(TrackHit::AreaInterior { track_id:7 }));
        let edge = p.world_to_screen(project_world(ring[0].1,ring[0].0).unwrap());
        assert!(matches!(index.hit_track(&tracks,p,edge),Some(TrackHit::Line(h)) if h.track_id==7));
        // Do not synthesize a replacement contour from metadata when the
        // authoritative displayed and exported source segments are present.
        Arc::make_mut(&mut tracks[0]).area = Some(AreaKind::Circle {center_lon:1.0,center_lat:1.0,radius_m:2000.0});
        assert_eq!(index.hit_track(&tracks,p,(400.0,300.0)),Some(TrackHit::AreaInterior { track_id:7 }));
        assert_eq!(index.hit_line(&tracks,p,edge).stats.projected_vertices,0);
    }

    #[test]
    fn nearest_ranking_preserves_legacy_strict_threshold_and_tie_order() {
        let mut nearest = NearestHit::new(15.0);
        for (d,id) in [(15.0_f32,9),(f32::NAN,8),(10.0,7),(10.0,6),(11.0,5),(3.0,4),(3.0,3)] {
            nearest.consider(f64::from(d),id);
        }
        assert_eq!(nearest.finish(),Some(4));
    }

    #[test]
    fn vertex_click_uses_source_indices_strict_radius_and_visible_selected_tracks() {
        let mut area = track(7,true,vec![vec![(0.0,0.0)]]);
        Arc::make_mut(&mut area).area = Some(crate::domain::AreaKind::Polygon);
        let mut tracks = vec![track(8,false,vec![vec![(0.0,0.0)]]),area,
            track(9,true,vec![vec![(0.0,0.0)]]),
            track(90,true,vec![vec![],vec![(f64::NAN,0.0),(0.0,0.0)]]),
            track(1,true,vec![vec![(0.0,0.0)]])];
        let selected = HashSet::from([8,7,90,1]);
        let mut index = TrackLineIndex::default();
        for zoom in [0.0,13.0,MAX_CAMERA_ZOOM] {
            for dpi in [1.0,1.25,2.0] {
                let p = projection(0.0,0.0,zoom,dpi);
                let hit = index.hit_vertex(&tracks,&selected,p,(414.5,300.0)).hit.unwrap();
                assert_eq!(hit.vertex,VertexRef {track_id:90,segment:1,point:1});
                assert_eq!(hit.distance_px,14.5);
                assert!(index.hit_vertex(&tracks,&selected,p,(415.0,300.0)).hit.is_none());
                assert!(index.hit_vertex(&tracks,&HashSet::new(),p,(400.0,300.0)).hit.is_none());
            }
        }
        tracks.swap(3,4);
        let p = projection(0.0,0.0,13.0,1.0);
        let q = index.hit_vertex(&tracks,&selected,p,(400.0,300.0));
        assert_eq!(q.hit.unwrap().vertex.track_id,1);
        assert_eq!(q.stats.projected_vertices,0);
        assert!(index.hit_vertex(&tracks,&selected,p,(f64::NAN,300.0)).hit.is_none());
    }

    #[test]
    fn nearest_split_vertex_is_not_an_interpolated_edge_point() {
        let mut tracks = [track(11,true,vec![vec![(0.0,-0.5),(0.0,0.5)]])];
        let p = projection(0.0,0.0,13.0,1.0);
        let mut index = TrackLineIndex::default();
        let cursor = (430.0,300.0);
        assert!(index.hit_vertex(&tracks,&HashSet::from([11]),p,cursor).hit.is_none());
        let line = index.hit_line(&tracks,p,cursor).hit.unwrap();
        assert!(matches!(line.element,LineElement::Edge {start:0,t} if t>0.5 && t<1.0));
        let q = index.nearest_track_vertex(&tracks,11,p,cursor);
        let hit = q.hit.unwrap();
        assert_eq!(hit.vertex,VertexRef {track_id:11,segment:0,point:1});
        assert!(hit.distance_px>15.0);
        assert_eq!(q.stats.projected_vertices,0);
        assert!(index.nearest_track_vertex(&tracks,999,p,cursor).hit.is_none());
        Arc::make_mut(&mut tracks[0]).visible = false;
        assert!(index.nearest_track_vertex(&tracks,11,p,cursor).hit.is_none());
    }

    #[test]
    fn vertex_hit_rejects_stale_geometry_even_when_index_stays_in_range() {
        let mut tracks = [track(1,true,vec![vec![(0.0,0.0),(0.0,0.01)]])];
        let p = projection(0.0,0.0,13.0,1.25);
        let mut index = TrackLineIndex::default();
        let hit = index.hit_vertex(&tracks,&HashSet::from([1]),p,(400.0,300.0)).hit.unwrap();
        let original = tracks[0].clone();
        Arc::make_mut(&mut tracks[0]).name = "renamed".into();
        assert_eq!(hit.resolve_current(&tracks[0]).unwrap().lon,0.0);
        Arc::make_mut(&mut tracks[0]).visible = false;
        assert!(hit.resolve_current(&tracks[0]).is_none());
        Arc::make_mut(&mut tracks[0]).visible = true;
        let replacement = tracks[0].segments[0].points[1].clone();
        Arc::make_mut(&mut tracks[0]).segments[0].points.insert(0,replacement);
        assert_eq!(hit.vertex.resolve(&tracks[0]).unwrap().lon,0.01);
        assert!(hit.resolve_current(&tracks[0]).is_none());
        assert_eq!(hit.resolve_current(&original).unwrap().lon,0.0);
        assert!(hit.resolve_current(&track(1,true,vec![vec![(0.0,0.0)]])).is_none());
        let mut area = original.clone();
        Arc::make_mut(&mut area).area = Some(crate::domain::AreaKind::Polygon);
        assert!(hit.resolve_current(&area).is_none());
    }

    #[test]
    fn vertex_marquee_keeps_block_boundary_once_and_includes_exact_rect_edges() {
        let points:Vec<_> = (0..257).map(|i| (0.0,(i as f64-128.0)*0.0001)).collect();
        let p = projection(0.0,0.0,13.0,2.0);
        let screen = |i:usize| p.world_to_screen(project_world(points[i].0,points[i].1).unwrap());
        let rect = QueryRect::from_corners(screen(129),screen(127)).unwrap();
        let shared = screen(128);
        let tracks = [track(1,true,vec![points])];
        let mut index = TrackLineIndex::default();
        let q = index.vertices_in_rect(&tracks,&HashSet::new(),p,rect);
        assert_eq!(q.vertices.iter().map(|v| v.point).collect::<Vec<_>>(),vec![127,128,129]);
        assert_eq!(q.stats.projected_vertices,257);
        let q = index.vertices_in_rect(&tracks,&HashSet::new(),p,QueryRect::around(shared,0.0));
        assert_eq!(q.vertices.len(),1);
        assert_eq!(q.vertices[0].point,128);
        assert_eq!(q.stats.projected_vertices,0);
        let q = index.hit_vertex(&tracks,&HashSet::from([1]),p,shared);
        assert_eq!(q.hit.unwrap().vertex.point,128);
        assert_eq!(q.stats.projected_vertices,0);
    }

    #[test]
    fn vertex_marquee_scope_and_shift_range_follow_session_source_order() {
        let mut area = track(3,true,vec![vec![(0.0,0.0)]]);
        Arc::make_mut(&mut area).area = Some(crate::domain::AreaKind::Polygon);
        let tracks = [track(90,true,vec![vec![(0.0,0.0),(0.0,0.0)],vec![],vec![(0.0,0.0)]]),
            track(2,false,vec![vec![(0.0,0.0)]]),area,
            track(4,true,vec![vec![(0.0,0.0)]]),
            track(1,true,vec![vec![(0.0,0.0),(0.0,0.0)]])];
        let p = projection(0.0,0.0,13.0,1.0);
        let mut index = TrackLineIndex::default();
        let rect = QueryRect::around((400.0,300.0),1.0);
        let all = index.vertices_in_rect(&tracks,&HashSet::new(),p,rect);
        assert_eq!(all.vertices.len(),6);
        let selected = HashSet::from([90,2,3,1]);
        let only = index.vertices_in_rect(&tracks,&selected,p,rect);
        let keys:Vec<(u64,usize,usize)> = only.vertices.into_iter().map(Into::into).collect();
        assert_eq!(keys,vec![(90,0,0),(90,0,1),(90,2,0),(1,0,0),(1,0,1)]);
        assert!(index.vertices_in_rect(&tracks,&HashSet::from([2]),p,rect).vertices.is_empty());
        for (a,b) in [((90,0,1),(1,0,0)),((1,0,0),(90,0,1))] {
            let refs = super::super::vertex_range(&tracks,&selected,a.into(),b.into()).unwrap();
            let keys:Vec<(u64,usize,usize)> = refs.into_iter().map(Into::into).collect();
            assert_eq!(keys,vec![(90,0,1),(90,2,0),(1,0,0)]);
        }
        assert!(super::super::vertex_range(&tracks,&selected,(90,1,0).into(),(1,0,0).into()).is_none());
        assert!(super::super::vertex_range(&tracks,&selected,(2,0,0).into(),(1,0,0).into()).is_none());
    }

    fn test_waypoint(id:u64, lat:f64, lon:f64, visible:bool) -> Arc<Waypoint> {
        Arc::new(Waypoint { id,name:format!("W{id}"),lat,lon,visible,ele:None,time:None,
            symbol:None,description:None,source:FileSource::New,text_color:[0,0,0],bg_color:[0,255,255],
            category_code:None,azimuth:None,timezone_id:None,utc_offset_minutes:None })
    }

    #[test]
    fn object_marquee_containment_differs_from_intersection_and_ignores_hidden() {
        let tracks = [track(9,true,vec![vec![(0.0,0.0),(0.0,0.0001)]]),
            track(8,true,vec![vec![(0.0,-0.1),(0.0,0.1)]]),
            track(7,false,vec![vec![(0.0,0.0)]]),track(6,true,vec![vec![]]),
            track(5,true,vec![vec![(f64::NAN,0.0),(0.0,0.0)]]),
            track(4,true,vec![vec![(0.0,0.0)]]),area_track(3,0.03)];
        let wp = [test_waypoint(21,0.0,0.0,true),test_waypoint(22,0.0,0.0,false),
            test_waypoint(23,f64::NAN,0.0,true),test_waypoint(24,0.0,0.1,true)];
        let p = projection(0.0,0.0,13.0,1.0);
        let mut index = TrackLineIndex::default();
        // Put both visible contained source points on the inclusive top edge.
        let rect = QueryRect::from_corners((390.0,300.0),(410.0,310.0)).unwrap();
        let contained = index.objects_in_rect(&tracks,&wp,p,rect,MarqueeMode::Contained);
        assert_eq!(contained.tracks,vec![9,4]);
        assert_eq!(contained.waypoints,vec![21]);
        assert_eq!(contained.stats.candidate_edges,0);
        let crossed = index.objects_in_rect(&tracks,&wp,p,rect,MarqueeMode::Intersects);
        assert_eq!(crossed.tracks,vec![9,8,5,4]);
        assert_eq!(crossed.waypoints,vec![21]);
        assert_eq!(crossed.stats.projected_vertices,0);
        assert!(index.objects_in_rect(&tracks,&wp,p,QueryRect::around((f64::NAN,0.0),1.0),MarqueeMode::Intersects).tracks.is_empty());
    }

    #[test]
    fn subtractive_query_indexes_only_selected_visible_tracks_without_evicting_others() {
        let tracks = [track(1,true,vec![vec![(0.0,-0.1),(0.0,0.1)]]),
            track(2,true,vec![vec![(0.0,-0.2),(0.0,0.2)]]),
            track(3,false,vec![vec![(0.0,-0.1),(0.0,0.1)]])];
        let wp = [test_waypoint(8,0.0,0.0,true),test_waypoint(9,0.0,0.0,true),
            test_waypoint(10,0.0,0.0,false)];
        let p = projection(0.0,0.0,13.0,1.0);
        let rect = QueryRect::around((400.0,300.0),5.0);
        let mut index = TrackLineIndex::default();
        let first = index.selected_objects_in_rect(&tracks,&wp,p,rect,
            &HashSet::from([1,3]),&HashSet::from([8,10]));
        assert_eq!(first.tracks,vec![1]);
        assert_eq!(first.waypoints,vec![8]);
        assert_eq!(first.stats.projected_vertices,2);
        assert_eq!(index.cached_tracks(),1);
        let second = index.selected_objects_in_rect(&tracks,&wp,p,rect,
            &HashSet::from([2]),&HashSet::new());
        assert_eq!(second.tracks,vec![2]);
        assert!(second.waypoints.is_empty());
        assert_eq!(index.cached_tracks(),2);
        let again = index.selected_objects_in_rect(&tracks,&wp,p,rect,
            &HashSet::from([1]),&HashSet::new());
        assert_eq!(again.stats.projected_vertices,0);
        assert_eq!(index.cached_tracks(),2);
    }

    #[test]
    fn marquee_intersection_respects_real_closure_and_source_breaks() {
        let triangle = vec![(0.0,-0.02),(0.0,0.02),(0.04,0.02)];
        let mut tracks = [track(1,true,vec![triangle.clone()]),
            track(2,true,vec![vec![(0.02,-0.1),(f64::NAN,0.0),(0.02,0.1)]]),
            track(3,true,vec![vec![(0.02,-0.1)],vec![(0.02,0.1)]]),
            track(4,true,vec![vec![(0.02,-179.0),(0.02,179.0)]])];
        let a = project_world(triangle[2].0,triangle[2].1).unwrap();
        let b = project_world(triangle[0].0,triangle[0].1).unwrap();
        let p = projection(0.02,0.0,13.0,1.0);
        let rect = QueryRect::around(p.world_to_screen(interpolate_edge(a,b,0.5)),1.0);
        let mut index = TrackLineIndex::default();
        assert!(index.objects_in_rect(&tracks,&[],p,rect,MarqueeMode::Intersects).tracks.is_empty());
        Arc::make_mut(&mut tracks[0]).props.poly_type = PolyType::Polygon;
        let q = index.objects_in_rect(&tracks,&[],p,rect,MarqueeMode::Intersects);
        assert_eq!(q.tracks,vec![1]);
        assert_eq!(q.stats.projected_vertices,0);
        Arc::make_mut(&mut tracks[0]).segments[0].points.push(TrackPoint {
            lat:f64::NAN,lon:0.0,ele:None,time:None,hdop:None,speed_m_s:None });
        assert!(index.objects_in_rect(&tracks,&[],p,rect,MarqueeMode::Intersects).tracks.is_empty());
    }

    #[test]
    fn large_vertex_and_marquee_index_match_full_source_scan() {
        let points = (0..100_001).map(|i| (0.0004*(i as f64*0.017).sin(),(i as f64-50_000.0)*0.0002)).collect();
        let tracks = [track(1,true,vec![points])];
        let selected = HashSet::from([1]);
        let mut index = TrackLineIndex::default();
        for (i,(lon,zoom,cursor)) in [(0.0,13.0,(400.0,300.0)),(-4.0,13.0,(390.0,305.0)),
            (4.0,15.0,(420.0,280.0)),(0.0,13.0,(400.0,350.0))].into_iter().enumerate() {
            let p = projection(0.0,lon,zoom,1.25);
            let rect = QueryRect::around(cursor,15.0);
            let mut expected = Vec::new();
            let mut best = None;
            let mut limit = TRACK_VERTEX_HIT_RADIUS_PX;
            for (point,v) in tracks[0].segments[0].points.iter().enumerate() {
                let (x,y) = p.world_to_screen(project_world(v.lat,v.lon).unwrap());
                if rect.contains(x,y) { expected.push(point); }
                let d = (x-cursor.0).hypot(y-cursor.1);
                if d < limit { limit = d; best = Some(point); }
            }
            let q = index.hit_vertex(&tracks,&selected,p,cursor);
            assert_eq!(q.hit.map(|h|h.vertex.point),best);
            assert_eq!(q.stats.projected_vertices,if i==0 {100_001} else {0});
            assert!(q.stats.candidate_vertices <= 258,"{:?}",q.stats);
            let q = index.vertices_in_rect(&tracks,&selected,p,rect);
            assert_eq!(q.vertices.iter().map(|v|v.point).collect::<Vec<_>>(),expected);
            assert_eq!(q.stats.projected_vertices,0);
            assert!(q.stats.candidate_vertices <= 258,"{:?}",q.stats);
        }
    }

    #[test]
    fn legacy_vertex_adapter_keeps_source_order_and_rejects_invalid_distances() {
        let t = track(12,true,vec![vec![],vec![(0.0,0.0),(0.0,1.0)],vec![(0.0,2.0)]]);
        let find = |radius| super::super::nearest_source_vertex_by_distance(&t,radius,|p| {
            if p.lon==0.0 { f64::NAN } else { 100.0 }
        });
        assert_eq!(find(100.0),None);
        assert_eq!(find(f64::from(f32::MAX)),Some(VertexRef {track_id:12,segment:1,point:1}));
        assert!(super::super::nearest_source_vertex_by_distance(&track(12,true,vec![]),f64::INFINITY,|_|0.0).is_none());
    }
}
