//! Per-session decisions to dismiss automatically imported map objects.
//! The original files remain untouched; an entry is (absolute source path,
//! zero-based object ordinal in that file). Track and waypoint indices are separate.
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Dismissed {
    #[serde(default)]
    pub tracks: HashMap<PathBuf, HashSet<usize>>,
    #[serde(default)]
    pub waypoints: HashMap<PathBuf, HashSet<usize>>,
}

impl Dismissed {
    pub fn hide_track(&mut self, path: &Path, ordinal: usize) {
        self.tracks.entry(path.to_path_buf()).or_default().insert(ordinal);
    }
    pub fn hide_waypoint(&mut self, path: &Path, ordinal: usize) {
        self.waypoints.entry(path.to_path_buf()).or_default().insert(ordinal);
    }
    pub fn track_hidden(&self, path: &Path, ordinal: usize) -> bool {
        self.tracks.get(path).is_some_and(|indices| indices.contains(&ordinal))
    }
    pub fn waypoint_hidden(&self, path: &Path, ordinal: usize) -> bool {
        self.waypoints.get(path).is_some_and(|indices| indices.contains(&ordinal))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn dismissed_objects_survive_session_roundtrip_and_remain_independent() {
        let file = Path::new("/tmp/kit/10-Tracks/multiple.gpx");
        let other = Path::new("/tmp/kit/10-Tracks/other.gpx");
        let mut state = Dismissed::default();
        state.hide_track(file, 1);
        state.hide_waypoint(file, 0);
        let decoded: Dismissed = serde_json::from_str(&serde_json::to_string(&state).unwrap()).unwrap();
        assert!(!decoded.track_hidden(file, 0));
        assert!(decoded.track_hidden(file, 1));
        assert!(!decoded.track_hidden(other, 1));
        assert!(decoded.waypoint_hidden(file, 0));
        assert!(!decoded.waypoint_hidden(file, 1));
    }
    #[test]
    fn old_sessions_without_dismissals_use_empty_default() {
        let state: Dismissed = serde_json::from_str("{}").unwrap();
        assert!(!state.track_hidden(Path::new("any.gpx"), 0));
    }
}
