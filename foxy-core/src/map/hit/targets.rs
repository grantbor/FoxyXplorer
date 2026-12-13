//! Compose map targets without making the core depend on GUI label layout,
//! grid/Wiki provider types, tool state, or menu actions.
use std::sync::Arc;
use crate::domain::{Track, Waypoint};
use crate::map::spatial::Point;
use crate::map::xyz::Projection;
use super::{TrackHit, TrackLineIndex, WaypointHit, WaypointHitOrder, hit_waypoint};

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum SessionObjectHit {
    Waypoint(WaypointHit),
    Track(TrackHit),
}

/// The ordinary SelectObjects press uses session objects only. Reference
/// layers are not session selections; the tool/gesture owner decides when to
/// call this function. Preserve Iced's first-in-session WPT policy.
pub fn hit_session_object(index: &mut TrackLineIndex, tracks: &[Arc<Track>],
    waypoints: &[Arc<Waypoint>], projection: Projection, pointer: Point) -> Option<SessionObjectHit> {
    if !finite(pointer) { return None; }
    if let Some(hit) = hit_waypoint(waypoints,projection,pointer,WaypointHitOrder::FirstInSession) {
        return Some(SessionObjectHit::Waypoint(hit));
    }
    index.hit_track(tracks,projection,pointer).map(SessionObjectHit::Track)
}

/// Grid and Wiki results are adapter-owned reference targets, not source
/// objects. Their label hit boxes must match the current visible UI layout.
/// EmptyMap lets the adapter offer map actions (including Wikimapia).
#[derive(Debug, Clone, PartialEq)]
pub enum ContextHit<G, W> {
    Waypoint(WaypointHit),
    Grid(G),
    Wiki(W),
    Track(TrackHit),
    EmptyMap,
}

/// Context-menu priority: nearest session WPT, grid, Wiki, outline, Area
/// interior, empty map. Lower-priority providers are evaluated lazily; a
/// reference-layer hit never needs to build the track index. The caller must
/// check viewport ownership and tool state before querying. None denotes an
/// invalid pointer, not a click on valid empty map space.
pub fn hit_context<G, W>(index: &mut TrackLineIndex, tracks: &[Arc<Track>],
    waypoints: &[Arc<Waypoint>], projection: Projection, pointer: Point,
    grid: impl FnOnce() -> Option<G>, wiki: impl FnOnce() -> Option<W>) -> Option<ContextHit<G,W>> {
    if !finite(pointer) { return None; }
    if let Some(hit) = hit_waypoint(waypoints,projection,pointer,WaypointHitOrder::Nearest) {
        return Some(ContextHit::Waypoint(hit));
    }
    if let Some(hit) = grid() { return Some(ContextHit::Grid(hit)); }
    if let Some(hit) = wiki() { return Some(ContextHit::Wiki(hit)); }
    Some(match index.hit_track(tracks,projection,pointer) {
        Some(hit) => ContextHit::Track(hit),
        None => ContextHit::EmptyMap,
    })
}

fn finite(p: Point) -> bool { p.0.is_finite() && p.1.is_finite() }

#[cfg(test)]
mod tests {
    use super::*;
    use crate::domain::{AreaKind, FileSource, TrackPoint, TrackSegment};
    use crate::map::xyz::{Camera, Viewport, MAX_CAMERA_ZOOM};

    fn track(id: u64, points: &[(f64,f64)], area: bool) -> Arc<Track> {
        Arc::new(Track { id, name: format!("T{id}"), color:[0,0,0], visible:true,
            segments: [TrackSegment { points:points.iter().map(|&(lat,lon)| TrackPoint {
                lat,lon,ele:None,time:None,hdop:None,speed_m_s:None,
            }).collect() }].into_iter().collect(), source:FileSource::New,
            props:Default::default(), area:area.then_some(AreaKind::Polygon),
            needs_simplification:false,cached_points:0,cached_distance_m:0.0 })
    }
    fn waypoint(id: u64, lon: f64) -> Arc<Waypoint> {
        Arc::new(Waypoint { id,name:format!("W{id}"),lat:0.0,lon,visible:true,
            ele:None,time:None,symbol:None,description:None,source:FileSource::New,
            text_color:[0,0,0],bg_color:[0,255,255],category_code:None,azimuth:None,
            timezone_id:None,utc_offset_minutes:None })
    }
    fn projection(zoom: f64, dpi: f64) -> Projection {
        Camera::from_lat_lon(0.0,0.0,zoom).unwrap().projection(Viewport::new(800.0,600.0,dpi).unwrap())
    }
    const POINTER: Point = (400.0,300.0);

    #[test]
    fn session_and_context_keep_distinct_waypoint_policies_and_skip_track_index() {
        let tracks = [track(1,&[(0.0,-0.01),(0.0,0.01)],false)];
        let points = [waypoint(90,0.02),waypoint(2,0.0)];
        let p = projection(10.0,1.25);
        let mut index = TrackLineIndex::default();
        assert!(matches!(hit_session_object(&mut index,&tracks,&points,p,POINTER),
            Some(SessionObjectHit::Waypoint(WaypointHit { id:90,.. }))));
        let hit = hit_context::<(),()>(&mut index,&tracks,&points,p,POINTER,
            || panic!("grid called after WPT"), || panic!("Wiki called after WPT"));
        assert!(matches!(hit,Some(ContextHit::Waypoint(WaypointHit { id:2,.. }))));
        assert_eq!(index.cached_tracks(),0);
    }

    #[test]
    fn reference_context_targets_short_circuit_but_do_not_affect_session_selection() {
        let tracks = [track(1,&[(0.0,-0.01),(0.0,0.01)],false)];
        let p = projection(13.0,1.0);
        let mut index = TrackLineIndex::default();
        assert_eq!(hit_context::<_,()>(&mut index,&tracks,&[],p,POINTER,
            || Some("grid"),|| panic!("Wiki called after grid")),Some(ContextHit::Grid("grid")));
        assert_eq!(hit_context::<(),_>(&mut index,&tracks,&[],p,POINTER,
            || None,|| Some(3_u64)),Some(ContextHit::Wiki(3)));
        assert_eq!(index.cached_tracks(),0);
        assert!(matches!(hit_session_object(&mut index,&tracks,&[],p,POINTER),
            Some(SessionObjectHit::Track(TrackHit::Line(h))) if h.track_id == 1));
    }

    #[test]
    fn outline_beats_interior_then_last_visible_area_wins_at_all_dpi() {
        let ring = [(-0.02,-0.02),(-0.02,0.02),(0.02,0.02),(0.02,-0.02)];
        let mut tracks = [track(90,&ring,true),track(1,&ring,true),track(7,&[(0.0,-0.01),(0.0,0.01)],false)];
        let mut index = TrackLineIndex::default();
        for zoom in [13.0, MAX_CAMERA_ZOOM] {
            for dpi in [1.0,1.25,2.0] {
                let p = projection(zoom,dpi);
                Arc::make_mut(&mut tracks[2]).visible = true;
                Arc::make_mut(&mut tracks[1]).visible = true;
                assert!(matches!(hit_context::<(),()>(&mut index,&tracks,&[],p,POINTER,||None,||None),
                    Some(ContextHit::Track(TrackHit::Line(h))) if h.track_id == 7));
                Arc::make_mut(&mut tracks[2]).visible = false;
                assert_eq!(hit_session_object(&mut index,&tracks,&[],p,POINTER),
                    Some(SessionObjectHit::Track(TrackHit::AreaInterior { track_id:1 })));
                Arc::make_mut(&mut tracks[1]).visible = false;
                assert_eq!(hit_session_object(&mut index,&tracks,&[],p,POINTER),
                    Some(SessionObjectHit::Track(TrackHit::AreaInterior { track_id:90 })));
            }
        }
    }

    #[test]
    fn invalid_pointer_is_not_an_empty_map_or_provider_hit() {
        let mut index = TrackLineIndex::default();
        let p = projection(13.0,1.0);
        assert_eq!(hit_context::<(),()>(&mut index,&[],&[],p,(f64::NAN,0.0),
            || panic!("invalid pointer"),|| panic!("invalid pointer")),None);
        assert_eq!(hit_session_object(&mut index,&[],&[],p,(0.0,f64::INFINITY)),None);
        assert_eq!(hit_context::<(),()>(&mut index,&[],&[],p,POINTER,||None,||None),Some(ContextHit::EmptyMap));
    }
}
