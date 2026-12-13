//! Read-only map queries on source objects, in viewport-local logical pixels.
//! No dependency on raster buffers, LOD, selection state or GUI event types.
use std::sync::Arc;
use crate::domain::Waypoint;
use super::xyz::{project_world, Projection};

mod line;
mod area;
mod vertex;
mod marquee;
mod targets;
pub use line::*;
pub use area::*;
pub use vertex::*;
pub use marquee::*;
pub use targets::*;

pub const WAYPOINT_HIT_RADIUS_PX: f64 = 20.0;

/// The two existing Iced policies are intentionally distinct. Equal distances
/// in Nearest retain the first waypoint in session order, not the highest ID.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WaypointHitOrder {
    FirstInSession,
    Nearest,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct WaypointHit {
    pub id: u64,
    pub distance_px: f64,
}

/// Shared filtering and ranking for camera adapters. The callback measures
/// distance to the source anchor, not to the label or an image pixel.
/// Legacy Iced can keep its exact f32 screen rounding in this callback.
/// Unprojectable points return None; non-finite distances cannot be hits.
pub fn waypoint_by_distance(
    waypoints: &[Arc<Waypoint>],
    order: WaypointHitOrder,
    mut distance_px: impl FnMut(&Waypoint) -> Option<f64>,
) -> Option<WaypointHit> {
    let mut best = None;
    let mut limit = WAYPOINT_HIT_RADIUS_PX;
    for w in waypoints {
        if !w.visible { continue; }
        let Some(d) = distance_px(w) else { continue; };
        if d >= 0.0 && d < limit {
            let hit = WaypointHit { id: w.id, distance_px: d };
            if order == WaypointHitOrder::FirstInSession { return Some(hit); }
            best = Some(hit);
            limit = d;
        }
    }
    best
}

/// XYZ camera query for Slint and future mobile adapters. Projection and
/// pointer are from the same viewport; the caller checks input ownership and
/// viewport bounds. Keep f64 throughout and do not apply DPI a second time.
/// Coordinates outside the renderer's representable world cannot be hit.
/// Session order and visibility come from the supplied source snapshot.
pub fn hit_waypoint(
    waypoints: &[Arc<Waypoint>],
    projection: Projection,
    pointer: (f64, f64),
    order: WaypointHitOrder,
) -> Option<WaypointHit> {
    if !pointer.0.is_finite() || !pointer.1.is_finite() { return None; }
    waypoint_by_distance(waypoints, order, |w| {
        let world = project_world(w.lat, w.lon)?;
        let (x, y) = projection.world_to_screen(world);
        Some((pointer.0 - x).hypot(pointer.1 - y))
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{domain::FileSource, map::xyz::{Camera, Viewport, MAX_CAMERA_ZOOM}};

    fn waypoint(id: u64, lat: f64, lon: f64, visible: bool) -> Arc<Waypoint> {
        Arc::new(Waypoint {
            id, name: format!("W{id}"), lat, lon, visible, ele: None, time: None,
            symbol: None, description: None, source: FileSource::New,
            text_color: [0,0,0], bg_color: [0,255,255], category_code: None,
            azimuth: None, timezone_id: None, utc_offset_minutes: None,
        })
    }

    fn projection(zoom: f64, dpi: f64) -> Projection {
        Camera::from_lat_lon(0.0, 0.0, zoom).unwrap()
            .projection(Viewport::new(800.0, 600.0, dpi).unwrap())
    }

    #[test]
    fn click_uses_first_in_session_but_context_menu_uses_nearest() {
        // At z=10, longitude 0.02 degrees is about 14.56 px east.
        let points = [waypoint(90, 0.0, 0.02, true), waypoint(1, 0.0, 0.0, true)];
        let p = projection(10.0, 1.0);
        let cursor = (400.0, 300.0);
        assert_eq!(hit_waypoint(&points, p, cursor, WaypointHitOrder::FirstInSession).unwrap().id, 90);
        assert_eq!(hit_waypoint(&points, p, cursor, WaypointHitOrder::Nearest).unwrap().id, 1);
    }

    #[test]
    fn hidden_invalid_and_empty_waypoints_are_not_hits() {
        let points = [waypoint(1, 0.0, 0.0, false), waypoint(2, f64::NAN, 0.0, true),
            waypoint(3, 90.0, 0.0, true), waypoint(4, 0.0, 181.0, true)];
        let p = projection(10.0, 1.0);
        for order in [WaypointHitOrder::FirstInSession, WaypointHitOrder::Nearest] {
            assert_eq!(hit_waypoint(&points, p, (400.0, 300.0), order), None);
            assert_eq!(hit_waypoint(&[], p, (400.0, 300.0), order), None);
            assert_eq!(hit_waypoint(&[waypoint(5, 0.0, 0.0, true)], p, (f64::NAN, 300.0), order), None);
        }
    }

    #[test]
    fn radius_is_strict_and_anchor_based_at_all_zoom_and_dpi() {
        let points = [waypoint(1, 0.0, 0.0, true)];
        for zoom in [0.0, 13.0, MAX_CAMERA_ZOOM] {
            for dpi in [1.0, 1.25, 2.0] {
                let p = projection(zoom, dpi);
                for order in [WaypointHitOrder::FirstInSession, WaypointHitOrder::Nearest] {
                    let hit = hit_waypoint(&points, p, (419.5, 300.0), order).unwrap();
                    assert_eq!(hit.distance_px, 19.5);
                    assert_eq!(hit_waypoint(&points, p, (420.0, 300.0), order), None);
                    assert_eq!(hit_waypoint(&points, p, (400.0, 270.0), order), None);
                }
            }
        }
    }

    #[test]
    fn equal_distance_uses_session_order_and_never_mutates_data() {
        let mut points = [waypoint(91, 0.0, 0.0, true), waypoint(2, 0.0, 0.0, true)];
        let p = projection(13.0, 1.25);
        let before = points.clone();
        assert_eq!(hit_waypoint(&points, p, (400.0, 300.0), WaypointHitOrder::Nearest).unwrap().id, 91);
        assert_eq!(points, before);
        assert!(Arc::ptr_eq(&points[0], &before[0]));
        points.reverse();
        assert_eq!(hit_waypoint(&points, p, (400.0, 300.0), WaypointHitOrder::Nearest).unwrap().id, 2);
    }

    #[test]
    fn adapter_callback_preserves_visibility_threshold_and_distance_order() {
        let points = [waypoint(1, 0.0, 0.0, false), waypoint(2, 0.0, 0.0, true),
            waypoint(3, 0.0, 0.0, true), waypoint(4, 0.0, 0.0, true),
            waypoint(5, 0.0, 0.0, true), waypoint(6, 0.0, 0.0, true),
            waypoint(7, 0.0, 0.0, true)];
        let mut visited = Vec::new();
        let hit = waypoint_by_distance(&points, WaypointHitOrder::Nearest, |w| {
            visited.push(w.id);
            match w.id {
                2 => Some(20.0), 3 => Some(f64::NAN), 4 => None, 5 => Some(-1.0),
                6 => Some(15.0), 7 => Some(3.0), _ => panic!("hidden waypoint visited"),
            }
        }).unwrap();
        assert_eq!(visited, vec![2,3,4,5,6,7]);
        assert_eq!(hit, WaypointHit { id: 7, distance_px: 3.0 });
    }

    #[test]
    fn high_zoom_distinguishes_close_waypoints_and_keeps_source_precision() {
        let points = [waypoint(1, 0.0, 0.000000123456, true), waypoint(2, 0.0, 0.000001123456, true)];
        let p = projection(MAX_CAMERA_ZOOM, 1.25);
        let target = p.world_to_screen(Camera::from_lat_lon(points[1].lat, points[1].lon, 0.0).unwrap().world_position());
        assert_eq!(hit_waypoint(&points, p, target, WaypointHitOrder::Nearest).unwrap().id, 2);
        assert_eq!(points[0].lon, 0.000000123456);
        assert_eq!(points[1].lon, 0.000001123456);
    }
}
