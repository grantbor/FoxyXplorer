//! Source vertex references shared by map queries, overlays and TrackList.
use std::collections::HashSet;
use std::sync::{Arc, Weak};
use crate::domain::{Track, TrackPoint, TrackSegment};
use crate::map::spatial::Point;
use crate::map::xyz::{Projection, project_world};
use super::line::{LineQueryStats, NearestHit};

pub const TRACK_VERTEX_HIT_RADIUS_PX: f64 = 15.0;

/// Zero-based source indices, never display/LOD indices. The reference by
/// itself is scoped to the current geometry; it is not a permanent vertex ID.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct VertexRef {
    pub track_id: u64,
    pub segment: usize,
    pub point: usize,
}

impl From<(u64, usize, usize)> for VertexRef {
    fn from((track_id,segment,point): (u64,usize,usize)) -> Self {
        Self { track_id,segment,point }
    }
}

impl From<VertexRef> for (u64, usize, usize) {
    fn from(v: VertexRef) -> Self { (v.track_id,v.segment,v.point) }
}

impl VertexRef {
    /// Resolve within a supplied snapshot. For delayed actions use a checked
    /// VertexHit instead; in-range indices can change meaning after an edit.
    pub fn resolve(self, track: &Track) -> Option<&TrackPoint> {
        if track.id != self.track_id { return None; }
        track.segments.get(self.segment)?.points.get(self.point)
    }
}

/// Project a specific source vertex without a full-track traversal. Kept
/// available from foxy-render::layers via re-export for existing adapters.
pub fn vertex_position(track: &Track, vertex: VertexRef, projection: Projection) -> Option<Point> {
    if !track.visible { return None; }
    let p = vertex.resolve(track)?;
    Some(projection.world_to_screen(project_world(p.lat,p.lon)?))
}

#[derive(Debug, Clone)]
pub struct VertexHit {
    pub vertex: VertexRef,
    pub distance_px: f64,
    pub screen_position: Point,
    pub world_position: Point,
    source: Weak<Vec<TrackSegment>>,
}

impl VertexHit {
    pub(super) fn new(vertex: VertexRef, distance_px: f64, screen_position: Point,
        world_position: Point, source: Weak<Vec<TrackSegment>>) -> Self {
        Self { vertex,distance_px,screen_position,world_position,source }
    }

    /// Reject a stale geometry, even if the old indices remain in bounds.
    /// The caller still checks session identity and edit permissions (e.g.
    /// FoxySync), and that the object is still eligible for its tool.
    pub fn resolve_current<'a>(&self, track: &'a Track) -> Option<&'a TrackPoint> {
        if !track.visible || track.area.is_some() || self.source.as_ptr() != track.segments.identity() {
            return None;
        }
        self.vertex.resolve(track)
    }
}

#[derive(Debug, Default, Clone)]
pub struct VertexQueryResult {
    pub hit: Option<VertexHit>,
    pub stats: LineQueryStats,
}

/// Source scan adapter for the legacy Iced split menu, preserving its f32
/// transform and strict ranking. No radius unless the caller supplies one.
pub fn nearest_source_vertex_by_distance(track: &Track, radius: f64,
    mut distance: impl FnMut(&TrackPoint) -> f64) -> Option<VertexRef> {
    let mut best = NearestHit::new(radius);
    for (segment,s) in track.segments.iter().enumerate() {
        for (point,p) in s.points.iter().enumerate() {
            best.consider(distance(p),VertexRef { track_id:track.id,segment,point });
        }
    }
    best.finish()
}

/// Source order for Shift ranges: session, segment, point, never HashSet
/// iteration. Both endpoints must exist in visible selected non-Area tracks.
/// Includes intervening source rows (even an unprojectable one); no LOD or
/// fictitious closing point. No flattened allocation of unrelated rows.
pub fn vertex_range(tracks: &[Arc<Track>], selected: &HashSet<u64>,
    from: VertexRef, to: VertexRef) -> Option<Vec<VertexRef>> {
    let eligible = |t: &Track| t.visible && t.area.is_none() && selected.contains(&t.id);
    let locate = |v: VertexRef| -> Option<(usize,usize,usize)> {
        let (i,t) = tracks.iter().enumerate().find(|(_,t)| t.id == v.track_id && eligible(t))?;
        v.resolve(t)?;
        Some((i,v.segment,v.point))
    };
    let a = locate(from)?;
    let b = locate(to)?;
    let (lo,hi) = (a.min(b),a.max(b));
    let mut out = Vec::new();
    for (i,t) in tracks.iter().enumerate().skip(lo.0).take(hi.0-lo.0+1) {
        if !eligible(t) { continue; }
        for (segment,s) in t.segments.iter().enumerate() {
            if (i,segment) < (lo.0,lo.1) || (i,segment) > (hi.0,hi.1) { continue; }
            let start = if (i,segment) == (lo.0,lo.1) { lo.2 } else { 0 };
            let end = if (i,segment) == (hi.0,hi.1) { hi.2+1 } else { s.points.len() };
            out.extend((start..end).map(|point| VertexRef { track_id:t.id,segment,point }));
        }
    }
    Some(out)
}
