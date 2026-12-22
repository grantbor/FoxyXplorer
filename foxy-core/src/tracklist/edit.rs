//! Prepare structural TrackList edits without mutating the session or history.
use super::{TrackTable, TrackListSelection};
use crate::domain::{self, FileSource, PolyType, SegmentStitch, SegmentStitchError, Track};
use crate::{map::{hit::{CheckedLineHit, LineElement, VertexRef}, xyz::{Camera, Viewport}, XyzView}, selection::Selection};
use std::collections::HashSet;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TrackListEditCommand {
    Split { anchor: VertexRef },
    Stitch,
    Break,
    Join,
    Delete { leave_gap: bool },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TrackListEditError {
    StaleGeometry,
    ProtectedTrack,
    RequiresLine,
    InvalidSelection,
    InvalidStitch(SegmentStitchError),
    NoEffect,
}

#[derive(Debug)]
pub struct PreparedTrackListEdit {
    /// A replacement of the current track, preserving metadata and ID.
    pub track: Track,
    /// Number of removed points, broken/joined links, or split/stitched sections.
    pub affected: usize,
    pub stitch: Option<SegmentStitch>,
}

/// Advisory command availability for a reconciled view. Do not prepare edits
/// (or clone source geometry) just to render enabled/disabled buttons.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct TrackListEditAvailability {
    pub split: bool,
    pub stitch: bool,
    pub break_links: bool,
    pub join_links: bool,
    pub delete_points: bool,
}

pub fn tracklist_edit_availability(table: &TrackTable, current: &Track,
    view: &TrackListSelection) -> TrackListEditAvailability {
    if !table.matches_geometry(current) || view.has_invalid_keys()
        || current.area.is_some() || matches!(&current.source, FileSource::Synced { .. }) {
        return TrackListEditAvailability::default();
    }
    let line = current.props.poly_type == PolyType::Line;
    TrackListEditAvailability {
        split: view.anchor().and_then(|row| table.vertex_at(row)).is_some_and(|p|
            domain::can_split_segment_at_shared_point(&current.segments, p.segment, p.point)),
        // Exactly two consecutive rows straddling a real adjacent segment
        // boundary are exactly the endpoints required by Stitch.
        stitch: view.len() == 2 && view.selected_joins() == 1,
        break_links: line && view.selected_links() > 0,
        join_links: line && view.selected_joins() > 0,
        delete_points: !view.is_empty(),
    }
}

/// Prepare an edit against the current source revision. The caller must check
/// session identity, live revision/event token and FoxySync slot permissions,
/// and install the result synchronously in one history transaction. Do not
/// retain this result for later application. Other selections are ignored;
/// stale indices for this track reject the operation rather than editing a
/// subset. Split uses the anchor (even if toggled off), matching Iced.
/// No input, file, selection or history is changed, including on failure.
pub fn prepare_tracklist_edit(
    table: &TrackTable, current: &Track, selection: &Selection, command: TrackListEditCommand,
) -> Result<PreparedTrackListEdit, TrackListEditError> {
    if !table.matches_geometry(current) { return Err(TrackListEditError::StaleGeometry); }
    let selected = selection.points.iter().filter_map(|&(id, seg, point)|
        (id == current.id).then_some((seg, point))).collect();
    prepare_track_point_edit(current, &selected, command)
}

/// Shared structural edit preparation for an already validated live source.
/// No TrackTable, row metrics or window is needed. The caller must enforce
/// the current source identity, explicit edit scope and managed-slot policy.
/// All supplied indices must be valid; no mutation on error or no effect.
pub fn prepare_track_point_edit(current: &Track, selected: &HashSet<(usize, usize)>,
    command: TrackListEditCommand) -> Result<PreparedTrackListEdit, TrackListEditError> {
    use TrackListEditCommand::*;
    use TrackListEditError::*;
    if current.area.is_some() || matches!(&current.source, FileSource::Synced { .. }) {
        return Err(ProtectedTrack);
    }
    if matches!(command, Break | Join) && current.props.poly_type != PolyType::Line {
        return Err(RequiresLine);
    }
    if selected.iter().any(|&(seg, point)| current.segments.get(seg)
        .is_none_or(|s| point >= s.points.len())) { return Err(InvalidSelection); }
    let mut stitch_endpoints = None;
    let mut joins = Vec::new();
    // Validate before detaching shared geometry, including all no-op cases.
    match command {
        Split { anchor } => {
            if anchor.resolve(current).is_none() { return Err(InvalidSelection); }
            if !domain::can_split_segment_at_shared_point(&current.segments, anchor.segment, anchor.point) {
                return Err(NoEffect);
            }
        }
        Stitch => {
            if selected.len() != 2 { return Err(InvalidSelection); }
            let mut endpoints = selected.iter().copied();
            let a = endpoints.next().unwrap();
            let b = endpoints.next().unwrap();
            let (a,b) = if a < b { (a,b) } else { (b,a) };
            domain::inspect_segment_stitch(&current.segments, a, b).map_err(InvalidStitch)?;
            stitch_endpoints = Some((a,b));
        }
        Break => {
            if domain::selected_track_link_count(&current.segments, selected) == 0 { return Err(NoEffect); }
        }
        Join => {
            joins = domain::selected_segment_joins(&current.segments, selected);
            if joins.is_empty() { return Err(NoEffect); }
        }
        Delete { .. } => {
            if selected.is_empty() { return Err(NoEffect); }
        }
    }
    let mut track = current.clone();
    let mut stitch = None;
    let affected = match command {
        Split { anchor } => {
            if !domain::split_segment_at_shared_point(&mut track.segments, anchor.segment, anchor.point) {
                return Err(NoEffect);
            }
            1
        }
        Stitch => {
            let (a,b) = stitch_endpoints.ok_or(InvalidSelection)?;
            stitch = Some(domain::stitch_segments_at_points(&mut track.segments, a, b).map_err(InvalidStitch)?);
            1
        }
        Break => domain::break_selected_track_links(&mut track.segments, selected),
        Join => domain::join_segment_links(&mut track.segments, &joins),
        Delete { leave_gap } => domain::remove_selected_track_points(&mut track.segments, selected, leave_gap),
    };
    if affected == 0 { return Err(NoEffect); }
    domain::recompute_track_stats(&mut track);
    Ok(PreparedTrackListEdit { track, affected, stitch })
}

/// Shared track insertion, following the original Android geometry editor:
/// snap to the original edge, do not manufacture elevation, time or GPS
/// metadata, and keep every original segment boundary. The checked hit
/// belongs to the source allocation, not an approximated rendered line.
/// The UI controls selection, managed slots and history/commit timing.
pub fn prepare_track_point_insert(current: &Track, checked: &CheckedLineHit, viewport: Viewport)
    -> Result<(Track, VertexRef), TrackListEditError> {
    use TrackListEditError::*;
    if current.area.is_some() || matches!(&current.source, FileSource::Synced { .. }) {
        return Err(ProtectedTrack);
    }
    if !checked.is_current(current) { return Err(StaleGeometry); }
    let hit = checked.hit();
    let LineElement::Edge { start, t } = hit.element else { return Err(NoEffect); };
    if !(0.0 < t && t < 1.0) || current.cached_points >= 2_000_000 {
        return Err(NoEffect);
    }
    let (sx, sy) = hit.screen_position;
    if !(0.0..=viewport.w).contains(&sx) || !(0.0..=viewport.h).contains(&sy) {
        return Err(NoEffect);
    }
    let (x, y) = hit.world_position;
    let (lat, lon) = Camera::from_xyz(XyzView { x, y, zoom: 0.0 })
        .ok_or(InvalidSelection)?.lat_lon();
    let vertex = VertexRef { track_id: current.id, segment: hit.segment, point: start + 1 };
    let mut track = current.clone();
    track.segments[vertex.segment].points.insert(vertex.point, domain::TrackPoint {
        lat, lon, ele: None, time: None, hdop: None, speed_m_s: None,
    });
    domain::recompute_track_stats(&mut track);
    Ok((track, vertex))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::domain::{AreaKind, TrackPoint, TrackProps, TrackSegment};
    use std::sync::Arc;
    use TrackListEditCommand::*;
    use TrackListEditError::*;

    fn point(n: usize) -> TrackPoint {
        TrackPoint { lon: 82.123456789 + n as f64 * 0.001, lat: 55.123456789,
            ele: Some(n as f64 + 0.125), time: Some(1000.25 + n as f64),
            hdop: Some(0.75), speed_m_s: Some(2.5) }
    }
    fn track(segs: &[&[usize]]) -> Arc<Track> {
        let mut t = Track { id: 42, name: "original".into(), color: [1,2,3], visible: true,
            segments: segs.iter().map(|s| TrackSegment { points: s.iter().map(|&n| point(n)).collect() }).collect(),
            source: FileSource::File { path: "original.plt".into(), read_only: true },
            props: TrackProps::default(), area: None, needs_simplification: true,
            cached_points: 0, cached_distance_m: 0.0 };
        domain::recompute_track_stats(&mut t);
        Arc::new(t)
    }
    #[test]
    fn insert_on_source_edge_keeps_segments_metadata_and_rejects_stale_hits() {
        use crate::map::{hit::{TrackLineIndex, LineElement}, xyz::project_world};
        let source = track(&[&[0,1], &[4,5]]);
        let original = data(&source);
        let v = Viewport::new(1000.0, 600.0, 2.0).unwrap();
        let p = point(4);
        let c = Camera::from_lat_lon(p.lat, p.lon + 0.0005, 17.0).unwrap();
        let projection = c.projection(v);
        let mut index = TrackLineIndex::default();
        let hit = index.checked_hit_line(std::slice::from_ref(&source), projection, (500.0, 304.0)).unwrap();
        assert_eq!(hit.hit().segment, 1);
        assert!(matches!(hit.hit().element, LineElement::Edge { start: 0, t } if (t-0.5).abs()<1e-8));
        let (replacement, vertex) = prepare_track_point_insert(&source, &hit, v).unwrap();
        assert_eq!(vertex, VertexRef::from((42,1,1)));
        assert_eq!(lens(&replacement), vec![2,3]);
        assert_eq!(replacement.cached_points, source.cached_points + 1);
        assert_eq!(replacement.id, source.id);
        assert_eq!(replacement.name, source.name);
        let inserted = vertex.resolve(&replacement).unwrap();
        assert_eq!((inserted.ele, inserted.time, inserted.hdop, inserted.speed_m_s), (None,None,None,None));
        let screen = projection.world_to_screen(project_world(inserted.lat, inserted.lon).unwrap());
        assert!((screen.0-500.0).abs()<1e-7 && (screen.1-300.0).abs()<1e-7);
        let mut restored = replacement.clone();
        restored.segments[1].points.remove(1);
        assert_eq!(data(&restored), original);
        assert_eq!(data(&source), original);
        assert!(matches!(prepare_track_point_insert(&replacement, &hit, v), Err(StaleGeometry)));
        let mut protected = (*source).clone();
        protected.source = FileSource::Synced { path: "remote.plt".into() };
        assert!(matches!(prepare_track_point_insert(&protected, &hit, v), Err(ProtectedTrack)));
        let endpoint = projection.world_to_screen(project_world(p.lat,p.lon).unwrap());
        let hit = index.checked_hit_line(std::slice::from_ref(&source), projection, endpoint).unwrap();
        assert!(matches!(prepare_track_point_insert(&source,&hit,v), Err(NoEffect)));

        // No artificial connection across the gap between segments.
        let gap = projection.world_to_screen(project_world(p.lat, point(2).lon).unwrap());
        assert!(index.checked_hit_line(std::slice::from_ref(&source), projection, gap).is_none());
    }

    fn selection(keys: &[(usize,usize)]) -> Selection {
        let mut s = Selection::default();
        s.points.extend(keys.iter().map(|&(seg,p)| (42,seg,p)));
        // Unrelated track must not affect any command.
        s.points.insert((99,usize::MAX,usize::MAX));
        s
    }
    fn lens(t: &Track) -> Vec<usize> { t.segments.iter().map(|s| s.points.len()).collect() }
    fn data(t: &Track) -> Vec<u8> { serde_json::to_vec(&t.segments).unwrap() }
    fn err(t: &TrackTable, live: &Track, s: &Selection, cmd: TrackListEditCommand, expected: TrackListEditError) {
        let old = live.segments.identity();
        assert_eq!(prepare_tracklist_edit(t,live,s,cmd).unwrap_err(), expected);
        assert_eq!(old,live.segments.identity());
    }

    #[test]
    fn availability_matches_anchor_links_endpoints_and_line_policy() {
        use crate::tracklist::TrackListAction;
        let t = track(&[&[0,1,2], &[2,3], &[], &[4]]);
        let table = TrackTable::new(t.clone());
        let available = |keys: &[(usize,usize)]| {
            let view = TrackListSelection::from_selection(&table, &selection(keys));
            tracklist_edit_availability(&table, &t, &view)
        };
        assert_eq!(available(&[]), TrackListEditAvailability::default());
        assert!(available(&[(0,1)]).split);
        assert!(!available(&[(0,0)]).split);
        assert!(!available(&[(0,2)]).split);
        let boundary = available(&[(0,2),(1,0)]);
        assert!(boundary.join_links && boundary.stitch && boundary.delete_points);
        assert!(!boundary.break_links);
        let links = available(&[(0,0),(0,1)]);
        assert!(links.break_links && !links.join_links && !links.stitch);
        assert!(!available(&[(0,2),(1,0),(1,1)]).stitch);
        assert!(!available(&[(1,1),(3,0)]).join_links);
        assert_eq!(available(&[(0,1),(0,999)]), TrackListEditAvailability::default());
        let mut s = selection(&[]);
        let mut view = TrackListSelection::from_selection(&table, &s);
        // Split is anchored at the last click even when that row is toggled off.
        for _ in 0..2 {
            view.apply(&table, &mut s, TrackListAction::Click { row: 1, ctrl: true, shift: false }).unwrap();
        }
        let toggled = tracklist_edit_availability(&table, &t, &view);
        assert!(toggled.split && !toggled.delete_points);
        let mut live = t.as_ref().clone();
        live.props.poly_type = PolyType::Polygon;
        let view = TrackListSelection::from_selection(&table, &selection(&[(0,2),(1,0),(1,1)]));
        let polygon = tracklist_edit_availability(&table, &live, &view);
        assert!(polygon.delete_points && !polygon.join_links && !polygon.break_links);
        live.source = FileSource::Synced { path: "managed.plt".into() };
        assert_eq!(tracklist_edit_availability(&table, &live, &view), TrackListEditAvailability::default());
        live.source = t.source.clone();
        live.segments[0].points[0].lon += 0.1;
        assert_eq!(tracklist_edit_availability(&table, &live, &view), TrackListEditAvailability::default());
    }

    #[test]
    fn split_stitch_round_trip_preserves_all_original_fields() {
        let source = track(&[&[0,1,2,3,4], &[], &[9,10]]);
        let table = TrackTable::new(source.clone());
        let split = prepare_tracklist_edit(&table,&source,&selection(&[]),Split { anchor: (42,0,2).into() }).unwrap();
        assert_eq!(lens(&split.track), [3,3,0,2]);
        assert_eq!(split.track.cached_points, source.cached_points + 1);
        assert_eq!(serde_json::to_vec(&split.track.segments[0].points[2]).unwrap(),
                   serde_json::to_vec(&split.track.segments[1].points[0]).unwrap());
        let split = Arc::new(split.track);
        let table2 = TrackTable::new(split.clone());
        let stitched = prepare_tracklist_edit(&table2,&split,&selection(&[(1,0),(0,2)]),Stitch).unwrap();
        assert!(stitched.stitch.unwrap().deduplicated);
        assert_eq!(data(&stitched.track),data(&source));
        assert_eq!(stitched.track.cached_points, source.cached_points);
        assert_eq!(stitched.track.cached_distance_m, source.cached_distance_m);
        assert_eq!(stitched.track.id, source.id);
        assert_eq!(stitched.track.source, source.source);
        assert_eq!(stitched.track.props, source.props);
        assert_eq!(stitched.track.name, source.name);
        assert!(stitched.track.needs_simplification);
        assert_eq!(lens(&source), [5,0,2]);
    }

    #[test]
    fn stitch_keeps_distant_fixes_join_always_keeps_both() {
        for (next, dedup) in [(1,false),(0,true)] {
            let source = track(&[&[0], &[next,2]]);
            let table = TrackTable::new(source.clone());
            let s = selection(&[(0,0),(1,0)]);
            let stitched = prepare_tracklist_edit(&table,&source,&s,Stitch).unwrap();
            assert_eq!(stitched.stitch.unwrap().deduplicated,dedup);
            assert_eq!(lens(&stitched.track), [if dedup {2} else {3}]);
            let joined = prepare_tracklist_edit(&table,&source,&s,Join).unwrap();
            assert_eq!(lens(&joined.track), [3]);
            assert_eq!(joined.affected,1);
        }
    }

    #[test]
    fn stitch_threshold_is_strict_and_keeps_first_measurement() {
        let source = track(&[&[0], &[0]]);
        for distance in [1.49_f64, 1.51] {
            let mut s = source.as_ref().clone();
            s.segments[0].points[0].lat = 0.0;
            s.segments[1].points[0].lat = (distance / 6_371_000.0).to_degrees();
            s.segments[1].points[0].ele = Some(999.0);
            let r = domain::stitch_segments_at_points(&mut s.segments,(0,0),(1,0)).unwrap();
            assert_eq!(r.deduplicated,distance < 1.5);
            assert_eq!(s.segments[0].points[0].ele,Some(0.125));
            assert!((r.distance_m - distance).abs() < 1e-8);
            assert_eq!(lens(&s),[if distance < 1.5 {1} else {2}]);
        }
    }

    #[test]
    fn break_keeps_points_delete_modes_differ_and_recompute_stats() {
        let t = track(&[&[0,1,2,3,4]]);
        let table = TrackTable::new(t.clone());
        let s = selection(&[(0,1),(0,2)]);
        let broken = prepare_tracklist_edit(&table,&t,&s,Break).unwrap();
        assert_eq!(lens(&broken.track),[2,3]);
        assert_eq!(broken.affected,1);
        assert_eq!(broken.track.cached_points,5);
        let delete = prepare_tracklist_edit(&table,&t,&s,Delete { leave_gap:false }).unwrap();
        let gap = prepare_tracklist_edit(&table,&t,&s,Delete { leave_gap:true }).unwrap();
        assert_eq!(lens(&delete.track),[3]);
        assert_eq!(lens(&gap.track),[1,2]);
        assert_eq!(gap.affected,2);
        assert_eq!(gap.track.cached_points,3);
        assert!(gap.track.cached_distance_m < delete.track.cached_distance_m);
        assert_eq!(lens(&t),[5]);
        assert_eq!(s.points.len(),3);
    }

    #[test]
    fn invalid_endpoints_empty_sections_and_no_effects_are_rejected() {
        let t = track(&[&[0,1,2], &[], &[3,4]]);
        let table = TrackTable::new(t.clone());
        let s = selection(&[(0,2),(2,0)]);
        err(&table,&t,&s,Stitch,InvalidStitch(SegmentStitchError::NotAdjacent));
        err(&table,&t,&s,Join,NoEffect);
        err(&table,&t,&s,Break,NoEffect);
        err(&table,&t,&s,Split { anchor:(42,0,2).into() },NoEffect);
        err(&table,&t,&s,Split { anchor:(99,0,1).into() },InvalidSelection);
        err(&table,&t,&selection(&[]),Delete { leave_gap:false },NoEffect);
        err(&table,&t,&selection(&[(0,1),(0,999)]),Delete { leave_gap:true },InvalidSelection);
        let mut empty = t.segments.to_vec();
        assert_eq!(domain::stitch_segments_at_points(&mut empty,(0,2),(1,0)),Err(SegmentStitchError::MissingSegment));
        assert_eq!(empty.len(),3);
        let adjacent = track(&[&[0,1], &[2,3]]);
        let adj_table = TrackTable::new(adjacent.clone());
        err(&adj_table,&adjacent,&selection(&[(0,0),(1,0)]),Stitch,
            InvalidStitch(SegmentStitchError::NotLastPoint));
        err(&adj_table,&adjacent,&selection(&[(0,1),(1,1)]),Stitch,
            InvalidStitch(SegmentStitchError::NotFirstPoint));
    }

    #[test]
    fn guards_use_live_geometry_source_and_type_not_old_snapshot() {
        let t = track(&[&[0,1,2]]);
        let table = TrackTable::new(t.clone());
        let s = selection(&[(0,0),(0,1)]);
        let mut live = t.as_ref().clone();
        live.source = FileSource::Synced { path: "managed.plt".into() };
        err(&table,&live,&s,Break,ProtectedTrack);
        live.source = t.source.clone();
        live.area = Some(AreaKind::Polygon);
        err(&table,&live,&s,Break,ProtectedTrack);
        live.area = None;
        live.props.poly_type = PolyType::Polygon;
        err(&table,&live,&s,Break,RequiresLine);
        err(&table,&live,&s,Join,RequiresLine);
        assert!(prepare_tracklist_edit(&table,&live,&s,Delete { leave_gap:false }).is_ok());
        live.segments[0].points[0].lon += 0.5;
        err(&table,&live,&s,Delete { leave_gap:false },StaleGeometry);
        assert_eq!(lens(&t),[3]);
    }

    #[test]
    fn metadata_only_change_preserved_and_all_points_can_be_removed() {
        let t = track(&[&[], &[0], &[]]);
        let table = TrackTable::new(t.clone());
        let mut live = t.as_ref().clone();
        live.name = "renamed".into();
        live.visible = false;
        let result = prepare_tracklist_edit(&table,&live,&selection(&[(1,0)]),Delete { leave_gap:true }).unwrap();
        assert!(result.track.segments.is_empty());
        assert_eq!(result.track.cached_points,0);
        assert_eq!(result.track.cached_distance_m,0.0);
        assert_eq!(result.track.name,"renamed");
        assert!(!result.track.visible);
        assert_eq!(lens(&t),[0,1,0]);
    }
}
