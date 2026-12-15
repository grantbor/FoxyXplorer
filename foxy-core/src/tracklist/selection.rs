//! Selection rules for a source TrackTable, independent of the GUI.
use super::TrackTable;
use crate::{map::hit::VertexRef, selection::Selection};
use std::collections::HashSet;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TrackListAction {
    Click { row: usize, ctrl: bool, shift: bool },
    Step { up: bool, extend: bool },
    SelectAll,
    ClearAll,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TrackListUpdate {
    pub reveal_row: Option<usize>,
}

/// Derived view of Selection::points for exactly one validated table revision.
/// The application Selection remains authoritative. Never restore this view
/// into it on open/close; reconcile after external selection changes.
/// Anchor is a source row (not a visible-widget index), independent of whether
/// that row is selected. Cached pair counts are updated only on changes.
#[derive(Debug, Default)]
pub struct TrackListSelection {
    rows: HashSet<usize>,
    // Changes only when the derived row set is mutated, not on anchor moves.
    rows_revision: u64,
    has_invalid_keys: bool,
    anchor: Option<usize>,
    links: usize,
    joins: usize,
}

impl TrackListSelection {
    pub fn from_selection(table: &TrackTable, selection: &Selection) -> Self {
        let mut result = Self::default();
        result.reconcile(table, selection);
        result
    }

    pub fn contains(&self, row: usize) -> bool { self.rows.contains(&row) }
    pub fn len(&self) -> usize { self.rows.len() }
    /// Original table rows for a read-only display snapshot; Selection is authoritative.
    pub fn selected_rows(&self) -> impl Iterator<Item=usize> + '_ { self.rows.iter().copied() }
    pub fn rows_revision(&self) -> u64 { self.rows_revision }
    pub fn is_empty(&self) -> bool { self.rows.is_empty() }
    pub fn anchor(&self) -> Option<usize> { self.anchor }
    pub fn selected_links(&self) -> usize { self.links }
    pub fn selected_joins(&self) -> usize { self.joins }
    pub fn has_invalid_keys(&self) -> bool { self.has_invalid_keys }

    pub fn reset_anchor(&mut self) -> bool { self.anchor.take().is_some() }

    /// Reconcile only on actual external changes, never during scrolling or
    /// formatting a row. A changed external selection starts at its first row.
    pub fn reconcile(&mut self, table: &TrackTable, selection: &Selection) -> bool {
        let mut next = HashSet::new();
        self.has_invalid_keys = false;
        let id = table.source_track().id;
        for &key in &selection.points {
            if key.0 != id { continue; }
            if let Some(row) = table.row_index(VertexRef::from(key)) { next.insert(row); }
            else { self.has_invalid_keys = true; }
        }
        if next == self.rows { return false; }
        self.rows = next;
        self.rows_revision = self.rows_revision.wrapping_add(1);
        self.anchor = self.rows.iter().min().copied();
        self.links = 0;
        self.joins = 0;
        for &row in &self.rows {
            if let Some(next) = row.checked_add(1).filter(|r| self.rows.contains(r)) {
                let (links, joins) = Self::pair(table, row, next);
                self.links += links;
                self.joins += joins;
            }
        }
        true
    }

    /// Only for a proven coordinate-only edit: source indices did not change.
    /// A drag is not a last-click event; keep the existing anchor as in Iced.
    pub fn reconcile_coordinates(&mut self, table: &TrackTable, selection: &Selection) {
        let anchor = self.anchor;
        self.reconcile(table, selection);
        self.anchor = anchor.filter(|&row| row < table.len());
    }

    // Consecutive display rows can straddle empty sections. Only actual
    // consecutive source sections are joinable, never across an empty one.
    fn pair(table: &TrackTable, left: usize, right: usize) -> (usize, usize) {
        let (Some(a), Some(b)) = (table.vertex_at(left), table.vertex_at(right)) else { return (0,0); };
        if a.segment == b.segment { (1,0) }
        else if a.segment.checked_add(1) == Some(b.segment) { (0,1) }
        else { (0,0) }
    }

    fn set(&mut self, table: &TrackTable, selection: &mut Selection, row: usize, selected: bool) {
        let Some(vertex) = table.vertex_at(row) else { return; };
        let key = vertex.into();
        let changed = if selected {
            selection.points.insert(key);
            self.rows.insert(row)
        } else {
            selection.points.remove(&key);
            self.rows.remove(&row)
        };
        if !changed { return; }
        self.rows_revision = self.rows_revision.wrapping_add(1);
        let mut links = 0;
        let mut joins = 0;
        if let Some(left) = row.checked_sub(1).filter(|r| self.rows.contains(r)) {
            let (l,j) = Self::pair(table, left, row);
            links += l; joins += j;
        }
        if let Some(right) = row.checked_add(1).filter(|r| self.rows.contains(r)) {
            let (l,j) = Self::pair(table, row, right);
            links += l; joins += j;
        }
        if selected { self.links += links; self.joins += joins; }
        else { self.links -= links; self.joins -= joins; }
    }

    fn clear_track(&mut self, table: &TrackTable, selection: &mut Selection) {
        if !self.rows.is_empty() { self.rows_revision = self.rows_revision.wrapping_add(1); }
        // The reconciled view contains all valid keys for this track. Remove
        // only those keys, so a plain arrow after a very large Ctrl+A does
        // not scan the large retained capacity of the global HashSet.
        if self.has_invalid_keys {
            let id = table.source_track().id;
            selection.points.retain(|&(track, _, _)| track != id);
            self.rows = HashSet::new();
        } else {
            for row in std::mem::take(&mut self.rows) {
                if let Some(vertex) = table.vertex_at(row) { selection.points.remove(&vertex.into()); }
            }
        }
        self.has_invalid_keys = false;
        self.links = 0;
        self.joins = 0;
    }

    /// Replace this track's selected points with the shared Outside grid
    /// result. As in Iced, preserve the last-click anchor, other objects,
    /// the scroll position and all geometry/history. The caller validates
    /// the live table and reconciles its projection before invoking this.
    pub fn select_outside_grid(&mut self, table: &TrackTable, selection: &mut Selection,
        grid: Option<&grid::Grid>, declination: f64) {
        self.clear_track(table, selection);
        for vertex in table.outside_grid_vertices(grid, declination) {
            if let Some(row) = table.row_index(vertex) {
                self.set(table, selection, row, true);
            }
        }
        if !self.is_empty() { selection.tracks.insert(table.source_track().id); }
    }

    /// A map click targets only the open table's source, never the displayed
    /// line/LOD. Map modifiers follow Iced (Ctrl before Shift, advancing the
    /// anchor); unrelated track points and objects are preserved like table
    /// commands. An unmodified miss clears this track's points and anchor.
    pub fn map_click(&mut self, table: &TrackTable, selection: &mut Selection,
        row: Option<usize>, ctrl: bool, shift: bool) -> Option<TrackListUpdate> {
        let Some(row) = row else {
            if !ctrl && !shift {
                self.clear_track(table, selection);
                self.anchor = None;
            }
            return Some(TrackListUpdate { reveal_row: None });
        };
        table.vertex_at(row)?;
        if ctrl {
            self.set(table, selection, row, !self.contains(row));
        } else if let Some(start) = self.anchor.filter(|&start| shift && start < table.len()) {
            for i in start.min(row)..=start.max(row) { self.set(table, selection, i, true); }
        } else {
            self.clear_track(table, selection);
            self.set(table, selection, row, true);
        }
        self.anchor = Some(row);
        if !self.is_empty() { selection.tracks.insert(table.source_track().id); }
        Some(TrackListUpdate { reveal_row: Some(row) })
    }

    /// Apply one completed source-vertex rectangle. The caller must query
    /// the live geometry synchronously, with the table's track as sole scope.
    /// Replace/add/subtract affect only this track. Like Iced, a rectangle
    /// does not advance the last-click anchor; reveal the first hit in source
    /// order for addition/replacement, never for subtraction.
    pub fn map_marquee(&mut self, table: &TrackTable, selection: &mut Selection,
        vertices: &[VertexRef], append: bool, subtract: bool) -> Option<TrackListUpdate> {
        // Validate ALL references before clearing or mutating either set.
        // In-range indices alone are not a geometry revision check; that is
        // the controller's responsibility. No per-hit row array is needed.
        let mut first: Option<usize> = None;
        for &vertex in vertices {
            let row = table.row_index(vertex)?;
            first = Some(first.map_or(row, |previous| previous.min(row)));
        }
        if !append && !subtract { self.clear_track(table, selection); }
        for &vertex in vertices {
            let row = table.row_index(vertex).expect("validated source row");
            self.set(table, selection, row, !subtract);
        }
        if !self.is_empty() { selection.tracks.insert(table.source_track().id); }
        Some(TrackListUpdate { reveal_row: if subtract { None } else { first } })
    }

    /// The caller validates table identity/current geometry, and reconciles
    /// after external mutations. No geometry, history or source files change.
    /// A valid click/step/all affects only this track's points; ClearAll is
    /// intentionally the Iced global Ctrl+D command.
    pub fn apply(&mut self, table: &TrackTable, selection: &mut Selection,
        action: TrackListAction) -> Option<TrackListUpdate> {
        let mut reveal_row = None;
        match action {
            TrackListAction::Click { row, ctrl, shift } => {
                table.vertex_at(row)?;
                if shift {
                    let start = self.anchor.unwrap_or(row);
                    for i in start.min(row)..=start.max(row) { self.set(table, selection, i, true); }
                } else if ctrl {
                    self.set(table, selection, row, !self.contains(row));
                    self.anchor = Some(row);
                } else {
                    self.clear_track(table, selection);
                    self.set(table, selection, row, true);
                    self.anchor = Some(row);
                }
            }
            TrackListAction::Step { up, extend } => {
                let last = table.len().checked_sub(1)?;
                let row = match self.anchor {
                    None => 0,
                    Some(row) if up => row.saturating_sub(1),
                    Some(row) => row.saturating_add(1).min(last),
                };
                if !extend { self.clear_track(table, selection); }
                self.set(table, selection, row, true);
                self.anchor = Some(row);
                reveal_row = Some(row);
            }
            TrackListAction::SelectAll => {
                if self.has_invalid_keys { self.clear_track(table, selection); }
                if self.len() != table.len() {
                    for row in 0..table.len() { self.set(table, selection, row, true); }
                }
            }
            TrackListAction::ClearAll => {
                *selection = Selection::default();
                let revision = self.rows_revision.wrapping_add(1);
                *self = Self::default();
                self.rows_revision = revision;
            }
        }
        if !self.is_empty() { selection.tracks.insert(table.source_track().id); }
        Some(TrackListUpdate { reveal_row })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::domain::{FileSource, Track, TrackPoint, TrackSegment, recompute_track_stats};
    use std::sync::Arc;

    fn table(lengths: &[usize]) -> TrackTable {
        let mut t = Track { id: 42, name: "test".into(), color: [0;3], visible: true,
            segments: lengths.iter().map(|&len| TrackSegment { points: (0..len).map(|p|
                TrackPoint { lat: 55.0, lon: 82.0 + p as f64 * 0.000001, ele: None,
                    time: None, speed_m_s: None, hdop: None }).collect() }).collect(),
            source: FileSource::New, props: Default::default(), area: None,
            needs_simplification: false, cached_points: 0, cached_distance_m: 0.0 };
        recompute_track_stats(&mut t);
        TrackTable::new(Arc::new(t))
    }

    fn click(row: usize, ctrl: bool, shift: bool) -> TrackListAction {
        TrackListAction::Click { row, ctrl, shift }
    }

    fn verify(view: &TrackListSelection, table: &TrackTable, selection: &Selection, expected: &[usize]) {
        let rows: HashSet<_> = expected.iter().copied().collect();
        assert_eq!(view.rows, rows);
        let keys: HashSet<(u64,usize,usize)> = expected.iter().map(|&r| table.vertex_at(r).unwrap().into()).collect();
        assert_eq!(selection.points.iter().filter(|key| key.0 == 42).copied().collect::<HashSet<_>>(), keys);
        let full = TrackListSelection::from_selection(table, selection);
        assert_eq!(view.selected_links(), full.selected_links());
        assert_eq!(view.selected_joins(), full.selected_joins());
    }

    #[test]
    fn map_click_preserves_other_tracks_and_advances_source_anchor() {
        let table = table(&[3,0,3]);
        let mut selection = Selection::default();
        selection.points.insert((99,0,0));
        selection.waypoints.insert(7);
        let mut view = TrackListSelection::from_selection(&table,&selection);
        assert_eq!(view.map_click(&table,&mut selection,Some(1),false,false).unwrap().reveal_row,Some(1));
        verify(&view,&table,&selection,&[1]);
        view.map_click(&table,&mut selection,Some(4),false,true).unwrap();
        verify(&view,&table,&selection,&[1,2,3,4]);
        assert_eq!(view.anchor(),Some(4));
        view.map_click(&table,&mut selection,Some(4),true,true).unwrap();
        verify(&view,&table,&selection,&[1,2,3]);
        assert_eq!(view.anchor(),Some(4));
        assert!(view.map_click(&table,&mut selection,Some(6),false,false).is_none());
        verify(&view,&table,&selection,&[1,2,3]);
        view.map_click(&table,&mut selection,None,true,false).unwrap();
        verify(&view,&table,&selection,&[1,2,3]);
        view.map_click(&table,&mut selection,None,false,false).unwrap();
        verify(&view,&table,&selection,&[]);
        assert_eq!(view.anchor(),None);
        assert!(selection.points.contains(&(99,0,0)));
        assert!(selection.waypoints.contains(&7));
        assert!(selection.tracks.contains(&42));
    }

    #[test]
    fn map_marquee_replaces_adds_and_subtracts_with_source_order_and_anchor() {
        let table = table(&[3,0,3]);
        let mut selection = Selection::default();
        selection.points.insert((99,0,0));
        selection.tracks.insert(99);
        selection.waypoints.insert(7);
        let mut view = TrackListSelection::from_selection(&table,&selection);
        view.map_click(&table,&mut selection,Some(5),false,false).unwrap();
        let vertices = |rows: &[usize]| rows.iter().map(|&r| table.vertex_at(r).unwrap()).collect::<Vec<_>>();
        // Reversed query order, duplicate reference, and an empty segment.
        let first = vertices(&[4,3,2,1,1]);
        assert_eq!(view.map_marquee(&table,&mut selection,&first,false,false).unwrap().reveal_row,Some(1));
        verify(&view,&table,&selection,&[1,2,3,4]);
        assert_eq!(view.anchor(),Some(5));
        let add = vertices(&[4,5]);
        view.map_marquee(&table,&mut selection,&add,true,false).unwrap();
        verify(&view,&table,&selection,&[1,2,3,4,5]);
        let revision = view.rows_revision();
        view.map_marquee(&table,&mut selection,&add,true,false).unwrap();
        assert_eq!(view.rows_revision(),revision);
        let remove = vertices(&[2,4,0]);
        assert_eq!(view.map_marquee(&table,&mut selection,&remove,true,true).unwrap().reveal_row,None);
        verify(&view,&table,&selection,&[1,3,5]);
        view.map_marquee(&table,&mut selection,&remove,false,true).unwrap();
        verify(&view,&table,&selection,&[1,3,5]);
        assert_eq!(view.anchor(),Some(5));
        for (append, subtract) in [(true,false),(false,true),(true,true)] {
            assert_eq!(view.map_marquee(&table,&mut selection,&[],append,subtract).unwrap().reveal_row,None);
            verify(&view,&table,&selection,&[1,3,5]);
        }
        view.map_marquee(&table,&mut selection,&[],false,false).unwrap();
        verify(&view,&table,&selection,&[]);
        assert_eq!(view.anchor(),Some(5));
        assert!(selection.points.contains(&(99,0,0)));
        assert!(selection.tracks.contains(&99) && selection.tracks.contains(&42));
        assert!(selection.waypoints.contains(&7));
    }

    #[test]
    fn indexed_marquee_applies_coincident_original_vertices_only_to_table_track() {
        use crate::map::{hit::TrackLineIndex, spatial::QueryRect, xyz::{Camera, Viewport, project_world}};
        let table = table(&[3,0,3]);
        let mut other = table.source_track().clone();
        Arc::make_mut(&mut other).id = 99;
        let tracks = [other, table.source_track().clone()];
        let projection = Camera::from_lat_lon(55.0,82.000001,21.0).unwrap()
            .projection(Viewport::new(800.0,600.0,1.25).unwrap());
        let point = table.vertex_at(1).unwrap().resolve(table.source_track()).unwrap();
        let screen = projection.world_to_screen(project_world(point.lat,point.lon).unwrap());
        let rect = QueryRect::around(screen,0.0);
        let mut index = TrackLineIndex::default();
        let scope = HashSet::from([42]);
        let hits = index.vertices_in_rect(&tracks,&scope,projection,rect);
        let mut selection = Selection::default();
        selection.points.insert((99,0,1));
        let mut view = TrackListSelection::from_selection(&table,&selection);
        assert_eq!(hits.vertices.len(),2);
        assert_eq!(view.map_marquee(&table,&mut selection,&hits.vertices,false,false).unwrap().reveal_row,Some(1));
        verify(&view,&table,&selection,&[1,4]);
        assert_eq!(view.anchor(),None);
        let hits = index.vertices_in_rect(&tracks,&scope,projection,rect);
        assert_eq!(hits.stats.projected_vertices,0);
        view.map_marquee(&table,&mut selection,&hits.vertices,false,true).unwrap();
        verify(&view,&table,&selection,&[]);
        assert!(selection.points.contains(&(99,0,1)));
    }

    #[test]
    fn map_marquee_rejects_invalid_batch_before_any_mutation() {
        let table = table(&[3,0,3]);
        let mut selection = Selection::default();
        let mut view = TrackListSelection::from_selection(&table,&selection);
        view.map_click(&table,&mut selection,Some(1),false,false).unwrap();
        let revision = view.rows_revision();
        for invalid in [(99,0,0),(42,1,0),(42,2,3),(42,usize::MAX,0)] {
            let refs = [table.vertex_at(2).unwrap(), VertexRef::from(invalid)];
            for (append,subtract) in [(false,false),(true,false),(false,true)] {
                assert!(view.map_marquee(&table,&mut selection,&refs,append,subtract).is_none());
                verify(&view,&table,&selection,&[1]);
                assert_eq!(view.rows_revision(),revision);
                assert_eq!(view.anchor(),Some(1));
            }
        }
    }

    #[test]
    fn row_revision_does_not_change_on_repeated_select_all_or_anchor_reset() {
        let table = table(&[3,0,2]);
        let mut selection = Selection::default();
        let mut view = TrackListSelection::from_selection(&table,&selection);
        view.apply(&table,&mut selection,click(1,false,false)).unwrap();
        view.apply(&table,&mut selection,TrackListAction::SelectAll).unwrap();
        let all_revision = view.rows_revision();
        view.apply(&table,&mut selection,TrackListAction::SelectAll).unwrap();
        view.reset_anchor();
        assert_eq!(view.rows_revision(),all_revision);
        assert_eq!(view.selected_rows().count(),5);
        view.apply(&table,&mut selection,TrackListAction::ClearAll).unwrap();
        view.apply(&table,&mut selection,TrackListAction::SelectAll).unwrap();
        assert_ne!(view.rows_revision(),all_revision);
    }

    #[test]
    fn outside_grid_uses_nearest_node_original_points_and_replaces_only_current_track() {
        let origin = grid::Node { name: "origin".into(), lat: 55.0, lon: 82.0 };
        let other = grid::Node { name: "other".into(), lat: 55.1, lon: 82.0 };
        let fixture = table(&[3, 0, 2]);
        let mut source = fixture.source_track().clone();
        let points = [(0, 0, &origin, 0.0), (0, 1, &origin, 499.99),
            (0, 2, &origin, 500.01), (2, 0, &origin, 900.0), (2, 1, &other, 20.0)];
        for (segment, index, node, distance) in points {
            let (lat, lon) = grid::locate_observer(node, 90.0, distance, 0.0);
            let point = &mut Arc::make_mut(&mut source).segments[segment].points[index];
            point.lat = lat;
            point.lon = lon;
        }
        let table = TrackTable::new(source.clone());
        let grid = grid::Grid { nodes: vec![origin, other] };
        let expected = vec![VertexRef { track_id: 42, segment: 0, point: 2 },
            VertexRef { track_id: 42, segment: 2, point: 0 }];
        assert_eq!(table.outside_grid_vertices(Some(&grid), 12.0).collect::<Vec<_>>(), expected);
        assert_eq!(table.outside_grid_vertices(Some(&grid), -20.0).collect::<Vec<_>>(), expected);
        assert_eq!(table.outside_grid_vertices(None, 0.0).count(), 0);
        assert_eq!(table.outside_grid_vertices(Some(&grid::Grid { nodes: vec![] }), 0.0).count(), 0);

        let mut selection = Selection::default();
        selection.points.insert((7, 0, 0));
        selection.tracks.insert(7);
        selection.waypoints.insert(9);
        let mut view = TrackListSelection::from_selection(&table, &selection);
        view.apply(&table, &mut selection, click(1, false, false)).unwrap();
        view.select_outside_grid(&table, &mut selection, Some(&grid), 12.0);
        verify(&view, &table, &selection, &[2, 3]);
        assert_eq!(view.anchor(), Some(1)); // Iced retains last-click anchor
        assert_eq!((view.selected_links(), view.selected_joins()), (0, 0)); // empty intervening segment
        assert!(selection.points.contains(&(7, 0, 0)));
        assert_eq!(selection.tracks, HashSet::from([7, 42]));
        assert_eq!(selection.waypoints, HashSet::from([9]));
        view.select_outside_grid(&table, &mut selection, None, 0.0);
        verify(&view, &table, &selection, &[]);
        assert_eq!(view.anchor(), Some(1));
        assert!(selection.points.contains(&(7, 0, 0)));
        assert!(table.matches_geometry(&source));
    }

    #[test]
    fn click_replaces_only_this_tracks_points_and_ctrl_toggles_anchor() {
        let table = table(&[3,2]);
        let mut selection = Selection::default();
        selection.points.extend([(42,0,0),(7,0,1)]);
        selection.tracks.insert(7);
        selection.waypoints.insert(9);
        let mut view = TrackListSelection::from_selection(&table, &selection);
        view.apply(&table, &mut selection, click(2,false,false)).unwrap();
        verify(&view,&table,&selection,&[2]);
        assert_eq!(view.anchor(),Some(2));
        view.apply(&table, &mut selection, click(0,true,false)).unwrap();
        verify(&view,&table,&selection,&[0,2]);
        view.apply(&table, &mut selection, click(0,true,false)).unwrap();
        verify(&view,&table,&selection,&[2]);
        assert_eq!(view.anchor(),Some(0)); // anchor may be unselected
        assert!(selection.points.contains(&(7,0,1)));
        assert_eq!(selection.tracks,HashSet::from([7,42]));
        assert_eq!(selection.waypoints,HashSet::from([9]));
    }

    #[test]
    fn shift_range_is_additive_in_both_directions_and_wins_over_ctrl() {
        let table = table(&[2,0,2,1,2]);
        let mut selection = Selection::default();
        let mut view = TrackListSelection::default();
        view.apply(&table,&mut selection,click(0,false,false)).unwrap();
        view.apply(&table,&mut selection,click(4,true,false)).unwrap();
        view.apply(&table,&mut selection,click(2,true,true)).unwrap();
        verify(&view,&table,&selection,&[0,2,3,4]);
        assert_eq!(view.anchor(),Some(4));
        view.apply(&table,&mut selection,click(6,false,true)).unwrap();
        verify(&view,&table,&selection,&[0,2,3,4,5,6]);
        assert_eq!(view.anchor(),Some(4));
        assert_eq!((view.selected_links(),view.selected_joins()),(2,2));
    }

    #[test]
    fn shift_without_anchor_adds_only_clicked_row_and_arrows_start_at_first() {
        let table = table(&[2,0,2]);
        let mut selection = Selection::default();
        let mut view = TrackListSelection::default();
        view.apply(&table,&mut selection,click(3,false,true)).unwrap();
        verify(&view,&table,&selection,&[3]);
        assert_eq!(view.anchor(),None);
        let step = |up,extend| TrackListAction::Step { up, extend };
        assert_eq!(view.apply(&table,&mut selection,step(false,false)).unwrap().reveal_row,Some(0));
        verify(&view,&table,&selection,&[0]);
        assert_eq!(view.apply(&table,&mut selection,step(true,false)).unwrap().reveal_row,Some(0));
        for expected in [1,2,3,3] {
            assert_eq!(view.apply(&table,&mut selection,step(false,true)).unwrap().reveal_row,Some(expected));
        }
        verify(&view,&table,&selection,&[0,1,2,3]);
        assert_eq!(view.apply(&table,&mut selection,step(true,true)).unwrap().reveal_row,Some(2));
        verify(&view,&table,&selection,&[0,1,2,3]);
        assert_eq!(view.apply(&table,&mut selection,step(true,false)).unwrap().reveal_row,Some(1));
        verify(&view,&table,&selection,&[1]);
    }

    #[test]
    fn incremental_links_and_joins_do_not_bridge_empty_segments() {
        let table = table(&[2,0,2,1,2]);
        let mut selection = Selection::default();
        let mut view = TrackListSelection::default();
        view.apply(&table,&mut selection,TrackListAction::SelectAll).unwrap();
        verify(&view,&table,&selection,&[0,1,2,3,4,5,6]);
        assert_eq!((view.selected_links(),view.selected_joins()),(3,2));
        view.apply(&table,&mut selection,click(4,true,false)).unwrap();
        assert_eq!((view.selected_links(),view.selected_joins()),(3,0));
        view.apply(&table,&mut selection,click(1,true,false)).unwrap();
        assert_eq!((view.selected_links(),view.selected_joins()),(2,0));
        view.apply(&table,&mut selection,click(4,true,false)).unwrap();
        verify(&view,&table,&selection,&[0,2,3,4,5,6]);
        assert_eq!((view.selected_links(),view.selected_joins()),(2,2));
    }

    #[test]
    fn select_all_is_local_and_clear_all_is_global() {
        let table = table(&[3,1]);
        let mut selection = Selection::default();
        selection.points.insert((7,0,1));
        selection.tracks.insert(7);
        selection.waypoints.insert(9);
        let mut view = TrackListSelection::from_selection(&table,&selection);
        view.apply(&table,&mut selection,click(2,false,false)).unwrap();
        for _ in 0..2 { view.apply(&table,&mut selection,TrackListAction::SelectAll).unwrap(); }
        verify(&view,&table,&selection,&[0,1,2,3]);
        assert_eq!(view.anchor(),Some(2));
        assert!(selection.points.contains(&(7,0,1)));
        assert_eq!(selection.tracks,HashSet::from([7,42]));
        view.apply(&table,&mut selection,TrackListAction::ClearAll).unwrap();
        assert!(selection.tracks.is_empty() && selection.waypoints.is_empty() && selection.points.is_empty());
        assert!(view.is_empty() && view.anchor().is_none());
        assert_eq!((view.selected_links(),view.selected_joins()),(0,0));
    }

    #[test]
    fn opening_and_external_reconciliation_validate_original_indices() {
        let table = table(&[0,3,0,1]);
        let mut selection = Selection::default();
        selection.points.extend([(42,1,2),(42,3,0),(42,0,0),(7,0,0)]);
        let mut view = TrackListSelection::from_selection(&table,&selection);
        assert_eq!(view.anchor(),Some(2));
        assert_eq!(view.len(),2);
        assert!(!view.reconcile(&table,&selection));
        assert!(selection.points.contains(&(42,0,0))); // presentation never mutates
        view.apply(&table,&mut selection,click(0,false,false)).unwrap();
        verify(&view,&table,&selection,&[0]);
        selection.points.clear();
        assert!(view.reconcile(&table,&selection));
        assert!(view.anchor().is_none());
        assert_eq!((view.selected_links(),view.selected_joins()),(0,0));
    }

    #[test]
    fn empty_table_and_invalid_row_are_safe() {
        let table = table(&[0,0]);
        let mut selection = Selection::default();
        selection.points.insert((7,0,1));
        let mut view = TrackListSelection::from_selection(&table,&selection);
        assert!(view.apply(&table,&mut selection,click(0,false,false)).is_none());
        assert!(view.apply(&table,&mut selection,TrackListAction::Step { up:false, extend:false }).is_none());
        view.apply(&table,&mut selection,TrackListAction::SelectAll).unwrap();
        assert!(view.is_empty() && selection.tracks.is_empty());
        assert_eq!(selection.points,HashSet::from([(7,0,1)]));
    }

    #[test]
    fn large_selection_then_single_row_does_not_change_table_or_other_tracks() {
        let table = table(&[50_000,0,50_001]);
        let mut selection = Selection::default();
        selection.points.insert((7,0,1));
        let mut view = TrackListSelection::default();
        view.apply(&table,&mut selection,click(0,false,false)).unwrap();
        view.apply(&table,&mut selection,click(100_000,false,true)).unwrap();
        assert_eq!(view.len(),100_001);
        assert_eq!((view.selected_links(),view.selected_joins()),(99_999,0));
        view.apply(&table,&mut selection,click(50_000,false,false)).unwrap();
        verify(&view,&table,&selection,&[50_000]);
        assert_eq!(selection.points,HashSet::from([(7,0,1),(42,2,0)]));
        assert_eq!(table.len(),100_001);
        assert_eq!(table.row(50_000).unwrap().lon,82.0);
    }
}
