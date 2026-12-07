//! Interactive area editing and closed-contour helpers.
use iced::Point;
use crate::domain::{AreaKind, Track, TrackPoint, TrackSegment};
use crate::util::geo::{lonlat_of, merc_of};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum AreaDrag {
    CircleCenter,
    Vertex(usize),
    Body,
}

#[derive(Debug, Clone)]
pub(crate) struct AreaEdit {
    pub track_id: u64,
    pub drag: Option<AreaDrag>,
}

/// The stored contour contains a closing point; the editor only exposes the
/// actual vertices. Do not lose an actual last vertex on an unclosed input.
pub(crate) fn vertices(track: &Track) -> Vec<(f64, f64)> {
    let mut points: Vec<_> = track.segments.first().into_iter()
        .flat_map(|seg| &seg.points).map(|p| (p.lon, p.lat)).collect();
    if points.len() > 1 && points.first() == points.last() { points.pop(); }
    points
}

/// Close exactly at the first point, with no duplicate closing vertex in the
/// editable list. A polygon needs at least three distinct finite vertices.
pub(crate) fn polygon_ring(vertices: &[(f64, f64)]) -> Option<Vec<(f64, f64)>> {
    let mut points = vertices.to_vec();
    while points.len() > 1 && points.first() == points.last() { points.pop(); }
    points.dedup();
    if points.len() < 3 || points.iter().any(|&(lon, lat)| !lon.is_finite() || !lat.is_finite()) {
        return None;
    }
    let a = points[0];
    let b = points.iter().copied().find(|p| *p != a)?;
    if !points.iter().any(|&p| p != a && p != b) { return None; }
    points.push(a);
    Some(points)
}

pub(crate) fn install_geometry(track: &mut Track, kind: AreaKind, ring: Vec<(f64, f64)>) {
    track.area = Some(kind);
    track.props.poly_type = crate::domain::PolyType::Polygon;
    track.segments = vec![TrackSegment { points: ring.into_iter().map(|(lon, lat)| TrackPoint {
        lon, lat, ele: None, time: None, hdop: None, speed_m_s: None,
    }).collect() }].into();
    crate::domain::recompute_track_stats(track);
}

/// Move by the same screen/Mercator displacement as the map. Reject a move
/// that would place any vertex outside the representable Mercator latitude.
pub(crate) fn translate(points: &mut [(f64, f64)], dx: f64, dy: f64) -> bool {
    let limit_y = merc_of(0.0, 85.051_128_78).1;
    let moved: Option<Vec<_>> = points.iter().map(|&(lon, lat)| {
        let (x, y) = merc_of(lon, lat);
        let (x, y) = (x + dx, y + dy);
        (x.is_finite() && y.is_finite() && y.abs() <= limit_y)
            .then(|| lonlat_of(x, y))
    }).collect();
    if let Some(moved) = moved {
        points.copy_from_slice(&moved);
        true
    } else { false }
}

pub(crate) fn nearest_on_segment(p: Point, a: Point, b: Point) -> (Point, f32) {
    let (dx, dy) = (b.x - a.x, b.y - a.y);
    let l2 = dx * dx + dy * dy;
    let t = if l2 > 0.0 { (((p.x - a.x) * dx + (p.y - a.y) * dy) / l2).clamp(0.0, 1.0) } else { 0.0 };
    let q = Point::new(a.x + t * dx, a.y + t * dy);
    (q, (p.x - q.x).hypot(p.y - q.y))
}

/// The label anchor and the polygon translation handle must agree exactly.
pub(crate) fn polygon_center(points: &[Point]) -> Option<Point> {
    if points.is_empty() { return None; }
    let n = points.len() as f32;
    Some(Point::new(points.iter().map(|p| p.x).sum::<f32>() / n,
        points.iter().map(|p| p.y).sum::<f32>() / n))
}

pub(crate) fn polygon_center_hit(points: &[Point], p: Point) -> bool {
    polygon_center(points).is_some_and(|center| (p.x - center.x).hypot(p.y - center.y) <= 8.0)
}

pub(crate) fn contains(points: &[Point], p: Point) -> bool {
    if points.len() < 3 { return false; }
    let mut inside = false;
    for i in 0..points.len() {
        let a = points[i];
        let b = points[(i + 1) % points.len()];
        if (a.y > p.y) != (b.y > p.y)
            && p.x < (b.x - a.x) * (p.y - a.y) / (b.y - a.y) + a.x {
            inside = !inside;
        }
    }
    inside
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn polygon_translation_requires_center_handle_not_interior() {
        let points = [Point::new(0.0, 0.0), Point::new(100.0, 0.0),
            Point::new(100.0, 100.0), Point::new(0.0, 100.0)];
        assert_eq!(polygon_center(&points), Some(Point::new(50.0, 50.0)));
        assert!(polygon_center_hit(&points, Point::new(54.0, 53.0)));
        assert!(contains(&points, Point::new(20.0, 20.0)));
        assert!(!polygon_center_hit(&points, Point::new(20.0, 20.0)));
        assert!(!polygon_center_hit(&[], Point::ORIGIN));
    }

    #[test]
    fn track_context_menu_edit_actions_match_object_kind() {
        use crate::{ContextMenuItem, Message};
        let mut track = Track {
            id: 42, name: "Track".into(), color: [0, 0, 255], visible: true,
            segments: Default::default(), source: crate::domain::FileSource::New,
            props: crate::domain::TrackProps::default(), area: None,
            needs_simplification: false, cached_points: 0, cached_distance_m: 0.0,
        };
        let base = || vec![ContextMenuItem::Label("Track".into()),
            ContextMenuItem::Action("List".into(), Message::OpenTrackList(42)),
            ContextMenuItem::Separator,
            ContextMenuItem::Action("Delete".into(), Message::DeleteTrackById(42))];
        let mut items = base();
        context_items(&mut items, &track);
        assert!(matches!(&items[2], ContextMenuItem::Action(_, Message::EditTrack(42))));
        assert!(matches!(&items[3], ContextMenuItem::Separator));

        track.source = crate::domain::FileSource::Synced { path: "test.gpx".into() };
        let mut items = base();
        context_items(&mut items, &track);
        assert_eq!(items.len(), 4);
        assert!(matches!(&items[2], ContextMenuItem::Separator));

        track.source = crate::domain::FileSource::New;
        track.area = Some(AreaKind::Polygon);
        let mut items = base();
        context_items(&mut items, &track);
        assert!(matches!(&items[1], ContextMenuItem::Action(_, Message::EditArea(42))));
        assert!(matches!(&items[2], ContextMenuItem::Action(_, Message::ConvertAreaToTrack(42))));
        assert!(!items.iter().any(|item| matches!(item,
            ContextMenuItem::Action(_, Message::EditTrack(_) | Message::OpenTrackList(_)))));
    }

    #[test]
    fn closure_and_minimum_vertices() {
        let a = (10.0, 47.0); let b = (10.01, 47.0); let c = (10.01, 47.01);
        assert_eq!(polygon_ring(&[a, b]), None);
        assert_eq!(polygon_ring(&[a, b, a]), None);
        assert_eq!(polygon_ring(&[a, b, c]), Some(vec![a, b, c, a]));
        assert_eq!(polygon_ring(&[a, b, c, a, a]), Some(vec![a, b, c, a]));
    }

    #[test]
    fn interior_and_edge_projection() {
        let points = [Point::new(0.0, 0.0), Point::new(10.0, 0.0), Point::new(10.0, 10.0), Point::new(0.0, 10.0)];
        assert!(contains(&points, Point::new(5.0, 5.0)));
        assert!(!contains(&points, Point::new(15.0, 5.0)));
        let (p, d) = nearest_on_segment(Point::new(4.0, 3.0), points[0], points[1]);
        assert_eq!(p, Point::new(4.0, 0.0)); assert_eq!(d, 3.0);
    }

    #[test]
    fn mercator_translation_keeps_vertices_relative_and_is_atomic() {
        let mut points = [(10.0, 47.0), (10.01, 47.01), (10.0, 47.02)];
        let before = points.map(|(lon, lat)| merc_of(lon, lat));
        assert!(translate(&mut points, 1000.0, -500.0));
        for (i, &(lon, lat)) in points.iter().enumerate() {
            let (x, y) = merc_of(lon, lat);
            assert!((x - before[i].0 - 1000.0).abs() < 1e-6);
            assert!((y - before[i].1 + 500.0).abs() < 1e-6);
        }
        let unchanged = points;
        assert!(!translate(&mut points, 0.0, 1e9));
        assert_eq!(points, unchanged);
    }
}

/// Shared by the map and sidebar context menus. Areas retain the ordinary
/// property, copy, fit, export and deletion actions, but not track vertex tools.
pub(crate) fn context_items(items: &mut Vec<crate::ContextMenuItem>, track: &Track) {
    use crate::{ContextMenuItem, Message};
    let id = track.id;
    if track.area.is_none() {
        if !matches!(&track.source, crate::domain::FileSource::Synced { .. }) {
            let index = items.iter().position(|item| matches!(item, ContextMenuItem::Separator))
                .unwrap_or(items.len());
            items.insert(index, ContextMenuItem::Action(crate::t!("track_edit").into(), Message::EditTrack(id)));
        }
        return;
    }
    items.retain(|item| !matches!(item, ContextMenuItem::Action(_, Message::OpenTrackList(_)
        | Message::InspectTrack(_) | Message::SplitTrackAt(_, _, _))));
    let index = items.iter().position(|item| matches!(item, ContextMenuItem::Separator))
        .unwrap_or(items.len());
    items.insert(index, ContextMenuItem::Action(crate::t!("area_edit").into(), Message::EditArea(id)));
    items.insert(index + 1, ContextMenuItem::Action(crate::t!("area_to_track").into(), Message::ConvertAreaToTrack(id)));
}

pub(crate) fn polygon_area_m2(points: &[(f64, f64)]) -> f64 {
    if points.len() < 3 { return 0.0; }
    let lat_c = points.iter().map(|p| p.1).sum::<f64>() / points.len() as f64;
    let kx = 111320.0 * lat_c.to_radians().cos();
    let ky = 111320.0;
    let (lon0, lat0) = points[0];
    let mut twice_area = 0.0;
    for i in 0..points.len() {
        let j = (i + 1) % points.len();
        let (x1, y1) = ((points[i].0 - lon0) * kx, (points[i].1 - lat0) * ky);
        let (x2, y2) = ((points[j].0 - lon0) * kx, (points[j].1 - lat0) * ky);
        twice_area += x1 * y2 - x2 * y1;
    }
    (twice_area / 2.0).abs()
}

pub(crate) fn hit_interior(track: &Track, p: Point, size: iced::Size, cx: f64, cy: f64, scale: f64) -> bool {
    if track.area.is_none() || scale <= 0.0 { return false; }
    let screen: Vec<_> = vertices(track).into_iter().map(|(lon, lat)| {
        let (mx, my) = merc_of(lon, lat);
        Point::new(size.width / 2.0 + ((mx - cx) / scale) as f32,
            size.height / 2.0 - ((my - cy) / scale) as f32)
    }).collect();
    contains(&screen, p)
}

#[cfg(test)]
mod persistence_tests {
    use super::*;
    use crate::domain::{FileSource, PolyType, TrackProps};

    fn polygon() -> Track {
        let mut track = Track {
            id: 1, name: "Area".into(), color: [255, 140, 0], visible: true,
            segments: Default::default(), source: FileSource::New,
            props: TrackProps { description: "Area".into(), ..Default::default() },
            area: None, needs_simplification: false, cached_points: 0, cached_distance_m: 0.0,
        };
        install_geometry(&mut track, AreaKind::Polygon,
            polygon_ring(&[(10.0, 47.0), (10.01, 47.0), (10.01, 47.01)]).unwrap());
        track
    }

    #[test]
    fn closed_polygon_stats_and_session_round_trip() {
        let track = polygon();
        assert_eq!(track.cached_points, 4);
        assert!(track.cached_distance_m > 2000.0);
        assert_eq!(track.props.poly_type, PolyType::Polygon);
        assert_eq!(vertices(&track).len(), 3);
        let stored = serde_json::to_value(&track).unwrap();
        let decoded: Track = serde_json::from_value(stored.clone()).unwrap();
        assert_eq!(decoded.area, Some(AreaKind::Polygon));
        assert_eq!(vertices(&decoded), vertices(&track));
        // Pre-area sessions have no area field; an old polygon must stay ordinary.
        let mut old = stored;
        old.as_object_mut().unwrap().remove("area");
        let decoded: Track = serde_json::from_value(old).unwrap();
        assert_eq!(decoded.area, None);
        assert_eq!(decoded.props.poly_type, PolyType::Polygon);
    }

    #[test]
    fn circle_keeps_explicit_center_and_radius_in_session() {
        let mut track = polygon();
        let mut draft = crate::circle::CircleDraft::new(10.0, 47.0);
        draft.radius_m = 500.0;
        let kind = AreaKind::Circle { center_lon: 10.0, center_lat: 47.0, radius_m: 500.0 };
        install_geometry(&mut track, kind.clone(), draft.ring());
        let restored: Track = serde_json::from_str(&serde_json::to_string(&track).unwrap()).unwrap();
        assert_eq!(restored.area, Some(kind));
        assert_eq!(restored.segments[0].points.len(), 129);
        let first = &restored.segments[0].points[0];
        let last = restored.segments[0].points.last().unwrap();
        assert_eq!((first.lon, first.lat), (last.lon, last.lat));
    }

    #[test]
    fn polygon_area_uses_the_existing_local_metric_projection() {
        let area = polygon_area_m2(&[(10.0, 0.0), (10.001, 0.0), (10.001, 0.001), (10.0, 0.001)]);
        assert!((area - 111.32_f64.powi(2)).abs() < 0.01);
    }

    #[test]
    fn geodata_export_does_not_convert_the_live_area() {
        let track = polygon();
        let stamp = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos();
        let mut next_id = 100;
        for (ext, expected) in [("plt", PolyType::Polygon), ("gpx", PolyType::Line)] {
            let path = std::env::temp_dir().join(format!("foxy-area-{}-{stamp}.{ext}", std::process::id()));
            let result = crate::io::save_any(&[&track], &[], &path)
                .and_then(|_| crate::io::load_user_file(&path, &mut next_id));
            let _ = std::fs::remove_file(&path);
            let imported = result.unwrap();
            assert_eq!(imported.tracks.len(), 1);
            let loaded = &imported.tracks[0];
            assert_eq!(loaded.area, None);
            assert_eq!(loaded.props.poly_type, expected);
            let points = &loaded.segments[0].points;
            assert_eq!(points.len(), 4);
            let a = &points[0]; let b = points.last().unwrap();
            assert_eq!((a.lon, a.lat), (b.lon, b.lat));
            assert_eq!(track.area, Some(AreaKind::Polygon));
        }
    }
}
