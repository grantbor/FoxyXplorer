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
