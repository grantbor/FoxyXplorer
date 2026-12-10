//! GUI-independent operations shared by desktop and mobile adapters.
//!
//! The caller handles history policy (e.g. Solo is undoable, ordinary eye
//! toggles are not), localization, view invalidation and other UI effects.
use std::collections::HashSet;
use std::sync::Arc;
use crate::domain::{self, Track, Waypoint};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum VisibilityCommand {
    Set { id: u64, visible: bool },
    Solo(u64),
    ToggleAll,
}

/// The same visibility rules apply to tracks (including areas) and waypoints.
/// Preserve legacy handling of stale IDs: Set is a no-op, Solo hides all.
fn apply_visibility<T: Clone>(
    items: &mut [Arc<T>], command: VisibilityCommand,
    id_of: impl Fn(&T) -> u64, is_visible: impl Fn(&T) -> bool,
    set_visible: impl Fn(&mut T, bool),
) {
    match command {
        VisibilityCommand::Set { id, visible } => {
            if let Some(item) = items.iter_mut().find(|item| id_of(item.as_ref()) == id) {
                if is_visible(item.as_ref()) != visible {
                    set_visible(Arc::make_mut(item), visible);
                }
            }
        }
        VisibilityCommand::Solo(id) => {
            for item in items {
                let visible = id_of(item.as_ref()) == id;
                if is_visible(item.as_ref()) != visible {
                    set_visible(Arc::make_mut(item), visible);
                }
            }
        }
        VisibilityCommand::ToggleAll => {
            let all_visible = items.iter().all(|item| is_visible(item.as_ref()));
            for item in items {
                // Match the existing all-items toggle, including its COW policy.
                set_visible(Arc::make_mut(item), !all_visible);
            }
        }
    }
}

pub fn apply_track_visibility(tracks: &mut [Arc<Track>], command: VisibilityCommand) {
    apply_visibility(tracks, command, |t| t.id, |t| t.visible, |t, v| t.visible = v);
}

pub fn apply_waypoint_visibility(waypoints: &mut [Arc<Waypoint>], command: VisibilityCommand) {
    apply_visibility(waypoints, command, |w| w.id, |w| w.visible, |w, v| w.visible = v);
}

/// The UI supplies the localized copy label, e.g. "copy".
pub fn unique_track_copy_name<'a>(base: &str, names: impl IntoIterator<Item = &'a str>, label: &str) -> String {
    let used: HashSet<&str> = names.into_iter().collect();
    let candidate = format!("{base} ({label})");
    if !used.contains(candidate.as_str()) { return candidate; }
    let mut number = 2u64;
    loop {
        let candidate = format!("{base} ({label} {number})");
        if !used.contains(candidate.as_str()) { return candidate; }
        number += 1;
    }
}

pub fn independent_track_copy(source: &domain::Track, id: u64, name: String) -> domain::Track {
    let mut track = source.clone();
    track.id = id;
    track.name = name.clone();
    track.props.description = name;
    track.source = domain::FileSource::New;
    domain::recompute_track_stats(&mut track);
    track
}

/// Reorder in place; source and destination refer to the current unfiltered list.
/// IDs, object contents, and selection are unchanged; only ordering changes.
pub fn move_to_index<T>(items: &mut Vec<T>, from: usize, to: usize) -> bool {
    if from >= items.len() || to >= items.len() || from == to { return false; }
    let item = items.remove(from);
    items.insert(to, item);
    true
}

#[cfg(test)]
mod sidebar_reorder_tests {
    use super::move_to_index;

    #[test]
    fn move_forward_and_backward_without_data_loss() {
        let mut ids = vec![11, 22, 33, 44];
        assert!(move_to_index(&mut ids, 0, 3));
        assert_eq!(ids, [22, 33, 44, 11]);
        assert!(move_to_index(&mut ids, 3, 1));
        assert_eq!(ids, [22, 11, 33, 44]);
    }

    #[test]
    fn no_op_and_bad_indices_do_not_change_order() {
        let mut ids = vec![5, 9];
        assert!(!move_to_index(&mut ids, 0, 0));
        assert!(!move_to_index(&mut ids, 5, 0));
        assert!(!move_to_index(&mut ids, 0, 5));
        assert_eq!(ids, [5, 9]);
    }
}

#[cfg(test)]
mod foxysync_copy_track_tests {
    use super::{unique_track_copy_name, independent_track_copy};
    use crate::domain::{self, FileSource};
    use std::path::PathBuf;

    #[test]
    fn copies_are_independent_editable_tracks_with_unchanged_geometry() {
        let source = domain::Track {
            id: 8, name: "Route".into(), color: [12, 34, 56], visible: true,
            segments: vec![domain::TrackSegment { points: vec![domain::TrackPoint {
                lon: 82.3, lat: 55.1, ele: None, time: None, hdop: None, speed_m_s: None,
            }] }].into(),
            source: FileSource::Synced { path: PathBuf::from("/tmp/Route.gpx") },
            props: domain::TrackProps::default(), area: None, needs_simplification: true, cached_points: 0, cached_distance_m: 0.0,
        };
        let mut copy = independent_track_copy(&source, 42, "Route (копия)".into());
        assert_eq!(copy.id, 42);
        assert_eq!(copy.name, "Route (копия)");
        assert_eq!(copy.props.description, "Route (копия)");
        assert!(matches!(copy.source, FileSource::New));
        assert!(copy.needs_simplification);
        assert_eq!(copy.segments[0].points[0].lon, source.segments[0].points[0].lon);
        assert_eq!(copy.segments.identity(), source.segments.identity());
        copy.segments[0].points[0].lon += 1.0;
        assert_ne!(copy.segments.identity(), source.segments.identity());
        assert_eq!(source.segments[0].points[0].lon, 82.3);
        assert!(matches!(source.source, FileSource::Synced { .. }));
    }

    #[test]
    fn creates_unique_names_even_when_existing_copies_have_the_same_name() {
        let first = unique_track_copy_name("Route", ["Route"], "copy");
        assert_ne!(first, "Route");
        let second = unique_track_copy_name("Route", ["Route", &first], "copy");
        assert_ne!(second, first);
        let third = unique_track_copy_name("Route", ["Route", &first, &second], "copy");
        assert_ne!(third, first);
        assert_ne!(third, second);
    }
}

#[cfg(test)]
mod visibility_tests {
    use super::*;
    use crate::domain::{AreaKind, FileSource, TrackProps};

    fn track(id: u64, visible: bool, area: Option<AreaKind>) -> Arc<Track> {
        Arc::new(Track {
            id, name: format!("Track {id}"), color: [255, 0, 0], visible,
            segments: Vec::<domain::TrackSegment>::new().into(),
            source: FileSource::New, props: TrackProps::default(), area,
            needs_simplification: false, cached_points: 0, cached_distance_m: 0.0,
        })
    }

    fn waypoint(id: u64, visible: bool) -> Arc<Waypoint> {
        Arc::new(Waypoint {
            id, name: format!("Point {id}"), lon: 10.0, lat: 40.0,
            ele: None, time: None, symbol: None, description: None,
            visible, source: FileSource::Synced { path: "point.wpt".into() },
            text_color: [0, 0, 0], bg_color: [0, 255, 255], category_code: None,
            azimuth: None, timezone_id: None, utc_offset_minutes: None,
        })
    }

    #[test]
    fn set_and_solo_preserve_history_and_include_areas() {
        let first = track(1, true, None);
        let area = track(2, false, Some(AreaKind::Polygon));
        let mut tracks = vec![first.clone(), area.clone()];
        apply_track_visibility(&mut tracks, VisibilityCommand::Set { id: 2, visible: true });
        assert!(Arc::ptr_eq(&tracks[0], &first));
        assert!(tracks[1].visible && !area.visible);
        let changed = tracks[1].clone();
        apply_track_visibility(&mut tracks, VisibilityCommand::Solo(2));
        assert!(!tracks[0].visible && tracks[1].visible && first.visible);
        assert!(Arc::ptr_eq(&tracks[1], &changed));
        assert!(matches!(tracks[1].area.as_ref(), Some(AreaKind::Polygon)));
    }

    #[test]
    fn toggle_all_waypoints_uses_current_visibility_not_selection_or_source() {
        let hidden = waypoint(1, false);
        let visible = waypoint(2, true);
        let mut points = vec![hidden.clone(), visible.clone()];
        apply_waypoint_visibility(&mut points, VisibilityCommand::ToggleAll);
        assert!(points.iter().all(|w| w.visible));
        apply_waypoint_visibility(&mut points, VisibilityCommand::ToggleAll);
        assert!(points.iter().all(|w| !w.visible));
        assert!(!hidden.visible && visible.visible);
        assert_eq!(points[0].source, hidden.source);
    }

    #[test]
    fn stale_ids_and_empty_lists_keep_legacy_behavior() {
        let first = track(1, true, None);
        let mut tracks = vec![first.clone()];
        apply_track_visibility(&mut tracks, VisibilityCommand::Set { id: 99, visible: false });
        assert!(Arc::ptr_eq(&tracks[0], &first));
        apply_track_visibility(&mut tracks, VisibilityCommand::Solo(99));
        assert!(!tracks[0].visible);
        apply_waypoint_visibility(&mut [], VisibilityCommand::ToggleAll);
    }

    #[test]
    fn copy_names_use_the_callers_locale_and_first_available_suffix() {
        assert_eq!(unique_track_copy_name("Route", ["Route (copy)", "Route (copy 3)"], "copy"),
            "Route (copy 2)");
        assert_eq!(unique_track_copy_name("Route", ["Route (copy)"], "копия"), "Route (копия)");
    }
}
