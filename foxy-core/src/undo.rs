//! RAM-bounded undo history. Track versions share unchanged geometry; older
//! states are serialized to private MessagePack files and read on demand.
use std::collections::{HashMap, HashSet};
use std::fs::{self, File, OpenOptions};
use std::io::{self, BufRead, BufReader, BufWriter, Write};
use std::path::PathBuf;
use std::sync::Arc;
use std::time::{SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};

use crate::domain::{self, Track, Waypoint};
use crate::sync_policy::Slots;

#[derive(Clone)]
pub struct UndoState {
    pub tracks: Vec<Arc<domain::Track>>,
    pub waypoints: Vec<Arc<domain::Waypoint>>,
    pub next_id: u64,
    pub label: String,
}

const MAX_RAM_STEPS: usize = 6;
const MAX_RAM_HISTORY_BYTES: usize = 128 * 1024 * 1024;
const MAX_DISK_HISTORY_BYTES: u64 = 2 * 1024 * 1024 * 1024;

pub enum HistoryEntry {
    Memory(UndoState),
    Disk(DiskSlot),
}

pub struct DiskSlot {
    path: PathBuf,
    bytes: u64,
}

impl Drop for DiskSlot {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.path);
    }
}

#[derive(Default)]
pub struct UndoStorage {
    directory: Option<PathBuf>,
    sequence: u64,
}

impl Drop for UndoStorage {
    fn drop(&mut self) {
        if let Some(dir) = &self.directory {
            let _ = fs::remove_dir_all(dir);
        }
    }
}

#[derive(Serialize)]
struct SnapshotRef<'a> {
    tracks: Vec<&'a Track>,
    waypoints: Vec<&'a Waypoint>,
    next_id: u64,
    label: &'a str,
}

#[derive(Deserialize)]
struct SnapshotOwned {
    tracks: Vec<Track>,
    waypoints: Vec<Waypoint>,
    next_id: u64,
    label: String,
}

impl UndoStorage {
    fn directory(&mut self) -> io::Result<&PathBuf> {
        if self.directory.is_none() {
            let base = std::env::temp_dir();
            let stamp = SystemTime::now().duration_since(UNIX_EPOCH)
                .unwrap_or_default().as_nanos();
            for attempt in 0..100u32 {
                let path = base.join(format!(
                    "foxy-undo-{}-{stamp}-{attempt}", std::process::id()
                ));
                match fs::create_dir(&path) {
                    Ok(()) => {
                        // Undo data can contain private geographic locations.
                        #[cfg(unix)] {
                            use std::os::unix::fs::PermissionsExt;
                            if let Err(err) = fs::set_permissions(
                                &path, fs::Permissions::from_mode(0o700)
                            ) {
                                let _ = fs::remove_dir(&path);
                                return Err(err);
                            }
                        }
                        self.directory = Some(path);
                        break;
                    }
                    Err(e) if e.kind() == io::ErrorKind::AlreadyExists => continue,
                    Err(e) => return Err(e),
                }
            }
        }
        self.directory.as_ref().ok_or_else(|| io::Error::new(
            io::ErrorKind::AlreadyExists, "cannot create private undo directory"
        ))
    }

    fn spill(&mut self, state: &UndoState) -> io::Result<DiskSlot> {
        let sequence = self.sequence;
        let path = self.directory()?.join(format!("{:016x}.mpk", sequence));
        self.sequence = self.sequence.wrapping_add(1);
        let file = OpenOptions::new().write(true).create_new(true).open(&path)?;
        let result = (|| -> io::Result<()> {
            let mut writer = BufWriter::with_capacity(64 * 1024, file);
            let snapshot = SnapshotRef {
                tracks: state.tracks.iter().map(Arc::as_ref).collect(),
                waypoints: state.waypoints.iter().map(Arc::as_ref).collect(),
                next_id: state.next_id,
                label: &state.label,
            };
            rmp_serde::encode::write(&mut writer, &snapshot).map_err(io::Error::other)?;
            writer.flush()
        })();
        if let Err(err) = result {
            let _ = fs::remove_file(&path);
            return Err(err);
        }
        let bytes = match fs::metadata(&path) {
            Ok(metadata) => metadata.len(),
            Err(error) => {
                let _ = fs::remove_file(&path);
                return Err(error);
            }
        };
        if bytes > MAX_DISK_HISTORY_BYTES {
            let _ = fs::remove_file(&path);
            return Err(io::Error::other("undo snapshot exceeds disk history limit"));
        }
        Ok(DiskSlot { path, bytes })
    }
}

/// A failed read must not consume the history step: the user can retry.
fn read_last(stack: &[HistoryEntry]) -> io::Result<Option<UndoState>> {
    match stack.last() {
        None => Ok(None),
        Some(HistoryEntry::Memory(state)) => Ok(Some(state.clone())),
        Some(HistoryEntry::Disk(slot)) => {
            let input = File::open(&slot.path)?;
            let mut reader = BufReader::with_capacity(64 * 1024, input);
            let snapshot: SnapshotOwned = rmp_serde::decode::from_read(&mut reader)
                .map_err(io::Error::other)?;
            if !reader.fill_buf()?.is_empty() {
                return Err(io::Error::new(io::ErrorKind::InvalidData, "trailing undo snapshot data"));
            }
            let tracks = snapshot.tracks.into_iter().map(|mut track| {
                domain::recompute_track_stats(&mut track);
                Arc::new(track)
            }).collect();
            Ok(Some(UndoState { tracks,
                waypoints: snapshot.waypoints.into_iter().map(Arc::new).collect(),
                next_id: snapshot.next_id, label: snapshot.label }))
        }
    }
}

pub fn pop(stack: &mut Vec<HistoryEntry>) -> io::Result<Option<UndoState>> {
    let state = read_last(stack)?;
    if state.is_some() { stack.pop(); }
    Ok(state)
}

// Count each Track and geometry allocation independently, excluding any
// allocation already owned by the live session. Each snapshot still owns its
// own pointer arrays and label. Allocator and derived-cache overhead is excluded.
fn snapshot_buffer_bytes(state: &UndoState) -> usize {
    state.tracks.capacity().saturating_mul(std::mem::size_of::<Arc<Track>>())
        .saturating_add(state.waypoints.capacity().saturating_mul(std::mem::size_of::<Arc<Waypoint>>()))
        .saturating_add(state.label.capacity())
}

fn source_buffer_bytes(source: &domain::FileSource) -> usize {
    match source {
        domain::FileSource::File { path, .. } | domain::FileSource::Synced { path } => path.capacity(),
        domain::FileSource::New => 0,
    }
}

fn history_ram_bytes(
    undo: &[HistoryEntry], redo: &[HistoryEntry],
    live_tracks: &[Arc<Track>], live_waypoints: &[Arc<Waypoint>],
) -> usize {
    let live_t: HashSet<usize> = live_tracks.iter()
        .map(|v| Arc::as_ptr(v) as usize).collect();
    let live_g: HashSet<usize> = live_tracks.iter()
        .map(|v| v.segments.identity() as usize).collect();
    let live_w: HashSet<usize> = live_waypoints.iter()
        .map(|v| Arc::as_ptr(v) as usize).collect();
    let mut seen_t = HashSet::new();
    let mut seen_g = HashSet::new();
    let mut seen_w = HashSet::new();
    let mut total = 0usize;
    for entry in undo.iter().chain(redo.iter()) {
        let HistoryEntry::Memory(state) = entry else { continue };
        total = total.saturating_add(snapshot_buffer_bytes(state));
        for track in &state.tracks {
            let ptr = Arc::as_ptr(track) as usize;
            if live_t.contains(&ptr) || !seen_t.insert(ptr) { continue; }
            let size = std::mem::size_of::<Track>()
                + track.name.capacity() + track.props.description.capacity()
                + track.props.date_str.capacity() + track.props.callsign.capacity()
                + track.props.suffix.capacity() + source_buffer_bytes(&track.source);
            total = total.saturating_add(size);
            let geometry = track.segments.identity() as usize;
            if !live_g.contains(&geometry) && seen_g.insert(geometry) {
                total = total.saturating_add(track.segments.allocated_bytes());
            }
        }
        for point in &state.waypoints {
            let ptr = Arc::as_ptr(point) as usize;
            if live_w.contains(&ptr) || !seen_w.insert(ptr) { continue; }
            let size = std::mem::size_of::<Waypoint>() + point.name.capacity()
                + point.symbol.as_ref().map_or(0, String::capacity)
                + point.description.as_ref().map_or(0, String::capacity)
                + point.category_code.as_ref().map_or(0, String::capacity)
                + point.timezone_id.as_ref().map_or(0, String::capacity)
                + source_buffer_bytes(&point.source);
            total = total.saturating_add(size);
        }
    }
    total
}

pub fn memory_stats(
    undo: &[HistoryEntry], redo: &[HistoryEntry],
    live_tracks: &[Arc<Track>], live_waypoints: &[Arc<Waypoint>],
) -> (usize, u64) {
    (history_ram_bytes(undo, redo, live_tracks, live_waypoints), disk_bytes(undo, redo))
}

fn ram_entries(stack: &[HistoryEntry]) -> usize {
    stack.iter().filter(|entry| matches!(entry, HistoryEntry::Memory(_))).count()
}

fn oldest_ram_index(stack: &[HistoryEntry]) -> Option<usize> {
    stack.iter().position(|entry| matches!(entry, HistoryEntry::Memory(_)))
}

fn disk_bytes(undo: &[HistoryEntry], redo: &[HistoryEntry]) -> u64 {
    undo.iter().chain(redo).fold(0u64, |total, entry| total.saturating_add(
        match entry {
            HistoryEntry::Disk(slot) => slot.bytes,
            HistoryEntry::Memory(_) => 0,
        }
    ))
}

/// Keep a few nearby steps hot and offload historic versions under pressure.
/// Write failures keep the state in RAM rather than destroying Undo history.
pub fn rebalance(
    undo: &mut Vec<HistoryEntry>, redo: &mut Vec<HistoryEntry>,
    storage: &mut UndoStorage,
    live_tracks: &[Arc<Track>], live_waypoints: &[Arc<Waypoint>],
) {
    loop {
        let hot = ram_entries(undo) + ram_entries(redo);
        if hot <= MAX_RAM_STEPS
            && history_ram_bytes(undo, redo, live_tracks, live_waypoints)
                <= MAX_RAM_HISTORY_BYTES
        {
            break;
        }
        let u = oldest_ram_index(undo);
        let r = oldest_ram_index(redo);
        let choose_undo = match (u, r) {
            (Some(ui), Some(ri)) => undo.len() - ui >= redo.len() - ri,
            (Some(_), None) => true,
            (None, Some(_)) => false,
            (None, None) => break,
        };
        let candidate = if choose_undo {
            u.and_then(|i| undo.get_mut(i))
        } else {
            r.and_then(|i| redo.get_mut(i))
        };
        let Some(entry) = candidate else { break };
        let HistoryEntry::Memory(state) = entry else { break };
        match storage.spill(state) {
            Ok(slot) => *entry = HistoryEntry::Disk(slot),
            Err(error) => {
                eprintln!("FoxyXplorer: undo history stays in RAM: {error}");
                break;
            }
        }
        // Bound temporary disk use as well. Older states become unavailable
        // once the disk quota is exhausted, as with the existing 50-step cap.
        while disk_bytes(undo, redo) > MAX_DISK_HISTORY_BYTES {
            if let Some(i) = undo.iter().position(|v| matches!(v, HistoryEntry::Disk(_))) {
                undo.remove(i);
            } else if let Some(i) = redo.iter().position(|v| matches!(v, HistoryEntry::Disk(_))) {
                redo.remove(i);
            } else {
                break;
            }
        }
    }
}

/// Prepare a history transition without changing either stack or live state.
/// Current managed objects keep their actual Arc, visibility and stable ID.
/// Historical managed/received objects never return, even after dismissal or
/// when the source has fewer slots. The session's slot maps are not rolled back.
fn prepare_restore(
    live_tracks: &[Arc<Track>], live_waypoints: &[Arc<Waypoint>], next_id: u64,
    mut state: UndoState, slots: Slots<'_>,
) -> io::Result<UndoState> {
    let protected_tracks: Vec<_> = live_tracks.iter().filter(|t| slots.track_protected(t)).cloned().collect();
    let protected_wps: Vec<_> = live_waypoints.iter().filter(|w| slots.waypoint_protected(w)).cloned().collect();
    let mut occupied = HashSet::new();
    for id in protected_tracks.iter().map(|t| t.id).chain(protected_wps.iter().map(|w| w.id)) {
        if !occupied.insert(id) {
            return Err(io::Error::other("duplicate protected object ID"));
        }
    }
    let mut next = slots.id_floor(next_id.max(state.next_id), live_tracks, live_waypoints);
    next = slots.id_floor(next, &state.tracks, &state.waypoints);
    state.tracks.retain(|t| !slots.reserved(t.id) && !slots.track_protected(t));
    state.waypoints.retain(|w| !slots.reserved(w.id) && !slots.waypoint_protected(w));
    // Legacy sessions without slot metadata can contain an ID collision.
    // Keep the protected object's ID, not the historical local object's ID.
    // Allocation is checked and above all existing IDs, across both kinds.
    let mut claim = |id: u64| -> io::Result<u64> {
        if occupied.insert(id) { return Ok(id); }
        let fresh = next;
        next = next.checked_add(1).ok_or_else(|| io::Error::other("object ID limit reached"))?;
        occupied.insert(fresh);
        Ok(fresh)
    };
    for t in &mut state.tracks {
        let id = claim(t.id)?;
        if id != t.id { Arc::make_mut(t).id = id; }
    }
    for w in &mut state.waypoints {
        let id = claim(w.id)?;
        if id != w.id { Arc::make_mut(w).id = id; }
    }
    state.tracks.extend(protected_tracks);
    state.waypoints.extend(protected_wps);
    state.next_id = next;
    Ok(state)
}

/// Transfer one local Undo/Redo step while retaining live FoxySync ownership.
/// A bad disk snapshot or ID exhaustion leaves both stacks and model untouched.
/// The GUI remains responsible for selection, cache and draft invalidation.
pub fn transfer_step_with_slots(
    from: &mut Vec<HistoryEntry>, to: &mut Vec<HistoryEntry>,
    tracks: &mut Vec<Arc<Track>>, waypoints: &mut Vec<Arc<Waypoint>>, next_id: &mut u64,
    slots: Slots<'_>,
) -> io::Result<Option<String>> {
    let Some(state) = read_last(from)? else { return Ok(None); };
    let prepared = prepare_restore(tracks, waypoints, *next_id, state, slots)?;
    to.push(HistoryEntry::Memory(UndoState {
        tracks: tracks.clone(), waypoints: waypoints.clone(),
        next_id: *next_id, label: prepared.label.clone(),
    }));
    from.pop();
    *tracks = prepared.tracks;
    *waypoints = prepared.waypoints;
    *next_id = prepared.next_id;
    Ok(Some(prepared.label))
}

/// Ordinary editor history, also protecting legacy Synced sources without
/// slot metadata. Adapters with slot maps use transfer_step_with_slots.
pub fn transfer_step(
    from: &mut Vec<HistoryEntry>, to: &mut Vec<HistoryEntry>,
    tracks: &mut Vec<Arc<Track>>, waypoints: &mut Vec<Arc<Waypoint>>, next_id: &mut u64,
) -> io::Result<Option<String>> {
    let empty = HashMap::new();
    transfer_step_with_slots(from, to, tracks, waypoints, next_id, Slots { tracks: &empty, waypoints: &empty })
}

#[cfg(test)]
fn restore_snapshot(
    tracks: &mut Vec<Arc<Track>>, waypoints: &mut Vec<Arc<Waypoint>>, next_id: &mut u64, state: UndoState,
) -> String {
    let empty = HashMap::new();
    let prepared = prepare_restore(tracks, waypoints, *next_id, state, Slots { tracks: &empty, waypoints: &empty }).unwrap();
    *tracks = prepared.tracks;
    *waypoints = prepared.waypoints;
    *next_id = prepared.next_id;
    prepared.label
}

/// Record a committed edit; a new edit invalidates the redo branch.
pub fn push_state(undo: &mut Vec<HistoryEntry>, redo: &mut Vec<HistoryEntry>, state: UndoState) {
    if undo.len() >= 50 {
        undo.remove(0);
    }
    undo.push(HistoryEntry::Memory(state));
    redo.clear();
}

// Property dialogs update the live object for preview. Build the Undo state
// at commit time, substituting only the original object. This keeps changes
// to other objects (e.g. background imports) and avoids empty/cancelled steps.
pub fn track_properties_before(tracks: &[Arc<domain::Track>], backup: domain::Track)
    -> Option<Vec<Arc<domain::Track>>>
{
    let index = tracks.iter().position(|t| t.id == backup.id)?;
    let live = &tracks[index];
    if matches!(&live.source, domain::FileSource::Synced { .. })
        || (live.props == backup.props && live.name == backup.name
            && live.color == backup.color && live.source == backup.source)
    {
        return None;
    }
    let mut before = tracks.to_vec();
    before[index] = Arc::new(backup);
    Some(before)
}

pub fn waypoint_properties_before(waypoints: &[Arc<domain::Waypoint>], backup: domain::Waypoint)
    -> Option<Vec<Arc<domain::Waypoint>>>
{
    let index = waypoints.iter().position(|w| w.id == backup.id)?;
    let live = &waypoints[index];
    if matches!(&live.source, domain::FileSource::Synced { .. }) || live.as_ref() == &backup {
        return None;
    }
    let mut before = waypoints.to_vec();
    before[index] = Arc::new(backup);
    Some(before)
}

// A newly created waypoint is only committed when its properties are accepted.
pub fn waypoints_before_creation(waypoints: &[Arc<domain::Waypoint>], id: u64)
    -> Option<Vec<Arc<domain::Waypoint>>>
{
    let index = waypoints.iter().position(|w| w.id == id
        && matches!(&w.source, domain::FileSource::New))?;
    let mut before = waypoints.to_vec();
    before.remove(index);
    Some(before)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::domain::{FileSource, TrackProps, TrackPoint, TrackSegment};

    fn state(id: u64) -> UndoState {
        let mut track = Track {
            id, name: format!("Track {id}"), color: [255, 0, 0], visible: true,
            segments: vec![TrackSegment { points: vec![TrackPoint {
                lon: 10.0 + id as f64, lat: 40.0, ele: Some(132.2),
                time: None, hdop: None, speed_m_s: None,
            }] }].into(), source: FileSource::New, props: TrackProps::default(),
            area: None, needs_simplification: false, cached_points: 1, cached_distance_m: 0.0,
        };
        domain::recompute_track_stats(&mut track);
        UndoState { tracks: vec![Arc::new(track)], waypoints: Vec::new(),
            next_id: id + 1, label: format!("Step {id}") }
    }

    fn waypoint(id: u64, source: FileSource) -> Arc<Waypoint> {
        Arc::new(Waypoint {
            id, name: format!("Point {id}"), lon: 10.0, lat: 40.0,
            ele: None, time: None, symbol: None, description: None,
            visible: true, source, text_color: [0, 0, 0], bg_color: [0, 255, 255],
            category_code: None, azimuth: None, timezone_id: None, utc_offset_minutes: None,
        })
    }

    #[test]
    fn history_transfer_undo_redo_preserves_label_ids_and_synced_objects() {
        let before = state(1);
        let after = state(2);
        let mut tracks = after.tracks;
        let mut waypoints = vec![waypoint(90, FileSource::Synced { path: "live.wpt".into() })];
        let mut next_id = 100;
        let mut undo = vec![HistoryEntry::Memory(before)];
        let mut redo = Vec::new();
        assert_eq!(transfer_step(&mut undo, &mut redo, &mut tracks, &mut waypoints, &mut next_id).unwrap().as_deref(), Some("Step 1"));
        assert!(undo.is_empty());
        assert_eq!(redo.len(), 1);
        assert_eq!(tracks[0].id, 1);
        assert_eq!(waypoints[0].id, 90);
        assert_eq!(next_id, 100);
        assert_eq!(transfer_step(&mut redo, &mut undo, &mut tracks, &mut waypoints, &mut next_id).unwrap().as_deref(), Some("Step 1"));
        assert!(redo.is_empty());
        assert_eq!(undo.len(), 1);
        assert_eq!(tracks[0].id, 2);
        assert_eq!(waypoints[0].id, 90);
        assert_eq!(next_id, 100);
        assert!(transfer_step(&mut redo, &mut undo, &mut tracks, &mut waypoints, &mut next_id).unwrap().is_none());
        assert_eq!(undo.len(), 1);
        assert_eq!(tracks[0].id, 2);
    }

    #[test]
    fn managed_history_preserves_current_versions_and_never_revives_absent_slots() {
        let local = |id| FileSource::File { path: format!("local-{id}.gpx").into(), read_only: false };
        let mut before = state(1);
        let mut old = state(10).tracks.remove(0);
        Arc::make_mut(&mut old).source = local(10);
        let mut absent = state(11).tracks.remove(0);
        Arc::make_mut(&mut absent).source = local(11);
        before.tracks.extend([old.clone(), absent]);
        before.waypoints = vec![waypoint(20, local(20)), waypoint(21, local(21))];
        let mut updated = old.clone();
        Arc::make_mut(&mut updated).name = "latest track".into();
        Arc::make_mut(&mut updated).visible = false;
        let mut live_point = waypoint(20, local(20));
        Arc::make_mut(&mut live_point).lon = 22.0;
        let mut tracks = state(2).tracks;
        tracks.push(updated.clone());
        let mut waypoints = vec![live_point.clone()];
        let track_slots = HashMap::from([(10, 0), (11, 1), (90, 2)]);
        let wp_slots = HashMap::from([(20, 0), (21, 1)]);
        let slots = Slots { tracks: &track_slots, waypoints: &wp_slots };
        let mut next = 25;
        let mut undo = vec![HistoryEntry::Memory(before)];
        let mut redo = Vec::new();
        transfer_step_with_slots(&mut undo, &mut redo, &mut tracks, &mut waypoints, &mut next, slots).unwrap();
        assert_eq!(tracks.iter().map(|t| t.id).collect::<Vec<_>>(), vec![1, 10]);
        assert!(Arc::ptr_eq(&tracks[1], &updated));
        assert!(Arc::ptr_eq(&waypoints[0], &live_point));
        assert_eq!(waypoints.len(), 1);
        assert_eq!(next, 91);
        // A second external update arrived after Undo. Redo must keep it too.
        Arc::make_mut(&mut tracks[1]).name = "second update".into();
        let latest = tracks[1].clone();
        transfer_step_with_slots(&mut redo, &mut undo, &mut tracks, &mut waypoints, &mut next, slots).unwrap();
        assert_eq!(tracks.iter().map(|t| t.id).collect::<Vec<_>>(), vec![2, 10]);
        assert!(Arc::ptr_eq(&tracks[1], &latest));
        assert!(!tracks[1].visible);
        assert!(Arc::ptr_eq(&waypoints[0], &live_point));
        assert_eq!(next, 91);
    }

    #[test]
    fn managed_dismissal_retains_reservation_and_copy_is_independent() {
        let mut original = state(7).tracks.remove(0);
        Arc::make_mut(&mut original).source = FileSource::File { path: "source.gpx".into(), read_only: false };
        let track_slots = HashMap::from([(7, 2)]);
        let wp_slots = HashMap::from([(9, 3)]);
        let slots = Slots { tracks: &track_slots, waypoints: &wp_slots };
        let mut dismissed = crate::dismissed::Dismissed::default();
        assert!(slots.track_protected(&original));
        let copy = slots.copy_track(&original, 10, "copy".into());
        assert_eq!(copy.source, FileSource::New);
        assert!(!slots.track_protected(&copy));
        assert!(slots.dismiss_track(&original, &mut dismissed));
        assert!(dismissed.track_hidden(std::path::Path::new("source.gpx"), 2));
        let point = waypoint(9, FileSource::Synced { path: "point.gpx".into() });
        assert!(slots.dismiss_waypoint(&point, &mut dismissed));
        assert!(dismissed.waypoint_hidden(std::path::Path::new("point.gpx"), 3));
        assert!(slots.reserved(7) && slots.reserved(9));
        assert_eq!(slots.id_floor(1, &[], &[]), 10);
        assert!(!slots.dismiss_track(&copy, &mut dismissed));
    }

    #[test]
    fn exhausted_collision_does_not_consume_disk_history_or_live_object() {
        let mut storage = UndoStorage::default();
        let slot = storage.spill(&state(1)).unwrap();
        let path = slot.path.clone();
        let mut undo = vec![HistoryEntry::Disk(slot)];
        let mut redo = Vec::new();
        let mut tracks = state(1).tracks;
        Arc::make_mut(&mut tracks[0]).source = FileSource::Synced { path: "legacy.plt".into() };
        let original = tracks[0].clone();
        let mut waypoints = Vec::new();
        let mut next = u64::MAX;
        assert!(transfer_step(&mut undo, &mut redo, &mut tracks, &mut waypoints, &mut next).is_err());
        assert_eq!(undo.len(), 1);
        assert!(path.exists());
        assert!(redo.is_empty());
        assert!(Arc::ptr_eq(&tracks[0], &original));
        assert_eq!(next, u64::MAX);
    }

    #[test]
    fn history_transfer_read_error_leaves_live_state_and_both_stacks_intact() {
        let mut storage = UndoStorage::default();
        let slot = storage.spill(&state(1)).unwrap();
        fs::remove_file(&slot.path).unwrap();
        let mut undo = vec![HistoryEntry::Disk(slot)];
        let mut redo = vec![HistoryEntry::Memory(state(3))];
        let mut tracks = state(2).tracks;
        let original = tracks[0].clone();
        let mut waypoints = vec![waypoint(90, FileSource::New)];
        let original_waypoint = waypoints[0].clone();
        let mut next_id = 100;
        assert!(transfer_step(&mut undo, &mut redo, &mut tracks, &mut waypoints, &mut next_id).is_err());
        assert_eq!(undo.len(), 1);
        assert!(matches!(undo.first(), Some(HistoryEntry::Disk(_))));
        assert_eq!(redo.len(), 1);
        assert!(Arc::ptr_eq(&tracks[0], &original));
        assert!(Arc::ptr_eq(&waypoints[0], &original_waypoint));
        assert_eq!(next_id, 100);
        assert_eq!(pop(&mut redo).unwrap().unwrap().label, "Step 3");
    }

    #[test]
    fn restore_keeps_current_synced_objects_and_reassigns_conflicting_ids() {
        let mut snapshot = state(1);
        let mut obsolete = state(9).tracks.remove(0);
        Arc::make_mut(&mut obsolete).source = FileSource::Synced { path: "old.plt".into() };
        snapshot.tracks.push(obsolete);
        snapshot.waypoints = vec![waypoint(2, FileSource::New),
            waypoint(8, FileSource::Synced { path: "old.wpt".into() })];
        let mut live_track = state(1).tracks.remove(0);
        Arc::make_mut(&mut live_track).source = FileSource::Synced { path: "current.plt".into() };
        let mut tracks = vec![live_track];
        let mut waypoints = vec![waypoint(2, FileSource::Synced { path: "current.wpt".into() })];
        let mut next_id = 100;
        assert_eq!(restore_snapshot(&mut tracks, &mut waypoints, &mut next_id, snapshot), "Step 1");
        assert_eq!(tracks.iter().map(|t| t.id).collect::<Vec<_>>(), vec![100, 1]);
        assert_eq!(waypoints.iter().map(|w| w.id).collect::<Vec<_>>(), vec![101, 2]);
        assert_eq!(tracks[1].source, FileSource::Synced { path: "current.plt".into() });
        assert_eq!(waypoints[1].source, FileSource::Synced { path: "current.wpt".into() });
        assert_eq!(next_id, 102);
    }

    #[test]
    fn restore_does_not_recycle_ids_and_clears_stale_vertex_selection() {
        let mut tracks = vec![state(5).tracks.remove(0)];
        let mut waypoints = vec![waypoint(6, FileSource::New)];
        let mut next_id = 20;
        let mut selection = crate::selection::Selection {
            tracks: HashSet::from([5, 1]), waypoints: HashSet::from([6]),
            points: HashSet::from([(1, 0, 0), (5, 0, 0)]),
        };
        restore_snapshot(&mut tracks, &mut waypoints, &mut next_id, state(1));
        selection.prune_after_history_restore(&tracks, &waypoints);
        assert_eq!(next_id, 20);
        assert_eq!(selection.tracks, HashSet::from([1]));
        assert!(selection.waypoints.is_empty() && selection.points.is_empty());
    }

    #[test]
    fn committed_edit_caps_history_and_invalidates_redo() {
        let mut undo = (0..50).map(|id| HistoryEntry::Memory(state(id))).collect();
        let mut redo = vec![HistoryEntry::Memory(state(60))];
        push_state(&mut undo, &mut redo, state(50));
        assert_eq!(undo.len(), 50);
        assert!(redo.is_empty());
        for id in (1..=50).rev() {
            assert_eq!(pop(&mut undo).unwrap().unwrap().next_id, id + 1);
        }
        assert!(pop(&mut undo).unwrap().is_none());
    }

    #[test]
    fn sidebar_selection_does_not_reveal_or_modify_objects() {
        let mut tracks = state(1).tracks;
        Arc::make_mut(&mut tracks[0]).visible = false;
        let before = tracks[0].clone();
        let waypoints = vec![waypoint(2, FileSource::New)];
        let mut selection = crate::selection::Selection::default();
        selection.points.insert((1, 0, 0));
        use crate::selection::select_sidebar_object;
        assert!(select_sidebar_object(&mut selection, &tracks, &waypoints, false, 1));
        assert_eq!(selection.tracks, HashSet::from([1]));
        assert!(!tracks[0].visible && Arc::ptr_eq(&tracks[0], &before));
        assert!(!select_sidebar_object(&mut selection, &tracks, &waypoints, true, 1));
        assert_eq!(selection.tracks, HashSet::from([1]));
        assert!(select_sidebar_object(&mut selection, &tracks, &waypoints, true, 2));
        assert!(selection.tracks.is_empty());
        assert_eq!(selection.waypoints, HashSet::from([2]));
        assert_eq!(selection.points, HashSet::from([(1, 0, 0)]));
    }

    #[test]
    fn selecting_search_hit_reveals_it_without_editing_snapshot() {
        let mut original = state(1);
        Arc::make_mut(&mut original.tracks[0]).visible = false;
        let mut tracks = original.tracks.clone();
        let mut waypoints = vec![waypoint(2, FileSource::New)];
        let mut selection = crate::selection::selection_for_visible_objects(&tracks, &waypoints);
        assert!(selection.tracks.is_empty());
        assert_eq!(selection.waypoints, HashSet::from([2]));
        assert!(crate::selection::select_search_object(&mut selection, &mut tracks, &mut waypoints, false, 1, false));
        assert!(tracks[0].visible && !original.tracks[0].visible);
        assert_eq!(selection.tracks, HashSet::from([1]));
        assert!(selection.waypoints.is_empty());
        assert!(!crate::selection::select_search_object(&mut selection, &mut tracks, &mut waypoints, false, 99, false));
        assert_eq!(selection.tracks, HashSet::from([1]));
    }

    #[test]
    fn spilled_step_restores_data_and_removes_file() {
        let mut storage = UndoStorage::default();
        let mut before = state(12);
        Arc::make_mut(&mut before.tracks[0]).needs_simplification = true;
        let slot = storage.spill(&before).unwrap();
        let path = slot.path.clone();
        assert!(path.is_file());
        let mut stack = vec![HistoryEntry::Disk(slot)];
        let restored = pop(&mut stack).unwrap().unwrap();
        assert_eq!(restored.label, "Step 12");
        assert_eq!(restored.next_id, 13);
        assert_eq!(restored.tracks[0].segments[0].points[0].lon, 22.0);
        assert_eq!(restored.tracks[0].cached_points, 1);
        assert!(restored.tracks[0].needs_simplification);
        assert!(!path.exists());
    }

    #[test]
    fn old_steps_spill_and_undo_reaches_them_in_order() {
        let mut storage = UndoStorage::default();
        let mut undo: Vec<HistoryEntry> = (0..12)
            .map(|id| HistoryEntry::Memory(state(id))).collect();
        let mut redo = Vec::new();
        rebalance(&mut undo, &mut redo, &mut storage, &[], &[]);
        assert_eq!(ram_entries(&undo), MAX_RAM_STEPS);
        assert!(matches!(&undo[0], HistoryEntry::Disk(_)));
        for expected in (0..12).rev() {
            assert_eq!(pop(&mut undo).unwrap().unwrap().next_id, expected + 1);
        }
    }

    #[test]
    fn ram_budget_counts_unique_arcs_and_each_snapshot_buffer() {
        let snapshot = state(5);
        let shared = snapshot.tracks[0].clone();
        let earlier = HistoryEntry::Memory(snapshot);
        let later = HistoryEntry::Memory(UndoState {
            tracks: vec![shared.clone()], waypoints: Vec::new(),
            next_id: 6, label: "Another edit".to_owned(),
        });
        let HistoryEntry::Memory(later_state) = &later else { unreachable!() };
        let later_bytes = snapshot_buffer_bytes(later_state);
        let single = history_ram_bytes(std::slice::from_ref(&earlier), &[], &[], &[]);
        let repeated = history_ram_bytes(&[earlier, later], &[], &[], &[]);
        assert!(single > 0);
        assert_eq!(repeated, single + later_bytes);
        let with_live = HistoryEntry::Memory(UndoState {
            tracks: vec![shared.clone()], waypoints: Vec::new(),
            next_id: 6, label: "Still live".to_owned(),
        });
        let HistoryEntry::Memory(live_state) = &with_live else { unreachable!() };
        let buffer_bytes = snapshot_buffer_bytes(live_state);
        assert_eq!(history_ram_bytes(&[with_live], &[], &[shared], &[]), buffer_bytes);
    }

    #[test]
    fn reserved_snapshot_buffers_and_file_paths_count_towards_ram_budget() {
        let mut snapshot = state(1);
        snapshot.tracks.reserve(8192);
        snapshot.waypoints.reserve(4096);
        let track = Arc::make_mut(&mut snapshot.tracks[0]);
        let mut path = PathBuf::from("track.gpx");
        path.reserve(8192);
        let path_bytes = path.capacity();
        track.source = FileSource::File { path, read_only: false };
        let shared = snapshot.tracks[0].clone();
        let buffers = snapshot_buffer_bytes(&snapshot);
        assert!(buffers >= (8192 + 4096) * std::mem::size_of::<Arc<Track>>());
        let entries = [HistoryEntry::Memory(snapshot)];
        let total = history_ram_bytes(&entries, &[], &[], &[]);
        assert!(total >= buffers + path_bytes);
        let live = history_ram_bytes(&entries, &[], &[shared], &[]);
        assert_eq!(live, buffers);
    }

    #[test]
    fn metadata_edits_share_geometry_until_a_point_is_changed() {
        let mut before = state(5);
        let original = Arc::make_mut(&mut before.tracks[0]);
        let point = original.segments[0].points[0].clone();
        original.segments[0].points = vec![point; 4096];
        domain::recompute_track_stats(original);
        let geometry = original.segments.identity();
        let mut live = before.tracks[0].clone();
        Arc::make_mut(&mut live).props.line_color = [1, 2, 3];
        Arc::make_mut(&mut live).name = "Renamed".into();
        assert_eq!(live.segments.identity(), geometry);
        assert_eq!(before.tracks[0].name, "Track 5");
        assert_ne!(before.tracks[0].props.line_color, live.props.line_color);
        let mut undo = vec![HistoryEntry::Memory(before)];
        let small = history_ram_bytes(&undo, &[], std::slice::from_ref(&live), &[]);
        assert!(small > 0 && small < 4096);
        Arc::make_mut(&mut live).segments[0].points[0].lon += 1.0;
        assert_ne!(live.segments.identity(), geometry);
        assert!(history_ram_bytes(&undo, &[], std::slice::from_ref(&live), &[]) >=
            4096 * std::mem::size_of::<TrackPoint>());
        let restored = pop(&mut undo).unwrap().unwrap();
        assert_eq!(restored.tracks[0].segments[0].points[0].lon, 15.0);
        assert_eq!(restored.tracks[0].segments.identity(), geometry);
        assert_eq!(live.segments[0].points[0].lon, 16.0);
    }

    #[test]
    fn different_track_versions_count_shared_geometry_once() {
        let first = state(7);
        let geometry_bytes = first.tracks[0].segments.allocated_bytes();
        let mut modified = first.tracks[0].as_ref().clone();
        modified.visible = false;
        let second = UndoState {
            tracks: vec![Arc::new(modified)], waypoints: Vec::new(),
            next_id: 8, label: "Hide".into(),
        };
        // A separate track allocation, such as a duplicate with a new ID,
        // may still share the same geometry with both historic versions.
        let mut live_copy = second.tracks[0].as_ref().clone();
        live_copy.id = 99;
        let entries = [HistoryEntry::Memory(first), HistoryEntry::Memory(second)];
        let without_live = history_ram_bytes(&entries, &[], &[], &[]);
        let with_live = history_ram_bytes(&entries, &[], &[Arc::new(live_copy)], &[]);
        assert_eq!(without_live - with_live, geometry_bytes);
    }

    #[test]
    fn trailing_binary_data_does_not_consume_step() {
        let mut storage = UndoStorage::default();
        let slot = storage.spill(&state(0)).unwrap();
        let mut output = OpenOptions::new().append(true).open(&slot.path).unwrap();
        output.write_all(&[0xc0]).unwrap();
        drop(output);
        let mut stack = vec![HistoryEntry::Disk(slot)];
        assert!(pop(&mut stack).is_err());
        assert_eq!(stack.len(), 1);
    }

    #[test]
    fn failed_disk_load_does_not_consume_step() {
        let mut storage = UndoStorage::default();
        let slot = storage.spill(&state(0)).unwrap();
        fs::remove_file(&slot.path).unwrap();
        let mut stack = vec![HistoryEntry::Disk(slot)];
        assert!(pop(&mut stack).is_err());
        assert_eq!(stack.len(), 1);
    }
}
