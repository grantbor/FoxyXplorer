//! GUI-independent table of original track points. No projected or LOD data.
use crate::domain::{Track, TrackPoint, haversine_m};
use crate::map::{self, hit::VertexRef, xyz::{Camera, Viewport}};
use crate::selection::Selection;
use std::{ops::Range, sync::Arc};

mod edit;
pub use edit::{prepare_tracklist_edit, prepare_track_point_edit, prepare_track_point_insert, tracklist_edit_availability, PreparedTrackListEdit, TrackListEditAvailability, TrackListEditCommand, TrackListEditError};

mod move_vertices;
pub use move_vertices::VertexMove;

mod selection;
pub use selection::{TrackListAction, TrackListSelection, TrackListUpdate};

/// Center on the authoritative source selection for this track only. Caller
/// must validate the current table/session revision. Hidden and managed
/// tracks may be inspected; this is camera navigation, never an edit.
/// No intermediate per-point buffer. Reject stale source keys; skip points
/// outside the bounded XYZ projection for a multi-point fit.
pub fn camera_for_tracklist_selection(track: &Track, selection: &Selection,
    current: Camera, viewport: Viewport) -> Option<Camera> {
    if track.area.is_some() { return None; }
    let keys = || selection.points.iter().copied().filter(|&(id, _, _)| id == track.id);
    let mut count = 0usize;
    let mut first = None;
    for key in keys() {
        let point = VertexRef::from(key).resolve(track)?;
        if count == 0 { first = Some(point); }
        count += 1;
    }
    let first = first?;
    if count == 1 {
        return Camera::from_lat_lon(first.lat, first.lon, current.zoom);
    }
    let points = keys().filter_map(|key| {
        let p = VertexRef::from(key).resolve(track)?;
        // Match the source projection domain of the desktop map. Use the
        // legacy projected-metres fit math for the same padding/scale policy.
        Camera::from_lat_lon(p.lat, p.lon, 0.0)?;
        Some(map::merc_of(p.lon, p.lat))
    });
    let mut xyz = map::fit_tracklist_mercator_points(points, (viewport.w, viewport.h))?.to_xyz()?;
    // Valid input points are inside one non-wrapping XYZ world. Clamp only
    // numerical rounding at its boundaries, as for the whole-track fit.
    xyz.x = xyz.x.clamp(0.0, 1.0);
    xyz.y = xyz.y.clamp(0.0, 1.0);
    Camera::from_xyz_clamped_zoom(xyz)
}

/// One row, materialized on demand. `pid` and `sect` are one-based display
/// numbers; `pt_idx` is the zero-based index in the original segment.
#[derive(Debug, Clone, Copy)]
pub struct TrackRowData {
    pub pid: usize,
    pub sect: usize,
    pub pt_idx: usize,
    pub lat: f64,
    pub lon: f64,
    pub ele: Option<f64>,
    pub time: Option<f64>,
    pub dist_m: f64,
    pub kph: f64,
    pub speed_m_s: Option<f64>,
    pub hdop: Option<f64>,
}

#[derive(Debug, Clone, Copy)]
struct RowMetrics {
    dist_m: f64,
    kph: f64,
}

/// A read-only table snapshot. The existing Arc keeps the exact source
/// revision alive; only two derived f64 values per point are allocated, plus
/// segment offsets. Strings and full row values are not stored per point.
/// Opening or reading the table never changes geometry or source metadata.
#[derive(Debug)]
pub struct TrackTable {
    source: Arc<Track>,
    metrics: Vec<RowMetrics>,
    offsets: Vec<usize>,
}

impl TrackTable {
    pub fn new(source: Arc<Track>) -> Self {
        let count = source.segments.iter().map(|s| s.points.len()).sum();
        let mut metrics = Vec::with_capacity(count);
        let mut offsets = Vec::with_capacity(source.segments.len() + 1);
        for seg in &source.segments {
            offsets.push(metrics.len());
            let mut prev: Option<&TrackPoint> = None;
            for pt in &seg.points {
                // Preserve Iced's existing formulas and missing-time behavior.
                let mut dist_m = 0.0;
                let mut kph = 0.0;
                if let Some(p) = prev {
                    dist_m = haversine_m(p.lat, p.lon, pt.lat, pt.lon);
                    if let (Some(t1), Some(t2)) = (p.time, pt.time) {
                        let dt = t2 - t1;
                        if dt > 0.0 { kph = (dist_m / dt) * 3.6; }
                    }
                }
                metrics.push(RowMetrics { dist_m, kph });
                prev = Some(pt);
            }
        }
        offsets.push(metrics.len());
        Self { source, metrics, offsets }
    }

    pub fn source_track(&self) -> &Arc<Track> { &self.source }
    pub fn len(&self) -> usize { self.metrics.len() }
    pub fn is_empty(&self) -> bool { self.metrics.is_empty() }
    pub fn segment_count(&self) -> usize { self.source.segments.len() }
    pub fn segment_len(&self, segment: usize) -> Option<usize> {
        Some(self.source.segments.get(segment)?.points.len())
    }
    pub fn distance_m(&self) -> f64 { self.source.cached_distance_m }

    /// Check before acting on a row of this snapshot. Session identity and
    /// write permissions still belong to the controller. Metadata-only edits
    /// may share the same source geometry, but structural edits detach it.
    pub fn matches_geometry(&self, track: &Track) -> bool {
        self.source.id == track.id && self.source.segments.identity() == track.segments.identity()
    }

    /// Estimated owned heap for the table arrays, excluding shared source data.
    pub fn estimated_bytes(&self) -> usize {
        self.metrics.capacity() * std::mem::size_of::<RowMetrics>()
            + self.offsets.capacity() * std::mem::size_of::<usize>()
    }

    pub fn row_index(&self, vertex: VertexRef) -> Option<usize> {
        if vertex.track_id != self.source.id { return None; }
        let start = *self.offsets.get(vertex.segment)?;
        let end = *self.offsets.get(vertex.segment.checked_add(1)?)?;
        (vertex.point < end.saturating_sub(start)).then(|| start + vertex.point)
    }

    /// Repeated offsets for empty segments are intentional. Upper-bound
    /// lookup skips them without renumbering source sections.
    pub fn vertex_at(&self, row: usize) -> Option<VertexRef> {
        if row >= self.len() { return None; }
        let segment = self.offsets.partition_point(|&start| start <= row) - 1;
        Some(VertexRef { track_id: self.source.id, segment, point: row - self.offsets[segment] })
    }

    pub fn row(&self, row: usize) -> Option<TrackRowData> {
        let vertex = self.vertex_at(row)?;
        let pt = vertex.resolve(&self.source)?;
        Some(self.make_row(row, vertex, pt))
    }

    fn make_row(&self, row: usize, vertex: VertexRef, pt: &TrackPoint) -> TrackRowData {
        let metrics = self.metrics[row];
        TrackRowData {
            pid: row + 1, sect: vertex.segment + 1, pt_idx: vertex.point,
            lat: pt.lat, lon: pt.lon, ele: pt.ele, time: pt.time,
            dist_m: metrics.dist_m, kph: metrics.kph, speed_m_s: pt.speed_m_s, hdop: pt.hdop,
        }
    }

    /// The Iced Outside grid command selects original fixes farther than
    /// 500 m from their nearest reference node. No grid/no nodes means no
    /// matches, not all points. The distance is independent of declination.
    pub fn outside_grid_vertices<'a>(&'a self, grid: Option<&'a grid::Grid>, declination: f64)
        -> impl Iterator<Item = VertexRef> + 'a {
        grid.into_iter().flat_map(move |grid| self.rows().filter_map(move |row| {
            grid.nearest(row.lat, row.lon, declination)
                .filter(|node| node.distance_m > 500.0)
                .map(|_| VertexRef { track_id: self.source.id, segment: row.sect - 1, point: row.pt_idx })
        }))
    }

    /// Only requested rows are materialized. GUI virtualization can use a
    /// bounded range; bulk operations can iterate without allocating rows.
    pub fn rows_in(&self, range: Range<usize>) -> impl Iterator<Item = TrackRowData> + '_ {
        (range.start.min(self.len())..range.end.min(self.len()))
            .map(move |row| self.row(row).expect("valid table row"))
    }
    pub fn rows(&self) -> impl Iterator<Item = TrackRowData> + '_ {
        // Sequential traversal for bulk operations: no binary search per point.
        self.source.segments.iter().enumerate().flat_map(move |(segment, s)| {
            let start = self.offsets[segment];
            s.points.iter().enumerate().map(move |(point, pt)| self.make_row(start + point,
                VertexRef { track_id: self.source.id, segment, point }, pt))
        })
    }
}

/// Title uses cached domain statistics, not distances rounded for the cells.
pub fn format_tracklist_distance(distance_m: f64, meters: &str, kilometers: &str) -> String {
    if distance_m >= 1000.0 { format!("{:.1} {}", distance_m / 1000.0, kilometers) }
    else { format!("{:.0} {}", distance_m, meters) }
}

/// Missing receiver measurements must not look like a recorded zero.
pub fn format_tracklist_measurement(value: Option<f64>, scale: f64, decimals: usize) -> String {
    value.filter(|v| v.is_finite() && *v >= 0.0)
        .map(|v| v * scale)
        .filter(|v| v.is_finite())
        .map(|v| format!("{:.*}", decimals, v))
        .unwrap_or_else(|| "\u{2014}".into())
}

/// Presentation bands, not cleanup criteria. The GUI supplies its actual row
/// background to the shared measurement_color function for readable shades.
pub fn tracklist_hdop_band(value: Option<f64>) -> Option<usize> {
    let value = value.filter(|v| v.is_finite() && *v >= 0.0)?;
    Some(if value < 2.0 { 0 } else if value < 5.0 { 1 }
        else if value < 10.0 { 2 } else if value < 20.0 { 3 } else { 4 })
}

pub fn tracklist_hdop_fraction(value: Option<f64>) -> Option<f32> {
    match tracklist_hdop_band(value)? {
        0 => Some(0.0), 2 => Some(0.5), 3 => Some(0.75), 4 => Some(1.0),
        _ => None,
    }
}

/// Exact 11-column order and text precision of the Iced table. The GUI
/// provides localized month names and local-time conversion (geoio already
/// implements historical timezone offsets); no timezone dependency in core.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TrackRowText {
    pub number: String,
    pub section: String,
    pub latitude: String,
    pub longitude: String,
    pub elevation: String,
    pub date: String,
    pub time: String,
    pub distance: String,
    pub calculated_speed: String,
    pub gps_speed: String,
    pub hdop: String,
}

impl TrackRowData {
    pub fn format(&self, months: &[&str; 12],
        parts_local: impl FnOnce(f64) -> (i64, i64, i64, i64, i64, i64, i64)) -> TrackRowText {
        let (date, time) = if let Some(t) = self.time {
            let (y, m, d, h, min, sec, _) = parts_local(t);
            let month = m.checked_sub(1).and_then(|i| usize::try_from(i).ok())
                .and_then(|i| months.get(i)).copied().unwrap_or("???");
            (format!("{:02}-{}-{:02}", d, month, y % 100), format!("{:02}:{:02}:{:02}", h, min, sec))
        } else { ("-".into(), "-".into()) };
        TrackRowText {
            number: self.pid.to_string(), section: self.sect.to_string(),
            latitude: format!("{:.6}", self.lat), longitude: format!("{:.6}", self.lon),
            elevation: self.ele.map(|e| format!("{:.1}", e)).unwrap_or_default(), date, time,
            distance: format!("{:.1}", self.dist_m), calculated_speed: format!("{:.1}", self.kph),
            gps_speed: format_tracklist_measurement(self.speed_m_s, 3.6, 1),
            hdop: format_tracklist_measurement(self.hdop, 1.0, 2),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::domain::{FileSource, TrackProps, TrackSegment, recompute_track_stats};

    fn point(lon: f64, time: Option<f64>) -> TrackPoint {
        TrackPoint { lat: 55.123456789, lon, ele: Some(12.345), time, speed_m_s: None, hdop: None }
    }
    fn track(segments: Vec<Vec<TrackPoint>>) -> Arc<Track> {
        let mut track = Track { id: 42, name: "source".into(), color: [0; 3], visible: true,
            segments: segments.into_iter().map(|points| TrackSegment { points }).collect(),
            source: FileSource::New, props: TrackProps::default(), area: None,
            needs_simplification: false, cached_points: 0, cached_distance_m: 0.0 };
        recompute_track_stats(&mut track);
        Arc::new(track)
    }

    #[test]
    fn center_single_selected_source_point_preserves_zoom_and_ignores_other_tracks() {
        let mut t = track(vec![vec![], vec![point(10.123456789, None), point(10.1, None)]]);
        Arc::make_mut(&mut t).visible = false;
        let mut selection = Selection::default();
        selection.points.extend([(42, 1, 0), (999, 0, 0)]);
        let current = Camera::from_lat_lon(0.0, 0.0, 13.25).unwrap();
        let v = Viewport::new(900.0, 600.0, 2.0).unwrap();
        let next = camera_for_tracklist_selection(&t, &selection, current, v).unwrap();
        assert_eq!(next, Camera::from_lat_lon(55.123456789, 10.123456789, 13.25).unwrap());
        assert_eq!(selection.points.len(), 2);
    }

    #[test]
    fn center_multiple_selected_points_fits_all_edges_independent_of_dpi_and_previous_zoom() {
        let mut other_lat = point(10.015, None);
        other_lat.lat += 0.01;
        let t = track(vec![vec![point(10.0, None)], vec![], vec![other_lat, point(120.0, None)]]);
        let mut selection = Selection::default();
        selection.points.extend([(42, 0, 0), (42, 2, 0), (999, 0, 0)]);
        for (w, h) in [(900.0, 600.0), (600.0, 900.0)] {
            let v = Viewport::new(w, h, 1.0).unwrap();
            let a = camera_for_tracklist_selection(&t, &selection, Camera::from_lat_lon(0.0, 0.0, 0.0).unwrap(), v).unwrap();
            let b = camera_for_tracklist_selection(&t, &selection, Camera::from_lat_lon(0.0, 0.0, 20.0).unwrap(), Viewport::new(w, h, 2.0).unwrap()).unwrap();
            assert_eq!(a, b);
            for key in [(42, 0, 0), (42, 2, 0)] {
                let p = VertexRef::from(key).resolve(&t).unwrap();
                let (x, y) = a.projection(v).world_to_screen(map::xyz::project_world(p.lat, p.lon).unwrap());
                assert!(x >= 100.0 - 1e-6 && x <= w - 100.0 + 1e-6);
                assert!(y >= 100.0 - 1e-6 && y <= h - 100.0 + 1e-6);
            }
        }
    }

    #[test]
    fn center_rejects_empty_stale_and_unprojectable_selection() {
        let t = track(vec![vec![point(10.0, None), point(181.0, None)]]);
        let current = Camera::from_lat_lon(0.0, 0.0, 12.0).unwrap();
        let v = Viewport::new(800.0, 600.0, 1.0).unwrap();
        let mut selection = Selection::default();
        assert!(camera_for_tracklist_selection(&t, &selection, current, v).is_none());
        selection.points.insert((42, 0, 1));
        assert!(camera_for_tracklist_selection(&t, &selection, current, v).is_none());
        selection.points.insert((42, 0, 0));
        assert!(camera_for_tracklist_selection(&t, &selection, current, v).is_some());
        selection.points.insert((42, 1, 0));
        assert!(camera_for_tracklist_selection(&t, &selection, current, v).is_none());
    }

    #[test]
    fn center_coincident_points_and_small_viewport_use_bounded_camera() {
        let t = track(vec![vec![point(10.0, None), point(10.0, None)]]);
        let mut selection = Selection::default();
        selection.points.extend([(42, 0, 0), (42, 0, 1)]);
        let current = Camera::from_lat_lon(0.0, 0.0, 12.0).unwrap();
        let v = Viewport::new(150.0, 180.0, 1.0).unwrap();
        let next = camera_for_tracklist_selection(&t, &selection, current, v).unwrap();
        assert!((next.to_mercator().unwrap().scale - 0.1).abs() < 1e-12);
    }

    #[test]
    fn empty_sections_and_bidirectional_lookup_keep_original_indices() {
        let t = track(vec![vec![], vec![point(10.0, None), point(10.1, None)], vec![],
            vec![point(20.0, None)], vec![]]);
        let table = TrackTable::new(t.clone());
        assert_eq!(table.len(), 3);
        assert_eq!(table.segment_count(), 5);
        for (row, segment, point) in [(0, 1, 0), (1, 1, 1), (2, 3, 0)] {
            let vertex = VertexRef { track_id: t.id, segment, point };
            assert_eq!(table.vertex_at(row), Some(vertex));
            assert_eq!(table.row_index(vertex), Some(row));
            let r = table.row(row).unwrap();
            assert_eq!((r.pid, r.sect, r.pt_idx), (row + 1, segment + 1, point));
        }
        for (track_id, segment, point) in [(42,0,0), (42,2,0), (42,4,0), (42,1,2),
            (42,usize::MAX,0), (42,1,usize::MAX), (43,1,0)] {
            assert_eq!(table.row_index(VertexRef { track_id, segment, point }), None);
        }
        let sequential: Vec<_> = table.rows().map(|r| (r.pid, r.sect, r.pt_idx)).collect();
        let random: Vec<_> = table.rows_in(0..3).map(|r| (r.pid, r.sect, r.pt_idx)).collect();
        assert_eq!(sequential, random);
        assert!(table.vertex_at(3).is_none());
        assert!(table.row(usize::MAX).is_none());
    }

    #[test]
    fn empty_track_has_no_rows() {
        for segments in [vec![], vec![vec![], vec![]]] {
            let table = TrackTable::new(track(segments));
            assert!(table.is_empty());
            assert!(table.row(0).is_none());
            assert_eq!(table.rows().count(), 0);
        }
    }

    #[test]
    fn distance_and_calculated_speed_reset_at_each_section() {
        let mut measured = point(10.001, Some(15.0));
        measured.speed_m_s = Some(2.75);
        let table = TrackTable::new(track(vec![vec![point(10.0, Some(10.0)), measured,
            point(10.002, Some(15.0)), point(10.003, Some(14.0)), point(10.004, None),
            point(10.005, Some(30.0))], vec![], vec![point(30.0, Some(40.0))]]));
        let rows: Vec<_> = table.rows().collect();
        let d = haversine_m(rows[0].lat, rows[0].lon, rows[1].lat, rows[1].lon);
        assert_eq!((rows[0].dist_m, rows[0].kph), (0.0, 0.0));
        assert_eq!(rows[1].dist_m, d);
        assert_eq!(rows[1].kph, (d / 5.0) * 3.6);
        assert_eq!(rows[1].speed_m_s, Some(2.75));
        for row in &rows[2..6] { assert!(row.dist_m > 0.0); assert_eq!(row.kph, 0.0); }
        assert_eq!((rows[6].dist_m, rows[6].kph), (0.0, 0.0));
        assert_eq!(table.distance_m(), rows.iter().map(|r| r.dist_m).sum::<f64>());
    }

    #[test]
    fn formatting_preserves_precision_missing_values_and_gps_zero() {
        let mut p = point(10.987654321, Some(100.125));
        p.hdop = Some(46.629);
        p.speed_m_s = Some(0.0);
        let table = TrackTable::new(track(vec![vec![p, TrackPoint {
            ele: None, ..point(11.0, None)
        }]]));
        let months = ["jan", "feb", "mar", "apr", "may", "jun", "jul", "aug", "sep", "oct", "nov", "dec"];
        let row = table.row(0).unwrap();
        let text = row.format(&months, |t| {
            assert_eq!(t, 100.125); (2026, 12, 3, 4, 5, 6, 125)
        });
        assert_eq!((text.latitude.as_str(), text.longitude.as_str()), ("55.123457", "10.987654"));
        assert_eq!(text.elevation, "12.3");
        assert_eq!((text.date.as_str(), text.time.as_str()), ("03-dec-26", "04:05:06"));
        assert_eq!((text.gps_speed.as_str(), text.hdop.as_str()), ("0.0", "46.63"));
        assert_eq!(row.lat.to_bits(), 55.123456789f64.to_bits());
        let missing = table.row(1).unwrap().format(&months, |_| panic!("no timestamp"));
        assert_eq!((missing.date.as_str(), missing.time.as_str(), missing.elevation.as_str()), ("-", "-", ""));
        assert_eq!((missing.gps_speed.as_str(), missing.hdop.as_str()), ("\u{2014}", "\u{2014}"));
        assert_eq!(missing.calculated_speed, "0.0");
    }

    #[test]
    fn snapshot_rejects_replaced_geometry_but_not_metadata() {
        let mut current = track(vec![vec![point(10.0, None), point(10.1, None)]]);
        let table = TrackTable::new(current.clone());
        assert!(Arc::ptr_eq(&current, table.source_track()));
        Arc::make_mut(&mut current).name = "renamed".into();
        assert!(table.matches_geometry(&current));
        Arc::make_mut(&mut current).segments[0].points.insert(0, point(20.0, None));
        assert!(!table.matches_geometry(&current));
        assert_eq!(table.row(0).unwrap().lon, 10.0);
    }

    #[test]
    fn large_table_materializes_only_requested_rows() {
        let t = track(vec![(0..100_001).map(|i| point(10.0 + i as f64 * 0.000001, None)).collect()]);
        let table = TrackTable::new(t.clone());
        assert_eq!(table.len(), 100_001);
        assert!(Arc::ptr_eq(&t, table.source_track()));
        assert_eq!(std::mem::size_of::<RowMetrics>(), 16);
        assert!(table.estimated_bytes() <= 16 * table.len() + 1024);
        let tail: Vec<_> = table.rows_in(99_995..usize::MAX).map(|r| r.pid).collect();
        assert_eq!(tail, (99_996..=100_001).collect::<Vec<_>>());
        assert_eq!(table.rows_in(usize::MAX..usize::MAX).count(), 0);
    }

    #[test]
    fn title_distance_format_keeps_iced_units_and_precision() {
        assert_eq!(format_tracklist_distance(999.4, "m", "km"), "999 m");
        assert_eq!(format_tracklist_distance(1000.0, "m", "km"), "1.0 km");
        assert_eq!(format_tracklist_distance(1234.5, "m", "km"), "1.2 km");
    }

    #[test]
    fn hdop_bands_and_receiver_validation_match_iced() {
        for (value, band, fraction) in [(0.0,0,Some(0.0)), (1.99,0,Some(0.0)), (2.0,1,None),
            (4.99,1,None), (5.0,2,Some(0.5)), (10.0,3,Some(0.75)), (20.0,4,Some(1.0))] {
            assert_eq!(tracklist_hdop_band(Some(value)), Some(band));
            assert_eq!(tracklist_hdop_fraction(Some(value)), fraction);
        }
        for v in [None, Some(-1.0), Some(f64::NAN), Some(f64::INFINITY)] {
            assert_eq!(tracklist_hdop_band(v), None);
            assert_eq!(format_tracklist_measurement(v, 3.6, 1), "\u{2014}");
        }
        assert_eq!(format_tracklist_measurement(Some(2.75), 3.6, 1), "9.9");
        assert_eq!(format_tracklist_measurement(Some(f64::MAX), 3.6, 1), "\u{2014}");
    }
}
