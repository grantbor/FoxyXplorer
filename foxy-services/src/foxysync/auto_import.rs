//! Coordinator-side silent import of stable on-disk geographic files.
//! No networking, no import-conflict dialogs, and no UI/Undo mutation here.
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::Arc;

use foxy_core::{dismissed::Dismissed, domain::{FileSource, Track, Waypoint}};
use crate::geodata::{self, LoadedContent};

use super::{Channel, FileStamp, matches_stamp, transfer};

/// UI-side lifetime of scan/parse tasks, independent of the network worker.
/// Replacing a session invalidates results even if the same kit stays paired.
#[derive(Default)]
pub struct ImportJobs {
    generation: u64,
    scanning: bool,
    parsing: HashSet<PathBuf>,
}

impl ImportJobs {
    pub fn invalidate(&mut self) {
        self.generation = self.generation.wrapping_add(1);
        self.scanning = false;
        self.parsing.clear();
    }

    pub fn begin_scan(&mut self) -> Option<u64> {
        if self.scanning { return None; }
        self.scanning = true;
        Some(self.generation)
    }

    pub fn finish_scan(&mut self, generation: u64) -> bool {
        if generation != self.generation || !self.scanning { return false; }
        self.scanning = false;
        true
    }

    pub fn parse_slots_full(&self) -> bool {
        self.parsing.len() >= 4
    }

    pub fn begin_parse(&mut self, path: PathBuf) -> Option<u64> {
        if self.parse_slots_full() || !self.parsing.insert(path) { return None; }
        Some(self.generation)
    }

    pub fn finish_parse(&mut self, generation: u64, path: &Path) -> bool {
        generation == self.generation && self.parsing.remove(path)
    }
}

/// Keep stale results distinct from invalid geodata, even if a parser error
/// happens to contain the word used in the UI for a changed file.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LoadError {
    OutsideTracks,
    TooLarge(PathBuf),
    ChangedBefore,
    ChangedGrid,
    ChangedDuring,
    Parse(geodata::Error),
    Worker(String),
}

impl LoadError {
    pub fn is_stale(&self) -> bool {
        matches!(self, Self::ChangedBefore | Self::ChangedGrid | Self::ChangedDuring)
    }
}

impl std::fmt::Display for LoadError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::OutsideTracks => f.write_str("Файл вне обычного геокаталога FoxySync"),
            Self::TooLarge(path) => write!(f, "Геофайл слишком велик: {}", path.display()),
            Self::ChangedBefore => f.write_str("Файл изменился перед импортом; повторим сканирование"),
            Self::ChangedGrid => f.write_str("Сетка изменилась во время проверки"),
            Self::ChangedDuring => f.write_str("Файл изменился во время импорта; повторим сканирование"),
            Self::Parse(error) => std::fmt::Display::fmt(error, f),
            Self::Worker(error) => write!(f, "Ошибка фонового импорта: {error}"),
        }
    }
}
impl std::error::Error for LoadError {}

/// The input may be replaced atomically by FoxySync while parsing. Reject
/// a stale parse and retry on the next scan. Skips only the actual kit grid.
pub fn load_stable(tracks: &Path, stamp: &FileStamp, active_grid: Option<&grid::Grid>) -> Result<Option<LoadedContent>, LoadError> {
    load_stable_with(tracks, stamp, active_grid, |path| {
        let mut next_id = 0;
        geodata::load_user_file(path, &mut next_id)
    })
}

fn load_stable_with(
    tracks: &Path, stamp: &FileStamp, active_grid: Option<&grid::Grid>,
    parse: impl FnOnce(&Path) -> Result<LoadedContent, geodata::Error>,
) -> Result<Option<LoadedContent>, LoadError> {
    if stamp.channel != Channel::Tracks || super::classify(&stamp.path) != Some(Channel::Tracks) {
        return Err(LoadError::OutsideTracks);
    }
    if stamp.size > transfer::MAX_GEO_FILE {
        return Err(LoadError::TooLarge(stamp.path.clone()));
    }
    let path = tracks.join(&stamp.path);
    if !matches_stamp(&path, stamp) { return Err(LoadError::ChangedBefore); }
    if super::is_grid_gpx(&path, active_grid) {
        if !matches_stamp(&path, stamp) { return Err(LoadError::ChangedGrid); }
        return Ok(None);
    }
    let content = parse(&path);
    // Even a failed parse may be stale rather than an invalid source file.
    if !matches_stamp(&path, stamp) { return Err(LoadError::ChangedDuring); }
    content.map(Some).map_err(LoadError::Parse)
}

/// Borrowed model fields, without GUI, history, file writing or network state.
/// The caller checks the job generation and current file stamp immediately
/// before installing, then refreshes its own selection/caches and autosave.
pub struct ImportState<'a> {
    pub tracks: &'a mut Vec<Arc<Track>>,
    pub waypoints: &'a mut Vec<Arc<Waypoint>>,
    pub next_id: &'a mut u64,
    pub sync_track_slots: &'a mut HashMap<u64, usize>,
    pub sync_waypoint_slots: &'a mut HashMap<u64, usize>,
    pub sync_dismissed: &'a Dismissed,
}

impl ImportState<'_> {
    /// Replace the objects of this source file only. Reuse an existing ID
    /// by its original ordinal, keep visibility and dismissal decisions.
    /// All allocation is staged so ID exhaustion cannot partially install.
    pub fn install(
        &mut self, tracks_dir: &Path, stamp: &FileStamp, remote: Option<&Path>,
        active_grid: Option<&grid::Grid>, mut content: LoadedContent,
    ) -> Result<(), String> {
        if stamp.channel != Channel::Tracks || super::classify(&stamp.path) != Some(Channel::Tracks) {
            return Err(LoadError::OutsideTracks.to_string());
        }
        let path = tracks_dir.join(&stamp.path);
        content.strip_locations_grid_nodes(active_grid);

        let previous_tracks: Vec<_> = self.tracks.iter().filter(|t| match &t.source {
            FileSource::Synced { path: p } | FileSource::File { path: p, .. } => p == &path,
            FileSource::New => false,
        }).cloned().collect();
        let previous_wps: Vec<_> = self.waypoints.iter().filter(|w| match &w.source {
            FileSource::Synced { path: p } | FileSource::File { path: p, .. } => p == &path,
            FileSource::New => false,
        }).cloned().collect();
        // If a file was synced before, it remains protected even if its
        // receipt ledger is accidentally altered while FoxyXplorer runs.
        let protected = remote.is_some() || previous_tracks.iter().any(|t|
            matches!(&t.source, FileSource::Synced { .. }))
            || previous_wps.iter().any(|w|
            matches!(&w.source, FileSource::Synced { .. }));

        // Keep the original file ordinal even when some objects were dismissed.
        // Matching by list position would shift IDs after deleting item zero.
        let old_track_slots: HashMap<usize, Arc<Track>> =
            previous_tracks.iter().enumerate().map(|(fallback, t)|
                (self.sync_track_slots.get(&t.id).copied().unwrap_or(fallback), t.clone())).collect();
        let old_waypoint_slots: HashMap<usize, Arc<Waypoint>> =
            previous_wps.iter().enumerate().map(|(fallback, w)|
                (self.sync_waypoint_slots.get(&w.id).copied().unwrap_or(fallback), w.clone())).collect();
        // An Undo restore or legacy session may have a stale next_id. IDs
        // of absent managed slots are still reserved, too. Allocate from a
        // local counter and commit it only when the whole replacement is ready.
        let mut next_id = foxy_core::sync_policy::Slots {
            tracks: self.sync_track_slots, waypoints: self.sync_waypoint_slots,
        }.id_floor(*self.next_id, self.tracks, self.waypoints);
        let mut tracks = Vec::new();
        let mut track_slots = Vec::new();
        for (index, mut track) in content.tracks.into_iter().enumerate() {
            if self.sync_dismissed.track_hidden(&path, index) { continue; }
            if let Some(old) = old_track_slots.get(&index) {
                track.id = old.id;
                track.visible = old.visible;
            } else {
                track.id = next_id;
                next_id = next_id.checked_add(1).ok_or("Исчерпаны идентификаторы объектов")?;
            }
            if protected {
                track.source = FileSource::Synced { path: path.clone() };
            }
            if let Some(remote_path) = remote {
                track.name = super::alias_track_description(&track.name, remote_path, &stamp.path);
                track.props.description = super::alias_track_description(
                    &track.props.description, remote_path, &stamp.path);
            }
            track_slots.push((track.id, index));
            tracks.push(Arc::new(track));
        }
        let mut waypoints = Vec::new();
        let mut waypoint_slots = Vec::new();
        for (index, mut wp) in content.waypoints.into_iter().enumerate() {
            if self.sync_dismissed.waypoint_hidden(&path, index) { continue; }
            if let Some(old) = old_waypoint_slots.get(&index) {
                wp.id = old.id;
                wp.visible = old.visible;
            } else {
                wp.id = next_id;
                next_id = next_id.checked_add(1).ok_or("Исчерпаны идентификаторы объектов")?;
            }
            if protected { wp.source = FileSource::Synced { path: path.clone() }; }
            waypoint_slots.push((wp.id, index));
            waypoints.push(Arc::new(wp));
        }
        // Retire missing slots without recycling their IDs. An Undo snapshot
        // may still contain the former local source. Preserve its reservation.
        for (fallback, old) in previous_tracks.iter().enumerate() {
            self.sync_track_slots.entry(old.id).or_insert(fallback);
        }
        for (fallback, old) in previous_wps.iter().enumerate() {
            self.sync_waypoint_slots.entry(old.id).or_insert(fallback);
        }
        self.sync_track_slots.extend(track_slots);
        self.sync_waypoint_slots.extend(waypoint_slots);
        // Do not touch unrelated local or manually loaded objects.
        self.tracks.retain(|t| !matches!(&t.source,
            FileSource::Synced { path: p } | FileSource::File { path: p, .. } if p == &path));
        self.waypoints.retain(|w| !matches!(&w.source,
            FileSource::Synced { path: p } | FileSource::File { path: p, .. } if p == &path));
        self.tracks.extend(tracks);
        self.waypoints.extend(waypoints);
        *self.next_id = next_id;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use super::super::inventory;
    use std::fs;
    use std::time::UNIX_EPOCH;
    #[test]
    fn obsolete_scan_cannot_finish_new_session_scan() {
        let mut jobs = ImportJobs::default();
        let old = jobs.begin_scan().unwrap();
        assert!(jobs.begin_scan().is_none());
        jobs.invalidate();
        let new = jobs.begin_scan().unwrap();
        assert_ne!(old, new);
        assert!(!jobs.finish_scan(old));
        assert!(jobs.begin_scan().is_none());
        assert!(jobs.finish_scan(new));
        assert!(!jobs.finish_scan(new));
    }

    #[test]
    fn obsolete_parse_cannot_remove_new_session_pending_file() {
        let mut jobs = ImportJobs::default();
        let path = PathBuf::from("route.gpx");
        let old = jobs.begin_parse(path.clone()).unwrap();
        jobs.invalidate();
        let new = jobs.begin_parse(path.clone()).unwrap();
        assert!(!jobs.finish_parse(old, &path));
        assert!(jobs.begin_parse(path.clone()).is_none());
        assert!(jobs.finish_parse(new, &path));
        assert!(!jobs.finish_parse(new, &path));
        assert!(jobs.begin_parse(path).is_some());
    }

    #[test]
    fn parse_limit_and_reset_are_independent_of_scan() {
        let mut jobs = ImportJobs::default();
        let scan = jobs.begin_scan().unwrap();
        for i in 0..4 {
            assert_eq!(jobs.begin_parse(PathBuf::from(format!("{i}.gpx"))), Some(scan));
        }
        assert!(jobs.begin_parse(PathBuf::from("extra.gpx")).is_none());
        assert!(jobs.finish_scan(scan));
        assert!(jobs.begin_parse(PathBuf::from("extra.gpx")).is_none());
        jobs.invalidate();
        assert!(jobs.begin_parse(PathBuf::from("extra.gpx")).is_some());
    }

    #[test]
    fn stamp_can_be_rechecked_after_successful_parse() {
        let root = tempfile::tempdir().unwrap();
        let path = root.path().join("route.gpx");
        fs::write(&path, br#"<?xml version="1.0"?><gpx><wpt lat="55.1" lon="83.1"><name>Task</name></wpt></gpx>"#).unwrap();
        let report = inventory(root.path(), true).unwrap();
        let stamp = &report.files[0];
        assert!(load_stable(root.path(), stamp, None).unwrap().is_some());
        assert!(matches_stamp(&path, stamp));
        fs::write(&path, b"replacement").unwrap();
        assert!(!matches_stamp(&path, stamp));
    }

    #[test]
    fn skips_only_the_actual_kit_grid_and_loads_other_waypoint_gpx() {
        let root = std::env::temp_dir().join(format!("foxysync-grid-{}-{}",
            std::process::id(),
            std::time::SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_nanos()));
        fs::create_dir_all(&root).unwrap();
        let grid_file = root.join("grid.gpx");
        let other_file = root.join("task.gpx");
        let grid_xml = r#"<?xml version="1.0"?><gpx><wpt lat="55.0" lon="83.0"><name>A10</name></wpt></gpx>"#;
        let task_xml = r#"<?xml version="1.0"?><gpx><wpt lat="55.1" lon="83.1"><name>Task</name></wpt></gpx>"#;
        fs::write(&grid_file, grid_xml).unwrap();
        fs::write(&other_file, task_xml).unwrap();
        let active = grid::Grid::from_gpx(grid_xml).unwrap();
        assert!(super::super::is_grid_gpx(&grid_file, Some(&active)));
        assert!(!super::super::is_grid_gpx(&other_file, Some(&active)));
        assert!(!super::super::is_grid_gpx(&grid_file, None));
        let report = inventory(&root, true).unwrap();
        let grid_stamp = report.files.iter().find(|s| s.path.as_path() == Path::new("grid.gpx")).unwrap();
        let other_stamp = report.files.iter().find(|s| s.path.as_path() == Path::new("task.gpx")).unwrap();
        assert!(load_stable(&root, grid_stamp, Some(&active)).unwrap().is_none());
        assert_eq!(load_stable(&root, other_stamp, Some(&active)).unwrap().unwrap().waypoints.len(), 1);
        assert_eq!(load_stable(&root, grid_stamp, None).unwrap().unwrap().waypoints.len(), 1);
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn changed_input_is_retryable_even_if_codec_failed() {
        let root = tempfile::tempdir().unwrap();
        let path = root.path().join("route.gpx");
        for parser_succeeds in [true, false] {
            fs::write(&path, br#"<?xml version="1.0"?><gpx><wpt lat="55.1" lon="83.1"><name>Task</name></wpt></gpx>"#).unwrap();
            let report = inventory(root.path(), true).unwrap();
            let stamp = &report.files[0];
            let result = load_stable_with(root.path(), stamp, None, |input| {
                let parsed = if parser_succeeds {
                    let mut next_id = 0;
                    let parsed = geodata::load_user_file(input, &mut next_id);
                    assert!(parsed.is_ok());
                    parsed
                } else {
                    Err(geodata::Error::Message("invalid GPX".into()))
                };
                fs::write(input, b"short replacement").unwrap();
                parsed
            });
            assert_eq!(result.unwrap_err(), LoadError::ChangedDuring);
            assert_eq!(load_stable(root.path(), stamp, None).unwrap_err(), LoadError::ChangedBefore);
        }
        assert!(LoadError::ChangedGrid.is_stale());
        assert!(!LoadError::Parse(geodata::Error::Message("Файл изменился".into())).is_stale());
        let report = inventory(root.path(), true).unwrap();
        let error = load_stable_with(root.path(), &report.files[0], None, |_| {
            Err(geodata::Error::Message("invalid GPX".into()))
        }).unwrap_err();
        assert!(matches!(error, LoadError::Parse(_)));
    }

    #[test]
    fn rejects_exchange_nested_traversal_and_oversized_inputs_before_parsing() {
        let root = tempfile::tempdir().unwrap();
        for path in ["2OK/task.gpx", "nested/route.gpx", "../route.gpx", ".hidden.gpx"] {
            let stamp = FileStamp { channel: Channel::Tracks, path: path.into(), size: 0, modified_ns: 0 };
            assert_eq!(load_stable_with(root.path(), &stamp, None, |_| panic!("must not parse")).unwrap_err(), LoadError::OutsideTracks);
        }
        let stamp = FileStamp { channel: Channel::Exchange, path: "route.gpx".into(), size: 0, modified_ns: 0 };
        assert_eq!(load_stable(root.path(), &stamp, None).unwrap_err(), LoadError::OutsideTracks);
        let stamp = FileStamp { channel: Channel::Tracks, size: transfer::MAX_GEO_FILE + 1, ..stamp };
        assert_eq!(load_stable(root.path(), &stamp, None).unwrap_err(), LoadError::TooLarge(stamp.path));
    }

    #[derive(Default)]
    struct Model {
        tracks: Vec<Arc<Track>>,
        waypoints: Vec<Arc<Waypoint>>,
        next_id: u64,
        track_slots: HashMap<u64, usize>,
        waypoint_slots: HashMap<u64, usize>,
        dismissed: Dismissed,
    }
    impl Model {
        fn install(&mut self, root: &Path, stamp: &FileStamp, remote: Option<&Path>,
            grid: Option<&grid::Grid>, content: LoadedContent) -> Result<(), String> {
            ImportState {
                tracks: &mut self.tracks, waypoints: &mut self.waypoints,
                next_id: &mut self.next_id, sync_track_slots: &mut self.track_slots,
                sync_waypoint_slots: &mut self.waypoint_slots, sync_dismissed: &self.dismissed,
            }.install(root, stamp, remote, grid, content)
        }
    }

    fn stamp(path: &str) -> FileStamp {
        FileStamp { channel: Channel::Tracks, path: path.into(), size: 0, modified_ns: 0 }
    }

    fn fixture(path: &Path, n: usize, delta: f64) -> LoadedContent {
        let source = FileSource::File { path: path.to_path_buf(), read_only: true };
        let tracks = (0..n).map(|i| {
            let points = vec![
                foxy_core::domain::TrackPoint { lon: 83.0 + delta, lat: 55.0, ele: None, time: None, hdop: None, speed_m_s: None },
                foxy_core::domain::TrackPoint { lon: 83.1 + delta, lat: 55.1, ele: None, time: None, hdop: None, speed_m_s: None },
            ];
            let mut t = foxy_core::domain::new_drawn_track(0, format!("Route {i}"), [1, 2, 3], points);
            t.source = source.clone();
            t
        }).collect();
        let waypoints = (0..n).map(|i| {
            let mut w = foxy_core::domain::new_user_waypoint(0, format!("Point {i}"), 83.0 + delta, 55.0);
            w.source = source.clone();
            w
        }).collect();
        LoadedContent { tracks, waypoints, notes: Vec::new(), is_fit_locations: false }
    }

    #[test]
    fn source_slot_reload_preserves_ids_visibility_and_dismissals() {
        let root = Path::new("kit/10-Tracks");
        let stamp = stamp("route_fromOK.gpx");
        let path = root.join(&stamp.path);
        let remote = Some(Path::new("route.gpx"));
        let mut model = Model::default();
        let local = Arc::new(foxy_core::domain::new_user_waypoint(40, "Local".into(), 83.2, 55.2));
        model.waypoints.push(local.clone());
        model.install(root, &stamp, remote, None, fixture(&path, 2, 0.0)).unwrap();
        assert_eq!(model.tracks.len(), 2);
        assert_eq!(model.waypoints.len(), 3);
        let removed_track = model.tracks.remove(0);
        let removed_point = model.waypoints.remove(1);
        model.dismissed.hide_track(&path, model.track_slots.remove(&removed_track.id).unwrap());
        model.dismissed.hide_waypoint(&path, model.waypoint_slots.remove(&removed_point.id).unwrap());
        let track_id = model.tracks[0].id;
        let point_id = model.waypoints[1].id;
        Arc::make_mut(&mut model.tracks[0]).visible = false;
        Arc::make_mut(&mut model.waypoints[1]).visible = false;
        let next = model.next_id;
        model.install(root, &stamp, remote, None, fixture(&path, 3, 0.25)).unwrap();
        assert_eq!(model.tracks.len(), 2);
        assert_eq!(model.waypoints.len(), 3);
        assert_eq!((model.tracks[0].id, model.waypoints[1].id), (track_id, point_id));
        assert!(!model.tracks[0].visible && !model.waypoints[1].visible);
        assert_eq!(model.track_slots[&track_id], 1);
        assert_eq!(model.waypoint_slots[&point_id], 1);
        assert_eq!(model.tracks[0].name, "Route 1_fromOK");
        assert_eq!(model.tracks[0].props.description, "Route 1_fromOK");
        assert_eq!(model.tracks[0].segments[0].points[0].lon, 83.25);
        assert_eq!(model.waypoints[1].lon, 83.25);
        assert_eq!(model.next_id, next + 2);
        assert!(Arc::ptr_eq(&model.waypoints[0], &local));
        assert!(model.tracks.iter().all(|t| matches!(&t.source, FileSource::Synced { path: p } if p == &path)));
        assert_eq!(model.waypoints[1].source, FileSource::Synced { path });
        let next = model.next_id;
        model.install(root, &stamp, remote, None, fixture(&root.join(&stamp.path), 3, 0.5)).unwrap();
        assert_eq!(model.next_id, next);
        assert_eq!(model.tracks.len(), 2);
        assert_eq!(model.waypoints.len(), 3);
    }

    #[test]
    fn received_protection_survives_missing_receipt_and_local_files_stay_local() {
        let root = Path::new("kit/10-Tracks");
        let remote = stamp("remote.gpx");
        let local = stamp("local.gpx");
        let mut model = Model::default();
        model.install(root, &remote, Some(Path::new("remote.gpx")), None, fixture(&root.join(&remote.path), 1, 0.0)).unwrap();
        model.install(root, &local, None, None, fixture(&root.join(&local.path), 1, 0.0)).unwrap();
        let untouched = model.tracks[1].clone();
        let old_id = model.tracks[0].id;
        model.install(root, &remote, None, None, fixture(&root.join(&remote.path), 1, 0.25)).unwrap();
        assert!(Arc::ptr_eq(&model.tracks[0], &untouched));
        assert!(matches!(&model.tracks[0].source, FileSource::File { .. }));
        assert!(matches!(&model.waypoints[0].source, FileSource::File { .. }));
        assert_eq!(model.tracks[1].id, old_id);
        assert_eq!(model.tracks[1].source, FileSource::Synced { path: root.join(&remote.path) });
        assert_eq!(model.waypoints[1].source, FileSource::Synced { path: root.join(&remote.path) });
    }

    #[test]
    fn allocation_skips_live_and_absent_reserved_ids_and_is_atomic_on_exhaustion() {
        let root = Path::new("kit/10-Tracks");
        let stamp = stamp("new.gpx");
        let mut model = Model::default();
        model.track_slots.insert(90, 0); // absent reserved ID from a prior restore
        model.waypoint_slots.insert(100, 1);
        model.waypoints.push(Arc::new(foxy_core::domain::new_user_waypoint(50, "Local".into(), 83.0, 55.0)));
        model.install(root, &stamp, None, None, fixture(&root.join(&stamp.path), 1, 0.0)).unwrap();
        assert_eq!((model.tracks[0].id, model.waypoints[1].id, model.next_id), (101, 102, 103));
        assert_eq!(model.track_slots.get(&90), Some(&0));
        assert_eq!(model.waypoint_slots.get(&100), Some(&1));
        model.next_id = u64::MAX - 1;
        let before_tracks = model.tracks.clone();
        let before_points = model.waypoints.clone();
        let before_track_slots = model.track_slots.clone();
        let before_waypoint_slots = model.waypoint_slots.clone();
        assert!(model.install(root, &stamp, None, None, fixture(&root.join(&stamp.path), 2, 0.5)).is_err());
        assert_eq!(model.next_id, u64::MAX - 1);
        assert_eq!(model.tracks.len(), before_tracks.len());
        assert_eq!(model.waypoints.len(), before_points.len());
        assert!(model.tracks.iter().zip(&before_tracks).all(|(a, b)| Arc::ptr_eq(a, b)));
        assert!(model.waypoints.iter().zip(&before_points).all(|(a, b)| Arc::ptr_eq(a, b)));
        assert_eq!(model.track_slots, before_track_slots);
        assert_eq!(model.waypoint_slots, before_waypoint_slots);
    }

    #[test]
    fn shrinking_source_retires_old_ids_without_releasing_reservations() {
        let root = Path::new("kit/10-Tracks");
        let stamp = stamp("local.gpx");
        let path = root.join(&stamp.path);
        let mut model = Model::default();
        model.install(root, &stamp, None, None, fixture(&path, 2, 0.0)).unwrap();
        let first = model.tracks[0].id;
        let gone_track = model.tracks[1].id;
        let gone_point = model.waypoints[1].id;
        model.install(root, &stamp, None, None, fixture(&path, 1, 0.5)).unwrap();
        assert_eq!(model.tracks.len(), 1);
        assert_eq!(model.waypoints.len(), 1);
        assert_eq!(model.tracks[0].id, first);
        assert_eq!(model.track_slots.get(&gone_track), Some(&1));
        assert_eq!(model.waypoint_slots.get(&gone_point), Some(&1));
        model.install(root, &stamp, None, None, fixture(&path, 2, 1.0)).unwrap();
        assert_eq!(model.tracks[0].id, first);
        assert_ne!(model.tracks[1].id, gone_track);
        assert_ne!(model.waypoints[1].id, gone_point);
    }

    #[test]
    fn fit_locations_grid_filter_preserves_existing_policy() {
        let root = Path::new("kit/10-Tracks");
        let stamp = stamp("locations.fit");
        let path = root.join(&stamp.path);
        let grid = grid::Grid::from_gpx(r#"<gpx><wpt lat="55" lon="83"><name>A10</name></wpt></gpx>"#).unwrap();
        let mut content = fixture(&path, 2, 0.0);
        content.tracks.clear();
        content.waypoints[0].name = "A10".into();
        content.is_fit_locations = true;
        let mut model = Model::default();
        model.install(root, &stamp, None, Some(&grid), content).unwrap();
        assert_eq!(model.waypoints.len(), 1);
        assert_eq!(model.waypoints[0].name, "Point 1");
    }
}
