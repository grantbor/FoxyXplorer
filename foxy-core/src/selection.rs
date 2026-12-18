//! GUI-independent object and vertex selection.
use std::collections::HashSet;
use std::sync::Arc;
use crate::domain;

#[derive(Default)]
pub struct Selection {
    pub tracks: HashSet<u64>,
    pub waypoints: HashSet<u64>,
    pub points: HashSet<(u64, usize, usize)>,
}

impl Selection {
    /// A restored history state can remove objects and change vertex indices.
    pub fn prune_after_history_restore(&mut self, tracks: &[Arc<domain::Track>], waypoints: &[Arc<domain::Waypoint>]) {
        let track_ids: HashSet<u64> = tracks.iter().map(|track| track.id).collect();
        let waypoint_ids: HashSet<u64> = waypoints.iter().map(|waypoint| waypoint.id).collect();
        self.tracks.retain(|id| track_ids.contains(id));
        self.waypoints.retain(|id| waypoint_ids.contains(id));
        // An in-range vertex index can now designate a different vertex.
        self.points.clear();
    }
}

/// A plain click in either object list replaces the object selection, without
/// changing visibility or the camera. Preserve vertex selection as in Iced.
/// Validate the stable ID first so stale UI events cannot clear the selection.
pub fn select_sidebar_object(
    selection: &mut Selection, tracks: &[Arc<domain::Track>],
    waypoints: &[Arc<domain::Waypoint>], is_waypoint: bool, id: u64,
) -> bool {
    let exists = if is_waypoint { waypoints.iter().any(|w| w.id == id) }
        else { tracks.iter().any(|t| t.id == id) };
    if !exists { return false; }
    selection.tracks.clear();
    selection.waypoints.clear();
    if is_waypoint { selection.waypoints.insert(id); }
    else { selection.tracks.insert(id); }
    true
}

/// Extend the selection by a range of matching sidebar rows, including rows
/// outside the virtualized viewport. A missing/filtered-out anchor starts a
/// new range at the clicked row; a stale target does not select anything.
fn select_sidebar_range<'a>(
    items: impl Iterator<Item = (u64, &'a str)>,
    query: &str,
    anchor: Option<u64>,
    target: u64,
    selected: &mut HashSet<u64>,
) {
    let query = crate::search_text::NameQuery::new(query);
    let rows: Vec<u64> = items
        .filter(|(_, name)| query.matches(name))
        .map(|(id, _)| id)
        .collect();
    extend_sidebar_range(&rows, anchor, target, selected);
}

/// Range selection follows the visible order, excluding folder headers.
pub fn extend_sidebar_range(rows: &[u64], anchor: Option<u64>, target: u64,
    selected: &mut HashSet<u64>) -> bool {
    let Some(end) = rows.iter().position(|&id| id == target) else { return false; };
    let start = anchor.and_then(|a| rows.iter().position(|&id| id == a)).unwrap_or(end);
    selected.extend(rows[start.min(end)..=start.max(end)].iter().copied());
    true
}

/// Interpret a sidebar click identically in all GUI adapters. Shift takes
/// precedence over Control and adds the filtered range; Control toggles one
/// ID without clearing the other list. Only a plain click replaces both sets.
/// The adapter owns the last-click anchor separately for each list.
pub fn select_sidebar_click(
    selection: &mut Selection, tracks: &[Arc<domain::Track>],
    waypoints: &[Arc<domain::Waypoint>], is_waypoint: bool, id: u64,
    query: &str, anchor: Option<u64>, ctrl: bool, shift: bool,
) -> bool {
    let exists = if is_waypoint { waypoints.iter().any(|w| w.id == id) }
        else { tracks.iter().any(|t| t.id == id) };
    if !exists { return false; }
    if shift {
        if is_waypoint {
            select_sidebar_range(waypoints.iter().map(|w| (w.id, w.name.as_str())),
                query, anchor, id, &mut selection.waypoints);
        } else {
            select_sidebar_range(tracks.iter().map(|t| (t.id, t.name.as_str())),
                query, anchor, id, &mut selection.tracks);
        }
    } else if ctrl {
        let selected = if is_waypoint { &mut selection.waypoints } else { &mut selection.tracks };
        if !selected.remove(&id) { selected.insert(id); }
    } else {
        return select_sidebar_object(selection, tracks, waypoints, is_waypoint, id);
    }
    true
}

/// Apply a hit on a current, visible session object. Unlike a sidebar click,
/// Shift adds just this object, and Control/Command wins over Shift. The caller
/// must obtain the ID from the current session hit-test before invoking this.
/// Return whether the object is now selected (for scrolling to its row).
pub fn select_map_object(selection: &mut Selection, is_waypoint: bool, id: u64,
    ctrl: bool, shift: bool) -> bool {
    if !ctrl && !shift {
        selection.tracks.clear();
        selection.waypoints.clear();
        // Preserve the established Iced distinction: clicking a WPT does not
        // clear selected vertices; replacing the selection with a track does.
        if !is_waypoint { selection.points.clear(); }
    }
    let selected = if is_waypoint { &mut selection.waypoints } else { &mut selection.tracks };
    if ctrl && selected.remove(&id) { return false; }
    selected.insert(id);
    true
}

/// Visibility here is the object's eye toggle, not the current viewport or
/// sidebar search filter. Areas are stored with tracks. Never select vertices.
pub fn selection_for_visible_objects(
    tracks: &[Arc<domain::Track>], waypoints: &[Arc<domain::Waypoint>],
) -> Selection {
    Selection {
        tracks: tracks.iter().filter(|t| t.visible).map(|t| t.id).collect(),
        waypoints: waypoints.iter().filter(|w| w.visible).map(|w| w.id).collect(),
        points: HashSet::new(),
    }
}

/// Selecting a search hit is a display action, just like enabling an eye
/// toggle and clicking an object on the map. Validate before mutating; Shift
/// extends the selection by one object, never by a range of sidebar rows.
pub fn select_search_object(
    selection: &mut Selection, tracks: &mut [Arc<domain::Track>],
    waypoints: &mut [Arc<domain::Waypoint>], is_waypoint: bool, id: u64, append: bool,
) -> bool {
    if is_waypoint {
        let Some(waypoint) = waypoints.iter_mut().find(|w| w.id == id) else { return false; };
        if !waypoint.visible { Arc::make_mut(waypoint).visible = true; }
    } else {
        // Areas share the track list and its visibility/selection state.
        let Some(track) = tracks.iter_mut().find(|t| t.id == id) else { return false; };
        if !track.visible { Arc::make_mut(track).visible = true; }
    }
    if !append { *selection = Selection::default(); }
    if is_waypoint { selection.waypoints.insert(id); }
    else { selection.tracks.insert(id); }
    true
}

/// Apply one completed object marquee to the shared selection. The caller
/// supplies stable IDs from the current visible session: containment for
/// normal/additive selection, intersection for subtraction. Ctrl/Shift add
/// (never toggle); Alt wins and never clears unrelated objects. Preserve
/// vertex selection, matching the existing Iced object-marquee behavior.
pub fn select_map_marquee(selection: &mut Selection, tracks: &[u64], waypoints: &[u64],
    append: bool, subtract: bool) {
    if !append && !subtract {
        selection.tracks.clear();
        selection.waypoints.clear();
    }
    for &id in tracks { apply_marquee_selection(&mut selection.tracks, id, subtract); }
    for &id in waypoints { apply_marquee_selection(&mut selection.waypoints, id, subtract); }
}

/// Apply an additive or subtractive marquee selection without toggling items.
pub fn apply_marquee_selection<T: Eq + std::hash::Hash>(
    selected: &mut HashSet<T>,
    item: T,
    subtract: bool,
) {
    if subtract {
        selected.remove(&item);
    } else {
        selected.insert(item);
    }
}

#[cfg(test)]
mod sidebar_range_selection_tests {
    use super::{select_sidebar_range, HashSet};

    const ROWS: [(u64, &str); 5] = [
        (11, "Veter1"), (22, "Lisa1"), (33, "VETER2"),
        (44, "Lisa2"), (55, "veter3"),
    ];

    #[test]
    fn filtered_range_excludes_nonmatching_rows_in_both_directions() {
        for (start, end) in [(11, 55), (55, 11)] {
            let mut selected = HashSet::from([start]);
            select_sidebar_range(ROWS.into_iter(), "VeTeR", Some(start), end, &mut selected);
            assert_eq!(selected, HashSet::from([11, 33, 55]));
        }
    }

    #[test]
    fn transliterated_filter_and_range_use_the_same_matching_rows() {
        let mut selected=HashSet::new();
        select_sidebar_range([(1,"Fantom1"),(2,"Veter"),(3,"Фантом2")].into_iter(),
            "Фантом",Some(1),3,&mut selected);
        assert_eq!(selected,HashSet::from([1,3]));
    }

    #[test]
    fn unfiltered_range_preserves_additive_selection() {
        let mut selected = HashSet::from([11]);
        select_sidebar_range(ROWS.into_iter(), "", Some(22), 44, &mut selected);
        assert_eq!(selected, HashSet::from([11, 22, 33, 44]));
    }

    #[test]
    fn hidden_missing_or_absent_anchor_starts_at_clicked_row() {
        for anchor in [Some(22), Some(999), None] {
            let mut selected = HashSet::new();
            select_sidebar_range(ROWS.into_iter(), "veter", anchor, 55, &mut selected);
            assert_eq!(selected, HashSet::from([55]));
        }
        let mut selected = HashSet::from([11]);
        select_sidebar_range(ROWS.into_iter(), "veter", Some(11), 44, &mut selected);
        assert_eq!(selected, HashSet::from([11]));
    }

    #[test]
    fn range_includes_matching_rows_outside_virtualized_viewport() {
        let mut selected = HashSet::new();
        select_sidebar_range((0..1000).map(|id| (id, if id % 2 == 0 { "veter" } else { "lisa" })),
            "veter", Some(0), 998, &mut selected);
        assert_eq!(selected, (0..1000).step_by(2).collect::<HashSet<u64>>());
    }
}

#[cfg(test)]
mod map_selection_tests {
    use super::*;

    #[test]
    fn plain_click_replaces_objects_and_only_track_clears_vertices() {
        let mut s = Selection::default();
        s.tracks.insert(1);
        s.points.insert((1, 0, 3));
        assert!(select_map_object(&mut s, true, 2, false, false));
        assert!(s.tracks.is_empty());
        assert_eq!(s.waypoints, HashSet::from([2]));
        assert_eq!(s.points, HashSet::from([(1, 0, 3)]));
        assert!(select_map_object(&mut s, false, 4, false, false));
        assert!(s.waypoints.is_empty() && s.points.is_empty());
        assert_eq!(s.tracks, HashSet::from([4]));
    }

    #[test]
    fn marquee_replaces_adds_idempotently_and_subtracts_without_touching_vertices() {
        let mut s = Selection::default();
        s.tracks.insert(99);
        s.waypoints.insert(98);
        s.points.insert((99, 0, 3));
        select_map_marquee(&mut s, &[1, 2], &[8], false, false);
        assert_eq!(s.tracks, HashSet::from([1, 2]));
        assert_eq!(s.waypoints, HashSet::from([8]));
        select_map_marquee(&mut s, &[2, 3], &[8, 9], true, false);
        select_map_marquee(&mut s, &[2, 3], &[8, 9], true, false);
        assert_eq!(s.tracks, HashSet::from([1, 2, 3]));
        assert_eq!(s.waypoints, HashSet::from([8, 9]));
        select_map_marquee(&mut s, &[1, 99], &[8], false, true);
        assert_eq!(s.tracks, HashSet::from([2, 3]));
        assert_eq!(s.waypoints, HashSet::from([9]));
        select_map_marquee(&mut s, &[], &[], true, false);
        select_map_marquee(&mut s, &[], &[], false, true);
        assert_eq!(s.tracks, HashSet::from([2, 3]));
        select_map_marquee(&mut s, &[], &[], false, false);
        assert!(s.tracks.is_empty() && s.waypoints.is_empty());
        assert_eq!(s.points, HashSet::from([(99, 0, 3)]));
    }

    #[test]
    fn shift_adds_one_object_and_ctrl_toggles_even_with_shift() {
        let mut s = Selection::default();
        assert!(select_map_object(&mut s, false, 1, false, false));
        assert!(select_map_object(&mut s, false, 4, false, true));
        assert!(select_map_object(&mut s, true, 9, false, true));
        assert_eq!(s.tracks, HashSet::from([1, 4]));
        assert_eq!(s.waypoints, HashSet::from([9]));
        assert!(!select_map_object(&mut s, false, 1, true, true));
        assert!(!select_map_object(&mut s, true, 9, true, false));
        assert!(select_map_object(&mut s, true, 9, true, false));
        assert_eq!(s.tracks, HashSet::from([4]));
        assert_eq!(s.waypoints, HashSet::from([9]));
    }
}
