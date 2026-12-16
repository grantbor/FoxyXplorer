//! GPX/WPT duplicate-point policy for a single multi-file geodata import.
//! The UI asks once, before any part of the batch changes the session.
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use foxy_core::domain::{Track, Waypoint};
use foxy_core::sync_policy::Slots;
use crate::geodata::{Error, LoadedContent};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Resolution {
    Replace,
    Skip,
    LoadAll,
}

#[derive(Debug, Clone)]
pub struct ImportedFile {
    pub path: PathBuf,
    pub content: LoadedContent,
}

impl ImportedFile {
    fn is_wpt(&self) -> bool {
        self.path.extension().and_then(|s| s.to_str()).is_some_and(|s| s.eq_ignore_ascii_case("wpt"))
    }

    fn checks_waypoint_duplicates(&self) -> bool {
        self.path.extension().and_then(|s| s.to_str())
            .is_some_and(|s| s.eq_ignore_ascii_case("wpt") || s.eq_ignore_ascii_case("gpx"))
    }
}

#[derive(Debug, Clone)]
pub struct Batch {
    pub files: Vec<ImportedFile>,
    pub next_id: u64,
}

#[derive(Default)]
pub struct Conflicts {
    pub total: usize,
    /// One row per affected GPX/WPT file, not one dialog per file.
    pub files: Vec<(String, usize)>,
}

#[derive(Default, Debug, PartialEq, Eq)]
pub struct Stats {
    /// Newly added waypoints and tracks (replacements do not count as additions).
    pub added: usize,
    pub replaced: usize,
    pub skipped: usize,
}

/// A batch is prepared on Arc vectors before the editor commits it. A
/// protected replacement or exhausted counter cannot change model/history.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GuardError {
    ProtectedReplace,
    IdExhausted,
}

pub struct PreparedBatch {
    pub tracks: Vec<Arc<Track>>,
    pub waypoints: Vec<Arc<Waypoint>>,
    pub next_id: u64,
    pub stats: Stats,
}

/// The Ozi WPT writer serializes latitude and longitude with six fractional
/// digits. Compare at the same precision so a waypoint created from a GPX/FIT
/// coordinate still matches after it has been saved to WPT and read back.
fn coord_key(lon: f64, lat: f64) -> Option<(i64, i64)> {
    if !lon.is_finite() || !lat.is_finite() || !(-180.0..=180.0).contains(&lon)
        || !(-90.0..=90.0).contains(&lat)
    {
        return None;
    }
    Some(((lon * 1_000_000.0).round() as i64, (lat * 1_000_000.0).round() as i64))
}

fn waypoint_key(wp: &Waypoint) -> Option<(i64, i64)> {
    coord_key(wp.lon, wp.lat)
}

// Two points with the same location are not necessarily duplicates: their
// name, timestamp, description, appearance or WPT metadata may differ.
// Source and session IDs are never compared. Keep the existing comparisons
// of retained metadata and visibility; only the WPT codec's precision and
// text spelling are normalized by the format-specific fallback below.
fn same_wpt_fields(a: &Waypoint, b: &Waypoint) -> bool {
    waypoint_key(a).is_some() && waypoint_key(a) == waypoint_key(b)
        && a.name == b.name
        && a.ele == b.ele
        && a.time == b.time
        && a.symbol == b.symbol
        && a.visible == b.visible
        && a.description.as_deref().unwrap_or("") == b.description.as_deref().unwrap_or("")
        && a.text_color == b.text_color
        && a.bg_color == b.bg_color
        && a.category_code.as_deref().unwrap_or("") == b.category_code.as_deref().unwrap_or("")
        && a.azimuth == b.azimuth
        && a.timezone_id == b.timezone_id
        && a.utc_offset_minutes == b.utc_offset_minutes
}

/// WPT records may differ from the live waypoint in text spelling, height
/// (tenths of a foot), UTC (centiseconds) and inferred display timezone.
/// Use the actual Save/Load codec for the fallback comparison. Never compare
/// FileSource (path, read_only, Synced, New) or session IDs. Only WPT imports
/// and WPT+ use this fallback; ordinary GPX comparison stays unchanged.
fn same_wpt_stored_fields(a: &Waypoint, b: &Waypoint, both_encoded: bool) -> bool {
    if same_wpt_fields(a, b) { return true; }
    // On import, b is an actual parsed WPT record: do not round away extra
    // precision or text differences in an externally produced WPT file.
    // On append, compare what would be written, including entries already
    // added to the pending in-memory merge by an earlier incoming point.
    let text_matches = |original: &str, stored: &str| {
        let encoded = crate::geodata::wpt_stored_name(original);
        if both_encoded { encoded == crate::geodata::wpt_stored_name(stored) }
        else { encoded.as_str() == stored }
    };
    // Cheap rejection before allocating/decoding a record or looking up a
    // timezone. Actual distinct names, locations, colors, etc. stay distinct.
    if waypoint_key(a).is_none() || waypoint_key(a) != waypoint_key(b)
        || !text_matches(&a.name, &b.name)
        || !text_matches(a.description.as_deref().unwrap_or(""), b.description.as_deref().unwrap_or(""))
        || a.text_color != b.text_color || a.bg_color != b.bg_color
        || a.category_code.as_deref().unwrap_or("") != b.category_code.as_deref().unwrap_or("")
        || a.azimuth != b.azimuth || a.visible != b.visible || a.symbol != b.symbol
        || a.ele.is_some() != b.ele.is_some() || a.time.is_some() != b.time.is_some() {
        return false;
    }
    let Some(a) = crate::geodata::wpt_comparison_record(a) else { return false; };
    if same_wpt_fields(&a, b) { return true; }
    if !both_encoded { return false; }
    let Some(b) = crate::geodata::wpt_comparison_record(b) else { return false; };
    same_wpt_fields(&a, &b)
}

fn same_import_fields(existing: &Waypoint, incoming: &Waypoint, is_wpt: bool) -> bool {
    if is_wpt { same_wpt_stored_fields(existing, incoming, false) }
    else { same_wpt_fields(existing, incoming) }
}

/// Result of updating an existing WPT file. An unchanged file is not rewritten.
#[derive(Default, Debug, PartialEq, Eq)]
pub struct AppendStats {
    pub added: usize,
    pub replaced: usize,
    pub skipped: usize,
}

/// WPT+ policy, shared by the local Save menu and FoxyUpload:
///   - full match: ignore the incoming point;
///   - same WPT-precision position AND name: update that record in place;
///   - only the position matches: keep both records.
///
/// Each incoming point is applied in order, so the last update of a named
/// location wins. Unrelated records keep their original file positions.
fn merge_for_wpt_append(
    mut existing: Vec<Waypoint>,
    incoming: &[&Waypoint],
) -> (Vec<Waypoint>, AppendStats) {
    let mut by_name_and_coord: HashMap<(i64, i64, String), Vec<usize>> = HashMap::new();
    for (index, point) in existing.iter().enumerate() {
        if let Some((lon, lat)) = waypoint_key(point) {
            by_name_and_coord.entry((lon, lat, crate::geodata::wpt_stored_name(&point.name)))
                .or_default().push(index);
        }
    }

    let mut stats = AppendStats::default();
    for point in incoming {
        let key = waypoint_key(point).map(|(lon, lat)| (lon, lat, crate::geodata::wpt_stored_name(&point.name)));
        let candidates = key.as_ref().and_then(|key| by_name_and_coord.get(key));
        if candidates.is_some_and(|indices| indices.iter()
            .any(|&index| same_wpt_stored_fields(point, &existing[index], true))) {
            stats.skipped += 1;
            continue;
        }
        if let Some(index) = candidates.and_then(|indices| indices.first()).copied() {
            // The on-disk WPT record has no persistent application ID. Retain
            // its transient ID and position while updating all actual fields.
            let id = existing[index].id;
            existing[index] = Waypoint { id, ..(**point).clone() };
            stats.replaced += 1;
            continue;
        }
        let index = existing.len();
        existing.push((**point).clone());
        if let Some(key) = key {
            by_name_and_coord.entry(key).or_default().push(index);
        }
        stats.added += 1;
    }
    (existing, stats)
}

/// Append selected waypoints to an existing WPT without creating exact
/// duplicates. Parsing uses a local ID counter: saving a file must not consume
/// IDs in the live session. Never overwrite an unreadable/partially parsed WPT.
pub fn append_to_wpt_file(
    path: &Path,
    selected: &[&Waypoint],
    next_id: u64,
) -> Result<AppendStats, Error> {
    let extension = path.extension().and_then(|s| s.to_str()).unwrap_or("");
    if !extension.eq_ignore_ascii_case("wpt") {
        return Err(Error::UnsupportedOutput(extension.to_owned()));
    }
    let mut temporary_id = next_id;
    let old = crate::geodata::load_user_file(path, &mut temporary_id)?;
    if !old.notes.is_empty() {
        return Err(Error::Message(format!("{}: {}", path.display(), old.notes.join("; "))));
    }
    let (merged, stats) = merge_for_wpt_append(old.waypoints, selected);
    // Do not reserialize an unchanged WPT: it can have Ozi fields which Foxy
    // does not retain and must not be silently rewritten on a no-op append.
    if stats.added > 0 || stats.replaced > 0 {
        let refs: Vec<&Waypoint> = merged.iter().collect();
        crate::geodata::save_wpt(&refs, path)?;
    }
    Ok(stats)
}

fn file_name(path: &Path) -> String {
    path.file_name().unwrap_or_default().to_string_lossy().into_owned()
}

impl Batch {
    /// Assign live IDs immediately before commit, not before parsing or the
    /// conflict dialog: background FoxySync imports may advance the counter.
    pub fn assign_ids(&mut self, mut next: u64) {
        for file in &mut self.files {
            for track in &mut file.content.tracks {
                track.id = next;
                next += 1;
            }
            for wp in &mut file.content.waypoints {
                wp.id = next;
                next += 1;
            }
        }
        self.next_id = next;
    }

    pub fn checked_waypoint_count(&self) -> usize {
        self.files.iter().filter(|file| file.checks_waypoint_duplicates())
            .map(|file| file.content.waypoints.len()).sum()
    }

    pub fn find_conflicts(&self, existing: &[Arc<Waypoint>]) -> Conflicts {
        // Index by coordinates for speed, but count only full data matches.
        let mut seen: HashMap<_, Vec<&Waypoint>> = HashMap::new();
        for wp in existing {
            if let Some(key) = waypoint_key(wp) {
                seen.entry(key).or_default().push(wp);
            }
        }
        let mut result = Conflicts::default();
        for file in &self.files {
            let mut file_matches = 0;
            let check_duplicates = file.checks_waypoint_duplicates();
            let is_wpt = file.is_wpt();
            for waypoint in &file.content.waypoints {
                if let Some(key) = waypoint_key(waypoint) {
                    let candidates = seen.entry(key).or_default();
                    if check_duplicates && candidates.iter().any(|other| same_import_fields(other, waypoint, is_wpt)) {
                        file_matches += 1;
                    }
                    candidates.push(waypoint);
                }
            }
            if file_matches > 0 {
                result.total += file_matches;
                result.files.push((file_name(&file.path), file_matches));
            }
        }
        result
    }

    /// Skip does not create an Undo entry when *every* incoming GPX/WPT point
    /// already exists with the same retained WPT properties and no other
    /// objects are imported.
    pub fn would_change(&self, existing: &[Arc<Waypoint>], action: Resolution) -> bool {
        if action != Resolution::Skip {
            return self.files.iter().any(|f| !f.content.tracks.is_empty() || !f.content.waypoints.is_empty());
        }
        let mut seen: HashMap<_, Vec<&Waypoint>> = HashMap::new();
        for wp in existing {
            if let Some(key) = waypoint_key(wp) {
                seen.entry(key).or_default().push(wp);
            }
        }
        for file in &self.files {
            if !file.content.tracks.is_empty() { return true; }
            if !file.checks_waypoint_duplicates() && !file.content.waypoints.is_empty() { return true; }
            let is_wpt = file.is_wpt();
            for waypoint in &file.content.waypoints {
                let Some(key) = waypoint_key(waypoint) else { return true; };
                if !seen.get(&key).is_some_and(|candidates| {
                    candidates.iter().any(|other| same_import_fields(other, waypoint, is_wpt))
                }) {
                    return true;
                }
            }
        }
        false
    }

    /// Re-evaluate the exact duplicate policy against the live session, not
    /// the state when a file picker or conflict dialog opened. Preparation is
    /// entirely in memory. Geometry remains shared until a real change.
    pub fn prepare_guarded(
        mut self, tracks: &[Arc<Track>], waypoints: &[Arc<Waypoint>],
        next_id: u64, slots: Slots<'_>, action: Resolution,
    ) -> Result<PreparedBatch, GuardError> {
        let count = self.files.iter().try_fold(0u64, |n, file| {
            n.checked_add(u64::try_from(file.content.tracks.len()).ok()?)?
                .checked_add(u64::try_from(file.content.waypoints.len()).ok()?)
        }).ok_or(GuardError::IdExhausted)?;
        let next = slots.id_floor(next_id, tracks, waypoints);
        next.checked_add(count).ok_or(GuardError::IdExhausted)?;
        let mut prepared = PreparedBatch {
            tracks: tracks.to_vec(), waypoints: waypoints.to_vec(), next_id,
            stats: Stats::default(),
        };
        self.assign_ids(next);
        prepared.stats = self.apply(&mut prepared.tracks, &mut prepared.waypoints,
            &mut prepared.next_id, action);
        if action == Resolution::Replace && waypoints.iter().zip(&prepared.waypoints)
            .any(|(old, new)| !Arc::ptr_eq(old, new) && slots.waypoint_protected(old)) {
            return Err(GuardError::ProtectedReplace);
        }
        Ok(prepared)
    }

    /// Mutate only after the caller has recorded one Undo snapshot.
    /// Multiple identical GPX/WPT points: first wins for Skip, last wins for Replace,
    /// and all are added for LoadAll. Same-coordinate points with different
    /// properties are distinct and are always imported.
    pub fn apply(
        self,
        tracks: &mut Vec<Arc<Track>>,
        waypoints: &mut Vec<Arc<Waypoint>>,
        next_id: &mut u64,
        action: Resolution,
    ) -> Stats {
        let mut by_coord: HashMap<_, Vec<usize>> = HashMap::new();
        for (index, waypoint) in waypoints.iter().enumerate() {
            if let Some(key) = waypoint_key(waypoint) {
                by_coord.entry(key).or_default().push(index);
            }
        }
        let mut stats = Stats::default();
        for file in self.files {
            let check_duplicates = file.checks_waypoint_duplicates();
            let is_wpt = file.is_wpt();
            stats.added += file.content.tracks.len();
            tracks.extend(file.content.tracks.into_iter().map(Arc::new));
            for waypoint in file.content.waypoints {
                let key = waypoint_key(&waypoint);
                if check_duplicates {
                    if let Some(index) = key.and_then(|key| by_coord.get(&key)).and_then(|candidates| {
                        candidates.iter().copied().find(|&index| same_import_fields(&waypoints[index], &waypoint, is_wpt))
                    }) {
                        match action {
                            Resolution::Skip => {
                                stats.skipped += 1;
                                continue;
                            }
                            Resolution::Replace => {
                                // Keep the existing identity and list position.
                                let id = waypoints[index].id;
                                waypoints[index] = Arc::new(Waypoint { id, ..waypoint });
                                stats.replaced += 1;
                                continue;
                            }
                            Resolution::LoadAll => {}
                        }
                    }
                }
                let index = waypoints.len();
                waypoints.push(Arc::new(waypoint));
                stats.added += 1;
                if let Some(key) = key {
                    by_coord.entry(key).or_default().push(index);
                }
            }
        }
        *next_id = self.next_id;
        stats
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use foxy_core::domain::FileSource;

    fn wp(id: u64, name: &str, lon: f64, lat: f64) -> Waypoint {
        Waypoint {
            id, name: name.into(), lon, lat,
            ele: None, time: None, symbol: None, description: None,
            visible: true, source: FileSource::New,
            text_color: [0, 0, 0], bg_color: [0, 255, 255],
            category_code: None, azimuth: None, timezone_id: None, utc_offset_minutes: None,
        }
    }

    fn file(path: &str, waypoints: Vec<Waypoint>) -> ImportedFile {
        ImportedFile {
            path: PathBuf::from(path),
            content: LoadedContent {
                tracks: vec![], waypoints, notes: vec![], is_fit_locations: false,
            },
        }
    }

    fn batch() -> Batch {
        Batch {
            files: vec![
                file("first.wpt", vec![wp(11, "existing", 40.0, 50.0), wp(12, "new-B", 41.0, 51.0)]),
                file("second.WPT", vec![wp(13, "new-B", 41.0, 51.0), wp(14, "new-D", 42.0, 52.0)]),
            ],
            next_id: 15,
        }
    }

    #[test]
    fn guarded_replace_rejects_entire_batch_for_received_and_managed_points() {
        let track_slots = HashMap::from([(90, 0)]);
        for received in [true, false] {
            let mut original = wp(20, "existing", 40.0, 50.0);
            original.source = if received { FileSource::Synced { path: "remote.wpt".into() } }
                else { FileSource::File { path: "local.wpt".into(), read_only: false } };
            let existing = vec![Arc::new(original)];
            let point_slots = if received { HashMap::new() } else { HashMap::from([(20, 0)]) };
            let slots = Slots { tracks: &track_slots, waypoints: &point_slots };
            assert!(matches!(batch().prepare_guarded(&[], &existing, 21, slots, Resolution::Replace),
                Err(GuardError::ProtectedReplace)));
            assert_eq!(existing.len(), 1);
            assert_eq!(existing[0].id, 20);
            // Skip and LoadAll still follow the existing duplicate rules.
            let skipped = batch().prepare_guarded(&[], &existing, 21, slots, Resolution::Skip).unwrap();
            assert_eq!((skipped.stats.added, skipped.stats.replaced, skipped.stats.skipped), (2, 0, 2));
            assert!(Arc::ptr_eq(&skipped.waypoints[0], &existing[0]));
            assert!(skipped.waypoints[1..].iter().all(|w| w.id >= 91));
            let all = batch().prepare_guarded(&[], &existing, 21, slots, Resolution::LoadAll).unwrap();
            assert_eq!(all.stats.added, 4);
            assert!(Arc::ptr_eq(&all.waypoints[0], &existing[0]));
            assert_eq!(all.next_id, 95);
        }
    }

    #[test]
    fn guarded_import_checks_id_capacity_and_still_allows_local_replace() {
        let existing = vec![Arc::new(wp(20, "existing", 40.0, 50.0))];
        let empty = HashMap::new();
        let slots = Slots { tracks: &empty, waypoints: &empty };
        assert!(matches!(batch().prepare_guarded(&[], &existing, u64::MAX, slots, Resolution::LoadAll),
            Err(GuardError::IdExhausted)));
        let prepared = batch().prepare_guarded(&[], &existing, 21, slots, Resolution::Replace).unwrap();
        assert_eq!(prepared.stats.replaced, 2);
        assert_eq!(prepared.waypoints[0].id, 20);
        assert!(!Arc::ptr_eq(&prepared.waypoints[0], &existing[0]));
        assert_eq!(existing.len(), 1);
    }

    #[test]
    fn batch_assigns_ids_after_background_session_changes() {
        let mut pending = batch();
        let mut tracks = Vec::new();
        let mut waypoints = vec![Arc::new(wp(20, "sync", 10.0, 20.0))];
        let mut next = 21;
        pending.assign_ids(next);
        let stats = pending.apply(&mut tracks, &mut waypoints, &mut next, Resolution::LoadAll);
        assert_eq!(stats.added, 4);
        assert_eq!(waypoints.iter().map(|wp| wp.id).collect::<Vec<_>>(), vec![20, 21, 22, 23, 24]);
        assert_eq!(next, 25);
    }

    #[test]
    fn append_full_duplicate_skips_even_with_different_session_id_and_source() {
        let original = wp(1, "A", 83.123456, 54.987654);
        let mut incoming = original.clone();
        incoming.id = 55;
        incoming.source = FileSource::File { path: PathBuf::from("different.wpt"), read_only: false };
        let (merged, stats) = merge_for_wpt_append(vec![original.clone()], &[&incoming]);
        assert_eq!(stats, AppendStats { added: 0, replaced: 0, skipped: 1 });
        assert_eq!(merged.len(), 1);
        assert_eq!(merged[0].id, original.id);
    }

    #[test]
    fn append_same_name_and_coordinate_updates_other_fields_in_place() {
        let before = wp(1, "A", 83.123456, 54.987654);
        let unrelated = wp(2, "B", 84.0, 55.0);
        let mut revised = wp(33, "A", 83.12345641, 54.98765441);
        revised.description = Some("updated description".into());
        revised.category_code = Some("new-category".into());
        revised.azimuth = Some(123);
        revised.bg_color = [10, 20, 30];
        let (merged, stats) = merge_for_wpt_append(vec![before, unrelated], &[&revised]);
        assert_eq!(stats, AppendStats { added: 0, replaced: 1, skipped: 0 });
        assert_eq!(merged.len(), 2);
        assert_eq!(merged[0].id, 1);
        assert_eq!(merged[0].description.as_deref(), Some("updated description"));
        assert_eq!(merged[0].category_code.as_deref(), Some("new-category"));
        assert_eq!(merged[0].azimuth, Some(123));
        assert_eq!(merged[0].bg_color, [10, 20, 30]);
        assert_eq!(merged[1].name, "B");
    }

    #[test]
    fn append_same_coordinate_different_name_keeps_both() {
        let first = wp(1, "A", 83.123456, 54.987654);
        let second = wp(2, "B", 83.12345641, 54.98765441);
        let (merged, stats) = merge_for_wpt_append(vec![first], &[&second]);
        assert_eq!(stats, AppendStats { added: 1, replaced: 0, skipped: 0 });
        assert_eq!(merged.iter().map(|w| w.name.as_str()).collect::<Vec<_>>(), vec!["A", "B"]);
    }

    #[test]
    fn append_mixed_batch_last_update_wins_and_exact_repeats_are_skipped() {
        let old = wp(1, "A", 83.123456, 54.987654);
        let mut update1 = old.clone();
        update1.description = Some("first".into());
        let mut update2 = old.clone();
        update2.description = Some("last".into());
        let different_name = wp(9, "B", 83.123456, 54.987654);
        let (merged, stats) = merge_for_wpt_append(vec![old], &[
            &update1, &update1, &different_name, &update2,
        ]);
        assert_eq!(stats, AppendStats { added: 1, replaced: 2, skipped: 1 });
        assert_eq!(merged.len(), 2);
        assert_eq!(merged[0].description.as_deref(), Some("last"));
        assert_eq!(merged[1].name, "B");
    }



    #[test]
    fn append_rejects_non_wpt_output_with_typed_error() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("unchanged.gpx");
        let bytes = b"original bytes";
        std::fs::write(&path, bytes).unwrap();
        assert_eq!(append_to_wpt_file(&path, &[&wp(1, "A", 83.0, 54.0)], 100),
            Err(Error::UnsupportedOutput("gpx".into())));
        assert_eq!(std::fs::read(&path).unwrap().as_slice(), bytes);
    }

    #[test]
    fn append_rejects_partially_parsed_file_without_rewriting_it() {
        use std::time::{SystemTime, UNIX_EPOCH};
        let stamp = SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_nanos();
        let path = std::env::temp_dir().join(format!("foxy-partial-{stamp}-{}.wpt", std::process::id()));
        let original = wp(1, "A", 83.0, 54.0);
        crate::geodata::save_wpt(&[&original], &path).unwrap();
        let mut damaged = std::fs::read(&path).unwrap();
        damaged.extend_from_slice(b"not a valid waypoint row\r\n");
        std::fs::write(&path, &damaged).unwrap();
        let error = append_to_wpt_file(&path, &[&original], 100).unwrap_err();
        assert!(!error.to_string().is_empty());
        assert_eq!(std::fs::read(&path).unwrap(), damaged);
        std::fs::remove_file(path).unwrap();
    }

    #[test]
    fn append_name_uses_wpt_on_disk_spelling_after_roundtrip() {
        let saved = wp(1, "CЛЕД;1", 83.0, 54.0);
        let mut incoming = wp(2, "СЛЕД,1", 83.0, 54.0); // Cyrillic 'С' and a comma
        let (merged, stats) = merge_for_wpt_append(vec![saved.clone()], &[&incoming]);
        assert_eq!(stats, AppendStats { added: 0, replaced: 0, skipped: 1 });
        assert_eq!(merged.len(), 1);
        incoming.description = Some("new".into());
        let (merged, stats) = merge_for_wpt_append(vec![saved], &[&incoming]);
        assert_eq!(stats, AppendStats { added: 0, replaced: 1, skipped: 0 });
        assert_eq!(merged.len(), 1);
        assert_eq!(merged[0].description.as_deref(), Some("new"));
    }

    #[test]
    fn append_file_noop_preserves_original_bytes_and_updates_on_change() {
        use std::time::{SystemTime, UNIX_EPOCH};
        let stamp = SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_nanos();
        let path = std::env::temp_dir().join(format!("foxy-append-{stamp}-{}.wpt", std::process::id()));
        let initial = wp(1, "A", 83.123456, 54.987654);
        crate::geodata::save_wpt(&[&initial], &path).unwrap();
        let bytes = std::fs::read(&path).unwrap();
        let mut id = 10;
        let loaded = crate::geodata::load_user_file(&path, &mut id).unwrap();
        let same = &loaded.waypoints[0];
        let stats = append_to_wpt_file(&path, &[same], 100).unwrap();
        assert_eq!(stats, AppendStats { added: 0, replaced: 0, skipped: 1 });
        assert_eq!(std::fs::read(&path).unwrap(), bytes);
        let mut updated = (*same).clone();
        updated.description = Some("changed".into());
        let stats = append_to_wpt_file(&path, &[&updated], 100).unwrap();
        assert_eq!(stats, AppendStats { added: 0, replaced: 1, skipped: 0 });
        let mut id = 10;
        let reloaded = crate::geodata::load_user_file(&path, &mut id).unwrap();
        assert_eq!(reloaded.waypoints.len(), 1);
        assert_eq!(reloaded.waypoints[0].description.as_deref(), Some("changed"));
        std::fs::remove_file(path).unwrap();
    }

    #[test]
    fn conflicts_reported_once_for_whole_batch() {
        let existing = vec![Arc::new(wp(1, "existing", 40.0, 50.0))];
        let conflicts = batch().find_conflicts(&existing);
        assert_eq!(conflicts.total, 2);
        assert_eq!(conflicts.files, vec![("first.wpt".into(), 1), ("second.WPT".into(), 1)]);
    }

    #[test]
    fn skip_filters_session_duplicates_and_duplicates_between_files() {
        let mut tracks = vec![];
        let mut waypoints = vec![Arc::new(wp(1, "existing", 40.0, 50.0))];
        let mut next_id = 11;
        let stats = batch().apply(&mut tracks, &mut waypoints, &mut next_id, Resolution::Skip);
        assert_eq!(stats, Stats { added: 2, replaced: 0, skipped: 2 });
        assert_eq!(waypoints.len(), 3);
        assert_eq!(waypoints[0].id, 1);
        assert_eq!(waypoints[0].name, "existing");
        assert_eq!(waypoints[1].name, "new-B");
        assert_eq!(next_id, 15);
    }

    #[test]
    fn replace_keeps_existing_id_and_uses_last_file_for_batch_collisions() {
        let mut tracks = vec![];
        let mut waypoints = vec![Arc::new(wp(1, "existing", 40.0, 50.0))];
        let mut next_id = 11;
        let stats = batch().apply(&mut tracks, &mut waypoints, &mut next_id, Resolution::Replace);
        assert_eq!(stats, Stats { added: 2, replaced: 2, skipped: 0 });
        assert_eq!(waypoints.len(), 3);
        assert_eq!(waypoints[0].id, 1);
        assert_eq!(waypoints[0].name, "existing");
        assert_eq!(waypoints[1].name, "new-B");
        assert_eq!(waypoints[1].id, 12);
    }

    #[test]
    fn load_all_preserves_every_duplicate() {
        let mut tracks = vec![];
        let mut waypoints = vec![Arc::new(wp(1, "existing", 40.0, 50.0))];
        let mut next_id = 11;
        let stats = batch().apply(&mut tracks, &mut waypoints, &mut next_id, Resolution::LoadAll);
        assert_eq!(stats, Stats { added: 4, replaced: 0, skipped: 0 });
        assert_eq!(waypoints.len(), 5);
    }

    #[test]
    fn all_duplicates_skipped_is_noop_and_does_not_advance_ids() {
        let existing = vec![Arc::new(wp(1, "same", 40.0, 50.0))];
        let batch = Batch { files: vec![file("d.wpt", vec![wp(3, "same", 40.0, 50.0)])], next_id: 4 };
        assert!(!batch.would_change(&existing, Resolution::Skip));
        assert!(batch.would_change(&existing, Resolution::Replace));
        assert!(batch.would_change(&existing, Resolution::LoadAll));
    }

    #[test]
    fn gpx_points_with_different_names_are_not_filtered() {
        let mut tracks = vec![];
        let mut waypoints = vec![Arc::new(wp(1, "existing", 40.0, 50.0))];
        let mut next_id = 11;
        let batch = Batch { files: vec![file("data.gpx", vec![wp(11, "gpx", 40.0, 50.0)])], next_id: 12 };
        assert_eq!(batch.find_conflicts(&waypoints).total, 0);
        let stats = batch.apply(&mut tracks, &mut waypoints, &mut next_id, Resolution::Skip);
        assert_eq!(stats.added, 1);
        assert_eq!(waypoints.len(), 2);
    }

    #[test]
    fn repeated_gpx_waypoints_use_existing_conflict_resolutions() {
        let original = Arc::new(wp(1, "same", 40.0, 50.0));
        let batch = Batch {
            files: vec![file("repeat.GPX", vec![wp(2, "same", 40.0, 50.0)])],
            next_id: 3,
        };
        let conflicts = batch.find_conflicts(&[original.clone()]);
        assert_eq!(conflicts.total, 1);
        assert_eq!(conflicts.files, vec![("repeat.GPX".into(), 1)]);
        assert_eq!(batch.checked_waypoint_count(), 1);
        assert!(!batch.would_change(&[original.clone()], Resolution::Skip));
        assert!(batch.would_change(&[original.clone()], Resolution::Replace));
        assert!(batch.would_change(&[original.clone()], Resolution::LoadAll));

        for (resolution, expected, count) in [
            (Resolution::Skip, Stats { added: 0, replaced: 0, skipped: 1 }, 1),
            (Resolution::Replace, Stats { added: 0, replaced: 1, skipped: 0 }, 1),
            (Resolution::LoadAll, Stats { added: 1, replaced: 0, skipped: 0 }, 2),
        ] {
            let mut tracks = vec![];
            let mut waypoints = vec![original.clone()];
            let mut next_id = 2;
            let stats = batch.clone().apply(&mut tracks, &mut waypoints, &mut next_id, resolution);
            assert_eq!(stats, expected);
            assert_eq!(waypoints.len(), count);
            assert_eq!(waypoints[0].id, 1);
        }
    }

    #[test]
    fn duplicate_gpx_with_track_imports_track_but_skips_existing_points() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("mixed.gpx");
        std::fs::write(&path, r#"<?xml version="1.0"?>
<gpx version="1.1" creator="test" xmlns="http://www.topografix.com/GPX/1/1">
  <wpt lat="50" lon="40"><name>Test</name><ele>123.5</ele><desc>Note</desc></wpt>
  <trk><name>Test track</name><trkseg>
    <trkpt lat="50" lon="40"/><trkpt lat="50.001" lon="40.001"/>
  </trkseg></trk>
</gpx>"#).unwrap();
        let mut tracks = vec![];
        let mut waypoints = vec![];
        let mut next_id = 1;
        for (index, expected) in [
            Stats { added: 2, replaced: 0, skipped: 0 },
            Stats { added: 1, replaced: 0, skipped: 1 },
            Stats { added: 1, replaced: 0, skipped: 1 },
        ].into_iter().enumerate() {
            let job = crate::geodata_import::Job::new(1);
            let mut batch = crate::geodata_import::parse(vec![path.clone()], None, &job).unwrap().batch;
            assert_eq!(batch.files[0].content.tracks.len(), 1);
            assert_eq!(batch.files[0].content.waypoints.len(), 1);
            assert_eq!(batch.find_conflicts(&waypoints).total, if index > 0 { 1 } else { 0 });
            assert!(batch.would_change(&waypoints, Resolution::Skip));
            batch.assign_ids(next_id);
            let stats = batch.apply(&mut tracks, &mut waypoints, &mut next_id, Resolution::Skip);
            assert_eq!(stats, expected);
            assert_eq!(tracks.len(), index + 1);
            assert_eq!(waypoints.len(), 1);
            assert_eq!(waypoints[0].id, 2);
        }
    }

    #[test]
    fn gpx_conflicts_between_files_preserve_distinct_properties() {
        let a = wp(1, "same", 40.0, 50.0);
        let mut different = a.clone();
        different.id = 3;
        different.description = Some("other description".into());
        let mut repeat = a.clone();
        repeat.id = 2;
        let batch = Batch {
            files: vec![file("first.gpx", vec![a]), file("second.gpx", vec![repeat, different])],
            next_id: 4,
        };
        let conflicts = batch.find_conflicts(&[]);
        assert_eq!(conflicts.total, 1);
        assert_eq!(conflicts.files, vec![("second.gpx".into(), 1)]);
        let mut tracks = vec![];
        let mut waypoints = vec![];
        let mut next_id = 1;
        let stats = batch.apply(&mut tracks, &mut waypoints, &mut next_id, Resolution::Skip);
        assert_eq!(stats, Stats { added: 2, replaced: 0, skipped: 1 });
        assert_eq!(waypoints.len(), 2);
        assert_eq!(waypoints[1].description.as_deref(), Some("other description"));
    }

    #[test]
    fn other_import_formats_keep_existing_policy() {
        let existing = vec![Arc::new(wp(1, "same", 40.0, 50.0))];
        let batch = Batch { files: vec![file("data.kml", vec![wp(2, "same", 40.0, 50.0)])], next_id: 3 };
        assert_eq!(batch.find_conflicts(&existing).total, 0);
        assert!(batch.would_change(&existing, Resolution::Skip));
        let mut tracks = vec![];
        let mut waypoints = existing;
        let mut next_id = 2;
        let stats = batch.apply(&mut tracks, &mut waypoints, &mut next_id, Resolution::Skip);
        assert_eq!(stats, Stats { added: 1, replaced: 0, skipped: 0 });
        assert_eq!(waypoints.len(), 2);
    }

    #[test]
    fn coordinate_rounding_matches_wpt_six_decimal_precision() {
        assert_eq!(coord_key(44.12345641, 55.12345641), coord_key(44.123456, 55.123456));
        assert_eq!(coord_key(-44.12345641, -55.12345641), coord_key(-44.123456, -55.123456));
        assert_ne!(coord_key(44.123456, 55.0), coord_key(44.123457, 55.0));
        assert_eq!(coord_key(f64::NAN, 55.0), None);
    }

    #[test]
    fn wpt_six_decimal_roundtrip_is_detected_and_skipped() {
        // A point originally created at higher precision is saved as six
        // decimals in WPT. The import must still recognize it in the session.
        let lat = 55.12345641;
        let lon = 44.76543241;
        let original = vec![Arc::new(wp(1, "from-wpt", lon, lat))];
        let source = geoio::Waypoint {
            name: "from-wpt".into(), lat, lon, ele_m: None, time: None,
            description: String::new(),
            bg_color: [0, 255, 255], text_color: [0, 0, 0],
        };
        let encoded = geoio::wpt::write(&[source], geoio::text::Encoding::Utf8);
        let imported = geoio::wpt::read(&encoded).unwrap().waypoints.remove(0);
        assert_ne!(imported.lat, lat);
        assert_ne!(imported.lon, lon);

        let batch = Batch {
            files: vec![file("roundtrip.wpt", vec![wp(2, "from-wpt", imported.lon, imported.lat)])],
            next_id: 3,
        };
        assert_eq!(batch.find_conflicts(&original).total, 1);
        assert!(!batch.would_change(&original, Resolution::Skip));

        let mut tracks = vec![];
        let mut waypoints = original;
        let mut next_id = 2;
        let stats = batch.apply(&mut tracks, &mut waypoints, &mut next_id, Resolution::Skip);
        assert_eq!(stats, Stats { added: 0, replaced: 0, skipped: 1 });
        assert_eq!(waypoints.len(), 1);
        assert_eq!(waypoints[0].name, "from-wpt");
    }

    #[test]
    fn modified_gpx_saved_as_wpt_matches_on_import_and_append() {
        let dir = tempfile::tempdir().unwrap();
        let gpx_path = dir.path().join("recorded.gpx");
        let wpt_path = dir.path().join("edited.WPT");
        std::fs::write(&gpx_path, br#"<gpx version="1.1" creator="test" xmlns="http://www.topografix.com/GPX/1/1"><wpt lat="55.12345641" lon="83.12345641"><name>GPS</name><ele>123.456</ele><time>2026-01-02T03:04:05.123Z</time></wpt></gpx>"#).unwrap();
        let mut next = 1;
        let mut original = crate::geodata::load_user_file(&gpx_path, &mut next).unwrap().waypoints.remove(0);
        original.name = "СЛЕД,1".into();
        original.description = Some("Слева, у реки".into());
        original.category_code = Some("camera".into());
        original.azimuth = Some(42);
        original.bg_color = [10, 20, 30];
        crate::geodata::save_wpt(&[&original], &wpt_path).unwrap();
        let before = std::fs::read(&wpt_path).unwrap();
        let content = crate::geodata::load_user_file(&wpt_path, &mut next).unwrap();
        let saved = &content.waypoints[0];
        assert_ne!(saved.source, original.source);
        assert_ne!(saved.name, original.name);
        assert_ne!(saved.ele, original.ele);
        assert_ne!(saved.time, original.time);
        assert!(!same_wpt_fields(&original, saved));
        let batch = Batch { files: vec![ImportedFile { path: wpt_path.clone(), content }], next_id: next };
        let existing = vec![Arc::new(original.clone())];
        assert_eq!(batch.find_conflicts(&existing).total, 1);
        assert!(!batch.would_change(&existing, Resolution::Skip));
        for (resolution, expected, count) in [
            (Resolution::Skip, Stats { added: 0, replaced: 0, skipped: 1 }, 1),
            (Resolution::Replace, Stats { added: 0, replaced: 1, skipped: 0 }, 1),
            (Resolution::LoadAll, Stats { added: 1, replaced: 0, skipped: 0 }, 2),
        ] {
            let mut tracks = vec![];
            let mut waypoints = existing.clone();
            let stats = batch.clone().apply(&mut tracks, &mut waypoints, &mut next, resolution);
            assert_eq!(stats, expected);
            assert_eq!(waypoints.len(), count);
            assert_eq!(waypoints[0].id, original.id);
            if resolution != Resolution::Replace { assert!(Arc::ptr_eq(&waypoints[0], &existing[0])); }
        }
        let stats = append_to_wpt_file(&wpt_path, &[&original], 100).unwrap();
        assert_eq!(stats, AppendStats { added: 0, replaced: 0, skipped: 1 });
        assert_eq!(std::fs::read(&wpt_path).unwrap(), before);
        original.description = Some("Actual edit".into());
        assert_eq!(append_to_wpt_file(&wpt_path, &[&original], 100).unwrap(),
            AppendStats { added: 0, replaced: 1, skipped: 0 });
        let reloaded = crate::geodata::load_user_file(&wpt_path, &mut next).unwrap();
        assert_eq!(reloaded.waypoints.len(), 1);
        assert_eq!(reloaded.waypoints[0].description.as_deref(), Some("Actual edit"));
    }

    #[test]
    fn source_and_id_do_not_affect_import_or_append_comparison() {
        let mut old = wp(1, "A", 83.0, 55.0);
        let mut incoming = old.clone();
        incoming.id = 99;
        incoming.source = FileSource::File { path: "export.wpt".into(), read_only: false };
        for source in [FileSource::New,
            FileSource::File { path: "recorded.gpx".into(), read_only: true },
            FileSource::File { path: "old.wpt".into(), read_only: false },
            FileSource::Synced { path: "managed.wpt".into() }] {
            old.source = source;
            let existing = vec![Arc::new(old.clone())];
            for ext in ["wpt", "gpx"] {
                let batch = Batch { files: vec![file(&format!("input.{ext}"), vec![incoming.clone()])], next_id: 100 };
                assert_eq!(batch.find_conflicts(&existing).total, 1);
                assert!(!batch.would_change(&existing, Resolution::Skip));
            }
            let (merged, stats) = merge_for_wpt_append(vec![old.clone()], &[&incoming]);
            assert_eq!(stats, AppendStats { added: 0, replaced: 0, skipped: 1 });
            assert_eq!(merged[0], old);
        }
    }

    #[test]
    fn wpt_comparison_preserves_real_edits_and_non_wpt_precision() {
        let mut original = wp(1, "A", 83.0, 55.0);
        original.ele = Some(123.456);
        original.time = Some(1_767_326_645.123);
        original.description = Some("note, left".into());
        let stored = crate::geodata::wpt_comparison_record(&original).unwrap();
        assert!(same_import_fields(&original, &stored, true));
        assert!(!same_import_fields(&original, &stored, false));
        assert!(same_wpt_stored_fields(&original, &stored, true));
        // Missing inferred zone/offset on a live edited point is permitted;
        // an explicit, different offset in a WPT record is not.
        assert!(stored.utc_offset_minutes.is_some());
        let mut changes = Vec::new();
        let mut p = stored.clone(); p.name = "B".into(); changes.push(p);
        let mut p = stored.clone(); p.description = Some("Different".into()); changes.push(p);
        let mut p = stored.clone(); p.ele = p.ele.map(|v| v + 1.0); changes.push(p);
        let mut p = stored.clone(); p.ele = None; changes.push(p);
        let mut p = stored.clone(); p.time = p.time.map(|v| v + 1.0); changes.push(p);
        let mut p = stored.clone(); p.time = None; changes.push(p);
        let mut p = stored.clone(); p.bg_color = [1, 2, 3]; changes.push(p);
        let mut p = stored.clone(); p.text_color = [4, 5, 6]; changes.push(p);
        let mut p = stored.clone(); p.category_code = Some("camera".into()); changes.push(p);
        let mut p = stored.clone(); p.azimuth = Some(42); changes.push(p);
        let mut p = stored.clone(); p.visible = false; changes.push(p);
        let mut p = stored.clone(); p.symbol = Some("flag".into()); changes.push(p);
        let mut p = stored.clone(); p.utc_offset_minutes = Some(0); changes.push(p);
        let mut p = stored.clone(); p.timezone_id = Some("UTC".into()); changes.push(p);
        for changed in changes {
            assert!(!same_import_fields(&original, &changed, true), "changed field: {changed:?}");
            assert!(!same_wpt_stored_fields(&original, &changed, true), "changed field: {changed:?}");
        }
        // Externally produced WPTs may carry a more precise elevation than
        // this writer. Import must compare against that actual stored value.
        let mut more_precise = stored.clone();
        more_precise.ele = stored.ele.map(|v| v + 0.001);
        assert!(!same_import_fields(&original, &more_precise, true));
    }

    #[test]
    fn same_coordinates_with_different_fields_are_not_duplicates() {
        let original = Arc::new(wp(1, "same-location", 82.9, 55.5));
        let renamed = wp(2, "other-name", 82.9, 55.5);
        let mut reclassified = wp(3, "same-location", 82.9, 55.5);
        reclassified.category_code = Some("camera".into());
        let mut recolored = wp(4, "same-location", 82.9, 55.5);
        recolored.bg_color = [10, 20, 30];
        let mut described = wp(5, "same-location", 82.9, 55.5);
        described.description = Some("Different note".into());
        let mut retimed = wp(6, "same-location", 82.9, 55.5);
        retimed.time = Some(1_700_000_000.0);
        let batch = Batch {
            files: vec![file("changes.wpt", vec![renamed, reclassified, recolored, described, retimed])],
            next_id: 7,
        };
        assert_eq!(batch.find_conflicts(&[original.clone()]).total, 0);
        let mut tracks = vec![];
        let mut waypoints = vec![original];
        let mut next_id = 2;
        let stats = batch.apply(&mut tracks, &mut waypoints, &mut next_id, Resolution::Skip);
        assert_eq!(stats, Stats { added: 5, replaced: 0, skipped: 0 });
        assert_eq!(waypoints.len(), 6);
    }

    #[test]
    fn all_retained_wpt_fields_participate_in_duplicate_check() {
        let original = wp(1, "base", 82.9, 55.5);
        let mut other = original.clone();
        other.id = 42;
        other.source = FileSource::File { path: PathBuf::from("another.wpt"), read_only: false };
        assert!(same_wpt_fields(&original, &other), "ID and source path are not WPT fields");

        let mut modified = original.clone();
        modified.ele = Some(100.0);
        assert!(!same_wpt_fields(&original, &modified));
        modified = original.clone();
        modified.symbol = Some("mark".into());
        assert!(!same_wpt_fields(&original, &modified));
        modified = original.clone();
        modified.text_color = [1, 2, 3];
        assert!(!same_wpt_fields(&original, &modified));
        modified = original.clone();
        modified.azimuth = Some(180);
        assert!(!same_wpt_fields(&original, &modified));
        modified = original.clone();
        modified.utc_offset_minutes = Some(420);
        assert!(!same_wpt_fields(&original, &modified));
        modified = original.clone();
        modified.timezone_id = Some("Asia/Novosibirsk".into());
        assert!(!same_wpt_fields(&original, &modified));
        modified = original.clone();
        modified.visible = false;
        assert!(!same_wpt_fields(&original, &modified));
    }

    #[test]
    fn identical_points_in_different_files_count_once_for_each_repeat() {
        let batch = Batch {
            files: vec![
                file("older.wpt", vec![wp(1, "shared", 82.9, 55.5)]),
                file("newer.wpt", vec![
                    wp(2, "shared", 82.9, 55.5),
                    wp(3, "different", 82.9, 55.5),
                ]),
            ],
            next_id: 4,
        };
        let conflicts = batch.find_conflicts(&[]);
        assert_eq!(conflicts.total, 1);
        assert_eq!(conflicts.files, vec![("newer.wpt".into(), 1)]);
        let mut waypoints = vec![];
        let mut tracks = vec![];
        let mut next_id = 1;
        let stats = batch.apply(&mut tracks, &mut waypoints, &mut next_id, Resolution::Skip);
        assert_eq!(stats, Stats { added: 2, replaced: 0, skipped: 1 });
        assert_eq!(waypoints.len(), 2);
    }

    #[test]
    fn older_subset_and_seven_new_points_import_only_new() {
        let old: Vec<_> = (0..26).map(|i| {
            Arc::new(wp(i + 1, &format!("point-{i}"), 82.9 + i as f64 / 1000.0, 55.5))
        }).collect();
        let incoming: Vec<_> = (0..33).map(|i| {
            wp(i + 50, &format!("point-{i}"), 82.9 + i as f64 / 1000.0, 55.5)
        }).collect();
        let batch = Batch { files: vec![file("newer.wpt", incoming)], next_id: 84 };
        assert_eq!(batch.find_conflicts(&old).total, 26);
        let mut waypoints = old;
        let mut tracks = vec![];
        let mut next_id = 27;
        let stats = batch.apply(&mut tracks, &mut waypoints, &mut next_id, Resolution::Skip);
        assert_eq!(stats, Stats { added: 7, replaced: 0, skipped: 26 });
        assert_eq!(waypoints.len(), 33);
    }

}
