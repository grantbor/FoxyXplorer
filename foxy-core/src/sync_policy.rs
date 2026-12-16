//! Editor-side FoxySync ownership rules, independent of GUI and transport.
//! Managed slot IDs are reserved for the lifetime of a session, including
//! slots whose objects have disappeared or have been dismissed from the map.
use std::collections::HashMap;
use std::path::Path;
use std::sync::Arc;

use crate::dismissed::Dismissed;
use crate::domain::{FileSource, Track, Waypoint};

#[derive(Clone, Copy)]
pub struct Slots<'a> {
    pub tracks: &'a HashMap<u64, usize>,
    pub waypoints: &'a HashMap<u64, usize>,
}

pub fn protected(source: &FileSource, id: u64, slots: &HashMap<u64, usize>) -> bool {
    matches!(source, FileSource::Synced { .. }) || slots.contains_key(&id)
}

pub fn source_path(source: &FileSource) -> Option<&Path> {
    match source {
        FileSource::File { path, .. } | FileSource::Synced { path } => Some(path.as_path()),
        FileSource::New => None,
    }
}

impl Slots<'_> {
    pub fn track_protected(self, track: &Track) -> bool {
        protected(&track.source, track.id, self.tracks)
    }

    pub fn waypoint_protected(self, waypoint: &Waypoint) -> bool {
        protected(&waypoint.source, waypoint.id, self.waypoints)
    }

    pub fn reserved(self, id: u64) -> bool {
        self.tracks.contains_key(&id) || self.waypoints.contains_key(&id)
    }

    /// First available ID above both live objects and absent managed slots.
    /// Callers must also check capacity for the next counter before allocating.
    pub fn id_floor(self, next: u64, tracks: &[Arc<Track>], waypoints: &[Arc<Waypoint>]) -> u64 {
        next.max(tracks.iter().map(|t| t.id).chain(waypoints.iter().map(|w| w.id))
            .chain(self.tracks.keys().copied()).chain(self.waypoints.keys().copied())
            .max().map_or(0, |id| id.saturating_add(1)))
    }

    /// Dismissal is a session display action. Keep the reservation to prevent
    /// a historical local snapshot from reviving a now absent managed object.
    /// Do not guess the ordinal of a legacy object with no slot metadata.
    pub fn dismiss_track(self, track: &Track, dismissed: &mut Dismissed) -> bool {
        let Some((&slot, path)) = self.tracks.get(&track.id).zip(source_path(&track.source)) else { return false; };
        dismissed.hide_track(path, slot);
        true
    }

    pub fn dismiss_waypoint(self, waypoint: &Waypoint, dismissed: &mut Dismissed) -> bool {
        let Some((&slot, path)) = self.waypoints.get(&waypoint.id).zip(source_path(&waypoint.source)) else { return false; };
        dismissed.hide_waypoint(path, slot);
        true
    }

    /// Copying a managed track is allowed. The independent copy must not
    /// inherit a managed source path or an original file slot.
    pub fn copy_track(self, source: &Track, id: u64, name: String) -> Track {
        let mut copy = crate::commands::independent_track_copy(source, id, name);
        if self.track_protected(source) { copy.source = FileSource::New; }
        copy
    }
}
