//! RAM-bounded undo history. Track versions share unchanged geometry; older
//! states are serialized to private MessagePack files and read on demand.
use std::collections::HashSet;
use std::fs::{self, File, OpenOptions};
use std::io::{self, BufRead, BufReader, BufWriter, Write};
use std::path::PathBuf;
use std::sync::Arc;
use std::time::{SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};

use crate::domain::{self, Track, Waypoint};
use crate::UndoState;

const MAX_RAM_STEPS: usize = 6;
const MAX_RAM_HISTORY_BYTES: usize = 128 * 1024 * 1024;
const MAX_DISK_HISTORY_BYTES: u64 = 2 * 1024 * 1024 * 1024;

pub(crate) enum HistoryEntry {
    Memory(UndoState),
    Disk(DiskSlot),
}

pub(crate) struct DiskSlot {
    path: PathBuf,
    bytes: u64,
}

impl Drop for DiskSlot {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.path);
    }
}

#[derive(Default)]
pub(crate) struct UndoStorage {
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
pub(crate) fn pop(stack: &mut Vec<HistoryEntry>) -> io::Result<Option<UndoState>> {
    match stack.last() {
        None => Ok(None),
        Some(HistoryEntry::Memory(_)) => {
            let Some(HistoryEntry::Memory(state)) = stack.pop() else { unreachable!() };
            Ok(Some(state))
        }
        Some(HistoryEntry::Disk(slot)) => {
            let input = File::open(&slot.path)?;
            let mut reader = BufReader::with_capacity(64 * 1024, input);
            let snapshot: SnapshotOwned = rmp_serde::decode::from_read(&mut reader)
                .map_err(io::Error::other)?;
            if !reader.fill_buf()?.is_empty() {
                return Err(io::Error::new(io::ErrorKind::InvalidData, "trailing undo snapshot data"));
            }
            let tracks = snapshot.tracks.into_iter().map(|mut track| {
                // Cached values are excluded from serialization by Track.
                domain::recompute_track_stats(&mut track);
                Arc::new(track)
            }).collect();
            let state = UndoState {
                tracks,
                waypoints: snapshot.waypoints.into_iter().map(Arc::new).collect(),
                next_id: snapshot.next_id,
                label: snapshot.label,
            };
            stack.pop(); // DiskSlot::drop deletes the file after a successful read.
            Ok(Some(state))
        }
    }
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

pub(crate) fn memory_stats(app: &crate::App) -> (usize, u64) {
    (history_ram_bytes(&app.undo_stack, &app.redo_stack, &app.tracks, &app.waypoints),
     disk_bytes(&app.undo_stack, &app.redo_stack))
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
pub(crate) fn rebalance(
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
