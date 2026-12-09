use std::time::{Duration, Instant};
use std::path::{Path, PathBuf};
use iced::mouse::ScrollDelta;
use iced::{Point, Task};
use coord::CoordFormat;

use crate::{App, Message, Modal, DrawingTrack, Selection, ContextMenuState, ContextMenuItem,
    DEFAULT_SCALE,
};
use crate::domain;
use crate::io;
use crate::wpt_import::{Batch, Resolution};
use crate::session;
use crate::util::coords::{build_template, date_offset, parse_coords};
use crate::util::geo::lonlat_of;
use crate::{load_kit, save_session};

use std::sync::Arc;
use crate::UndoState;
use crate::undo::{self, HistoryEntry};
use crate::{AppTheme, theme_for};

use std::collections::HashSet; 
use crate::{TrackRowData, TrackListState}; 
use crate::util::geo::merc_of; 
use crate::canvas::tracks::QueryRect;
use crate::t;
use crate::SettingsDraft;
use crate::perf::{GarminJob, GarminOutcome};

/// Removing an entire synced object is a session display action, not an edit
/// of the geodata owned by the cartographer. Never delete its backing file.
fn unique_track_copy_name<'a>(base: &str, names: impl IntoIterator<Item = &'a str>) -> String {
    let used: HashSet<&str> = names.into_iter().collect();
    let label = if crate::i18n::current_lang() == "en" { "copy" } else { "копия" };
    let candidate = format!("{base} ({label})");
    if !used.contains(candidate.as_str()) { return candidate; }
    let mut number = 2u64;
    loop {
        let candidate = format!("{base} ({label} {number})");
        if !used.contains(candidate.as_str()) { return candidate; }
        number += 1;
    }
}

fn independent_track_copy(source: &domain::Track, id: u64, name: String) -> domain::Track {
    let mut track = source.clone();
    track.id = id;
    track.name = name.clone();
    track.props.description = name;
    track.source = domain::FileSource::New;
    domain::recompute_track_stats(&mut track);
    track
}

// Property dialogs update the live object for preview. Build the Undo state
// at commit time, substituting only the original object. This keeps changes
// to other objects (e.g. background imports) and avoids empty/cancelled steps.
fn track_properties_before(tracks: &[Arc<domain::Track>], backup: domain::Track)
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

fn waypoint_properties_before(waypoints: &[Arc<domain::Waypoint>], backup: domain::Waypoint)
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

fn is_session_removal_message(message: &Message) -> bool {
    matches!(message,
        Message::DeleteTrackById(_) | Message::DeleteSelectedTracks
        | Message::DeleteWaypointById(_) | Message::DeleteSelectedWaypoints
        | Message::DeleteSelectedMapObjects)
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
    let query = crate::util::search_text::NameQuery::new(query);
    let rows: Vec<u64> = items
        .filter(|(_, name)| query.matches(name))
        .map(|(id, _)| id)
        .collect();
    let Some(end) = rows.iter().position(|&id| id == target) else { return; };
    let start = anchor.and_then(|a| rows.iter().position(|&id| id == a)).unwrap_or(end);
    selected.extend(rows[start.min(end)..=start.max(end)].iter().copied());
}

/// Reorder in place; source and destination refer to the current unfiltered list.
/// IDs, object contents, and selection are unchanged; only ordering changes.
fn move_to_index<T>(items: &mut Vec<T>, from: usize, to: usize) -> bool {
    if from >= items.len() || to >= items.len() || from == to { return false; }
    let item = items.remove(from);
    items.insert(to, item);
    true
}

/// Fit multiple selected Tracklist points with a 100 px margin on *every*
/// viewport edge. Do not change selection or create a marker; zoom in or out
/// regardless of the previous map scale.
fn viewport_for_selected_track_points(
    rows: &[TrackRowData],
    selected: &HashSet<(usize, usize)>,
    viewport: iced::Size,
) -> Option<(f64, f64, f64)> {
    let width = f64::from(viewport.width);
    let height = f64::from(viewport.height);
    if width <= 0.0 || height <= 0.0 || !width.is_finite() || !height.is_finite() {
        return None;
    }

    let mut min_x = f64::INFINITY;
    let mut max_x = f64::NEG_INFINITY;
    let mut min_y = f64::INFINITY;
    let mut max_y = f64::NEG_INFINITY;
    let mut count = 0;
    for row in rows {
        if !selected.contains(&(row.sect, row.pt_idx)) { continue; }
        let (x, y) = merc_of(row.lon, row.lat);
        if !x.is_finite() || !y.is_finite() { continue; }
        min_x = min_x.min(x);
        max_x = max_x.max(x);
        min_y = min_y.min(y);
        max_y = max_y.max(y);
        count += 1;
    }
    if count == 0 { return None; }

    // Reserve 100 px on each of the four sides (not 100 px total on one
    // axis). For viewports smaller than 200 px, keep a positive fit area.
    // A tiny nonzero extent also covers coincident or collinear points.
    let w = (max_x - min_x).max(0.001);
    let h = (max_y - min_y).max(0.001);
    let usable_width = (width - 200.0).max(1.0);
    let usable_height = (height - 200.0).max(1.0);
    let scale_x = w / usable_width;
    let scale_y = h / usable_height;
    let scale = scale_x.max(scale_y).clamp(0.1, 10000.0);
    Some(((min_x + max_x) / 2.0, (min_y + max_y) / 2.0, scale))
}

fn is_space(key: &iced::keyboard::Key) -> bool {
    matches!(key, iced::keyboard::Key::Named(iced::keyboard::key::Named::Space))
        || matches!(key, iced::keyboard::Key::Character(c) if c == " ")
}

/// Deleting selected tracks and waypoints requires an explicit modifier.
/// Do not consume Delete from a modal, a search field or a context menu.
fn is_delete_objects_shortcut(
    key: &iced::keyboard::Key,
    ctrl_or_command: bool,
    ui_blocked: bool,
) -> bool {
    !ui_blocked && ctrl_or_command
        && matches!(key, iced::keyboard::Key::Named(iced::keyboard::key::Named::Delete))
}

/// Match both keyboard layouts independently of the interface language.
fn map_selection_shortcut(key: &iced::keyboard::Key) -> Option<Message> {
    match key {
        iced::keyboard::Key::Character(c) if matches!(c.as_str(), "a" | "A" | "ф" | "Ф") =>
            Some(Message::SelectAllMapObjects),
        iced::keyboard::Key::Character(c) if matches!(c.as_str(), "d" | "D" | "в" | "В") =>
            Some(Message::ClearMapSelection),
        _ => None,
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum TrackProcessingShortcut {
    Filter,
    Clean,
}

fn track_processing_shortcut(key: &iced::keyboard::Key) -> Option<TrackProcessingShortcut> {
    match key {
        iced::keyboard::Key::Character(c) if matches!(c.as_str(), "f" | "F" | "а" | "А") =>
            Some(TrackProcessingShortcut::Filter),
        iced::keyboard::Key::Character(c) if matches!(c.as_str(), "r" | "R" | "к" | "К") =>
            Some(TrackProcessingShortcut::Clean),
        _ => None,
    }
}

impl TrackProcessingShortcut {
    fn action(self, tracks: &HashSet<u64>, has_areas: bool) -> Option<Message> {
        if has_areas { return None; }
        match self {
            Self::Filter if !tracks.is_empty() => Some(Message::SimplifyTracks),
            Self::Clean if tracks.len() == 1 => tracks.iter().next().copied().map(Message::InspectTrack),
            _ => None,
        }
    }
}

pub(crate) fn is_map_object_shortcut(key: &iced::keyboard::Key) -> bool {
    map_selection_shortcut(key).is_some() || is_delete_objects_shortcut(key, true, false)
        || track_processing_shortcut(key).is_some()
}

/// Visibility here is the object's eye toggle, not the current viewport or
/// sidebar search filter. Areas are stored with tracks. Never select vertices.
fn selection_for_visible_objects(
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
fn select_search_object(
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

/// Split one segment, preserving the chosen recorded fix as the common
/// endpoint of both resulting segments. The neighbouring segments are untouched.
/// Like the previous Tracklist command, this only accepts interior points.
fn split_segment_at_shared_point(
    segments: &mut Vec<domain::TrackSegment>,
    seg_idx: usize,
    pt_idx: usize,
) -> bool {
    let Some(segment) = segments.get_mut(seg_idx) else { return false; };
    if pt_idx == 0 || pt_idx >= segment.points.len().saturating_sub(1) {
        return false;
    }

    // Clone the complete original fix: coordinates, timestamp, HDOP and speed.
    let boundary = segment.points[pt_idx].clone();
    let mut right = segment.points.split_off(pt_idx + 1);
    right.insert(0, boundary);
    segments.insert(seg_idx + 1, domain::TrackSegment { points: right });
    true
}

/// Construct an ordinary, editable waypoint (the same defaults as AddWaypointAt).
fn new_user_waypoint(id: u64, name: String, lon: f64, lat: f64) -> domain::Waypoint {
    domain::Waypoint {
        id,
        name,
        lon,
        lat,
        ele: None,
        time: None,
        symbol: None,
        description: None,
        visible: true,
        source: domain::FileSource::New,
        text_color: [0, 0, 0],
        bg_color: [0, 255, 255],
        category_code: None,
        azimuth: None,
        timezone_id: None,
        utc_offset_minutes: None,
    }
}

/// Apply an additive or subtractive marquee selection without toggling items.
fn apply_marquee_selection<T: Eq + std::hash::Hash>(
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

/// Screen-space rectangle membership. Alt+marquee must affect *only* enclosed
/// items; everything outside the rectangle keeps its previous selection state.
fn point_in_marquee(x: f32, y: f32, min_x: f32, max_x: f32, min_y: f32, max_y: f32) -> bool {
    x >= min_x && x <= max_x && y >= min_y && y <= max_y
}

/// A track can cross the marquee without having any recorded vertex inside it.
/// Liang-Barsky clipping tests the drawn line, including edge touches.
fn line_intersects_marquee(
    ax: f32, ay: f32, bx: f32, by: f32,
    min_x: f32, max_x: f32, min_y: f32, max_y: f32,
) -> bool {
    if ![ax, ay, bx, by].iter().all(|v| v.is_finite()) {
        return false;
    }
    let dx = bx - ax;
    let dy = by - ay;
    let mut enter: f32 = 0.0;
    let mut exit: f32 = 1.0;
    for (p, q) in [
        (-dx, ax - min_x), (dx, max_x - ax),
        (-dy, ay - min_y), (dy, max_y - ay),
    ] {
        if p == 0.0 {
            if q < 0.0 { return false; }
        } else {
            let r = q / p;
            if p < 0.0 { enter = enter.max(r); }
            else { exit = exit.min(r); }
            if enter > exit { return false; }
        }
    }
    true
}

/// A selected kit (mapped or mapless) stages uploads in its 10-Tracks folder.
fn ftp_kit_tracks_dir(kit: Option<&std::path::Path>) -> Option<PathBuf> {
    kit.filter(|p| p.is_dir()).map(|p| p.join("10-Tracks"))
}

/// Without a kit, stage uploads in a persistent user-data folder instead.
fn ftp_work_dir_for(kit: Option<&std::path::Path>, standalone: &std::path::Path) -> PathBuf {
    ftp_kit_tracks_dir(kit).unwrap_or_else(|| standalone.to_path_buf())
}

/// A saved user choice takes precedence over the name of the current kit.
/// No kit: keep the field empty until the operator supplies a name.
fn ftp_folder_name(kit: Option<&std::path::Path>, saved: &str) -> String {
    if !saved.trim().is_empty() { return saved.to_owned(); }
    kit.and_then(|p| p.file_name()).and_then(|s| s.to_str())
        .filter(|s| crate::foxyupload::validate_folder(s).is_ok())
        .unwrap_or("").to_owned()
}

fn sidebar_scroll_to(id: &'static str, y: f32) -> Task<Message> {
    iced::widget::operation::scroll_to(id, iced::widget::operation::AbsoluteOffset {
        x: None, y: Some(y),
    })
}

impl App {
    fn session_save_dialog(&self) -> rfd::AsyncFileDialog {
        let (name, directory) = session::suggested_save_file(
            self.last_kit.as_deref(), self.last_session_file.as_deref(),
        );
        let mut dialog = rfd::AsyncFileDialog::new()
            .set_file_name(&name)
            .add_filter(crate::t!("msg_0423"), &["foxy"]);
        if let Some(directory) = directory {
            dialog = dialog.set_directory(directory);
        }
        dialog
    }

    fn save_named_session(&mut self, path: PathBuf) -> bool {
        let started = self.perf.as_ref().map(|_| Instant::now());
        let mut sess = crate::build_session(self);
        // The name is local UI state, not the identity of a portable file.
        // Loading a moved/copied .foxy must remember the actual opened path.
        sess.last_session_file = None;
        let result = session::write_session_to(&sess, &path);
        if let (Some(perf), Some(started)) = (&self.perf, started) {
            perf.session_save.record(started.elapsed());
        }
        match result {
            Ok(()) => {
                self.status = format!("{} {}", t!("msg_0227"), path.display());
                self.last_session_file = Some(path);
                true
            }
            Err(e) => {
                self.status = crate::tf!("msg_0388", error = format!("{}: {e}", path.display()));
                false
            }
        }
    }

    /// Latched for the current gesture. If modifier notifications arrive after
    /// the mouse-down event, the gesture must not become a replacing selection.
    fn capture_marquee_alt(&mut self) {
        if self.rubber_band_start.is_some() && self.modifiers.alt() && !self.rubber_band_subtract {
            self.rubber_band_subtract = true;
            self.tracks_cache.clear_decorations();
        }
    }

    /// Path only; safe to use from UI rendering without filesystem side effects.
    pub(crate) fn ftp_local_dir(&self) -> PathBuf {
        let standalone = dirs::data_local_dir()
            .or_else(dirs::data_dir)
            .map(|base| base.join("foxy").join("FoxyUpload"))
            .unwrap_or_else(|| session::foxy_config_dir().join("FoxyUpload"));
        ftp_work_dir_for(self.last_kit.as_deref(), &standalone)
    }

    fn ftp_confirm(&self, kind: crate::FtpKind) -> Modal {
        Modal::FtpConfirm {
            kind,
            folder: ftp_folder_name(self.last_kit.as_deref(), &self.ftp_remote_folder),
            has_grid: self.ftp_grid_file().is_some(),
        }
    }

    fn ftp_tracks_dir(&self) -> Result<PathBuf, String> {
        let directory = self.ftp_local_dir();
        std::fs::create_dir_all(&directory).map_err(|e| format!("{}: {e}", directory.display()))?;
        Ok(directory)
    }

    fn ftp_path_in_upload_dir(&self, path: &std::path::Path) -> Result<PathBuf, String> {
        let directory = self.ftp_tracks_dir()?;
        let target = path.parent().ok_or(crate::t!("msg_0322"))?;
        if target.canonicalize().map_err(|e| e.to_string())? != directory.canonicalize().map_err(|e| e.to_string())? {
            return Err(crate::t!("msg_0323").into());
        }
        if !path.extension().and_then(|s| s.to_str()).is_some_and(|s| s.eq_ignore_ascii_case("wpt")) {
            return Err(crate::t!("msg_0324").into());
        }
        Ok(path.to_path_buf())
    }

    fn ftp_prepare(&self, kind: &crate::FtpKind) -> Result<Vec<PathBuf>, String> {
        use std::collections::HashSet;
        let directory = self.ftp_tracks_dir()?;
        match kind {
            crate::FtpKind::Tracks => {
                let mut used = HashSet::new();
                let mut planned = Vec::new();
                for track in self.tracks.iter().filter(|t| self.selection.tracks.contains(&t.id)) {
                    let name = if track.props.description.trim().is_empty() { &track.name } else { &track.props.description };
                    let safe = crate::foxyupload::safe_filename(name);
                    let path = directory.join(format!("{safe}.plt"));
                    if !used.insert(path.clone()) { return Err(format!("{}: {safe}", crate::t!("msg_0325"))); }
                    planned.push((track, path));
                }
                if planned.is_empty() { return Err(crate::t!("msg_0326").into()); }
                let mut paths = Vec::new();
                for (t, path) in planned { crate::io::save_plt(t, &path)?; paths.push(path); }
                Ok(paths)
            }
            crate::FtpKind::WaypointsNew(path) | crate::FtpKind::WaypointsAppend(path) => {
                let path = self.ftp_path_in_upload_dir(path)?;
                let selected: Vec<_> = self.waypoints.iter()
                    .filter(|w| self.selection.waypoints.contains(&w.id))
                    .map(|w| w.as_ref()).collect();
                if selected.is_empty() { return Err(crate::t!("msg_0327").into()); }
                if matches!(kind, crate::FtpKind::WaypointsAppend(_)) {
                    if !path.is_file() { return Err(crate::t!("msg_0328").into()); }
                    crate::wpt_import::append_to_wpt_file(&path, &selected, self.next_id)?;
                } else {
                    crate::io::save_any(&[], &selected, &path)?;
                }
                Ok(vec![path])
            }
        }
    }

    fn ftp_grid_file(&self) -> Option<PathBuf> {
        // No kit means no grid upload, even if a GPX happens to be present
        // in the standalone staging directory.
        let directory = ftp_kit_tracks_dir(self.last_kit.as_deref())?;
        let mut files: Vec<_> = std::fs::read_dir(directory).ok()?.flatten()
            .map(|e| e.path())
            .filter(|p| p.extension().and_then(|s| s.to_str()).is_some_and(|e| e.eq_ignore_ascii_case("gpx")))
            .collect();
        files.sort();
        files.into_iter().find(|path| {
            std::fs::read(path).ok()
                .and_then(|bytes| grid::Grid::from_gpx(&geoio::text::decode(&bytes)).ok())
                .is_some_and(|grid| !grid.nodes.is_empty())
        })
    }

    fn update_ftp(&mut self, message: Message) -> Task<Message> {
        // Guard entry points as well as buttons: no FTP job can start while disabled.
        if !self.ftp_enabled && !matches!(&message, Message::FtpProgressTick | Message::FtpCancel | Message::FtpCopyLog | Message::FtpClose) {
            self.status = crate::t!("msg_0329").into();
            return Task::none();
        }
        if self.ftp_job.is_some() && !matches!(&message,
            Message::FtpProgressTick | Message::FtpCancel | Message::FtpCopyLog | Message::FtpClose) {
            return Task::none();
        }
        match message {
            Message::FtpTracks => {
                if self.selection.tracks.is_empty() { self.status = crate::t!("msg_0330").into(); return Task::none(); }
                if let Err(err) = self.ftp_tracks_dir() { self.status = err; return Task::none(); }
                self.modal = Some(self.ftp_confirm(crate::FtpKind::Tracks));
            }
            Message::FtpWaypointNew => {
                self.show_wp_ftp_menu = !self.show_wp_ftp_menu;
                if self.show_wp_ftp_menu { self.show_wp_save_menu = false; }
            }
            Message::FtpNewDialog => {
                let directory = match self.ftp_tracks_dir() { Ok(d) => d, Err(e) => { self.status = e; return Task::none(); } };
                if self.selection.waypoints.is_empty() { self.status = crate::t!("msg_0331").into(); return Task::none(); }
                self.show_wp_ftp_menu = false;
                let filename = format!("Waypoints_{}.wpt", date_offset(0).replace('-', ""));
                let dialog = rfd::AsyncFileDialog::new().set_directory(&directory)
                    .set_title(crate::t!("msg_0332"))
                    .set_file_name(&filename).add_filter(crate::t!("msg_0422"), &["wpt"]);
                return Task::perform(async move { dialog.save_file().await.map(|h| h.path().to_path_buf()) }, Message::FtpNewPicked);
            }
            Message::FtpAppendDialog => {
                let directory = match self.ftp_tracks_dir() { Ok(d) => d, Err(e) => { self.status = e; return Task::none(); } };
                if self.selection.waypoints.is_empty() { self.status = crate::t!("msg_0331").into(); return Task::none(); }
                self.show_wp_ftp_menu = false;
                let dialog = rfd::AsyncFileDialog::new().set_directory(&directory)
                    .set_title(crate::t!("msg_0333"))
                    .add_filter(crate::t!("msg_0422"), &["wpt"]);
                return Task::perform(async move { dialog.pick_file().await.map(|h| h.path().to_path_buf()) }, Message::FtpAppendPicked);
            }
            Message::FtpNewPicked(Some(path)) => {
                let path = match self.ftp_path_in_upload_dir(&path) { Ok(p) => p, Err(e) => { self.status = e; return Task::none(); } };
                self.modal = Some(self.ftp_confirm(crate::FtpKind::WaypointsNew(path)));
            }
            Message::FtpAppendPicked(Some(path)) => {
                let path = match self.ftp_path_in_upload_dir(&path) { Ok(p) => p, Err(e) => { self.status = e; return Task::none(); } };
                if !path.is_file() { self.status = crate::tf!("msg_0381", path = path.display()); return Task::none(); }
                self.modal = Some(self.ftp_confirm(crate::FtpKind::WaypointsAppend(path)));
            }
            Message::FtpNewPicked(None) | Message::FtpAppendPicked(None) => {}
            Message::FtpFolderChanged(folder) => {
                if let Some(Modal::FtpConfirm { folder: draft, .. }) = &mut self.modal { *draft = folder; }
            }
            Message::FtpStart => {
                let (kind, folder) = match self.modal.as_ref() {
                    Some(Modal::FtpConfirm { kind, folder, .. }) => (kind.clone(), folder.trim().to_string()),
                    _ => return Task::none(),
                };
                if let Err(e) = crate::foxyupload::validate_folder(&folder) { self.status = e; return Task::none(); }
                let profile = match crate::foxyupload::load_profile() {
                    Ok(Some(profile)) => profile,
                    Ok(None) => { self.status = crate::t!("msg_0334").into(); return Task::none(); }
                    Err(e) => { self.status = e; return Task::none(); }
                };
                // Critical: local save / append happens ONCE before the network job.
                let files = match self.ftp_prepare(&kind) {
                    Ok(files) => files,
                    Err(e) => { self.status = format!("{}: {e}", crate::t!("msg_0335")); return Task::none(); }
                };
                let plan = crate::foxyupload::Plan {
                    profile, remote_folder: folder.clone(), grid: self.ftp_grid_file(), files,
                };
                self.ftp_remote_folder = folder;
                crate::save_session(self);
                self.ftp_job = Some(crate::foxyupload::Job::start(plan));
                self.modal = Some(Modal::FtpProgress);
            }
            Message::FtpProgressTick => {
                let Some(job) = &self.ftp_job else { return Task::none(); };
                let Some(report) = job.take_report() else { return Task::none(); };
                let snapshot = job.snapshot();
                self.ftp_job = None;
                self.status = if report.cancelled {
                    crate::tf!("ftp_cancelled_status", uploaded = report.uploaded)
                } else if report.failures.is_empty() {
                    crate::tf!("msg_0372", uploaded = report.uploaded)
                } else {
                    crate::tf!("msg_0373", uploaded = report.uploaded, errors = report.failures.len())
                };
                if matches!(&self.modal, Some(Modal::FtpProgress)) {
                    self.modal = Some(Modal::FtpResult(report, snapshot));
                }
            }
            Message::FtpCancel => {
                if let Some(job) = &self.ftp_job { job.cancel(); }
            }
            Message::FtpCopyLog => {
                let lines = if let Some(job) = &self.ftp_job { job.snapshot().log }
                    else if let Some(Modal::FtpResult(_, snapshot)) = &self.modal { snapshot.log.clone() }
                    else { return Task::none(); };
                return iced::clipboard::write(lines.into_iter().rev().collect::<Vec<_>>().join("\n"));
            }
            Message::FtpClose => {
                if let Some(job) = &self.ftp_job { job.cancel(); }
                else if matches!(&self.modal, Some(Modal::FtpConfirm { .. } | Modal::FtpProgress | Modal::FtpResult(..))) {
                    self.modal = None;
                }
            }
            _ => {}
        }
        Task::none()
    }

    /// Read-only is a property of the object source, not a suffix in its name.
    fn readonly_track(&self, id: u64) -> bool {
        self.tracks.iter().any(|t| t.id == id
            && matches!(&t.source, domain::FileSource::Synced { .. }))
    }

    fn is_area(&self, id: u64) -> bool {
        self.tracks.iter().any(|t| t.id == id && t.area.is_some())
    }

    fn has_area_selection(&self) -> bool {
        self.selection.tracks.iter().any(|id| self.is_area(*id))
            || self.selection.points.iter().any(|(id, _, _)| self.is_area(*id))
    }

    fn area_edit_is_blocked(&self, message: &Message) -> bool {
        match message {
            Message::OpenTrackList(id) | Message::InspectTrack(id) | Message::EditTrack(id)
            | Message::SplitTrackAt(id, _, _) => self.is_area(*id),
            Message::SimplifyTracks | Message::MergeTracks | Message::SplitTrackBySegments
            | Message::DeleteSelectedPoints { .. } | Message::BreakSelectedPointLinks | Message::JoinSelectedPointLinks => self.has_area_selection(),
            Message::DeleteSelectedTrackPoints { .. } | Message::BreakSelectedTrackPointLinks | Message::JoinSelectedTrackPointLinks
            | Message::SplitTrackAtPoint(_, _)
            | Message::StitchSegments => matches!(&self.modal,
                Some(Modal::TrackList(state)) if self.is_area(state.track_id)),
            Message::DraftTypeChanged(domain::PolyType::Line) => matches!(&self.modal,
                Some(Modal::TrackProps { track_id, .. }) if self.is_area(*track_id)),
            _ => false,
        }
    }

    fn readonly_waypoint(&self, id: u64) -> bool {
        self.waypoints.iter().any(|w| w.id == id
            && matches!(&w.source, domain::FileSource::Synced { .. }))
    }

    fn dismiss_sync_track(&mut self, id: u64) -> bool {
        let Some(slot) = self.sync_track_slots.remove(&id) else { return false; };
        let Some(path) = self.tracks.iter().find(|t| t.id == id).and_then(|t| match &t.source {
            domain::FileSource::Synced { path } | domain::FileSource::File { path, .. } => Some(path.clone()),
            domain::FileSource::New => None,
        }) else { return false; };
        self.sync_dismissed.hide_track(&path, slot);
        true
    }

    fn dismiss_sync_waypoint(&mut self, id: u64) -> bool {
        let Some(slot) = self.sync_waypoint_slots.remove(&id) else { return false; };
        let Some(path) = self.waypoints.iter().find(|w| w.id == id).and_then(|w| match &w.source {
            domain::FileSource::Synced { path } | domain::FileSource::File { path, .. } => Some(path.clone()),
            domain::FileSource::New => None,
        }) else { return false; };
        self.sync_dismissed.hide_waypoint(&path, slot);
        true
    }

    fn has_readonly_track_selection(&self) -> bool {
        self.selection.tracks.iter().any(|id| self.readonly_track(*id))
            || self.selection.points.iter().any(|(id, _, _)| self.readonly_track(*id))
    }

    fn is_synced_output_path(&self, path: &Path) -> bool {
        self.tracks.iter().any(|t| matches!(&t.source,
            domain::FileSource::Synced { path: p } if p.as_path() == path))
        || self.waypoints.iter().any(|w| matches!(&w.source,
            domain::FileSource::Synced { path: p } if p.as_path() == path))
    }

    /// Check at the message dispatcher, including keyboard shortcuts and
    /// context-menu actions (not merely disabled toolbar buttons).
    fn sync_edit_is_blocked(&self, message: &Message) -> bool {
        // Dismissal from the map is allowed, but editing the protected geometry
        // and overwriting the synchronized source file remain forbidden.
        if is_session_removal_message(message) { return false; }
        match message {
            Message::SplitTrackAt(id, _, _) | Message::EditTrack(id) => self.readonly_track(*id),
            Message::InspectTrack(id) => self.readonly_track(*id),
            Message::SimplifyTracks | Message::MergeTracks
            | Message::SplitTrackBySegments
            | Message::DeleteSelectedPoints { .. } | Message::BreakSelectedPointLinks | Message::JoinSelectedPointLinks => self.has_readonly_track_selection(),
            Message::SaveTracksPltPicked(Some(path)) | Message::SaveTracksGpxPicked(Some(path))
            | Message::SaveTracksMsPicked(Some(path)) | Message::SaveTracksKmlPicked(Some(path))
            | Message::SaveTracksFitPicked(Some(path)) | Message::SaveWaypointsWptNewPicked(Some(path))
            | Message::SaveWaypointsWptAppendPicked(Some(path)) => self.is_synced_output_path(path),
            Message::SaveTrackPropsPicked(Some(path)) if self.is_synced_output_path(path) => true,
            Message::DeleteSelectedTrackPoints { .. } | Message::BreakSelectedTrackPointLinks | Message::JoinSelectedTrackPointLinks
            | Message::SplitTrackAtPoint(_, _)
            | Message::StitchSegments => match &self.modal {
                Some(Modal::TrackList(state)) => self.readonly_track(state.track_id),
                _ => false,
            },
            Message::DraftDescChanged(_) | Message::DraftDateChanged(_)
            | Message::DraftCallsignChanged(_) | Message::DraftNum1Changed(_)
            | Message::DraftNum2Changed(_) | Message::DraftSuffixChanged(_)
            | Message::DraftDateToday | Message::DraftDateYesterday
            | Message::DraftColorChanged(_) | Message::DraftFillColorChanged(_)
            | Message::DraftWidthChanged(_) | Message::DraftStyleChanged(_)
            | Message::DraftTypeChanged(_) | Message::DraftFillTypeChanged(_)
            | Message::ToggleColorPicker(_) => match &self.modal {
                Some(Modal::TrackProps { track_id, .. }) => self.readonly_track(*track_id),
                _ => false,
            },
            Message::SaveTrackProps | Message::SaveTrackPropsPicked(_) => match &self.modal {
                Some(Modal::TrackProps { track_id, .. }) => self.readonly_track(*track_id),
                _ => false,
            },
            Message::DraftWpNameChanged(_) | Message::DraftWpDescChanged(_)
            | Message::DraftWpCoordsChanged(_) | Message::DraftWpEleChanged(_)
            | Message::DraftWpTextColorChanged(_) | Message::DraftWpBgColorChanged(_)
            | Message::DraftWpCategoryChanged(_) | Message::DraftWpAzimuthChanged(_) => match &self.modal {
                Some(Modal::WaypointProps { waypoint_id, .. }) => self.readonly_waypoint(*waypoint_id),
                _ => false,
            },
            _ => false,
        }
    }

    /// No normal import batch/Undo step: a source file owns exactly the set
    /// of its live map objects. Re-imports reuse IDs and preserve visibility.
    fn install_foxysync_content(
        &mut self, stamp: &crate::foxysync::FileStamp, remote: Option<&std::path::Path>,
        mut content: crate::io::LoadedContent,
    ) {
        let Some(kit) = self.sync_kit.as_deref() else { return; };
        let path = crate::foxysync::tracks_dir(kit).join(&stamp.path);
        content.strip_locations_grid_nodes(self.grid.as_ref());

        let previous_tracks: Vec<_> = self.tracks.iter().filter(|t| match &t.source {
            domain::FileSource::Synced { path: p } | domain::FileSource::File { path: p, .. } => p == &path,
            domain::FileSource::New => false,
        }).cloned().collect();
        let previous_wps: Vec<_> = self.waypoints.iter().filter(|w| match &w.source {
            domain::FileSource::Synced { path: p } | domain::FileSource::File { path: p, .. } => p == &path,
            domain::FileSource::New => false,
        }).cloned().collect();
        // If a file was synced before, it remains protected even if its
        // receipt ledger is accidentally altered while FoxyXplorer runs.
        let protected = remote.is_some() || previous_tracks.iter().any(|t|
            matches!(&t.source, domain::FileSource::Synced { .. }))
            || previous_wps.iter().any(|w|
            matches!(&w.source, domain::FileSource::Synced { .. }));

        // Keep the original file ordinal even when some objects were dismissed.
        // Matching by list position would shift IDs after deleting item zero.
        let old_track_slots: std::collections::HashMap<usize, Arc<domain::Track>> =
            previous_tracks.iter().enumerate().map(|(fallback, t)|
                (self.sync_track_slots.get(&t.id).copied().unwrap_or(fallback), t.clone())).collect();
        let old_waypoint_slots: std::collections::HashMap<usize, Arc<domain::Waypoint>> =
            previous_wps.iter().enumerate().map(|(fallback, w)|
                (self.sync_waypoint_slots.get(&w.id).copied().unwrap_or(fallback), w.clone())).collect();
        let mut tracks = Vec::new();
        let mut track_slots = Vec::new();
        for (index, mut track) in content.tracks.into_iter().enumerate() {
            if self.sync_dismissed.track_hidden(&path, index) { continue; }
            if let Some(old) = old_track_slots.get(&index) {
                track.id = old.id;
                track.visible = old.visible;
            } else {
                track.id = self.next_id;
                self.next_id += 1;
            }
            if protected {
                track.source = domain::FileSource::Synced { path: path.clone() };
            }
            if let Some(remote_path) = remote {
                track.name = crate::foxysync::alias_track_description(&track.name, remote_path, &stamp.path);
                track.props.description = crate::foxysync::alias_track_description(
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
                wp.id = self.next_id;
                self.next_id += 1;
            }
            if protected { wp.source = domain::FileSource::Synced { path: path.clone() }; }
            waypoint_slots.push((wp.id, index));
            waypoints.push(Arc::new(wp));
        }
        for old in &previous_tracks { self.sync_track_slots.remove(&old.id); }
        for old in &previous_wps { self.sync_waypoint_slots.remove(&old.id); }
        self.sync_track_slots.extend(track_slots);
        self.sync_waypoint_slots.extend(waypoint_slots);
        // Do not touch unrelated local or manually loaded objects.
        self.tracks.retain(|t| !matches!(&t.source,
            domain::FileSource::Synced { path: p } | domain::FileSource::File { path: p, .. } if p == &path));
        self.waypoints.retain(|w| !matches!(&w.source,
            domain::FileSource::Synced { path: p } | domain::FileSource::File { path: p, .. } if p == &path));
        self.tracks.extend(tracks);
        self.waypoints.extend(waypoints);
        if self.track_inspection.as_ref().is_some_and(|inspection|
            self.tracks.iter().any(|t| t.id == inspection.track_id
                && matches!(&t.source, domain::FileSource::Synced { path: p } if p == &path))) {
            self.track_inspection = None;
        }
        self.prune_selection_after_history_restore();
        self.tracks_cache.clear();
        self.sync_imported.insert(stamp.path.clone(), stamp.clone());
        self.sync_owners.insert(stamp.path.clone(), remote.map(|p| p.to_path_buf()));
        self.status = format!("FoxySync: {} отображён на карте", stamp.path.display());
        // These are not ordinary user edits; no undo entry is generated.
    }

    fn finish_exit(&mut self) -> Task<Message> {
        if let Some(Modal::GeodataImport { job, .. }) = &self.modal { job.cancel(); }
        if let Some(Modal::KitDownload { progress, ftp_progress, .. }) = &self.modal { progress.cancel(); ftp_progress.cancel(); }
        if let Some(job) = &self.ftp_job { job.cancel(); }
        self.garmin.clear();
        self.sync_global_search();
        iced::exit()
    }

    pub(crate) fn update(&mut self, m: Message) -> Task<Message> {
        // Autosave and diagnostic messages must not trigger the ordinary map/DEM scheduler.
        match &m {
            Message::WindowCloseRequested => {
                // Do not cancel jobs or discard the current editor state until
                // saving succeeds or the operator explicitly accepts the loss.
                match crate::try_save_session(self) {
                    Ok(()) => return self.finish_exit(),
                    Err(error) => {
                        self.session_alert = Some(crate::SessionAlert::Exit(error));
                        self.sync_global_search();
                        return Task::none();
                    }
                }
            }
            Message::DismissSessionAlert => {
                self.session_alert = None;
                return Task::none();
            }
            Message::ExitWithoutAutosave => {
                if matches!(&self.session_alert, Some(crate::SessionAlert::Exit(_))) {
                    return self.finish_exit();
                }
                return Task::none();
            }
            Message::KeyPressed(key, _) if self.session_alert.is_some() => {
                if matches!(key, iced::keyboard::Key::Named(iced::keyboard::key::Named::Escape)) {
                    self.session_alert = None;
                }
                return Task::none();
            }
            Message::AutoSaveTick => {
                if self.autosave.is_blocked() || self.session_alert.is_some() { return Task::none(); }
                // Snapshot on the UI thread, serialize and sync on a worker.
                let session = crate::build_session(self);
                let autosave = self.autosave.clone();
                let generation = autosave.begin();
                return Task::perform(async move {
                    tokio::task::spawn_blocking(move || autosave.run(generation, session, false))
                        .await.unwrap_or_else(|e| {
                            eprintln!("FoxyXplorer: autosave worker failed: {e}");
                            Some((Duration::ZERO, Err(e.to_string())))
                        })
                }, move |result| Message::AutoSaveFinished(generation, result));
            }
            Message::AutoSaveFinished(generation, result) => {
                if let Some((elapsed, result)) = result {
                    if let Some(perf) = &self.perf { perf.session_save.record(*elapsed); }
                    if self.autosave.is_current(*generation) {
                        self.autosave_error = result.as_ref().err().map(|error|
                            crate::tf!("autosave_write_error", error = error));
                    }
                }
                return Task::none();
            }
            Message::GarminTick => return self.garmin_tick(),
            Message::GarminIndexFinished(generation, result) => {
                self.garmin.search.finish(*generation, result.clone());
                self.sync_global_search();
                return self.garmin_index_tick();
            }
            Message::GlobalSearchFocus(_) | Message::GlobalSearchChanged(_) | Message::GlobalSearchDismiss
            | Message::GlobalSearchTick | Message::GlobalSearchFinished(..) | Message::GlobalSearchExpand(..)
            | Message::GlobalSearchSelect(..) | Message::GlobalSearchFit(..) | Message::GlobalSearchMarkerExpired(_) => return self.update_global_search(m),
            // All keys belong to the native search input while it is focused;
            // never run editing shortcuts or tool changes behind the dropdown.
            Message::KeyPressed(key, modifiers) if self.global_search.open => {
                self.modifiers = *modifiers;
                return match key {
                    iced::keyboard::Key::Named(iced::keyboard::key::Named::Escape) =>
                        self.update_global_search(Message::GlobalSearchDismiss),
                    iced::keyboard::Key::Named(iced::keyboard::key::Named::Enter) =>
                        self.update_global_search(Message::GlobalSearchSelect(self.global_search.revision,0,None)),
                    _ => Task::none(),
                };
            }
            Message::ImportProgressTick => return Task::none(),
            Message::GeodataImportShowProgress(requested) => {
                // A timer from a completed/superseded job must not affect a new one.
                if let Some(Modal::GeodataImport { job, .. }) = &self.modal {
                    if job.same(requested) { job.show_progress(); }
                }
                return Task::none();
            }
            Message::PerfTick => {
                if let Some(perf) = &self.perf { perf.sample(self); }
                return Task::none();
            }
            Message::PerfCopy => {
                return self.perf.as_ref().map_or_else(Task::none, |p| iced::clipboard::write(p.report()));
            }
            Message::PerfReset => {
                if let Some(perf) = &self.perf { perf.reset(); }
                return Task::none();
            }
            _ => {}
        }
        let started = self.perf.as_ref().map(|_| Instant::now());
        let task = if let Message::SidebarScrolled { kind, floating, y } = m {
            // Scroll notifications are view-only; do not invalidate geometry,
            // run the map scheduler or trigger a session write.
            if floating == self.compact_view && (!floating || self.fullscreen_lists.open == Some(kind))
                && self.track_inspection.is_none() && y.is_finite() {
                match kind {
                    crate::SidebarKind::Tracks => self.sidebar_tracks_y = y.max(0.0),
                    crate::SidebarKind::Waypoints => self.sidebar_waypoints_y = y.max(0.0),
                }
            }
            Task::none()
        } else {
            self.update_inner(m)
        };
        if let (Some(perf), Some(started)) = (&self.perf, started) {
            perf.update.record(started.elapsed());
        }
        task
    }

    fn update_inner(&mut self, m: Message) -> Task<Message> {
        let before = self.status.clone();
        if self.area_edit_is_blocked(&m) {
            self.status = t!("area_blocked").into();
            return Task::none();
        }
        if self.sync_edit_is_blocked(&m) {
            self.status = "FoxySync: полученные от ОК объекты защищены. Для изменений создайте копию".into();
            return Task::none();
        }
        let old_layout = (self.compact_view, self.fullscreen_lists.open, self.track_inspection.is_some());
        let mut lock_task = self.lock_if_coordinator_started();
        let task = self.dispatch_message(m);
        self.sync_global_search();
        let layout_changed = old_layout != (self.compact_view, self.fullscreen_lists.open, self.track_inspection.is_some());
        let sidebar_task = if layout_changed {
            self.sidebar_tracks_y = 0.0;
            self.sidebar_waypoints_y = 0.0;
            // The compact/recovery branches can recreate or reuse a scrollable.
            // Reset its native offset together with the virtual row window.
            Task::batch([sidebar_scroll_to(crate::TRACKS_SIDEBAR_SCROLL_ID, 0.0),
                sidebar_scroll_to(crate::WAYPOINTS_SIDEBAR_SCROLL_ID, 0.0)])
        } else { Task::none() };
        // Undo/Redo or a synchronized file replacement may change the track
        // while its table is open. Do not retain obsolete row indices.
        let stale_tracklist = match &self.modal {
            Some(Modal::TrackList(state)) if !self.tracks.iter().any(|track|
                track.id == state.track_id && Arc::ptr_eq(track, &state.source_track)) =>
                Some(state.track_id),
            _ => None,
        };
        let refresh_task = if let Some(id) = stale_tracklist {
            self.clear_track_point_selection(id);
            if self.tracks.iter().any(|track| track.id == id && track.area.is_none()) {
                self.update_track_list(Message::OpenTrackList(id))
            } else {
                self.update_track_list(Message::CloseTrackList)
            }
        } else { Task::none() };
        // A deletion, conversion, or session replacement cannot leave a draft
        // that might later overwrite an unrelated track with a reused ID.
        if self.area_edit.as_ref().is_some_and(|edit| !self.tracks.iter().any(|t|
            t.id == edit.track_id && t.area.is_some() && t.visible)) {
            self.cancel_area_draft();
        }
        // A running sync may never silently switch to another map kit.
        if self.sync_phase != crate::foxysync::Phase::Off
            && self.last_kit != self.sync_kit
        {
            if std::env::var_os("FOXY_SYNC_DEBUG").is_some() {
                eprintln!("[FoxySync] UI local Stop because kit changed: {:?} -> {:?}",
                    self.sync_kit, self.last_kit);
            }
            if let Some(service) = self.sync_service.take() {
                service.stop();
                if service.snapshot().coordinator_started {
                    lock_task = Task::batch([lock_task, self.lock_coordinator_modules()]);
                }
            }
            self.sync_phase = crate::foxysync::Phase::Off;
            self.sync_generation = self.sync_generation.wrapping_add(1);
            self.reset_sync_imports();
            self.sync_kit = None;
            self.sync_error = Some("Комплект изменён — FoxySync выключен".into());
        }
        // push_undo runs before an edit; only rebalance after dispatch, when
        // the old Arc version has actually become historical data.
        if self.undo_dirty {
            self.undo_dirty = false;
            self.rebalance_undo_memory();
        }
        // Viewport-derived state: all navigation paths (mouse pan, wheel, Fit,
        // session load, window resize and map source changes) pass through here.
        // This immediately invalidates the old DEM even while its task runs.
        let view = self.current_dem_view();
        self.dem.sync(view);
        // status holds event feedback, cursor_status holds the live coordinate
        // readout. Pointer motion updates the latter, not the five-second notice.
        if self.status != before && self.status != self.cursor_status {
            self.status_notice = Some((self.status.clone(),
                Instant::now() + Duration::from_secs(5)));
        }
        Task::batch([lock_task, task, refresh_task, sidebar_task])
    }

    fn dispatch_message(&mut self, m: Message) -> Task<Message> {
        match m {
            Message::GlobalSearchFocus(_) | Message::GlobalSearchChanged(_) | Message::GlobalSearchDismiss
            | Message::GlobalSearchTick | Message::GlobalSearchFinished(..) | Message::GlobalSearchExpand(..)
            | Message::GlobalSearchSelect(..) | Message::GlobalSearchFit(..) | Message::GlobalSearchMarkerExpired(_)
            | Message::GarminTick | Message::GarminIndexFinished(..) | Message::ImportProgressTick | Message::GeodataImportShowProgress(_) | Message::PerfTick | Message::PerfCopy | Message::PerfReset
            | Message::AutoSaveTick | Message::AutoSaveFinished(..)
            | Message::WindowCloseRequested | Message::DismissSessionAlert | Message::ExitWithoutAutosave
            | Message::SidebarScrolled { .. } => return Task::none(),
            // --- View & Canvas ---
            Message::MapPressed(_) | Message::MapReleased(_)
            | Message::MapMiddlePressed(_) | Message::MapMiddleReleased | Message::MapGestureReleased | Message::CircleDragReleased | Message::Moved(_) | Message::MapCursorExited | Message::Scrolled(_)
            | Message::Fit | Message::WindowResized(_) | Message::WindowMoved(_)
            | Message::DividerPressed | Message::DividerReleased | Message::CursorMoved(_)
            | Message::FullscreenHeaderPressed(_) | Message::FullscreenPointerReleased
            | Message::FullscreenGestureCancel => {
                self.update_view(m);
            }

            // --- UI (Верхняя панель) ---
            Message::SidebarDragStart(_, _) | Message::SidebarDragHover(_, _)
            | Message::SidebarDragLeave(_, _) | Message::SidebarDragFinish
            | Message::SidebarDragCancel => {
                return self.update_ui(m);
            }
            Message::ToggleGrid | Message::ToggleUtmGrid | Message::ToggleLabels | Message::ToggleWiki | Message::ToggleAreaLabels | Message::ToggleDem | Message::CycleTrackDisplay | Message::ToggleWikimapia
            | Message::SearchTracksChanged(_) | Message::SearchWaypointsChanged(_) 
            | Message::ModalDragStart | Message::SelectTool(_) 
            | Message::KeyPressed(_, _) | Message::KeyReleased(_)
            | Message::UndoEdit | Message::RedoEdit | Message::SelectAllMapObjects
            | Message::ClearMapSelection | Message::DeleteSelectedMapObjects
            | Message::SaveSessionAs | Message::SaveSessionAsPicked(_)
            | Message::LoadSessionPrompt | Message::LoadSessionNoPrompt
            | Message::LoadSessionPicked(_) 
            | Message::SaveAndLoadSession | Message::SaveAndLoadSessionSaved(_) 
            | Message::ConfirmClearAll | Message::ExecuteClearAll | Message::CancelClearAll | Message::GlobalCursorMoved(_) 
            | Message::ShowContextMenu(_, _) | Message::ContextMenuClose | Message::ContextMenuSelect(_) 
            | Message::CopyCoordinates(_, _) | Message::CopyFormattedCoordinates(_)
            | Message::ToggleTheme | Message::RefreshSystemTheme
            | Message::OpenAbout | Message::CloseAbout
            | Message::OpenDataLicenses | Message::CloseDataLicenses
            | Message::OpenWikimapiaInfo(..) | Message::CloseWikimapiaInfo
            | Message::CheckForUpdates | Message::UpdateCheckFinished(_)
            | Message::OpenSettings | Message::SettingsTabChanged(_) | Message::CloseSettings | Message::ApplySettings
            | Message::SettingsCoordChanged(_) | Message::SettingsWikimapiaKeyChanged(_)
            | Message::SettingsWikimapiaUseAppKeyChanged(_)
            | Message::SettingsLangChanged(_) | Message::SettingsToleranceChanged(_)
            | Message::SettingsGridColorChanged(_) | Message::SettingsGridColorManualChanged(_)
            | Message::SettingsThemeChanged(_)
            | Message::SettingsGarminPathChanged(_) | Message::SettingsChooseGarmin | Message::SettingsGarminPicked(_)
            | Message::SettingsChooseDropFolder | Message::SettingsDropFolderPicked(_)
            | Message::OpenFoxySync | Message::CloseFoxySync
            | Message::FoxySyncRoleSelected(_) | Message::FoxySyncPeerIpChanged(_)
            | Message::FoxySyncCopyIp(_) | Message::FoxySyncLocalIpSelected(_)
            | Message::FoxySyncStart | Message::FoxySyncStop | Message::FoxySyncConfirmPair
            | Message::FoxySyncResetArm | Message::FoxySyncResetConfirm
            | Message::FoxySyncWorkerEnded(_) | Message::FoxySyncScanTick | Message::FoxySyncScanned(_, _)
            | Message::FoxySyncFileParsed(_, _, _, _)
            | Message::OpenFoxyDrop | Message::CloseFoxyDrop
            | Message::FoxyDropStart | Message::FoxyDropStop
            | Message::FoxyDropIpSelected(_) | Message::FoxyDropStarted(_)
            | Message::FoxyDropStopped | Message::FoxyDropHeartbeat | Message::FoxyDropCopyUrl
            | Message::SettingsFtpHostChanged(_) | Message::SettingsFtpPortChanged(_)
            | Message::SettingsFtpUserChanged(_) | Message::SettingsFtpPasswordChanged(_)
            | Message::SettingsFtpEnabledChanged(_)
            | Message::OpenUrl(_) => {
                return self.update_ui(m); 
            }

            // --- Review and non-destructive reconstruction of GPX tracks ---
            Message::InspectTrack(_) | Message::InspectionClose
            | Message::InspectionFocus(_) | Message::InspectionFocusJump(_) | Message::InspectionFocusQuality(_)
            | Message::InspectionMovementChanged(_) | Message::InspectionToggle(_, _) | Message::InspectionToggleReview(_, _)
            | Message::InspectionSelectAll(_) | Message::InspectionSelectAllReviews(_)
            | Message::InspectionToggleSecond(_, _) | Message::InspectionToggleSecondReview(_, _)
            | Message::InspectionFocusSecond(_, _) | Message::InspectionScanAgain
            | Message::InspectionToggleExtra(_, _, _, _) | Message::InspectionFocusExtra(_, _, _)
            | Message::InspectionPreview
            | Message::InspectionCreateCopy => {
                return self.update_recovery(m);
            }

            // --- FTP: separate workflow; repeat ONLY the network transfer, never WPT+. ---
            Message::FtpTracks | Message::FtpWaypointNew | Message::FtpNewDialog
            | Message::FtpAppendDialog | Message::FtpNewPicked(_) | Message::FtpAppendPicked(_)
            | Message::FtpFolderChanged(_) | Message::FtpStart | Message::FtpProgressTick | Message::FtpCancel | Message::FtpCopyLog
            | Message::FtpClose => { return self.update_ftp(m); }

            // --- Треки ---
            Message::Layer(_) | Message::SelectTrack(_) | Message::ToggleTrackVisible(_, _)
            | Message::ToggleAllTracksVisible | Message::DeleteSelectedTracks
            | Message::OpenTrackProps(_) | Message::ApplyTrackProps | Message::CloseTrackProps
            | Message::ToggleTrackSaveMenu | Message::SimplifyTracks |  Message::FitTrackToScreen | Message::MergeTracks
            | Message::DeleteSelectedPoints { .. } | Message::BreakSelectedPointLinks | Message::JoinSelectedPointLinks | Message::FreehandReleased
            | Message::DeleteTrackById(_) | Message::CopyTrackById(_) | Message::FitTrackById(_)
            | Message::EditTrack(_) | Message::EditArea(_) | Message::ConvertAreaToTrack(_) | Message::SplitTrackBySegments |  Message::SplitTrackAt(_, _, _)  => {
                self.update_tracks(m);
            }

            // --- Модальное окно трека ---
            Message::DraftDescChanged(_) | Message::DraftDateChanged(_) | Message::DraftCallsignChanged(_)
            | Message::DraftNum1Changed(_) | Message::DraftNum2Changed(_) | Message::DraftSuffixChanged(_)
            | Message::DraftDateToday | Message::DraftDateYesterday 
            | Message::DraftColorChanged(_) | Message::DraftFillColorChanged(_) | Message::DraftWidthChanged(_)
            | Message::DraftStyleChanged(_) | Message::DraftTypeChanged(_) | Message::DraftFillTypeChanged(_) 
            | Message::ToggleColorPicker(_)  => {
                self.update_track_modal(m);
            }

            // --- Точки ---
            Message::SelectWaypoint(_) | Message::ToggleWaypointVisible(_, _)
            | Message::ToggleAllWaypointsVisible | Message::DeleteSelectedWaypoints
            | Message::OpenWaypointProps(_) | Message::ApplyWaypointProps
            | Message::CloseWaypointProps | Message::ToggleWpSaveMenu | Message::CenterOnWaypoint(_)
            | Message::ClearWaypointCrosshair | Message::MeasureWaypoints | Message::CloseWaypointMeasure 
            | Message::DeleteWaypointById(_) | Message::AddWaypointAt(_, _) | Message::AddNamedWaypoint(_, _, _)
            | Message::OpenWaypointProjection(_)
            | Message::CloseWaypointProjection | Message::ProjectAzimuthChanged(_) | Message::ProjectDistanceChanged(_) 
            | Message::ExecuteProjection  => {
                return self.update_waypoints(m);
            }

            // --- Модальное окно точки ---
            Message::DraftWpNameChanged(_) | Message::DraftWpDescChanged(_) | Message::DraftWpCoordsChanged(_)
            | Message::DraftWpEleChanged(_) | Message::DraftWpTextColorChanged(_) | Message::DraftWpBgColorChanged(_)
            | Message::DraftWpCategoryChanged(_) | Message::DraftWpAzimuthChanged(_) => {
                self.update_wp_modal(m);
            }

            // --- Сохранение файлов ---
            Message::SaveTracksPlt | Message::SaveTracksPltPicked(_)
            | Message::SaveTracksGpx | Message::SaveTracksGpxPicked(_)
            | Message::SaveTracksMs | Message::SaveTracksMsPicked(_)
            | Message::SaveTracksKml | Message::SaveTracksKmlPicked(_)
            | Message::SaveTracksFit | Message::SaveTracksFitPicked(_)
            | Message::SaveWaypointsWptNew | Message::SaveWaypointsWptNewPicked(_)
            | Message::SaveWaypointsWptAppend | Message::SaveWaypointsWptAppendPicked(_)
            | Message::SaveTrackProps | Message::SaveTrackPropsPicked(_) => {
                return self.update_save(m);
            }

            // --- Система и прочее ---
            Message::GarminSelect
            | Message::GarminOpened(..) | Message::GarminRendered(..) | Message::GarminAllocated(..)
            | Message::ExternalPathDropped(_) | Message::PickKit | Message::KitPicked(_) | Message::PickTrack | Message::TracksPicked(_)
            | Message::ResolveWptImport(_) | Message::CancelWptImport
            | Message::GeodataImportFinished(..) | Message::CancelGeodataImport
            | Message::OpenKitDownload | Message::CloseKitDownload | Message::KitDownloadInput(_)
            | Message::KitDownloadStart | Message::KitDownloadChecked(_)
            | Message::KitDownloadFolderPicked(..) | Message::KitDownloadFinished(_)
            | Message::KitDownloadProgressTick | Message::KitDownloadCheckFtp(_)
            | Message::KitDownloadAcceptFtp | Message::KitDownloadFtpFinished(_) | Message::KitDownloadCopyFtpLog
            | Message::ModifiersChanged(_) | Message::OsmTileLoaded(..)
            | Message::OsmRetryTick
            | Message::StatusNoticeTick
            | Message::DemTick | Message::DemRendered(..) | Message::WikimapiaTick | Message::WikimapiaPage(..) | Message::WikimapiaDetails(..) | Message::None => {
                return self.update_system(m);
            }
            
            // --- Tracklist ----
            Message::OpenTrackList(_) | Message::CloseTrackList | Message::SelectTrackPoint(_, _)
            | Message::DeleteSelectedTrackPoints { .. } | Message::BreakSelectedTrackPointLinks | Message::JoinSelectedTrackPointLinks
            | Message::CenterOnTrackPoint(_, _) | Message::CenterOnSelectedTrackPoints
            | Message::SplitTrackAtPoint(_, _) | Message::TrackListUp | Message::TrackListDown
            | Message::SelectPointsOutsideGrid | Message::StitchSegments
            | Message::TrackListScrolled { .. } | Message::TrackListScrollTo { .. } => {
                return self.update_track_list(m);
            }
        }

        // Only newly targeted map objects produce scroll operations.
        // Deselecting with Ctrl or clearing a selection never moves the list.
        let track_target = self.pending_track_scroll.take();
        let waypoint_target = self.pending_waypoint_scroll.take();
        if track_target.is_none() && waypoint_target.is_none() {
            return self.request_osm_tiles();
        }
        let mut tasks = vec![self.request_osm_tiles()];
        if let Some(id) = track_target {
            if let Some(task) = self.reveal_track_in_sidebar(id) { tasks.push(task); }
        }
        if let Some(id) = waypoint_target {
            if let Some(task) = self.reveal_waypoint_in_sidebar(id) { tasks.push(task); }
        }
        Task::batch(tasks)
    }

    /// Reuse the normal sidebar reveal path for both search navigation actions.
    /// A stale ID must not clear the operator's previous selection.
    pub(crate) fn select_global_search_object(&mut self, is_waypoint: bool, id: u64)
        -> Option<Task<Message>> {
        let append = self.modifiers.shift();
        if !select_search_object(&mut self.selection, &mut self.tracks, &mut self.waypoints,
            is_waypoint, id, append) { return None; }
        if !append { self.reset_selection_anchors(); }
        // A search click is not the first half of a sidebar double-click.
        self.last_track_click = None;
        self.last_waypoint_click = None;
        self.search_focused = false;
        let task = if is_waypoint {
            self.last_waypoint_clicked = Some(id);
            self.reveal_waypoint_in_sidebar(id)
        } else {
            self.last_track_clicked = Some(id);
            self.reveal_track_in_sidebar(id)
        };
        self.tracks_cache.clear();
        Some(task.unwrap_or_else(Task::none))
    }

    // If a search hides the clicked map object, clear only that filter.
    // The index is calculated from the actually rendered sidebar rows.
    fn reveal_track_in_sidebar(&mut self, id: u64) -> Option<Task<Message>> {
        if self.compact_view && self.fullscreen_lists.open != Some(crate::SidebarKind::Tracks) {
            return None;
        }
        let track = self.tracks.iter().find(|t| t.id == id)?;
        let query = crate::util::search_text::NameQuery::new(&self.search_tracks);
        if !query.matches(&track.name) {
            self.search_tracks.clear();
        }
        let query = crate::util::search_text::NameQuery::new(&self.search_tracks);
        let row = self.tracks.iter()
            .filter(|t| query.matches(&t.name))
            .position(|t| t.id == id)?;
        self.sidebar_tracks_y = row as f32 * (crate::SIDEBAR_ROW_HEIGHT + crate::SIDEBAR_ROW_SPACING);
        Some(sidebar_scroll_to(crate::TRACKS_SIDEBAR_SCROLL_ID, self.sidebar_tracks_y))
    }

    fn reveal_waypoint_in_sidebar(&mut self, id: u64) -> Option<Task<Message>> {
        if self.compact_view && self.fullscreen_lists.open != Some(crate::SidebarKind::Waypoints) {
            return None;
        }
        let waypoint = self.waypoints.iter().find(|w| w.id == id)?;
        let query = crate::util::search_text::NameQuery::new(&self.search_waypoints);
        if !query.matches(&waypoint.name) {
            self.search_waypoints.clear();
        }
        let query = crate::util::search_text::NameQuery::new(&self.search_waypoints);
        let row = self.waypoints.iter()
            .filter(|w| query.matches(&w.name))
            .position(|w| w.id == id)?;
        self.sidebar_waypoints_y = row as f32 * (crate::SIDEBAR_ROW_HEIGHT + crate::SIDEBAR_ROW_SPACING);
        Some(sidebar_scroll_to(crate::WAYPOINTS_SIDEBAR_SCROLL_ID, self.sidebar_waypoints_y))
    }

    /// Undo may remove imported objects or change the vertex indices. Keep
    /// object selections only when the objects still exist.
    fn prune_selection_after_history_restore(&mut self) {
        let track_ids: HashSet<u64> = self.tracks.iter().map(|track| track.id).collect();
        let waypoint_ids: HashSet<u64> = self.waypoints.iter().map(|waypoint| waypoint.id).collect();
        self.selection.tracks.retain(|id| track_ids.contains(id));
        self.selection.waypoints.retain(|id| waypoint_ids.contains(id));
        // An in-range vertex index can now designate a different vertex.
        self.selection.points.clear();
        self.reset_selection_anchors();
        self.last_track_click = None;
        self.last_waypoint_click = None;
    }

    fn rebalance_undo_memory(&mut self) {
        undo::rebalance(
            &mut self.undo_stack, &mut self.redo_stack,
            &mut self.undo_storage, &self.tracks, &self.waypoints,
        );
    }

    fn restore_protected_sync_objects(&mut self,
        tracks: Vec<Arc<domain::Track>>, waypoints: Vec<Arc<domain::Waypoint>>) {
        self.tracks.retain(|t| !matches!(&t.source, domain::FileSource::Synced { .. }));
        self.waypoints.retain(|w| !matches!(&w.source, domain::FileSource::Synced { .. }));
        let mut occupied_tracks: std::collections::HashSet<u64> = self.tracks.iter().map(|t| t.id).collect();
        for track in tracks {
            let mut item = track.as_ref().clone();
            if occupied_tracks.contains(&item.id) { item.id = self.next_id; self.next_id += 1; }
            occupied_tracks.insert(item.id);
            self.next_id = self.next_id.max(item.id.saturating_add(1));
            self.tracks.push(Arc::new(item));
        }
        let mut occupied_waypoints: std::collections::HashSet<u64> = self.waypoints.iter().map(|w| w.id).collect();
        for wp in waypoints {
            let mut item = wp.as_ref().clone();
            if occupied_waypoints.contains(&item.id) { item.id = self.next_id; self.next_id += 1; }
            occupied_waypoints.insert(item.id);
            self.next_id = self.next_id.max(item.id.saturating_add(1));
            self.waypoints.push(Arc::new(item));
        }
    }

    fn perform_undo(&mut self) {
        if self.area_edit.is_some() {
            self.cancel_area_draft();
            return;
        }
        let prev = match undo::pop(&mut self.undo_stack) {
            Ok(Some(prev)) => prev,
            Ok(None) => return,
            Err(error) => {
                self.status = crate::tf!("msg_0389", error = error);
                return;
            }
        };
        self.track_inspection = None;
        self.redo_stack.push(HistoryEntry::Memory(UndoState {
            tracks: self.tracks.clone(),
            waypoints: self.waypoints.clone(),
            next_id: self.next_id,
            label: prev.label.clone(),
        }));
        let protected_tracks: Vec<_> = self.tracks.iter().filter(|t|
            matches!(&t.source, domain::FileSource::Synced { .. })).cloned().collect();
        let protected_wps: Vec<_> = self.waypoints.iter().filter(|w|
            matches!(&w.source, domain::FileSource::Synced { .. })).cloned().collect();
        self.tracks = prev.tracks;
        self.waypoints = prev.waypoints;
        // Do not recycle IDs while asynchronous consumers may still refer to them.
        self.next_id = self.next_id.max(prev.next_id);
        self.restore_protected_sync_objects(protected_tracks, protected_wps);
        self.prune_selection_after_history_restore();
        self.tracks_cache.clear();
        self.status = format!("{}: {}", t!("msg_0249"), prev.label);
        self.undo_dirty = true;
    }

    fn perform_redo(&mut self) {
        if self.area_edit.is_some() { self.cancel_area_draft(); }
        let next = match undo::pop(&mut self.redo_stack) {
            Ok(Some(next)) => next,
            Ok(None) => return,
            Err(error) => {
                self.status = crate::tf!("msg_0389", error = error);
                return;
            }
        };
        self.track_inspection = None;
        self.undo_stack.push(HistoryEntry::Memory(UndoState {
            tracks: self.tracks.clone(),
            waypoints: self.waypoints.clone(),
            next_id: self.next_id,
            label: next.label.clone(),
        }));
        let protected_tracks: Vec<_> = self.tracks.iter().filter(|t|
            matches!(&t.source, domain::FileSource::Synced { .. })).cloned().collect();
        let protected_wps: Vec<_> = self.waypoints.iter().filter(|w|
            matches!(&w.source, domain::FileSource::Synced { .. })).cloned().collect();
        self.tracks = next.tracks;
        self.waypoints = next.waypoints;
        self.next_id = self.next_id.max(next.next_id);
        self.restore_protected_sync_objects(protected_tracks, protected_wps);
        self.prune_selection_after_history_restore();
        self.tracks_cache.clear();
        self.status = format!("{}: {}", t!("msg_0250"), next.label);
        self.undo_dirty = true;
    }

    pub(crate) fn push_undo(&mut self, label: &str) {
        self.push_undo_state(UndoState {
            tracks: self.tracks.clone(),
            waypoints: self.waypoints.clone(),
            next_id: self.next_id,
            label: label.to_string(),
        });
    }

    fn push_undo_state(&mut self, state: UndoState) {
        if self.undo_stack.len() >= 50 {
            self.undo_stack.remove(0);
        }
        self.undo_stack.push(HistoryEntry::Memory(state));
        self.redo_stack.clear();
        self.undo_dirty = true;
    }

    fn commit_track_properties_undo(&mut self, label: &str) {
        let Some(Modal::TrackProps { track_id, .. }) = &self.modal else { return; };
        let Some(backup) = self.track_backup.take() else { return; };
        if backup.id != *track_id { return; }
        if let Some(tracks) = track_properties_before(&self.tracks, backup) {
            self.push_undo_state(UndoState {
                tracks, waypoints: self.waypoints.clone(), next_id: self.next_id,
                label: label.to_string(),
            });
        }
    }

    fn commit_waypoint_properties_undo(&mut self) {
        let Some(Modal::WaypointProps { waypoint_id, is_new, .. }) = &self.modal else { return; };
        let id = *waypoint_id;
        let is_new = *is_new;
        let Some(backup) = self.waypoint_backup.take() else { return; };
        if backup.id != id { return; }
        let (before, label) = if is_new {
            (crate::waypoints_before_creation(&self.waypoints, id), t!("msg_0058"))
        } else {
            (waypoint_properties_before(&self.waypoints, backup), t!("msg_0057"))
        };
        if let Some(waypoints) = before {
            self.push_undo_state(UndoState {
                tracks: self.tracks.clone(), waypoints, next_id: self.next_id,
                label: label.to_string(),
            });
        }
    }
    /// Forget all import bookkeeping when replacing the session or restarting
    /// synchronization. The network connection has its own generation.
    fn reset_sync_imports(&mut self) {
        self.sync_import_jobs.invalidate();
        self.sync_imported.clear();
        self.sync_owners.clear();
    }

    fn apply_session(&mut self, sess: session::Session) {
        self.track_display_mode = crate::track_display::Mode::Properties;
        self.cancel_area_draft();
        self.track_inspection = None;
        self.sidebar_drag = None;
        // IDs and transient tools belong to the previous session, even when
        // the newly opened session happens to contain the same numeric IDs.
        self.selection = Selection::default();
        self.reset_selection_anchors();
        self.last_track_click = None;
        self.last_waypoint_click = None;
        self.drawing_track = None;
        self.freehand_is_drawing = false;
        self.moving_points = false;
        self.move_start_cursor = None;
        self.point_press_start = None;
        self.point_pressed_key = None;
        self.point_is_dragging = false;
        self.rubber_band_start = None;
        self.rubber_band_end = None;
        self.rubber_band_subtract = false;
        self.dragging = false;
        self.middle_panning = false;
        self.space_pan_active = false;
        self.active_tool = crate::Tool::Pan;
        self.waypoint_crosshair = None;
        self.global_search.focus(false,Instant::now());
        self.global_search.marker = None;
        self.context_menu = None;
        self.modal = None;
        self.track_backup = None;
        self.waypoint_backup = None;
        self.show_color_picker = None;
        self.show_track_save_menu = false;
        self.show_wp_save_menu = false;
        // A session replaces the entire map kit, including the case where
        // last_kit is None. Otherwise layers from the previous session linger
        // in the map list (and the grid may still be drawn).
        self.garmin.deactivate();
        self.layers.clear();
        self.grid = None;
        self.lines.clear();
        self.wiki_points.clear();
        self.retain_session_overlays = false;
        self.active = 0;
        self.tile_handles.borrow_mut().clear();
        self.tile_fail_count.clear();
        self.osm_cache.abort_all_requests();
        self.sync_dismissed = sess.sync_dismissed.clone();
        self.sync_track_slots = sess.sync_track_slots.clone();
        self.sync_waypoint_slots = sess.sync_waypoint_slots.clone();
        self.reset_sync_imports();
        self.tracks = sess.tracks;
        self.waypoints = sess.waypoints;
        self.next_id = sess.next_id;
        for t in &mut self.tracks {
            domain::recompute_track_stats(Arc::make_mut(t));
        }
        self.last_kit = sess.last_kit.clone();
        self.last_open_dir = sess.last_open_dir.clone();
        self.last_save_dir = sess.last_save_dir.clone();
        self.ftp_remote_folder = sess.ftp_remote_folder.clone();
        let dir = if sess.foxydrop_folder.is_empty() {
            crate::config::load().drop_folder
        } else { sess.foxydrop_folder.clone() };
        self.drop_service.set_directory(PathBuf::from(dir));
        if let Some(kit) = &self.last_kit {
            self.apply_kit(crate::load_kit(kit));
        }
        self.restore_kit_overlays(sess.kit_overlays);
        self.cx = sess.view.cx;
        self.cy = sess.view.cy;
        self.scale = sess.view.scale;
        self.active = sess.view.active.min(self.layers.len());
        if self.active >= self.layers.len() { self.garmin.select_default(); }
        else { self.garmin.deactivate(); }
        self.osm_cache.set_source(crate::BasemapSource::Osm);
        self.show_grid = sess.view.show_grid;
        self.show_utm_grid = sess.view.show_utm_grid;
        self.show_labels = sess.view.show_labels;
        self.show_wiki = sess.view.show_wiki;
        self.show_area_labels = sess.view.show_area_labels;
        self.dem.set_enabled(sess.view.show_dem);
        // Legacy sessions may contain DegMin/DegMinSec: always display Decimal.
        self.format = CoordFormat::Decimal;
        
        if let Some(t) = &sess.theme {
            self.current_theme = match t.as_str() {
                "light" => AppTheme::Light,
                _       => AppTheme::Dark,
            };
            let th = theme_for(&self.ui_theme, self.current_theme);
            self.theme = th;

        }

        self.undo_stack.clear();
        self.redo_stack.clear();
        self.canvas_cache.clear();
        self.grid_cache.clear(); self.wiki_cache.clear();
        self.osm_canvas_cache.clear();
        self.tracks_cache.clear();
        self.status = crate::tf!("msg_0374", tracks = self.tracks.len(), waypoints = self.waypoints.len());
        self.maybe_update_declination(true);
    }
    
    fn select_point_range(&mut self, from: (u64, usize, usize), to: (u64, usize, usize)) {
        // Идём по всем выделенным трекам в порядке и находим индексы from и to в плоском списке
        let mut flat: Vec<(u64, usize, usize)> = Vec::new();
        for track_id in &self.selection.tracks {
            if let Some(t) = self.tracks.iter().find(|t| t.id == *track_id && t.area.is_none()) {
                for (seg_idx, seg) in t.segments.iter().enumerate() {
                    for pt_idx in 0..seg.points.len() {
                        flat.push((*track_id, seg_idx, pt_idx));
                    }
                }
            }
        }
        if let (Some(a), Some(b)) = (flat.iter().position(|k| *k == from), flat.iter().position(|k| *k == to)) {
            let (min, max) = if a < b { (a, b) } else { (b, a) };
            for i in min..=max {
                self.selection.points.insert(flat[i]);
            }
        }
    }

    fn select_points_in_rect(&mut self, start: Point, end: Point, subtract: bool) {
        let (x_min, x_max) = (start.x.min(end.x), start.x.max(end.x));
        let (y_min, y_max) = (start.y.min(end.y), start.y.max(end.y));
        let sz = self.last_bounds.get();
        let (cx, cy, scale) = (self.cx, self.cy, self.scale);

        // Если есть выделенные треки — ищем только в них.
        // Если нет — ищем во всех видимых треках.
        let track_ids: Vec<u64> = if !self.selection.tracks.is_empty() {
            self.selection.tracks.iter().copied().collect()
        } else {
            self.tracks.iter().filter(|t| t.visible).map(|t| t.id).collect()
        };

        for track_id in track_ids {
            if let Some(t) = self.tracks.iter().find(|t| t.id == track_id && t.area.is_none()) {
                let rect = QueryRect { min_x: x_min as f64, max_x: x_max as f64,
                    min_y: y_min as f64, max_y: y_max as f64 };
                let transform = |(mx, my): (f64, f64)| (
                    (sz.width as f64 / 2.0 + (mx - cx) / scale) as f32 as f64,
                    (sz.height as f64 / 2.0 - (my - cy) / scale) as f32 as f64,
                );
                let selected = &mut self.selection.points;
                self.tracks_cache.visit_candidates(self.perf.as_ref(), t, rect, &transform, false, |si, start, points| {
                    for (i, &q) in points.iter().enumerate() {
                        let (x, y) = transform(q);
                        if point_in_marquee(x as f32, y as f32, x_min, x_max, y_min, y_max) {
                            apply_marquee_selection(selected, (track_id, si, start + i), subtract);
                        }
                    }
                    false
                });
            }
        }
    }

    fn recompute_affected_tracks(&mut self) {
        let mut affected: HashSet<u64> = HashSet::new();
        for (track_id, _, _) in &self.selection.points {
            affected.insert(*track_id);
        }
        for track_id in affected {
            if let Some(t) = self.tracks.iter_mut().find(|t| t.id == track_id) {
                domain::recompute_track_stats(Arc::make_mut(t));
            }
        }
    }

        fn handle_add_waypoint(&mut self, p: Point) {
        let sz = self.last_bounds.get();
        let mx = self.cx + (p.x as f64 - sz.width as f64 / 2.0) * self.scale;
        let my = self.cy - (p.y as f64 - sz.height as f64 / 2.0) * self.scale;
        let (lon, lat) = lonlat_of(mx, my);

        let new_wp = domain::Waypoint {
            id: self.next_id,
            name: crate::tf!("msg_0375", id = self.next_id),
            lon, lat,
            ele: None, time: None, symbol: None, description: None,
            visible: true,
            source: domain::FileSource::New,
            text_color: [0, 0, 0],
            bg_color: [0, 255, 255],
            category_code: None,
            azimuth: None,
            timezone_id: None,
            utc_offset_minutes: None,
        };
        
        self.next_id += 1;
        self.waypoints.push(Arc::new(new_wp.clone()));
        
        self.waypoint_backup = Some(new_wp.clone());
        self.modal = Some(Modal::WaypointProps {
            waypoint_id: new_wp.id,
            draft: new_wp,
            coord_input: format!("{:.6} {:.6}", lat, lon),
            is_new: true,
        });
        
        self.tracks_cache.clear();
    }

    fn handle_select_points_press(&mut self, p: Point) {
        self.point_press_start = Some(p);
        self.point_is_dragging = false;
        self.point_pressed_key = None;
        // Alt always starts a subtractive marquee, even on top of a point.
        // Otherwise Alt+drag could unexpectedly move the selected points.
        self.rubber_band_subtract = self.modifiers.alt();
        if self.rubber_band_subtract {
            self.rubber_band_start = Some(p);
            self.rubber_band_end = Some(p);
            return;
        }

        let sz = self.last_bounds.get();
        let mx = self.cx + (p.x as f64 - sz.width as f64 / 2.0) * self.scale;
        let my = self.cy - (p.y as f64 - sz.height as f64 / 2.0) * self.scale;

        let mut closest_pt = None;
        let mut min_dist = 15.0;

        for track_id in &self.selection.tracks {
            if let Some(t) = self.tracks.iter().find(|t| t.id == *track_id && t.area.is_none()) {
                let rect = QueryRect::around(Point::ORIGIN, 15.0);
                let transform = |(x, y): (f64, f64)| ((x - mx) / self.scale, (y - my) / self.scale);
                self.tracks_cache.visit_candidates(self.perf.as_ref(), t, rect, &transform, false, |si, start, points| {
                    for (i, &q) in points.iter().enumerate() {
                        let (dx, dy) = transform(q);
                        let dist = (dx * dx + dy * dy).sqrt();
                        if dist < min_dist {
                            min_dist = dist;
                            closest_pt = Some((*track_id, si, start + i));
                        }
                    }
                    false
                });
            }
        }

        self.point_pressed_key = closest_pt;
        if closest_pt.is_none() {
            self.rubber_band_start = Some(p);
            self.rubber_band_end = Some(p);
        }
    }

    fn handle_select_objects_press(&mut self, p: Point) {
        self.point_press_start = Some(p);
        self.point_is_dragging = false;
        self.rubber_band_start = None;
        self.rubber_band_end = None;
        // Use the modifier at mouse-down, even if Alt is released mid-drag.
        self.rubber_band_subtract = self.modifiers.alt();
        if self.rubber_band_subtract {
            self.rubber_band_start = Some(p);
            self.rubber_band_end = Some(p);
            return;
        }
        
        let sz = self.last_bounds.get();
        let hw = sz.width as f64 / 2.0;
        let hh = sz.height as f64 / 2.0;

        // 1. Ищем waypoint
        let mut hit_wp = None;
        for wp in &self.waypoints {
            if !wp.visible { continue; }
            let (mx, my) = merc_of(wp.lon, wp.lat);
            let sx = (hw + (mx - self.cx) / self.scale) as f32;
            let sy = (hh - (my - self.cy) / self.scale) as f32;
            let dist = (p.x - sx).hypot(p.y - sy);
            if dist < 20.0 {
                hit_wp = Some(wp.id);
                break;
            }
        }

        let ctrl = self.modifiers.control() || self.modifiers.command();
        let shift = self.modifiers.shift();

        if let Some(id) = hit_wp {
            if !ctrl && !shift {
                self.selection.tracks.clear();
                self.selection.waypoints.clear();
            }
            if ctrl {
                if !self.selection.waypoints.remove(&id) {
                    self.selection.waypoints.insert(id);
                    self.pending_waypoint_scroll = Some(id);
                }
            } else {
                self.selection.waypoints.insert(id);
                self.pending_waypoint_scroll = Some(id);
            }
            self.point_is_dragging = true;
        } else if let Some(track_id) = self.hit_test_track_at(p, 15.0) {
            if !ctrl && !shift {
                self.selection.tracks.clear();
                self.selection.waypoints.clear();
                self.selection.points.clear();
            }
            if ctrl {
                if !self.selection.tracks.remove(&track_id) {
                    self.selection.tracks.insert(track_id);
                    self.pending_track_scroll = Some(track_id);
                }
            } else {
                self.selection.tracks.insert(track_id);
                self.pending_track_scroll = Some(track_id);
            }
            self.point_is_dragging = true;
        } else {
            self.rubber_band_start = Some(p);
            self.rubber_band_end = Some(p);
        }
        self.tracks_cache.clear();
    }

    fn handle_select_points_move(&mut self, p: Point) {
        self.capture_marquee_alt();
        if let Some(start) = self.point_press_start {
            let dx = p.x - start.x;
            let dy = p.y - start.y;
            let moved = (dx * dx + dy * dy).sqrt();

            if moved > 3.0 && !self.point_is_dragging {
                self.point_is_dragging = true;
                self.move_start_cursor = Some(start);

                if let Some(pt_key) = self.point_pressed_key {
                    if self.readonly_track(pt_key.0) || self.is_area(pt_key.0)
                        || self.selection.points.iter().any(|(id, _, _)| self.readonly_track(*id) || self.is_area(*id)) {
                        self.point_is_dragging = false;
                        self.move_start_cursor = None;
                        self.status = "FoxySync: перемещение точек ОК запрещено".into();
                        return;
                    }
                    let ctrl = self.modifiers.control() || self.modifiers.command();
                    if !self.selection.points.contains(&pt_key) {
                        if !ctrl {
                            self.selection.points.clear();
                        }
                        self.selection.points.insert(pt_key);
                    }
                    self.push_undo(t!("msg_0016"));
                    self.moving_points = true;
                }
            }

            if self.moving_points {
                if let Some(prev) = self.move_start_cursor {
                    let dx_m = (p.x - prev.x) as f64 * self.scale;
                    let dy_m = -(p.y - prev.y) as f64 * self.scale;
                    
                    let points: Vec<_> = self.selection.points.iter().copied().collect();
                    for (track_id, seg_idx, pt_idx) in points {
                        if self.readonly_track(track_id) || self.is_area(track_id) { continue; }
                        if let Some(t) = self.tracks.iter_mut().find(|t| t.id == track_id) {
                            let t_m = Arc::make_mut(t);
                            if let Some(seg) = t_m.segments.get_mut(seg_idx) {
                                if let Some(pt) = seg.points.get_mut(pt_idx) {
                                    let (mx, my) = merc_of(pt.lon, pt.lat);
                                    let (nl, nat) = lonlat_of(mx + dx_m, my + dy_m);
                                    pt.lon = nl;
                                    pt.lat = nat;
                                }
                            }
                        }
                    }
                    self.move_start_cursor = Some(p);
                    self.tracks_cache.clear();
                }
            } else if self.rubber_band_start.is_some() {
                self.rubber_band_end = Some(p);
                self.tracks_cache.clear_decorations();
            }
        }
    }

    fn handle_select_points_release(&mut self) {
        let moved_geometry = self.moving_points;
        self.capture_marquee_alt();
        let ctrl = self.modifiers.control() || self.modifiers.command();
        let shift = self.modifiers.shift();
        let subtract = self.rubber_band_subtract;

        // 1. ПРИОРИТЕТ: Завершение рамки выделения
        if let (Some(s), Some(e)) = (self.rubber_band_start, self.rubber_band_end) {
            if !subtract && !ctrl && !shift {
                self.selection.points.clear();
            }
            self.select_points_in_rect(s, e, subtract);
        }
        // 2. Клик без движения
        else if !self.point_is_dragging {
            if let Some(pt_key) = self.point_pressed_key {
                if ctrl {
                    if !self.selection.points.remove(&pt_key) {
                        self.selection.points.insert(pt_key);
                    }
                } else if shift {
                    if let Some(last) = self.last_point_clicked {
                        self.select_point_range(last, pt_key);
                    } else {
                        self.selection.points.clear();
                        self.selection.points.insert(pt_key);
                    }
                } else {
                    self.selection.points.clear();
                    self.selection.points.insert(pt_key);
                }
                self.last_point_clicked = Some(pt_key);
            } else if !ctrl && !shift {
                self.selection.points.clear();
            }
        }
        // 3. Завершение перемещения точек
        else if self.moving_points {
            self.moving_points = false;
            self.move_start_cursor = None;
            self.recompute_affected_tracks();
        }

        self.point_press_start = None;
        self.point_pressed_key = None;
        self.point_is_dragging = false;
        self.rubber_band_start = None;
        self.rubber_band_end = None;
        self.rubber_band_subtract = false;
        if moved_geometry {
            self.tracks_cache.clear();
        } else {
            self.tracks_cache.clear_point_selection();
            self.tracks_cache.clear_decorations();
        }
    }

    fn handle_select_objects_move(&mut self, p: Point) {
        self.capture_marquee_alt();
        if let Some(start) = self.point_press_start {
            let dx = p.x - start.x;
            let dy = p.y - start.y;
            if (dx * dx + dy * dy).sqrt() > 3.0 {
                self.point_is_dragging = true;
                if self.rubber_band_start.is_some() {
                    self.rubber_band_end = Some(p);
                    self.tracks_cache.clear_decorations();
                }
            }
        }
    }

    fn handle_select_objects_release(&mut self) {
        self.capture_marquee_alt();
        let subtract = self.rubber_band_subtract;
        if let (Some(s), Some(e)) = (self.rubber_band_start, self.rubber_band_end) {
            let ctrl = self.modifiers.control() || self.modifiers.command();
            let shift = self.modifiers.shift();
            if !subtract && !ctrl && !shift {
                self.selection.tracks.clear();
                self.selection.waypoints.clear();
            }
            
            let (x_min, x_max) = (s.x.min(e.x), s.x.max(e.x));
            let (y_min, y_max) = (s.y.min(e.y), s.y.max(e.y));
            let sz = self.last_bounds.get();
            let hw = sz.width as f64 / 2.0;
            let hh = sz.height as f64 / 2.0;

            // A rectangle reveals only object types that it actually hit.
            let mut found_waypoint = false;
            let mut found_track = false;

            // Выделяем waypoints
            for wp in &self.waypoints {
                if !wp.visible { continue; }
                let (mx, my) = merc_of(wp.lon, wp.lat);
                let sx = (hw + (mx - self.cx) / self.scale) as f32;
                let sy = (hh - (my - self.cy) / self.scale) as f32;
                if point_in_marquee(sx, sy, x_min, x_max, y_min, y_max) {
                    apply_marquee_selection(&mut self.selection.waypoints, wp.id, subtract);
                    found_waypoint = !subtract;
                }
            }

            // Обычная рамка: трек должен помещаться целиком (как раньше).
            // Alt+рамка: достаточно пересечения с линией трека; объекты вне
            // рамки сохраняют своё выделение без изменений.
            for t in &self.tracks {
                if !t.visible || (subtract && !self.selection.tracks.contains(&t.id)) {
                    continue;
                }
                let rect = QueryRect { min_x: x_min as f64, max_x: x_max as f64,
                    min_y: y_min as f64, max_y: y_max as f64 };
                let transform = |(mx, my): (f64, f64)| (
                    (hw + (mx - self.cx) / self.scale) as f32 as f64,
                    (hh - (my - self.cy) / self.scale) as f32 as f64,
                );
                let hit = if subtract {
                    self.tracks_cache.visit_candidates(self.perf.as_ref(), t, rect, &transform, false, |_, _, points| {
                        points.iter().any(|&q| { let (x, y) = transform(q);
                            point_in_marquee(x as f32, y as f32, x_min, x_max, y_min, y_max) })
                    }) || self.tracks_cache.visit_candidates(self.perf.as_ref(), t, rect, &transform, true, |_, _, points| {
                        points.windows(2).any(|w| {
                            let (ax, ay) = transform(w[0]);
                            let (bx, by) = transform(w[1]);
                            line_intersects_marquee(ax as f32, ay as f32, bx as f32, by as f32,
                                x_min, x_max, y_min, y_max)
                        })
                    })
                } else {
                    self.tracks_cache.fully_inside(self.perf.as_ref(), t, rect, &transform)
                };
                if hit {
                    apply_marquee_selection(&mut self.selection.tracks, t.id, subtract);
                    found_track = !subtract;
                }
            }

            // First selected item in sidebar order, never HashSet iteration order.
            if found_waypoint {
                self.pending_waypoint_scroll = self.waypoints.iter()
                    .find(|w| self.selection.waypoints.contains(&w.id))
                    .map(|w| w.id);
            }
            if found_track {
                self.pending_track_scroll = self.tracks.iter()
                    .find(|t| self.selection.tracks.contains(&t.id))
                    .map(|t| t.id);
            }
        }
        self.rubber_band_start = None;
        self.rubber_band_end = None;
        self.rubber_band_subtract = false;
        self.point_press_start = None;
        self.point_is_dragging = false;
        self.tracks_cache.clear();
    }

    fn new_drawn_track(&self, points: Vec<domain::TrackPoint>, color: [u8; 3]) -> domain::Track {
        let name = crate::tf!("new_track_name", id = self.next_id);
        let mut track = domain::Track {
            id: self.next_id, name: name.clone(), color, visible: true,
            segments: vec![domain::TrackSegment { points }].into(),
            source: domain::FileSource::New,
            props: domain::TrackProps { description: name, line_color: color, ..Default::default() },
            area: None, needs_simplification: false, cached_points: 0, cached_distance_m: 0.0,
        };
        domain::recompute_track_stats(&mut track);
        track
    }

    fn drawing_color(&self, target: Option<u64>) -> [u8; 3] {
        target.and_then(|id| self.tracks.iter().find(|t| t.id == id))
            .map(|t| t.props.line_color)
            .unwrap_or_else(|| crate::widgets::palette::random_track_color(&self.palette))
    }

    fn finish_freehand(&mut self) {
        if !self.freehand_is_drawing { return; }
        self.freehand_is_drawing = false;
        
        let Some(dt) = self.drawing_track.take() else { return };
        if dt.points.len() < 2 {
            self.status = t!("msg_0017").into();
            self.tracks_cache.clear();
            return;
        }

        // Упрощаем через Дуглас-Пекер
        let raw_pts: Vec<domain::TrackPoint> = dt.points.iter()
            .map(|&(lon, lat)| domain::TrackPoint { lon, lat, ele: None, time: None, hdop: None, speed_m_s: None })
            .collect();
        let before = raw_pts.len();
        let simplified = domain::simplify::simplify_points(&raw_pts, self.simplify_tolerance);
        let after = simplified.len();
        
        if let Some(target_id) = dt.target_track_id {
            if self.is_area(target_id) {
                self.status = t!("area_blocked").into();
                return;
            }
            if self.readonly_track(target_id) {
                self.status = "FoxySync: изменение полученного трека запрещено".into();
                return;
            }
        }
        self.push_undo(t!("msg_0018"));

        if let Some(target_id) = dt.target_track_id {
            if let Some(t) = self.tracks.iter_mut().find(|t| t.id == target_id) {
                let t_m = Arc::make_mut(t);
                for seg in &mut t_m.segments {
                    for pt in &mut seg.points {
                        pt.ele = None;
                        pt.time = None;
                    }
                }
                if let Some(last_seg) = t_m.segments.last_mut() {
                    last_seg.points.extend(simplified);
                } else {
                    t_m.segments.push(domain::TrackSegment { points: simplified });
                }
                domain::recompute_track_stats(t_m);
                self.status = crate::tf!("msg_0377", before = before, after = after);
            }
        } else {
            let new_track = self.new_drawn_track(simplified, dt.color);
            let new_id = new_track.id;
            self.next_id += 1;
            self.tracks.push(Arc::new(new_track));

            self.selection.tracks.clear();
            self.selection.tracks.insert(new_id);

            self.status = crate::tf!("msg_0378", before = before, after = after);
        }
        
        self.tracks_cache.clear();
    }
    
    fn cancel_area_draft(&mut self) {
        if self.area_edit.take().is_some() {
            self.active_tool = crate::Tool::SelectObjects;
        }
        self.circle_draft = None;
        self.ruler_points.clear();
        self.tracks_cache.clear();
    }

    fn release_area_drag(&mut self) {
        if let Some(edit) = &mut self.area_edit { edit.drag = None; }
        if let Some(draft) = &mut self.circle_draft { draft.dragging_edge = false; }
        self.tracks_cache.clear();
    }

    /// Commit an Area without losing the style, name, or ID of an existing one.
    /// A single Undo step covers the entire editing session, not mouse moves.
    fn commit_area(&mut self, kind: domain::AreaKind, ring: Vec<(f64, f64)>) {
        if let Some(edit) = self.area_edit.as_ref() {
            let id = edit.track_id;
            let Some(index) = self.tracks.iter().position(|t| t.id == id && t.area.is_some()) else {
                self.cancel_area_draft();
                return;
            };
            let t = &self.tracks[index];
            let unchanged = t.area.as_ref() == Some(&kind) && t.segments.len() == 1
                && t.segments[0].points.len() == ring.len()
                && t.segments[0].points.iter().zip(&ring).all(|(p, q)| (p.lon, p.lat) == *q);
            if !unchanged {
                self.push_undo(t!("area_edit"));
                crate::area::install_geometry(Arc::make_mut(&mut self.tracks[index]), kind, ring);
            }
            self.clear_track_point_selection(id);
            self.cancel_area_draft();
            self.active_tool = crate::Tool::Pan;
            self.status = t!("area_done").into();
            return;
        }
        let (name, color, undo_label) = match &kind {
            domain::AreaKind::Circle { .. } => (crate::tf!("msg_0633", id = self.next_id),
                [0x2a, 0x7f, 0xff], t!("msg_0632")),
            domain::AreaKind::Polygon => (crate::tf!("area_polygon_name", id = self.next_id),
                [255, 140, 0], t!("area_create_polygon")),
        };
        self.push_undo(undo_label);
        let mut track = domain::Track {
            id: self.next_id,
            name: name.clone(), color, visible: true, segments: Default::default(),
            source: domain::FileSource::New,
            props: domain::TrackProps { description: name, line_color: color,
                poly_type: domain::PolyType::Polygon,
                fill_color: color, fill_type: domain::FillType::Diagonal1,
                ..Default::default() },
            area: None, needs_simplification: false, cached_points: 0, cached_distance_m: 0.0,
        };
        crate::area::install_geometry(&mut track, kind, ring);
        let id = track.id;
        self.next_id += 1;
        self.tracks.push(Arc::new(track));
        self.selection.tracks.clear();
        self.selection.waypoints.clear();
        self.selection.points.clear();
        self.selection.tracks.insert(id);
        self.pending_track_scroll = Some(id);
        self.cancel_area_draft();
        self.status = t!("area_done").into();
    }

    fn finish_circle(&mut self) {
        let Some(draft) = self.circle_draft.as_ref() else { return; };
        if !draft.can_commit() { return; }
        let ring = draft.ring();
        if ring.len() < 4 { return; }
        let kind = domain::AreaKind::Circle { center_lon: draft.center_lon,
            center_lat: draft.center_lat, radius_m: draft.radius_m };
        self.commit_area(kind, ring);
    }

    fn finish_polygon(&mut self) {
        if self.ruler_points.is_empty() || self.area_edit.as_ref().is_some_and(|edit| edit.drag.is_some()) { return; }
        let Some(ring) = crate::area::polygon_ring(&self.ruler_points) else {
            self.status = t!("area_min_vertices").into();
            return;
        };
        self.commit_area(domain::AreaKind::Polygon, ring);
    }

    /// A locked circle is committed on a tool change. For a new polygon only
    /// Enter closes it; an already existing area may also finish by switching.
    fn leave_area_tool(&mut self, next: crate::Tool) {
        if self.active_tool == next { return; }
        if self.area_edit.is_some() {
            self.release_area_drag();
            self.finish_area_edit();
            self.cancel_area_draft();
        } else if self.active_tool == crate::Tool::Circle {
            self.release_area_drag();
            self.finish_circle();
            self.cancel_area_draft();
        } else if self.active_tool == crate::Tool::Polygon {
            self.cancel_area_draft();
        }
    }

    fn finish_area_edit(&mut self) {
        if self.circle_draft.is_some() {
            self.finish_circle();
        } else {
            self.finish_polygon();
        }
    }

    /// SelectPoints keeps its usual behaviour unless exactly one editable
    /// Area is selected. Never start creation from the editor tool.
    fn edit_selected_area(&mut self) {
        let selected = if self.selection.tracks.len() == 1 && self.selection.waypoints.is_empty() {
            self.selection.tracks.iter().next().copied()
                .filter(|&id| self.is_area(id) && !self.readonly_track(id))
        } else {
            None
        };
        if self.area_edit.as_ref().is_some_and(|edit| Some(edit.track_id) != selected) {
            self.leave_area_tool(crate::Tool::SelectObjects);
            self.active_tool = crate::Tool::SelectPoints;
        }
        if let Some(id) = selected {
            self.begin_area_edit(id);
        }
    }

    fn begin_track_edit(&mut self, id: u64) {
        if self.readonly_track(id) || !self.tracks.iter().any(|t| t.id == id && t.area.is_none()) {
            return;
        }
        // Finish any previous area/drawing edit using the usual tool transition.
        // Do this before replacing the selection so an area draft is committed
        // to its original object, not the newly selected track.
        let _ = self.update_ui(Message::SelectTool(crate::Tool::SelectObjects));
        let Some(track) = self.tracks.iter_mut().find(|t| t.id == id) else { return; };
        if !track.visible { Arc::make_mut(track).visible = true; }
        self.selection = Selection::default();
        self.reset_selection_anchors();
        self.last_track_click = None;
        self.selection.tracks.insert(id);
        self.pending_track_scroll = Some(id);
        self.active_tool = crate::Tool::SelectPoints;
        self.tracks_cache.clear();
    }

    fn begin_area_edit(&mut self, id: u64) {
        if self.readonly_track(id) || !self.is_area(id) { return; }
        // Reopening the same editor must not reset its uncommitted changes.
        if self.area_edit.as_ref().is_some_and(|edit| edit.track_id == id) { return; }
        self.leave_area_tool(crate::Tool::SelectObjects);
        let Some(track) = self.tracks.iter().find(|t| t.id == id) else { return; };
        let Some(kind) = track.area.clone() else { return; };
        let vertices = crate::area::vertices(track);
        // Follow normal tool switching rules, but do not recursively invoke
        // SelectPoints (which itself opens the selected Area editor).
        let _ = self.update_ui(Message::SelectTool(crate::Tool::SelectObjects));
        self.cancel_area_draft();
        self.active_tool = crate::Tool::SelectPoints;
        match kind {
            domain::AreaKind::Circle { center_lon, center_lat, radius_m } => {
                let mut draft = crate::circle::CircleDraft::new(center_lon, center_lat);
                draft.radius_m = radius_m;
                draft.fixed = true;
                self.circle_draft = Some(draft);
                self.status = t!("area_circle_help").into();
            }
            domain::AreaKind::Polygon => {
                if vertices.len() < 3 { return; }
                self.ruler_points = vertices;
                self.status = t!("area_polygon_help").into();
            }
        }
        if let Some(t) = self.tracks.iter_mut().find(|t| t.id == id) {
            Arc::make_mut(t).visible = true;
        }
        self.area_edit = Some(crate::area::AreaEdit { track_id: id, drag: None });
        self.selection.tracks.clear();
        self.selection.waypoints.clear();
        self.selection.points.clear();
        self.selection.tracks.insert(id);
        self.pending_track_scroll = Some(id);
        self.tracks_cache.clear();
    }

    fn convert_area_to_track(&mut self, id: u64) {
        if !self.is_area(id) || self.readonly_track(id) { return; }
        if self.area_edit.as_ref().is_some_and(|edit| edit.track_id == id) {
            // Commit the displayed contour first, then convert it.
            self.leave_area_tool(crate::Tool::SelectObjects);
            self.active_tool = crate::Tool::SelectObjects;
        }
        self.push_undo(t!("area_to_track"));
        if let Some(t) = self.tracks.iter_mut().find(|t| t.id == id) {
            Arc::make_mut(t).area = None;
        }
        self.tracks_cache.clear();
    }

    fn area_edit_press(&mut self, p: Point) {
        use crate::area::AreaDrag;
        let size = self.last_bounds.get();
        let (cx, cy, scale) = (self.cx, self.cy, self.scale);
        let to_screen = |lon, lat| {
            let (mx, my) = merc_of(lon, lat);
            Point::new(size.width / 2.0 + ((mx - cx) / scale) as f32,
                size.height / 2.0 - ((my - cy) / scale) as f32)
        };
        let to_geo = |q| crate::circle::map_point_to_geo(q, size, cx, cy, scale);
        let mut drag = None;
        if let Some(draft) = &mut self.circle_draft {
            draft.dragging_edge = false;
            let center = to_screen(draft.center_lon, draft.center_lat);
            if (p.x - center.x).hypot(p.y - center.y) <= 12.0 {
                drag = Some(AreaDrag::CircleCenter);
            } else {
                draft.start_edge_drag(p, size, cx, cy, scale);
            }
        } else {
            let points: Vec<_> = self.ruler_points.iter().map(|&(lon, lat)| to_screen(lon, lat)).collect();
            let nearest = points.iter().enumerate().map(|(i, q)| (i, (p.x - q.x).hypot(p.y - q.y)))
                .filter(|&(_, d)| d <= 12.0).min_by(|a, b| a.1.total_cmp(&b.1));
            let center_hit = crate::area::polygon_center_hit(&points, p);
            if center_hit && !self.modifiers.control() && !self.modifiers.command() && !self.modifiers.shift() {
                drag = Some(AreaDrag::Body);
            } else if let Some((i, _)) = nearest {
                if self.modifiers.control() || self.modifiers.command() {
                    if self.ruler_points.len() > 3 { self.ruler_points.remove(i); }
                    else { self.status = t!("area_min_vertices").into(); }
                } else { drag = Some(AreaDrag::Vertex(i)); }
            } else if self.modifiers.shift() && points.len() >= 3 {
                let edge = (0..points.len()).map(|i| {
                    let (q, distance) = crate::area::nearest_on_segment(p, points[i], points[(i + 1) % points.len()]);
                    (i, q, distance)
                }).filter(|&(_, _, d)| d <= 12.0).min_by(|a, b| a.2.total_cmp(&b.2));
                if let Some((i, q, _)) = edge {
                    self.ruler_points.insert(i + 1, to_geo(q));
                    drag = Some(AreaDrag::Vertex(i + 1));
                }
            }
        }
        if let Some(edit) = &mut self.area_edit { edit.drag = drag; }
        self.tracks_cache.clear();
    }

    fn area_edit_move(&mut self, p: Point) {
        use crate::area::AreaDrag;
        let drag = self.area_edit.as_ref().and_then(|edit| edit.drag);
        let size = self.last_bounds.get();
        let (lon, lat) = crate::circle::map_point_to_geo(p, size, self.cx, self.cy, self.scale);
        let (dx, dy) = self.cursor.map(|previous|
            ((p.x - previous.x) as f64 * self.scale, (previous.y - p.y) as f64 * self.scale))
            .unwrap_or((0.0, 0.0));
        match drag {
            Some(AreaDrag::CircleCenter) => {
                if let Some(draft) = &mut self.circle_draft {
                    let mut center = [(draft.center_lon, draft.center_lat)];
                    if crate::area::translate(&mut center, dx, dy) {
                        (draft.center_lon, draft.center_lat) = center[0];
                    }
                }
            }
            Some(AreaDrag::Vertex(i)) => {
                if let Some(vertex) = self.ruler_points.get_mut(i) {
                    *vertex = (lon, lat.clamp(-85.051_128_78, 85.051_128_78));
                }
            }
            Some(AreaDrag::Body) => { crate::area::translate(&mut self.ruler_points, dx, dy); }
            None => {
                if let Some(draft) = &mut self.circle_draft { draft.pointer_moved(lon, lat); }
            }
        }
        self.cursor = Some(p);
        self.tracks_cache.clear();
        self.refresh_status();
    }

    fn finish_drawing(&mut self) {
        let Some(dt) = self.drawing_track.take() else { return };
        if dt.points.len() < 2 {
            self.status = t!("msg_0017").into();
            return;
        }
        
        if let Some(target_id) = dt.target_track_id {
            if self.is_area(target_id) {
                self.status = t!("area_blocked").into();
                return;
            }
            if self.readonly_track(target_id) {
                self.status = "FoxySync: изменение полученного трека запрещено".into();
                return;
            }
        }
        self.push_undo(t!("msg_0019"));

        let new_pts: Vec<domain::TrackPoint> = dt.points.iter()
            .map(|&(lon, lat)| domain::TrackPoint { lon, lat, ele: None, time: None, hdop: None, speed_m_s: None })
            .collect();
        
        if let Some(target_id) = dt.target_track_id {
            if let Some(t) = self.tracks.iter_mut().find(|t| t.id == target_id) {
                let t_m = Arc::make_mut(t);
                // Стираем лишнюю инфу у всех существующих точек
                for seg in &mut t_m.segments {
                    for pt in &mut seg.points {
                        pt.ele = None;
                        pt.time = None;
                    }
                }
                // Добавляем новые точки к последнему сегменту
                if let Some(last_seg) = t_m.segments.last_mut() {
                    last_seg.points.extend(new_pts);
                } else {
                    t_m.segments.push(domain::TrackSegment { points: new_pts });
                }
                domain::recompute_track_stats(t_m);
                self.status = crate::tf!("msg_0379", count = dt.points.len());
            }
        } else {
            let new_track = self.new_drawn_track(new_pts, dt.color);
            let new_id = new_track.id;
            self.next_id += 1;
            self.tracks.push(Arc::new(new_track));

            // Автовыделение нового трека (для «без Shift» сценария).
            self.selection.tracks.clear();
            self.selection.tracks.insert(new_id);

            self.status = crate::tf!("msg_0380", count = dt.points.len());
        }
        
        self.tracks_cache.clear();
    }

    // =========================================================================
    // 1. Логика View (Панорамирование, зум, ресайз окна)
    // =========================================================================
    fn finish_map_left_gesture(&mut self) {
        if self.dragging || self.point_press_start.is_some() || self.rubber_band_start.is_some() {
            if let Some(p) = self.cursor {
                self.update_view(Message::MapReleased(p));
            }
        }
    }

    fn update_view(&mut self, m: Message) {
        // MouseArea events and global subscriptions may reach update_view
        // independently of the map Canvas. A modal must block every map tool.
        if self.modal.is_some() {
            match m {
                Message::MapPressed(_) | Message::MapMiddlePressed(_)
                | Message::Moved(_) | Message::Scrolled(_) => return,
                Message::MapReleased(_) | Message::MapGestureReleased | Message::MapCursorExited => {
                    if matches!(m, Message::MapCursorExited) { self.map_cursor_inside = false; }
                    if !self.dragging && !self.moving_points && self.point_press_start.is_none()
                        && self.rubber_band_start.is_none() { return; }
                    self.dragging = false;
                    if self.moving_points { self.recompute_affected_tracks(); }
                    self.moving_points = false;
                    self.move_start_cursor = None;
                    self.point_press_start = None;
                    self.point_pressed_key = None;
                    self.point_is_dragging = false;
                    self.rubber_band_start = None;
                    self.rubber_band_end = None;
                    self.rubber_band_subtract = false;
                    self.tracks_cache.clear();
                    return;
                }
                Message::MapMiddleReleased => {
                    self.middle_panning = false;
                    return;
                }
                _ => {}
            }
        }
        // Pointer moves and wheel events must not edit or zoom the map while
        // a header is being dragged, including when the pointer leaves it.
        if self.compact_view && self.fullscreen_lists.has_gesture()
            && matches!(&m, Message::Moved(_) | Message::Scrolled(_)
                | Message::MapPressed(_) | Message::MapMiddlePressed(_) | Message::MapReleased(_))
        {
            return;
        }
        match m {
            Message::FullscreenHeaderPressed(kind) => {
                if self.compact_view && self.modal.is_none() && self.context_menu.is_none() {
                    let position = self.fullscreen_lists_bounds().position();
                    self.fullscreen_lists.begin(kind, self.global_cursor, position);
                    self.search_focused = false;
                    self.map_cursor_inside = false;
                    self.tracks_cache.clear();
                }
            }
            Message::FullscreenPointerReleased => {
                if !self.compact_view { return; }
                if self.fullscreen_lists.has_gesture() {
                    self.fullscreen_lists.release();
                    let bounds = self.fullscreen_lists_bounds();
                    self.fullscreen_lists.clamp_to(bounds);
                } else if self.dragging || self.point_press_start.is_some() || self.rubber_band_start.is_some() {
                    // A map drag can end on the panel, where the normal map
                    // release is intentionally swallowed. Finish it once at
                    // the last valid map position instead of leaving it stuck.
                    if let Some(p) = self.cursor {
                        self.update_view(Message::MapReleased(p));
                    }
                }
            }
            Message::FullscreenGestureCancel => self.fullscreen_lists.cancel(),

            // MMB is a temporary pan gesture, independent of the selected tool.
            Message::MapMiddlePressed(p) => {
                self.middle_panning = true;
                self.cursor = Some(p);
                self.map_cursor_inside = true;
            }
            Message::CircleDragReleased => { self.release_area_drag(); }
            Message::MapMiddleReleased => {
                if self.middle_panning {
                    self.middle_panning = false;
                    self.canvas_cache.clear();
                    self.grid_cache.clear(); self.wiki_cache.clear();
                    self.osm_canvas_cache.clear();
                    self.tracks_cache.clear();
                    self.maybe_update_declination(true);
                    self.refresh_status();
                }
            }
            Message::MapPressed(p) => {
                self.cursor = Some(p);
                self.search_focused = false;
                
                if self.active_tool == crate::Tool::Pan || self.space_pan_active {
                    self.dragging = true;
                } else if self.area_edit.is_some() {
                    self.area_edit_press(p);
                } else if self.active_tool == crate::Tool::AddWaypoint {
                    self.handle_add_waypoint(p);
                } else if self.active_tool == crate::Tool::SelectPoints {
                    self.handle_select_points_press(p);
                } else if self.active_tool == crate::Tool::SelectObjects {
                    self.handle_select_objects_press(p);
                
                } else if self.active_tool == crate::Tool::Circle {
                    let sz = self.last_bounds.get();
                    let (lon, lat) = crate::circle::map_point_to_geo(p, sz, self.cx, self.cy, self.scale);
                    match &mut self.circle_draft {
                        None => self.circle_draft = Some(crate::circle::CircleDraft::new(lon, lat)),
                        Some(draft) if !draft.fixed => draft.lock(lon, lat),
                        Some(draft) => { draft.start_edge_drag(p, sz, self.cx, self.cy, self.scale); }
                    }
                    self.tracks_cache.clear();
                } else if self.active_tool == crate::Tool::DrawTrack {
                    if self.modifiers.shift() && self.selection.tracks.len() == 1 && self.has_area_selection() {
                        self.status = t!("area_blocked").into();
                        return;
                    }
                    let sz = self.last_bounds.get();
                    let mx = self.cx + (p.x as f64 - sz.width as f64 / 2.0) * self.scale;
                    let my = self.cy - (p.y as f64 - sz.height as f64 / 2.0) * self.scale;
                    let (lon, lat) = lonlat_of(mx, my);

                    if self.drawing_track.is_none() {
                        let shift = self.modifiers.shift();
                        let append = shift && self.selection.tracks.len() == 1;

                        let target = if append {
                            self.selection.tracks.iter().next().copied()
                                .filter(|id| !self.readonly_track(*id))
                        } else {
                            None
                        };

                        if !append {
                            self.selection.tracks.clear();
                            self.selection.waypoints.clear();
                            self.selection.points.clear();
                        }

                        self.drawing_track = Some(DrawingTrack { points: Vec::new(), target_track_id: target, color: self.drawing_color(target) });
                    }

                    if let Some(dt) = &mut self.drawing_track {
                        dt.points.push((lon, lat));
                        self.tracks_cache.clear();
                    }
                } else if self.active_tool == crate::Tool::Freehand {
                    if self.modifiers.shift() && self.selection.tracks.len() == 1 && self.has_area_selection() {
                        self.status = t!("area_blocked").into();
                        return;
                    }
                    let sz = self.last_bounds.get();
                    let mx = self.cx + (p.x as f64 - sz.width as f64 / 2.0) * self.scale;
                    let my = self.cy - (p.y as f64 - sz.height as f64 / 2.0) * self.scale;
                    let (lon, lat) = lonlat_of(mx, my);

                    if self.drawing_track.is_some() {
                        self.finish_freehand();
                    }

                    // Решение о target откладываем до первого Moved (см. ниже).
                    // Это защищает от случайного клика без Shift, который сбросил бы
                    // выделение до того, как началось реальное рисование.
                    self.drawing_track = Some(DrawingTrack { points: vec![(lon, lat)], target_track_id: None, color: self.drawing_color(None) });
                    self.freehand_is_drawing = true;
                    self.tracks_cache.clear();
                } else if self.active_tool == crate::Tool::Polygon {
                    let sz = self.last_bounds.get();
                    let mx = self.cx + (p.x as f64 - sz.width as f64 / 2.0) * self.scale;
                    let my = self.cy - (p.y as f64 - sz.height as f64 / 2.0) * self.scale;
                    let (lon, lat) = lonlat_of(mx, my);
                    
                    self.ruler_points.push((lon, lat.clamp(-85.051_128_78, 85.051_128_78)));
                    self.tracks_cache.clear();
                }
            }
            
            Message::Moved(p) => {
                self.map_cursor_inside = true;
                if self.dragging || self.middle_panning {
                    if let Some(prev) = self.cursor {
                        self.cx -= (p.x - prev.x) as f64 * self.scale;
                        self.cy += (p.y - prev.y) as f64 * self.scale;
                        self.canvas_cache.clear();
                        self.grid_cache.clear(); self.wiki_cache.clear();
                        self.osm_canvas_cache.clear();
                        self.tracks_cache.clear();
                    }
                    self.cursor = Some(p);
                    self.maybe_update_declination(false); 
                } else if self.area_edit.is_some() {
                    self.area_edit_move(p);
                } else if self.active_tool == crate::Tool::Circle {
                    let previous_cursor = self.cursor;
                    self.cursor = Some(p);
                    if let Some(draft) = &mut self.circle_draft {
                        let sz = self.last_bounds.get();
                        let (lon, lat) = crate::circle::map_point_to_geo(p, sz, self.cx, self.cy, self.scale);
                        let radius_changed = draft.pointer_moved(lon, lat);
                        // Invalidate the cached track overlay on entering, moving
                        // along, or leaving the editable circle's outline.
                        let hover_changed = draft.fixed && !draft.dragging_edge
                            && (draft.edge_hit(p, sz, self.cx, self.cy, self.scale).is_some()
                                || previous_cursor.is_some_and(|prev|
                                    draft.edge_hit(prev, sz, self.cx, self.cy, self.scale).is_some()));
                        if radius_changed || hover_changed {
                            self.tracks_cache.clear();
                        }
                    }
                    self.refresh_status();
                } else if self.active_tool == crate::Tool::SelectPoints {
                    self.cursor = Some(p);
                    self.handle_select_points_move(p);
                } else if self.active_tool == crate::Tool::SelectObjects {
                    self.cursor = Some(p);
                    self.handle_select_objects_move(p);
                } else if self.active_tool == crate::Tool::Freehand {
                    if self.freehand_is_drawing {
                        if let Some(dt) = &mut self.drawing_track {
                            let sz = self.last_bounds.get();
                            let mx = self.cx + (p.x as f64 - sz.width as f64 / 2.0) * self.scale;
                            let my = self.cy - (p.y as f64 - sz.height as f64 / 2.0) * self.scale;
                            let (lon, lat) = lonlat_of(mx, my);
                            
                            // Добавляем точку только если сдвиг >= 3 пикселей
                            let should_add = if let Some(&(last_lon, last_lat)) = dt.points.last() {
                                let (lmx, lmy) = merc_of(last_lon, last_lat);
                                let dx_px = (lmx - mx) / self.scale;
                                let dy_px = (lmy - my) / self.scale;
                                (dx_px * dx_px + dy_px * dy_px).sqrt() >= 3.0
                            } else {
                                true
                            };
                            
                            if should_add {
                                // Первый Moved после press: решаем target с учётом Shift.
                                if dt.points.len() == 1 {
                                    let shift = self.modifiers.shift();
                                    let append = shift && self.selection.tracks.len() == 1;
                                    if append {
                                        dt.target_track_id = self.selection.tracks.iter().next().copied();
                                        if let Some(track) = self.tracks.iter().find(|t| Some(t.id) == dt.target_track_id) {
                                            dt.color = track.props.line_color;
                                        }
                                    } else {
                                        dt.target_track_id = None;
                                        if !shift {
                                            self.selection.tracks.clear();
                                            self.selection.waypoints.clear();
                                            self.selection.points.clear();
                                        }
                                    }
                                }
                                dt.points.push((lon, lat));
                                self.tracks_cache.clear();
                            }
                        }
                    }
                    self.cursor = Some(p);
                    self.refresh_status();
                } else {
                    self.cursor = Some(p);
                    if (self.active_tool == crate::Tool::DrawTrack
                        && self.drawing_track.as_ref().is_some_and(|dt| !dt.points.is_empty()))
                        || (self.active_tool == crate::Tool::Polygon && !self.ruler_points.is_empty())
                    {
                        self.tracks_cache.clear();
                    }
                    self.refresh_status();
                }
            }
            Message::MapGestureReleased => self.finish_map_left_gesture(),
            Message::MapCursorExited => {
                self.map_cursor_inside = false;
                self.finish_map_left_gesture();
                if self.area_edit.is_some()
                    || (self.active_tool == crate::Tool::Circle && self.circle_draft.is_some())
                    || (self.active_tool == crate::Tool::DrawTrack
                        && self.drawing_track.as_ref().is_some_and(|dt| !dt.points.is_empty()))
                    || (self.active_tool == crate::Tool::Polygon && !self.ruler_points.is_empty())
                {
                    self.tracks_cache.clear();
                }
            }
            Message::MapReleased(p) => {
                // Ignore releases without a corresponding map press (including a
                // duplicate from the global listener).
                if !self.dragging && self.area_edit.is_none()
                    && matches!(self.active_tool, crate::Tool::SelectPoints | crate::Tool::SelectObjects)
                    && self.point_press_start.is_none() && self.rubber_band_start.is_none()
                { return; }
                self.cursor = Some(p);
                
                if self.dragging {
                    self.dragging = false;
                    self.canvas_cache.clear();
                    self.grid_cache.clear(); self.wiki_cache.clear();
                    self.osm_canvas_cache.clear();
                    self.tracks_cache.clear();
                    self.maybe_update_declination(true);
                    self.refresh_status();
                } else if self.area_edit.is_some() || self.active_tool == crate::Tool::Circle {
                    self.release_area_drag();
                } else if self.active_tool == crate::Tool::SelectPoints {
                    self.handle_select_points_release();
                } else if self.active_tool == crate::Tool::SelectObjects {
                    self.handle_select_objects_release();
                } else if self.active_tool == crate::Tool::Freehand {
                    self.finish_freehand();
                }
            }
            
            Message::Scrolled(d) => {
                let steps = match d {
                    ScrollDelta::Lines { y, .. } => y as f64,
                    ScrollDelta::Pixels { y, .. } => y as f64 / 40.0,
                };
                let sz = self.last_bounds.get();
                let p = self.cursor.unwrap_or(Point::new(sz.width / 2.0, sz.height / 2.0));
                let (ox, oy) = (
                    p.x as f64 - sz.width as f64 / 2.0,
                    p.y as f64 - sz.height as f64 / 2.0,
                );
                let (mx, my) = (self.cx + ox * self.scale, self.cy - oy * self.scale);
                self.scale = (self.scale * 0.8f64.powf(steps)).clamp(0.05, 2000.0);
                self.cx = mx - ox * self.scale;
                self.cy = my + oy * self.scale;
                self.canvas_cache.clear();
                self.grid_cache.clear(); self.wiki_cache.clear();
                self.osm_canvas_cache.clear();
                self.tracks_cache.clear();
                self.maybe_update_declination(false); 
                self.refresh_status();
            }
            Message::Fit => {
                // Приоритет: сетка → локальная карта. OSM — только если нет ни сетки, ни локальной.
                let did_fit = if self.fit_to_grid() {
                    true
                } else if self.garmin.active {
                    if let Some(map) = &self.garmin.map {
                        (self.cx,self.cy,self.scale)=map.fit(self.last_bounds.get());
                        true
                    } else { false }
                } else if !self.osm_active() {
                    let idx = self.active;
                    self.fit_to_layer(idx);
                    true
                } else {
                    false
                };

                if did_fit {
                    self.canvas_cache.clear();
                    self.grid_cache.clear(); self.wiki_cache.clear();
                    self.osm_canvas_cache.clear();
                    self.tracks_cache.clear(); 
                    self.maybe_update_declination(true); 
                    self.refresh_status();
                }
            }
            Message::WindowResized(size) => {
                self.window_size = size;
                self.dem.force_refresh();
                if self.dem.enabled { self.refresh_status(); }
            },
            Message::WindowMoved(pos) => self.window_pos = pos,
            Message::DividerPressed => self.resizing_panel = true,
            Message::CursorMoved(p) => {
                if self.modal_dragging {
                    // Если это первое движение мыши после клика — запоминаем точку старта
                    if self.modal_drag_start_cursor.is_none() {
                        self.modal_drag_start_cursor = Some(p);
                    }
                    
                    if let Some(start) = self.modal_drag_start_cursor {
                        let dx = p.x - start.x;
                        let dy = p.y - start.y;
                        self.modal_drag_offset = Point::new(
                            self.modal_drag_start_offset.x + dx,
                            self.modal_drag_start_offset.y + dy,
                        );
                    }
                }
                if self.resizing_panel {
                    let win_w = self.window_size.width;
                    let new_w = (win_w - p.x).clamp(200.0, win_w * 0.6);
                    if (self.right_panel_width - new_w).abs() > f32::EPSILON {
                        self.right_panel_width = new_w;
                        self.dem.force_refresh();
                    }
                }
            }
            Message::DividerReleased => {
                self.resizing_panel = false;
                self.modal_dragging = false;
            }
            _ => {}
        }
    }

    // =========================================================================
    // 2. UI (Сетка, формат)
    // =========================================================================
    fn refresh_sync_local_ips(&mut self) {
        if self.sync_phase == crate::foxysync::Phase::Off {
            self.sync_local_ips = crate::foxydrop::local_ipv4_addresses();
            if self.sync_selected_ip.map_or(true, |ip| !self.sync_local_ips.contains(&ip)) {
                self.sync_selected_ip = self.sync_local_ips.first().copied();
            }
        }
    }

    fn lock_if_coordinator_started(&mut self) -> Task<Message> {
        if !self.sync_coordinator_lock && self.sync_service.as_ref()
            .map_or(false, |service| service.snapshot().coordinator_started)
        {
            return self.lock_coordinator_modules();
        }
        Task::none()
    }

    /// Lock conflicting modules for the rest of this application session.
    fn lock_coordinator_modules(&mut self) -> Task<Message> {
        if self.sync_coordinator_lock { return Task::none(); }
        self.sync_coordinator_lock = true;
        self.ftp_enabled = false;
        if let Some(Modal::KitDownload { ftp_progress, .. }) = &self.modal { ftp_progress.cancel(); }
        if let Some(job) = &self.ftp_job { job.cancel(); }
        self.show_wp_ftp_menu = false;
        self.drop_restart_after_stop = false;
        // A pending start is stopped in FoxyDropStarted as soon as it completes.
        self.stop_foxydrop(false)
    }

    /// Start the FoxyDrop server.
    fn start_foxydrop(&mut self) -> Task<Message> {
        if self.sync_coordinator_lock { return Task::none(); }
        if self.drop_phase != crate::foxydrop::Phase::Stopped { return Task::none(); }
        self.drop_error = None;
        self.drop_ips = crate::foxydrop::local_ipv4_addresses();
        if self.drop_selected_ip.map_or(true, |ip| !self.drop_ips.contains(&ip)) {
            self.drop_selected_ip = self.drop_ips.first().copied();
        }
        let Some(ip) = self.drop_selected_ip else {
            self.drop_error = Some(crate::t!("msg_0382").into());
            return Task::none();
        };
        self.drop_phase = crate::foxydrop::Phase::Starting;
        let service = Arc::clone(&self.drop_service);
        let port = crate::config::load().drop_port;
        Task::perform(async move { service.start(ip, port).await }, Message::FoxyDropStarted)
    }

    fn stop_foxydrop(&mut self, restart: bool) -> Task<Message> {
        if self.drop_phase != crate::foxydrop::Phase::Running { return Task::none(); }
        self.drop_restart_after_stop = restart;
        self.drop_phase = crate::foxydrop::Phase::Stopping;
        match self.drop_service.stop() {
            Some(join) => Task::perform(
                async move { crate::foxydrop::DropService::finish_stop(join).await },
                |_| Message::FoxyDropStopped,
            ),
            None => Task::done(Message::FoxyDropStopped),
        }
    }

    pub(crate) fn map_object_actions_available(&self) -> bool {
        self.modal.is_none() && self.context_menu.is_none() && self.track_inspection.is_none()
    }

    fn reset_selection_anchors(&mut self) {
        self.last_track_clicked = None;
        self.last_waypoint_clicked = None;
        self.last_point_clicked = None;
        self.pending_track_scroll = None;
        self.pending_waypoint_scroll = None;
    }

    fn select_all_visible_map_objects(&mut self) {
        // Replace rather than extend: a previously selected hidden object must
        // not be included in a subsequent Ctrl+Delete.
        self.selection = selection_for_visible_objects(&self.tracks, &self.waypoints);
        self.reset_selection_anchors();
        self.tracks_cache.clear();
        self.status = crate::tf!("map_selected_objects", tracks = self.selection.tracks.len(),
            waypoints = self.selection.waypoints.len());
    }

    fn clear_map_selection(&mut self) {
        self.selection = Selection::default();
        self.reset_selection_anchors();
        if let Some(Modal::TrackList(state)) = &mut self.modal {
            state.clear_selected_points();
            state.last_clicked = None;
        }
        self.tracks_cache.clear();
        self.status = t!("msg_0038").into();
    }

    /// Delete selected tracks and waypoints as one undoable operation.
    /// Do not invoke the two sidebar button handlers here: each pushes its
    /// own Undo state and clears the other kind of selection.
    fn delete_selected_map_objects(&mut self) {
        let has_tracks = self.tracks.iter()
            .any(|track| self.selection.tracks.contains(&track.id));
        let has_waypoints = self.waypoints.iter()
            .any(|wp| self.selection.waypoints.contains(&wp.id));
        if !has_tracks && !has_waypoints { return; }
        let dismissing_synced = self.tracks.iter().any(|t|
            self.selection.tracks.contains(&t.id)
                && matches!(&t.source, domain::FileSource::Synced { .. }))
            || self.waypoints.iter().any(|w|
                self.selection.waypoints.contains(&w.id)
                    && matches!(&w.source, domain::FileSource::Synced { .. }));
        let deleting_local = self.tracks.iter().any(|t|
            self.selection.tracks.contains(&t.id)
                && !matches!(&t.source, domain::FileSource::Synced { .. }))
            || self.waypoints.iter().any(|w|
                self.selection.waypoints.contains(&w.id)
                    && !matches!(&w.source, domain::FileSource::Synced { .. }));

        let label = match (has_tracks, has_waypoints) {
            (true, true) => crate::t!("msg_0337"),
            (true, false) => t!("msg_0044"),
            (false, true) => t!("msg_0056"),
            (false, false) => unreachable!(),
        };
        // The Undo history intentionally preserves synced map objects. Recording
        // a synced-only dismissal would create an Undo step that cannot work.
        if deleting_local { self.push_undo(label); }

        let track_ids = std::mem::take(&mut self.selection.tracks);
        let waypoint_ids = std::mem::take(&mut self.selection.waypoints);
        // Use the same dismissal bookkeeping as the individual list buttons.
        // Otherwise a synced object could reappear on the next scan.
        let mut dismissed = false;
        for id in &track_ids { dismissed |= self.dismiss_sync_track(*id); }
        for id in &waypoint_ids { dismissed |= self.dismiss_sync_waypoint(*id); }
        self.tracks.retain(|t| !track_ids.contains(&t.id));
        self.waypoints.retain(|w| !waypoint_ids.contains(&w.id));
        self.selection.points.retain(|(id, _, _)| !track_ids.contains(id));
        if dismissing_synced {
            self.status = "FoxySync: объекты удалены из сеанса; файлы 10-Tracks сохранены".into();
        }

        // A subsequent Shift-click must not use an anchor that was deleted.
        if has_tracks {
            self.last_track_clicked = None;
            self.last_point_clicked = None;
            self.pending_track_scroll = None;
        }
        if has_waypoints {
            self.last_waypoint_clicked = None;
            self.pending_waypoint_scroll = None;
        }
        self.tracks_cache.clear();
        if dismissed { save_session(self); }
    }

    fn update_ui(&mut self, m: Message) -> Task<Message> {
        match m {
            Message::UndoEdit => {
                if self.modal.is_none() && self.context_menu.is_none() { self.perform_undo(); }
            }
            Message::RedoEdit => {
                if self.modal.is_none() && self.context_menu.is_none() { self.perform_redo(); }
            }
            Message::SelectAllMapObjects => {
                if self.map_object_actions_available() { self.select_all_visible_map_objects(); }
            }
            Message::ClearMapSelection => {
                if self.map_object_actions_available() { self.clear_map_selection(); }
            }
            Message::DeleteSelectedMapObjects => {
                if self.map_object_actions_available() { self.delete_selected_map_objects(); }
            }
            Message::KeyPressed(key, modifiers) => {
                // Key events carry modifier state too; it may arrive before a
                // separate ModifiersChanged notification on some backends.
                self.modifiers = modifiers;
                self.capture_marquee_alt();
                if matches!(key, iced::keyboard::Key::Named(iced::keyboard::key::Named::Escape))
                    && self.track_inspection.is_some() && self.modal.is_none()
                {
                    return self.update_recovery(Message::InspectionClose);
                }
                // The inspector holds indices into the source track. A global
                // Delete must not invalidate those indices behind the review UI.
                if self.track_inspection.is_some() && matches!(key,
                    iced::keyboard::Key::Named(iced::keyboard::key::Named::Delete)
                    | iced::keyboard::Key::Named(iced::keyboard::key::Named::Backspace)
                ) {
                    return Task::none();
                }
                if let iced::keyboard::Key::Named(iced::keyboard::key::Named::Escape) = key {
                    if self.context_menu.is_some() {
                        self.context_menu = None;
                        return Task::none();
                    }
                }
                // Модальное окно — закрыть по Escape (как кнопка «Отмена»)
                if let iced::keyboard::Key::Named(iced::keyboard::key::Named::Escape) = key {
                    if self.modal.is_some() {
                        let close_msg = match &self.modal {
                            Some(Modal::TrackProps { .. })            => Message::CloseTrackProps,
                            Some(Modal::WaypointProps { .. })         => Message::CloseWaypointProps,
                            Some(Modal::TrackList(_))                 => Message::CloseTrackList,
                            Some(Modal::ConfirmClearAll)              => Message::CancelClearAll,
                            Some(Modal::ConfirmLoadSession)           => Message::CancelClearAll,
                            Some(Modal::GeodataImport { .. })        => Message::CancelGeodataImport,
                            Some(Modal::WptImportConflicts { .. })    => Message::CancelWptImport,
                            Some(Modal::WaypointMeasure { .. })       => Message::CloseWaypointMeasure,
                            Some(Modal::WaypointProjection { .. })    => Message::CloseWaypointProjection,
                            Some(Modal::About)                        => Message::CloseAbout,
                            Some(Modal::DataLicenses)                 => Message::CloseDataLicenses,
                            Some(Modal::WikimapiaInfo { .. })         => Message::CloseWikimapiaInfo,
                            Some(Modal::Settings { .. })              => Message::CloseSettings,
                            Some(Modal::FoxyDrop)                    => Message::CloseFoxyDrop,
                            Some(Modal::FoxySync)                    => Message::CloseFoxySync,
                            Some(Modal::KitDownload { .. })           => Message::CloseKitDownload,
                            Some(Modal::FtpConfirm { .. }) | Some(Modal::FtpResult(..)) => Message::FtpClose,
                            Some(Modal::FtpProgress)                   => Message::FtpCancel,
                            None                                      => return Task::none(),
                        };
                        return self.update(close_msg);
                    }
                }
                // Если открыто модальное окно — игнорируем всё, кроме Ctrl+Z/Ctrl+Y/Ctrl+A и стрелок
                let is_modal_open = self.modal.is_some();
                // The download dialog owns its input, including Tab and Enter.
                if matches!(&self.modal, Some(Modal::KitDownload { .. } | Modal::GeodataImport { .. })) {
                    return Task::none();
                }
                // Ctrl+Delete (Cmd+Delete on macOS) removes selected tracks and
                // waypoints together with one Undo entry, regardless of tool.
                // Search fields, dialogs and context menus must keep their keys.
                let ctrl_or_command = modifiers.control() || modifiers.command();
                let map_shortcuts_blocked = !self.map_object_actions_available() || self.search_focused;
                if modifiers.alt() && matches!(&key,
                    iced::keyboard::Key::Named(iced::keyboard::key::Named::Delete)
                    | iced::keyboard::Key::Named(iced::keyboard::key::Named::Backspace)) {
                    if !ctrl_or_command && !modifiers.shift() {
                        let join = matches!(&key, iced::keyboard::Key::Named(iced::keyboard::key::Named::Backspace));
                        if matches!(&self.modal, Some(Modal::TrackList(_))) {
                            return self.update_track_list(if join { Message::JoinSelectedTrackPointLinks } else { Message::BreakSelectedTrackPointLinks });
                        }
                        if !map_shortcuts_blocked && self.area_edit.is_none()
                            && self.active_tool == crate::Tool::SelectPoints {
                            self.update_tracks(if join { Message::JoinSelectedPointLinks } else { Message::BreakSelectedPointLinks });
                        }
                    }
                    return Task::none();
                }
                if is_delete_objects_shortcut(&key, ctrl_or_command, map_shortcuts_blocked) {
                    return self.update_ui(Message::DeleteSelectedMapObjects);
                }
                if ctrl_or_command && !map_shortcuts_blocked {
                    if let Some(action) = map_selection_shortcut(&key) {
                        return self.update_ui(action);
                    }
                    if !modifiers.alt() && !modifiers.shift() {
                        if let Some(shortcut) = track_processing_shortcut(&key) {
                            if let Some(action) = shortcut.action(&self.selection.tracks, self.has_area_selection()) {
                                // Same dispatcher and protections as the sidebar buttons.
                                return self.update(action);
                            }
                            return Task::none();
                        }
                    }
                }

                // Existing Areas are edited with SelectPoints, independently
                // of the tools that create new circles and polygons.
                if !is_modal_open && !self.search_focused && self.area_edit.is_some() {
                    match &key {
                        iced::keyboard::Key::Named(iced::keyboard::key::Named::Escape) => {
                            self.cancel_area_draft();
                            self.status = t!("area_cancelled").into();
                            return Task::none();
                        }
                        iced::keyboard::Key::Named(iced::keyboard::key::Named::Enter) => {
                            self.finish_area_edit();
                            return Task::none();
                        }
                        _ => {}
                    }
                }
                // Circle: Enter commits a locked contour; Escape discards it.
                if !is_modal_open && self.active_tool == crate::Tool::Circle && self.circle_draft.is_some() {
                    match &key {
                        iced::keyboard::Key::Named(iced::keyboard::key::Named::Escape) => {
                            self.cancel_area_draft();
                            return Task::none();
                        }
                        iced::keyboard::Key::Named(iced::keyboard::key::Named::Enter) => {
                            self.finish_circle();
                            return Task::none();
                        }
                        _ => {}
                    }
                }
                // Управление рисованием
                if !is_modal_open
                    && (self.active_tool == crate::Tool::DrawTrack || self.active_tool == crate::Tool::Freehand)
                    && self.drawing_track.is_some() 
                {
                    match &key {
                        iced::keyboard::Key::Named(iced::keyboard::key::Named::Escape) => {
                            self.freehand_is_drawing = false;
                            self.drawing_track = None;
                            self.tracks_cache.clear();
                            self.status = t!("msg_0020").into();
                            return Task::none();
                        }
                        iced::keyboard::Key::Named(iced::keyboard::key::Named::Enter) => {
                            if self.freehand_is_drawing {
                                self.finish_freehand();
                            } else {
                                self.finish_drawing();
                            }
                            return Task::none();
                        }
                        _ => {}
                    }
                }
                if let iced::keyboard::Key::Named(iced::keyboard::key::Named::Escape) = key {
                    if self.search_focused {
                        self.search_focused = false;
                        return Task::none();
                    }
                }
                if let iced::keyboard::Key::Named(iced::keyboard::key::Named::Tab) = key {
                    self.compact_view = !self.compact_view;
                    self.fullscreen_lists.collapse();
                    self.sidebar_drag = None;
                    self.search_focused = false;
                    self.map_cursor_inside = false;
                    self.tracks_cache.clear();
                }
                if !is_modal_open && !self.search_focused {
                    // 1. Инструменты (без модификаторов, с учетом обеих раскладок)
                    if self.active_tool == crate::Tool::Polygon {
                        match &key {
                            iced::keyboard::Key::Named(iced::keyboard::key::Named::Escape) => {
                                self.cancel_area_draft();
                                self.status = t!("area_cancelled").into();
                                return Task::none();
                            }
                            iced::keyboard::Key::Named(iced::keyboard::key::Named::Enter) => {
                                self.finish_polygon();
                                return Task::none();
                            }
                            _ => {}
                        }
                    }
                    if !modifiers.command() && !modifiers.control() && !modifiers.alt() {
                        let tool = match &key {
                            iced::keyboard::Key::Character(c) if c == "q" || c == t!("msg_0022") => Some(crate::Tool::Pan),
                            iced::keyboard::Key::Character(c) if c == "s" || c == t!("msg_0023") => Some(crate::Tool::SelectObjects),
                            iced::keyboard::Key::Character(c) if c == "d" || c == t!("msg_0024") => Some(crate::Tool::SelectPoints),
                            iced::keyboard::Key::Character(c) if c == "t" || c == t!("msg_0025") => Some(crate::Tool::DrawTrack),
                            iced::keyboard::Key::Character(c) if c == "f" || c == t!("msg_0026") => Some(crate::Tool::Freehand),
                            iced::keyboard::Key::Character(c) if c == "c" || c == t!("msg_0635") => Some(crate::Tool::Circle),
                            iced::keyboard::Key::Character(c) if c == "w" || c == t!("msg_0027") => Some(crate::Tool::AddWaypoint),
                            iced::keyboard::Key::Character(c) if c == "r" || c == t!("msg_0028") => Some(crate::Tool::Polygon),
                            _ => None,
                        };
                        if let Some(t) = tool {
                            if t == crate::Tool::SelectPoints {
                                return self.update_ui(Message::SelectTool(t));
                            }
                            self.track_inspection = None;
                            self.leave_area_tool(t);
                            self.active_tool = t;
                            self.dragging = false;
                            self.canvas_cache.clear();
                            self.grid_cache.clear(); self.wiki_cache.clear();
                            self.osm_canvas_cache.clear();
                            self.tracks_cache.clear();
                            return Task::none();
                        }
                    }

                    // 2. Space (только если не печатаем в поле)
                    if is_space(&key) {
                        self.space_pan_active = true;
                        return Task::none();
                    }

                    // 3. Preserve the existing Delete/Shift+Delete behavior for
                    // track vertices in Select track points. Whole tracks and
                    // independent waypoints require Ctrl+Delete instead.
                    if matches!(
                        &key,
                        iced::keyboard::Key::Named(iced::keyboard::key::Named::Delete)
                            | iced::keyboard::Key::Named(iced::keyboard::key::Named::Backspace)
                    ) && self.context_menu.is_none() {
                        if self.active_tool == crate::Tool::SelectPoints
                            && !self.selection.points.is_empty()
                        {
                            self.update_tracks(Message::DeleteSelectedPoints { leave_gap: modifiers.shift() });
                        }
                        return Task::none();
                    }
                }

                // 4. Стрелки для таблицы точек (работают всегда, если открыта TrackList)
                match &key {
                    iced::keyboard::Key::Named(iced::keyboard::key::Named::ArrowUp) => {
                        return self.update_track_list(Message::TrackListUp);
                    }
                    iced::keyboard::Key::Named(iced::keyboard::key::Named::ArrowDown) => {
                        return self.update_track_list(Message::TrackListDown);
                    }
                    _ => {}
                }

                // 5. Горячие клавиши с Ctrl/Cmd (работают всегда)
                // 5. Ctrl+Z, Ctrl+Y, Ctrl+A (с учётом русской раскладки)
                if modifiers.command() {
                    match &key {
                        // Z | Я (или заглавные при Shift)
                        iced::keyboard::Key::Character(c) 
                            if c == "z" || c == "Z" || c == t!("msg_0029") || c == t!("msg_0030") => 
                        {
                            if modifiers.shift() { 
                                self.perform_redo(); 
                            } else { 
                                self.perform_undo(); 
                            }
                        }
                        // Y | Н (или заглавные)
                        iced::keyboard::Key::Character(c) 
                            if c == "y" || c == "Y" || c == t!("msg_0031") || c == t!("msg_0032") => 
                        {
                            self.perform_redo();
                        }
                        // A | Ф (или заглавные)
                        iced::keyboard::Key::Character(c) 
                            if c == "a" || c == "A" || c == t!("msg_0033") || c == t!("msg_0034") => 
                        {
                            if let Some(Modal::TrackList(state)) = &mut self.modal {
                                state.selected_points.clear();
                                for r in &state.rows {
                                    state.selected_points.insert((r.sect, r.pt_idx));
                                }
                                self.sync_tracklist_selection();
                            }
                        }
                        // G | П — открыть Геоданные (как кнопка «Геоданные» в тулбаре)
                        iced::keyboard::Key::Character(c) 
                            if c == "g" || c == "G" || c == t!("msg_0035") || c == t!("msg_0036") => 
                        {
                            return self.update_system(Message::PickTrack);
                        }
                        iced::keyboard::Key::Character(c) 
                            if c == "d" || c == "D" || c == t!("msg_0024") || c == t!("msg_0037") => 
                        {
                            // The normal map shortcut was handled above. Keep
                            // the original Ctrl+D operation in the point table.
                            if matches!(&self.modal, Some(Modal::TrackList(_))) {
                                self.clear_map_selection();
                            }
                        }
                        // S | Ы — сохранить сессию
                        iced::keyboard::Key::Character(c) 
                            if c == "s" || c == "S" || c == t!("msg_0023") || c == t!("msg_0039") => 
                        {
                            return self.update_ui(Message::SaveSessionAs);
                        }
                        // O | Щ — открыть сессию
                        iced::keyboard::Key::Character(c) 
                            if c == "o" || c == "O" || c == t!("msg_0040") || c == t!("msg_0041") => 
                        {
                            return self.update_ui(Message::LoadSessionPrompt);
                        }
                        _ => {}
                    }
                }
            }
            Message::KeyReleased(key) => {
                if is_space(&key) {
                    self.space_pan_active = false;
                }
            }
            Message::ToggleGrid => {
                self.show_grid = !self.show_grid;
                self.grid_cache.clear(); self.wiki_cache.clear();
            }
            Message::ToggleUtmGrid => {
                self.show_utm_grid = !self.show_utm_grid;
                self.grid_cache.clear();
            }
            Message::ToggleLabels => {
                self.show_labels = !self.show_labels;
                self.grid_cache.clear(); self.wiki_cache.clear();
            }
            Message::ToggleWikimapia => {
                if self.wikimapia.enabled { self.wikimapia.disable(); }
                else { match crate::wikimapia::load_key(crate::config::load().wikimapia_use_app_key) {
                    Ok(key) => self.wikimapia.enable(key),
                    Err(err) => { self.status = err.into(); self.wikimapia.enable(String::new()); },
                } }
            }
            Message::ToggleWiki => {
                if !self.wiki_points.is_empty() {
                    self.show_wiki = !self.show_wiki;
                    self.wiki_cache.clear();
                }
            }
            Message::ToggleAreaLabels => {
                self.show_area_labels = !self.show_area_labels;
                self.tracks_cache.clear();
            }
            Message::CycleTrackDisplay => {
                self.track_display_mode = self.track_display_mode.next();
                self.tracks_cache.clear();
            }
            Message::ToggleDem => {
                let enabled = !self.dem.enabled;
                self.dem.set_enabled(enabled);
                self.refresh_status();
            }
            Message::SidebarDragStart(kind, id) => {
                if self.modal.is_some() || self.track_inspection.is_some() { return Task::none(); }
                let allowed = match kind {
                    crate::SidebarKind::Tracks => self.search_tracks.is_empty()
                        && self.tracks.iter().any(|t| t.id == id),
                    crate::SidebarKind::Waypoints => self.search_waypoints.is_empty()
                        && self.waypoints.iter().any(|w| w.id == id),
                };
                if allowed {
                    self.sidebar_drag = Some(crate::SidebarDrag {
                        kind, source_id: id, hovered_id: Some(id),
                        start: self.global_cursor, moved: false,
                    });
                }
            }
            Message::SidebarDragHover(kind, id) => {
                if let Some(drag) = self.sidebar_drag.as_mut() {
                    if drag.kind == kind && drag.hovered_id != Some(id) {
                        drag.hovered_id = Some(id);
                        self.tracks_cache.clear();
                    }
                }
            }
            Message::SidebarDragLeave(kind, id) => {
                if let Some(drag) = self.sidebar_drag.as_mut() {
                    if drag.kind == kind && drag.hovered_id == Some(id) {
                        drag.hovered_id = None;
                        self.tracks_cache.clear();
                    }
                }
            }
            Message::SidebarDragCancel => {
                self.fullscreen_lists.cancel();
                self.sidebar_drag = None;
                self.tracks_cache.clear();
            }
            Message::SidebarDragFinish => {
                let Some(drag) = self.sidebar_drag.take() else { return Task::none(); };
                if !drag.moved {
                    // A short click still selects (and supports double-click to edit).
                    return match drag.kind {
                        crate::SidebarKind::Tracks => self.update(Message::SelectTrack(drag.source_id)),
                        crate::SidebarKind::Waypoints => self.update(Message::SelectWaypoint(drag.source_id)),
                    };
                }
                let Some(destination) = drag.hovered_id else { return Task::none(); };
                if destination == drag.source_id { return Task::none(); }
                let indexes = match drag.kind {
                    crate::SidebarKind::Tracks => (
                        self.tracks.iter().position(|item| item.id == drag.source_id),
                        self.tracks.iter().position(|item| item.id == destination),
                    ),
                    crate::SidebarKind::Waypoints => (
                        self.waypoints.iter().position(|item| item.id == drag.source_id),
                        self.waypoints.iter().position(|item| item.id == destination),
                    ),
                };
                if let (Some(from), Some(to)) = indexes {
                    if from != to {
                        self.push_undo(match drag.kind {
                            crate::SidebarKind::Tracks => t!("msg_0613"),
                            crate::SidebarKind::Waypoints => t!("msg_0614"),
                        });
                        match drag.kind {
                            crate::SidebarKind::Tracks => { move_to_index(&mut self.tracks, from, to); }
                            crate::SidebarKind::Waypoints => { move_to_index(&mut self.waypoints, from, to); }
                        }
                        self.tracks_cache.clear();
                    }
                }
            }
            Message::SearchTracksChanged(q) => {
                self.search_tracks = q;
                self.search_focused = true;
                self.tracks_cache.clear();
                self.sidebar_tracks_y = 0.0;
                return sidebar_scroll_to(crate::TRACKS_SIDEBAR_SCROLL_ID, 0.0);
            }
            Message::SearchWaypointsChanged(q) => {
                self.search_waypoints = q;
                self.search_focused = true;
                self.tracks_cache.clear();
                self.sidebar_waypoints_y = 0.0;
                return sidebar_scroll_to(crate::WAYPOINTS_SIDEBAR_SCROLL_ID, 0.0);
            }
            Message::ModalDragStart => {
                if self.modal.is_some() {
                    self.modal_dragging = true;
                    self.modal_drag_start_cursor = None;
                    self.modal_drag_start_offset = self.modal_drag_offset;
                }
            }
            Message::SelectTool(tool) => {
                self.track_inspection = None;
                if tool == crate::Tool::Polygon && self.active_tool == tool && self.area_edit.is_none() {
                    self.ruler_points.clear();
                }
                self.leave_area_tool(tool);
                // Если было активное рисование — завершаем
                if self.freehand_is_drawing {
                    self.finish_freehand();
                } else if self.drawing_track.is_some() {
                    // Это был DrawTrack
                    let needs_finish = self.drawing_track.as_ref().map_or(false, |dt| dt.points.len() >= 2);
                    if needs_finish {
                        self.finish_drawing();
                    } else {
                        self.drawing_track = None;
                    }
                }
                
                self.active_tool = tool;
                self.search_focused = false;
                self.dragging = false;
                self.modal = None;
                self.canvas_cache.clear();
                self.grid_cache.clear(); self.wiki_cache.clear();
                self.osm_canvas_cache.clear();
                self.tracks_cache.clear();
                if tool == crate::Tool::SelectPoints {
                    self.edit_selected_area();
                }
            }
            Message::SaveSessionAs => {
                let dialog = self.session_save_dialog();
                return Task::perform(
                    async move { dialog.save_file().await.map(|h| h.path().to_path_buf()) },
                    Message::SaveSessionAsPicked,
                );
            }
            Message::SaveSessionAsPicked(Some(path)) => {
                self.save_named_session(path);
            }
            Message::SaveSessionAsPicked(None) => {}

            Message::LoadSessionPrompt => {
                // Если сессия пустая — сразу открываем диалог
                if self.tracks.is_empty() && self.waypoints.is_empty() && self.layers.is_empty() {
                    return self.update_ui(Message::LoadSessionNoPrompt);
                }
                self.modal = Some(Modal::ConfirmLoadSession);
            }
            Message::LoadSessionNoPrompt => {
                self.modal = None;
                return Task::perform(
                    async {
                        rfd::AsyncFileDialog::new()
                            .add_filter(crate::t!("msg_0423"), &["foxy", "json"])
                            .pick_file().await
                            .map(|h| h.path().to_path_buf())
                    },
                    Message::LoadSessionPicked,
                );
            }
            Message::SaveAndLoadSession => {
                // Сначала сохраняем текущее состояние, потом загружаем бэкап
                let dialog = self.session_save_dialog();
                return Task::perform(
                    async move { dialog.save_file().await.map(|h| h.path().to_path_buf()) },
                    Message::SaveAndLoadSessionSaved,
                );
            }
            Message::SaveAndLoadSessionSaved(Some(save_path)) => {
                self.modal = None;
                if !self.save_named_session(save_path) {
                    return Task::none();
                }
                // После сохранения сразу открываем диалог загрузки
                return Task::perform(
                    async {
                        rfd::AsyncFileDialog::new()
                            .add_filter(crate::t!("msg_0423"), &["foxy", "json"])
                            .pick_file().await
                            .map(|h| h.path().to_path_buf())
                    },
                    Message::LoadSessionPicked,
                );
            }
            Message::SaveAndLoadSessionSaved(None) => { self.modal = None; }

            Message::LoadSessionPicked(Some(path)) => {
                if matches!(&self.modal, Some(Modal::GeodataImport { .. })) { return Task::none(); }
                let started = self.perf.as_ref().map(|_| Instant::now());
                let session = session::load_session_from(&path);
                if let (Some(perf), Some(started)) = (&self.perf, started) {
                    perf.session_read.record(started.elapsed());
                }
                if let Some(sess) = session {
                    self.apply_session(sess);
                    self.last_session_file = Some(path);
                    // In a session without local maps the OSM base map becomes
                    // active; request its tiles for the newly restored view.
                    return self.request_osm_tiles();
                } else {
                    self.status = format!("{} {}", t!("msg_0228"), path.display());
                }
            }
            Message::LoadSessionPicked(None) => {}
            Message::ConfirmClearAll => {
                self.modal = Some(Modal::ConfirmClearAll);
            }
            Message::CancelClearAll => {
                self.modal = None;
            }
            Message::ExecuteClearAll => {
                self.track_display_mode = crate::track_display::Mode::Properties;
                self.sidebar_drag = None;
                self.modal = None;
                self.track_inspection = None;
                
                // --- Данные ---
                self.garmin.deactivate();
                self.layers.clear();
                self.active = 0;
                self.garmin.select_default();
                self.grid = None;
                self.lines.clear();
                self.wiki_points.clear();
                self.retain_session_overlays = false;
                self.tracks.clear();
                self.waypoints.clear();
                self.reset_sync_imports();
                self.sync_dismissed = crate::foxysync::dismissed::Dismissed::default();
                self.sync_track_slots.clear();
                self.sync_waypoint_slots.clear();
                self.selection = Selection::default();
                self.next_id = 0;
                self.last_kit = None;
                self.last_session_file = None;
                self.ftp_remote_folder.clear();
                self.drop_service.set_directory(PathBuf::new());
                self.undo_stack.clear();
                self.redo_stack.clear();
                
                // --- Временные состояния инструментов ---
                self.middle_panning = false;
                self.dragging = false;
                self.resizing_panel = false;
                self.moving_points = false;
                self.point_is_dragging = false;
                self.point_press_start = None;
                self.point_pressed_key = None;
                self.last_point_clicked = None;
                self.last_track_click = None;
                self.last_waypoint_click = None;
                self.last_track_clicked = None;
                self.last_waypoint_clicked = None;
                self.rubber_band_start = None;
                self.rubber_band_end = None;
                self.drawing_track = None;
                self.cancel_area_draft();
                self.freehand_is_drawing = false;
                self.waypoint_crosshair = None;
                self.track_backup = None;
                self.waypoint_backup = None;
                self.show_color_picker = None;
                self.show_track_save_menu = false;
                self.show_wp_save_menu = false;
                self.space_pan_active = false;
                self.active_tool = crate::Tool::Pan;
                
                let cfg = crate::config::load(); 
                let (lon, lat) = (cfg.default_lon, cfg.default_lat);
                let (cx, cy) = crate::util::geo::merc_of(lon, lat);
                self.cx = cx;
                self.cy = cy;
                self.scale = DEFAULT_SCALE;
                
                // --- Пересчёт магнитного склонения для нового центра ---
                let (y, ord) = crate::util::coords::today();
                self.declination = declination::declination_deg(lat, lon, y, ord).unwrap_or(0.0);
                
                // --- Кэши ---
                self.canvas_cache.clear();
                self.grid_cache.clear(); self.wiki_cache.clear();
                self.osm_canvas_cache.clear();
                self.tracks_cache.clear();
                self.osm_cache.abort_all_requests();
                self.osm_cache.set_source(crate::BasemapSource::Osm);
                self.tile_handles.borrow_mut().clear();
                self.tile_fail_count.clear();
                self.osm_z = 0;
                self.tile_handles.borrow_mut().clear();
                
                // --- Файлы сессии на диске ---
                self.autosave.clear();
                
                self.status = t!("msg_0042").into();
                
                // --- Запрашиваем тайлы OSM для нового центра ---
                return self.request_osm_tiles();
            }
            Message::GlobalCursorMoved(p) => {
                self.global_cursor = p;
                if self.compact_view {
                    self.fullscreen_lists.motion(p);
                    if (self.fullscreen_lists_contains(p) || self.fullscreen_lists.has_gesture())
                        && self.map_cursor_inside
                    {
                        self.map_cursor_inside = false;
                        self.tracks_cache.clear();
                    }
                }
                if let Some(drag) = self.sidebar_drag.as_mut() {
                    if (p.x - drag.start.x).hypot(p.y - drag.start.y) >= 5.0 {
                        drag.moved = true;
                    }
                }
            }
            Message::ShowContextMenu(pos, items) => {
                self.context_menu = Some(ContextMenuState {
                    x: pos.x,
                    y: pos.y,
                    items,
                });
            }
            Message::ContextMenuClose => {
                self.context_menu = None;
            }
            Message::ContextMenuSelect(idx) => {
                if let Some(state) = self.context_menu.take() {
                    if let Some(item) = state.items.into_iter().nth(idx) {
                        if let ContextMenuItem::Action(_, action) = item {
                            return self.update(action);
                        }
                    }
                }
            }
            Message::CopyCoordinates(lat, lon) => {
                return self.update_ui(Message::CopyFormattedCoordinates(format!("{:.6} {:.6}", lat, lon)));
            }
            Message::CopyFormattedCoordinates(text) => {
                self.status = format!("{} {}", t!("msg_0229"), text);
                return iced::clipboard::write(text);
            }
            Message::ToggleTheme => {
                self.current_theme = match self.current_theme {
                    AppTheme::Light => AppTheme::Dark,
                    AppTheme::Dark  => AppTheme::Light,
                };
                let t = theme_for(&self.ui_theme, self.current_theme);
                self.theme = t;

                // Кэши надо сбросить — цвета линий/подписей на канвасах завязаны на тему.
                self.canvas_cache.clear();
                self.grid_cache.clear(); self.wiki_cache.clear();
                self.osm_canvas_cache.clear();
                self.tracks_cache.clear();
            }
            Message::OpenAbout => {
                self.modal_drag_offset = Point::ORIGIN;
                self.modal = Some(Modal::About);
            }
            Message::CloseAbout => {
                self.modal_drag_offset = Point::ORIGIN;
                self.modal = None;
            }
            Message::OpenDataLicenses => {
                if matches!(&self.modal, Some(Modal::About)) {
                    self.modal_drag_offset = Point::ORIGIN;
                    self.modal = Some(Modal::DataLicenses);
                }
            }
            Message::CloseDataLicenses => {
                self.modal_drag_offset = Point::ORIGIN;
                self.modal = Some(Modal::About);
            }
            Message::CheckForUpdates => {
                if !matches!(&self.modal, Some(Modal::About))
                    || matches!(&self.update_check, crate::update_check::Status::Checking)
                {
                    return Task::none();
                }
                self.update_check = crate::update_check::Status::Checking;
                return Task::perform(
                    crate::update_check::fetch_latest_release(),
                    Message::UpdateCheckFinished,
                );
            }
            Message::UpdateCheckFinished(result) => {
                self.update_check = match result {
                    Ok(Some(tag)) => {
                        match crate::update_check::is_newer(&tag, env!("CARGO_PKG_VERSION")) {
                            Some(true) => crate::update_check::Status::Available(tag),
                            Some(false) => crate::update_check::Status::UpToDate,
                            None => crate::update_check::Status::Failed,
                        }
                    }
                    Ok(None) => crate::update_check::Status::NoReleases,
                    Err(()) => crate::update_check::Status::Failed,
                };
            }
            Message::OpenWikimapiaInfo(id, name) => {
                if self.wikimapia.enabled && self.modal.is_none() {
                    let ticket = self.wikimapia.new_detail_ticket();
                    self.modal = Some(Modal::WikimapiaInfo { id, name, ticket,
                        status: self.wikimapia.cached_details(id, crate::i18n::current_lang()) });
                }
            }
            Message::CloseWikimapiaInfo => {
                if matches!(&self.modal, Some(Modal::WikimapiaInfo { .. })) { self.modal = None; }
            }
            Message::OpenUrl(url) => {
                let _ = open::that(&url);
                self.status = format!("{} {}", t!("msg_0230"), url);
            }
            Message::OpenSettings => {
                self.modal_drag_offset = Point::ORIGIN;
                self.show_color_picker = None;
                let cfg = crate::config::load();
                let coord_input = format!("{:.6} {:.6}", cfg.default_lat, cfg.default_lon);
                let ftp_profile = if cfg.ftp_enabled && !self.sync_coordinator_lock {
                    match crate::foxyupload::load_profile() {
                        Ok(profile) => profile,
                        Err(err) => { self.status = err; None }
                    }
                } else {
                    None // Do not access the credential store while the module is off.
                };
                self.modal = Some(Modal::Settings {
                    draft: SettingsDraft {
                        tab: crate::SettingsTab::General,
                        garmin_path: cfg.garmin_path.clone(),
                        coord_input: coord_input.clone(),
                        parsed_lat: Some(cfg.default_lat),
                        parsed_lon: Some(cfg.default_lon),
                        lang: cfg.lang.clone(),
                        simplify_tolerance: cfg.simplify_tolerance,
                        grid_color: self.grid_color,
                        grid_color_manual: self.grid_color_manual,
                        drop_folder: self.drop_service.directory().to_string_lossy().into_owned(),
                        ftp_enabled: cfg.ftp_enabled && !self.sync_coordinator_lock,
                        ftp_host: ftp_profile.as_ref().map(|p| p.host.clone()).unwrap_or_default(),
                        ftp_port: ftp_profile.as_ref().map(|p| p.port.to_string()).unwrap_or_else(|| "21".into()),
                        ftp_username: ftp_profile.as_ref().map(|p| p.username.clone()).unwrap_or_default(),
                        ftp_password: String::new(),
                        wikimapia_key: String::new(),
                        wikimapia_use_app_key: crate::wikimapia::prefer_application_key(cfg.wikimapia_use_app_key),
                        ui_theme: self.ui_theme.clone(),
                        original_grid_color: self.grid_color,
                        original_grid_color_manual: self.grid_color_manual,
                        original_ui_theme: self.ui_theme.clone(),
                    },
                });
            }
            Message::SettingsTabChanged(tab) => {
                if let Some(Modal::Settings { draft }) = &mut self.modal {
                    if draft.tab != tab {
                        draft.tab = tab;
                        self.show_color_picker = None;
                    }
                }
            }
            Message::CloseSettings => {
                // Cancel/X: revert only live-previewed preferences, do not write config.json.
                if let Some(Modal::Settings { draft }) = &self.modal {
                    self.grid_color = draft.original_grid_color;
                    self.grid_color_manual = draft.original_grid_color_manual;
                    self.ui_theme = draft.original_ui_theme.clone();
                    self.theme = crate::theme_for(&self.ui_theme, self.current_theme);
                    self.canvas_cache.clear();
                    self.grid_cache.clear(); self.wiki_cache.clear();
                    self.osm_canvas_cache.clear();
                    self.tracks_cache.clear();
                }
                self.modal_drag_offset = Point::ORIGIN;
                self.show_color_picker = None;
                self.modal = None;
            }
            Message::ApplySettings => {
                if let Some(Modal::Settings { draft }) = &self.modal {
                    match (draft.parsed_lat, draft.parsed_lon) {
                        (Some(lat), Some(lon)) => {
                            // Do not save any FTP profile to config.json. The OS keyring
                            // stores the ENTIRE connection profile, including the host.
                            if draft.ftp_enabled && (!draft.ftp_host.is_empty() || !draft.ftp_username.is_empty() || !draft.ftp_password.is_empty()) {
                                let existing = match crate::foxyupload::load_profile() {
                                    Ok(p) => p,
                                    Err(err) => { self.status = err; return Task::none(); }
                                };
                                let password = if draft.ftp_password.is_empty() {
                                    existing.map(|p| p.password).unwrap_or_default()
                                } else { draft.ftp_password.clone() };
                                let port = match draft.ftp_port.parse::<u16>() {
                                    Ok(p) if p != 0 => p,
                                    _ => { self.status = crate::t!("msg_0338").into(); return Task::none(); }
                                };
                                let profile = crate::foxyupload::Profile {
                                    host: draft.ftp_host.trim().to_string(), port,
                                    username: draft.ftp_username.trim().to_string(), password,
                                };
                                if let Err(err) = crate::foxyupload::save_profile(&profile) {
                                    self.status = err;
                                    return Task::none();
                                }
                            }
                            let old_cfg = crate::config::load();
                            let old_wm_preference = old_cfg.wikimapia_use_app_key;
                            let new_wm_key = draft.wikimapia_key.trim();
                            let has_app_key = crate::wikimapia::has_application_key();
                            let wm_preference = if has_app_key || !new_wm_key.is_empty() {
                                Some(draft.wikimapia_use_app_key && has_app_key)
                            } else { old_wm_preference };
                            // Do not discard the stored personal key when switching to the app key.
                            if !draft.wikimapia_use_app_key && !new_wm_key.is_empty() {
                                if let Err(err) = crate::wikimapia::save_key(new_wm_key) {
                                    self.status = err.into(); return Task::none();
                                }
                            } else if has_app_key && !draft.wikimapia_use_app_key && old_wm_preference != Some(false) {
                                match crate::wikimapia::has_personal_key() {
                                    Ok(true) => {},
                                    Ok(false) => { self.status = crate::t!("wm_key_missing").into(); return Task::none(); },
                                    Err(err) => { self.status = err.into(); return Task::none(); },
                                }
                            }
                            let new_cfg = crate::config::Config {
                                default_lon: lon,
                                default_lat: lat,
                                lang: draft.lang.clone(),
                                simplify_tolerance: draft.simplify_tolerance,
                                grid_color: draft.grid_color,
                                grid_color_manual: draft.grid_color_manual,
                                wikimapia_use_app_key: wm_preference,
                                drop_folder: String::new(), // moved to session (legacy config reader remains)
                                drop_port: crate::config::load().drop_port,
                                ui_theme: draft.ui_theme.to_string(),
                                // The coordinator lock is session-only; preserve the saved preference.
                                ftp_enabled: if self.sync_coordinator_lock {
                                    crate::config::load().ftp_enabled
                                } else { draft.ftp_enabled },
                                foxysync_role: self.sync_role.as_config().into(),
                                foxysync_peer_ip: self.sync_peer_ip.clone(),
                                garmin_path: if draft.garmin_path.trim().is_empty() { String::new() } else { draft.garmin_path.clone() },
                            };
                            match crate::config::save(&new_cfg) {
                                Ok(_) => {
                                    self.simplify_tolerance = new_cfg.simplify_tolerance;
                                    self.ui_theme = crate::ui_theme_from_name(&new_cfg.ui_theme);
                                    let theme = theme_for(&self.ui_theme, self.current_theme);
                                    self.theme = theme;

                                    self.canvas_cache.clear();
                                    self.osm_canvas_cache.clear();
                                    self.tracks_cache.clear();
                                    self.grid_color = new_cfg.grid_color;
                                    self.grid_color_manual = new_cfg.grid_color_manual;
                                    if self.wikimapia.enabled && (old_wm_preference != wm_preference
                                        || (!draft.wikimapia_use_app_key && !new_wm_key.is_empty())) {
                                        match crate::wikimapia::load_key(wm_preference) {
                                            Ok(key) => self.wikimapia.change_key(key),
                                            Err(_) => self.wikimapia.change_key(String::new()),
                                        }
                                    }
                                    self.ftp_enabled = new_cfg.ftp_enabled && !self.sync_coordinator_lock;
                                    if !self.ftp_enabled { self.show_wp_ftp_menu = false; }
                                    self.drop_service.set_directory(PathBuf::from(&draft.drop_folder));
                                    self.grid_cache.clear();
                                    self.show_color_picker = None;
                                    crate::i18n::set_lang(&new_cfg.lang);
                                    self.refresh_status();
                                    self.status = crate::t!("msg_0385").into();
                                    self.modal = None;
                                    save_session(self);
                                    if new_cfg.garmin_path != old_cfg.garmin_path
                                        || (!new_cfg.garmin_path.is_empty() && !self.garmin.is_opening()
                                            && (self.garmin.map.is_none() || self.garmin.error.is_some())) {
                                        let select = self.garmin.active || self.osm_active();
                                        if new_cfg.garmin_path.is_empty() { self.garmin.clear(); }
                                        else {
                                            self.garmin.request_open(PathBuf::from(&new_cfg.garmin_path), select);
                                        }
                                        self.garmin_refresh_view();
                                        self.status = if new_cfg.garmin_path.is_empty() { t!("msg_0385").into() }
                                            else { t!("garmin_opening").into() };
                                        return Task::batch([self.request_osm_tiles(), self.garmin_tick()]);
                                    } else if self.garmin.search.failed() {
                                        if let Some(map) = &self.garmin.map {
                                            self.garmin.search.request(map.path.clone(), map.index_options());
                                            return self.garmin_index_tick();
                                        }
                                    }
                                }
                                Err(e) => {
                                    self.status = crate::tf!("msg_0388", error = e);
                                }
                            }
                        }
                        _ => {
                            self.status = crate::t!("msg_0386").into();
                        }
                    }
                }
            }
            Message::SettingsWikimapiaUseAppKeyChanged(use_app) => {
                if let Some(Modal::Settings { draft }) = &mut self.modal {
                    draft.wikimapia_use_app_key = use_app;
                }
            }
            Message::SettingsWikimapiaKeyChanged(s) => {
                if let Some(Modal::Settings { draft }) = &mut self.modal { draft.wikimapia_key = s; }
            }
            Message::SettingsCoordChanged(s) => {
                if let Some(Modal::Settings { draft }) = &mut self.modal {
                    // Validate the current input, not the last successful parse.
                    // Otherwise Apply can silently save an older location.
                    let parsed = parse_coords(&s, self.grid.as_ref(), self.declination)
                        .filter(|(lat, lon)| lat.abs() <= 90.0 && lon.abs() <= 180.0);
                    draft.coord_input = s;
                    draft.parsed_lat = parsed.map(|(lat, _)| lat);
                    draft.parsed_lon = parsed.map(|(_, lon)| lon);
                }
            }
            Message::SettingsLangChanged(label) => {
                // label приходит как "Русский" / "English" — конвертируем в код
                // The language autonym is defined in translations.json.
                let code = if label == crate::t!("msg_0365") {
                    "en".to_string()
                } else {
                    "ru".to_string()
                };
                if let Some(Modal::Settings { draft }) = &mut self.modal {
                    draft.lang = code;
                }
            }
            Message::SettingsToleranceChanged(v) => {
                if let Some(Modal::Settings { draft }) = &mut self.modal {
                    // Округляем до десятых
                    draft.simplify_tolerance = (v * 10.0).round() / 10.0;
                }
            }
            Message::SettingsGarminPathChanged(path) => {
                if let Some(Modal::Settings { draft }) = &mut self.modal { draft.garmin_path = path; }
            }
            Message::SettingsChooseGarmin => {
                let Some(Modal::Settings { draft }) = &self.modal else { return Task::none(); };
                let mut dialog = rfd::AsyncFileDialog::new().add_filter("Garmin IMG", &["img"]);
                let current = PathBuf::from(&draft.garmin_path);
                if let Some(dir) = current.parent().filter(|p| p.is_dir()).or(self.last_open_dir.as_deref()) {
                    dialog = dialog.set_directory(dir);
                }
                return Task::perform(async move { dialog.pick_file().await.map(|h|h.path().to_path_buf()) }, Message::SettingsGarminPicked);
            }
            Message::SettingsGarminPicked(Some(path)) => {
                if let Some(Modal::Settings { draft }) = &mut self.modal { draft.garmin_path = path.to_string_lossy().into_owned(); }
            }
            Message::SettingsGarminPicked(None) => {}
            Message::SettingsChooseDropFolder => {
                let mut dlg = rfd::AsyncFileDialog::new();
                // Suggest the kit's 10-Tracks in the picker without writing it
                // into the settings field or overwriting a manual selection.
                let current = match &self.modal {
                    Some(Modal::Settings { draft }) => {
                        let selected = std::path::PathBuf::from(&draft.drop_folder);
                        selected.is_dir().then_some(selected)
                    }
                    _ => None,
                };
                if let Some(dir) = current.or_else(|| crate::suggested_foxydrop_dir(self.last_kit.as_deref())) {
                    dlg = dlg.set_directory(dir);
                }
                return Task::perform(
                    async move { dlg.pick_folder().await.map(|h| h.path().to_path_buf()) },
                    Message::SettingsDropFolderPicked,
                );
            }
            Message::SettingsDropFolderPicked(Some(dir)) => {
                if let Some(Modal::Settings { draft }) = &mut self.modal {
                    draft.drop_folder = dir.to_string_lossy().to_string();
                }
            }
            Message::SettingsDropFolderPicked(None) => {}
            Message::SettingsFtpEnabledChanged(enabled) => {
                if self.sync_coordinator_lock { return Task::none(); }
                // Restore the stored profile when the user expands an initially
                // disabled FoxyUpload block. Do not overwrite in-progress edits.
                let should_restore = enabled && matches!(
                    self.modal.as_ref(),
                    Some(Modal::Settings { draft })
                        if !draft.ftp_enabled && draft.ftp_host.trim().is_empty()
                            && draft.ftp_username.trim().is_empty()
                );
                if should_restore {
                    match crate::foxyupload::load_profile() {
                        Ok(Some(profile)) => {
                            if let Some(Modal::Settings { draft }) = &mut self.modal {
                                draft.ftp_host = profile.host;
                                draft.ftp_port = profile.port.to_string();
                                draft.ftp_username = profile.username;
                                // Password stays empty: unchanged password is read on Apply.
                            }
                        }
                        Ok(None) => {}
                        Err(err) => { self.status = err; }
                    }
                }
                if let Some(Modal::Settings { draft }) = &mut self.modal {
                    draft.ftp_enabled = enabled;
                }
            }
            Message::SettingsFtpHostChanged(s) => {
                if let Some(Modal::Settings { draft }) = &mut self.modal { draft.ftp_host = s; }
            }
            Message::SettingsFtpPortChanged(s) => {
                if let Some(Modal::Settings { draft }) = &mut self.modal { draft.ftp_port = s; }
            }
            Message::SettingsFtpUserChanged(s) => {
                if let Some(Modal::Settings { draft }) = &mut self.modal { draft.ftp_username = s; }
            }
            Message::SettingsFtpPasswordChanged(s) => {
                if let Some(Modal::Settings { draft }) = &mut self.modal { draft.ftp_password = s; }
            }
            Message::SettingsThemeChanged(theme) => {
                if let Some(Modal::Settings { draft }) = &mut self.modal {
                    draft.ui_theme = theme.clone();
                    self.ui_theme = theme;
                    self.theme = crate::theme_for(&self.ui_theme, self.current_theme);
                    self.canvas_cache.clear();
                    self.grid_cache.clear(); self.wiki_cache.clear();
                    self.osm_canvas_cache.clear();
                    self.tracks_cache.clear();
                }
            }
            Message::SettingsGridColorManualChanged(manual) => {
                if let Some(Modal::Settings { draft }) = &mut self.modal {
                    draft.grid_color_manual = manual;
                    self.grid_color_manual = manual;
                    self.show_color_picker = None;
                    self.grid_cache.clear(); self.wiki_cache.clear();
                }
            }
            Message::SettingsGridColorChanged(color) => {
                if let Some(Modal::Settings { draft }) = &mut self.modal {
                    if !draft.grid_color_manual { return Task::none(); }
                    draft.grid_color = color;
                    self.grid_color = color;
                    self.grid_cache.clear(); self.wiki_cache.clear();
                    self.show_color_picker = None;
                }
            }
            Message::OpenFoxySync => {
                self.sync_reset_armed = false;
                self.modal_drag_offset = Point::ORIGIN;
                self.modal = Some(Modal::FoxySync);
                if self.sync_role == crate::foxysync::Role::Coordinator {
                    self.refresh_sync_local_ips();
                }
            }
            Message::CloseFoxySync => { self.modal = None; }
            Message::FoxySyncRoleSelected(role) => {
                if self.sync_phase == crate::foxysync::Phase::Off {
                    self.sync_role = role;
                    if role == crate::foxysync::Role::Coordinator {
                        self.refresh_sync_local_ips();
                    }
                }
            }
            Message::FoxySyncPeerIpChanged(ip) => {
                if self.sync_phase == crate::foxysync::Phase::Off {
                    self.sync_peer_ip = ip;
                }
            }
            Message::FoxySyncLocalIpSelected(ip) => {
                if self.sync_phase == crate::foxysync::Phase::Off && self.sync_local_ips.contains(&ip) {
                    self.sync_selected_ip = Some(ip);
                }
            }
            Message::FoxySyncCopyIp(ip) => {
                return iced::clipboard::write(ip.to_string());
            }
            Message::FoxySyncStart => {
                self.sync_reset_armed = false;
                if self.sync_phase != crate::foxysync::Phase::Off { return Task::none(); }
                let Some(kit) = self.last_kit.as_deref() else {
                    self.sync_error = Some("Сначала откройте комплект карт с папкой 10-Tracks".into());
                    return Task::none();
                };
                match crate::foxysync::prepare_kit(kit) {
                    Ok(tracks) => {
                        self.sync_phase = crate::foxysync::Phase::Waiting;
                        self.sync_kit = Some(kit.to_path_buf());
                        self.sync_generation = self.sync_generation.wrapping_add(1);
                        self.reset_sync_imports();
                        self.sync_track_count = 0;
                        self.sync_exchange_count = Some(0);
                        self.sync_received_seq = 0;
                        self.sync_error = None;
                        let mut cfg = crate::config::load();
                        cfg.foxysync_role = self.sync_role.as_config().into();
                        cfg.foxysync_peer_ip = self.sync_peer_ip.clone();
                        if let Err(e) = crate::config::save(&cfg) {
                            self.sync_error = Some(format!("Не удалось запомнить настройки: {e}"));
                        }
                        let service = crate::foxysync::network::Service::new();
                        self.sync_service = Some(service.clone());
                        let role = self.sync_role;
                        let ip = self.sync_peer_ip.clone();
                        let generation = self.sync_generation;
                        return Task::perform(async move {
                            service.run(role, ip, tracks).await;
                        }, move |_| Message::FoxySyncWorkerEnded(generation));
                    }
                    Err(e) => { self.sync_error = Some(e); }
                }
            }
            Message::FoxySyncStop => {
                if std::env::var_os("FOXY_SYNC_DEBUG").is_some() {
                    eprintln!("[FoxySync] UI explicit local Stop button");
                }
                let mut lock_task = Task::none();
                if let Some(service) = self.sync_service.take() {
                    service.stop();
                    if service.snapshot().coordinator_started {
                        lock_task = self.lock_coordinator_modules();
                    }
                }
                self.sync_phase = crate::foxysync::Phase::Off;
                self.sync_generation = self.sync_generation.wrapping_add(1);
                self.reset_sync_imports();
                self.sync_kit = None;
                self.sync_error = None;
                return lock_task;
            }
            Message::FoxySyncConfirmPair => {
                if let Some(service) = &self.sync_service { service.confirm_pairing(); }
            }
            Message::FoxySyncResetArm => {
                if self.sync_phase == crate::foxysync::Phase::Off {
                    self.sync_reset_armed = true;
                }
            }
            Message::FoxySyncResetConfirm => {
                if self.sync_phase == crate::foxysync::Phase::Off && self.sync_reset_armed {
                    self.sync_error = crate::foxysync::network::forget_peer().err();
                    self.sync_reset_armed = false;
                }
            }
            Message::FoxySyncWorkerEnded(generation) => {
                if generation == self.sync_generation && self.sync_phase != crate::foxysync::Phase::Off {
                    if let Some(service) = &self.sync_service {
                        let snapshot = service.snapshot();
                        self.sync_phase = snapshot.phase;
                        self.sync_error = snapshot.message;
                        if snapshot.peer_left && self.modal.is_none() && self.track_inspection.is_none() {
                            self.modal = Some(Modal::FoxySync);
                        }
                    }
                }
            }
            Message::FoxySyncScanTick => {
                if let Some(service) = &self.sync_service {
                    let snapshot = service.snapshot();
                    if snapshot.received_seq != self.sync_received_seq {
                        self.sync_received_seq = snapshot.received_seq;
                        if let Some(message) = &snapshot.last_event {
                            self.status = message.clone();
                        }
                    }
                    let before = self.sync_phase;
                    if before != snapshot.phase {
                        if ((before == crate::foxysync::Phase::Connected && snapshot.phase == crate::foxysync::Phase::Lost)
                            || snapshot.peer_left) && self.modal.is_none() && self.track_inspection.is_none() {
                            self.modal_drag_offset = Point::ORIGIN;
                            self.modal = Some(Modal::FoxySync);
                        }
                        self.sync_phase = snapshot.phase;
                    }
                    self.sync_error = snapshot.message;
                }
                if self.sync_phase == crate::foxysync::Phase::Off {
                    return Task::none();
                }
                let Some(kit) = self.sync_kit.as_deref() else { return Task::none(); };
                let tracks = crate::foxysync::tracks_dir(kit);
                let Some(generation) = self.sync_import_jobs.begin_scan() else { return Task::none(); };
                let coordinator = self.sync_role == crate::foxysync::Role::Coordinator;
                return Task::perform(async move {
                    tokio::task::spawn_blocking(move || {
                        crate::foxysync::auto_import::inventory(&tracks, coordinator)
                    }).await.unwrap_or_else(|e| Err(format!("Ошибка фонового сканирования: {e}")))
                }, move |result| Message::FoxySyncScanned(generation, result));
            }
            Message::FoxySyncScanned(generation, result) => {
                if self.sync_phase == crate::foxysync::Phase::Off
                    || !self.sync_import_jobs.finish_scan(generation) {
                    return Task::none();
                }
                match result {
                    Err(e) => self.sync_error = Some(e),
                    Ok(inventory) => {
                        self.sync_track_count = inventory.tracks;
                        self.sync_exchange_count = inventory.exchange;
                        if self.sync_role != crate::foxysync::Role::Coordinator { return Task::none(); }
                        let Some(kit) = self.sync_kit.as_deref() else { return Task::none(); };
                        let tracks = crate::foxysync::tracks_dir(kit);
                        let mut tasks = Vec::new();
                        for stamp in inventory.files {
                            if self.sync_import_jobs.parse_slots_full() { break; }
                            let source = inventory.owned.get(&stamp.path).cloned();
                            if self.sync_imported.get(&stamp.path) == Some(&stamp)
                                && self.sync_owners.get(&stamp.path) == Some(&source) {
                                continue;
                            }
                            let Some(generation) = self.sync_import_jobs.begin_parse(stamp.path.clone()) else { continue; };
                            let local = tracks.clone();
                            let grid = self.grid.clone();
                            tasks.push(Task::perform(async move {
                                let stamp_for_worker = stamp.clone();
                                let result = tokio::task::spawn_blocking(move || {
                                    crate::foxysync::auto_import::load_stable(&local, &stamp_for_worker, grid.as_ref())
                                }).await.unwrap_or_else(|e| Err(format!("Ошибка фонового импорта: {e}")));
                                (stamp, source, result)
                            }, move |(stamp, source, result)| Message::FoxySyncFileParsed(generation, stamp, source, result)));
                        }
                        return Task::batch(tasks);
                    }
                }
            }
            Message::FoxySyncFileParsed(generation, stamp, source, result) => {
                if self.sync_phase == crate::foxysync::Phase::Off
                    || self.sync_role != crate::foxysync::Role::Coordinator
                    || !self.sync_import_jobs.finish_parse(generation, &stamp.path) { return Task::none(); }
                let Some(kit) = self.sync_kit.as_deref() else { return Task::none(); };
                // The worker checked the stamp at the end of parsing, but the
                // file may have been replaced before its message was delivered.
                let path = crate::foxysync::tracks_dir(kit).join(&stamp.path);
                if !crate::foxysync::auto_import::matches_stamp(&path, &stamp) {
                    return Task::none(); // Retry using a fresh inventory.
                }
                match result {
                    Ok(Some(content)) => self.install_foxysync_content(&stamp, source.as_deref(), content),
                    Ok(None) => {
                        self.sync_owners.insert(stamp.path.clone(), source);
                        self.sync_imported.insert(stamp.path.clone(), stamp);
                    },
                    Err(error) => {
                        self.status = format!("FoxySync: {}: {error}", stamp.path.display());
                        // Stale inputs will be retried on the next scan.
                        if !error.contains("изменился") {
                            self.sync_owners.insert(stamp.path.clone(), source);
                            self.sync_imported.insert(stamp.path.clone(), stamp);
                        }
                    }
                }
            }
            Message::OpenFoxyDrop => {
                // Кнопка панели только показывает состояние; запуск — исключительно Start.
                self.modal_drag_offset = Point::ORIGIN;
                self.modal = Some(Modal::FoxyDrop);
                if self.drop_phase == crate::foxydrop::Phase::Stopped {
                    self.drop_ips = crate::foxydrop::local_ipv4_addresses();
                    if self.drop_selected_ip.map_or(true, |ip| !self.drop_ips.contains(&ip)) {
                        self.drop_selected_ip = self.drop_ips.first().copied();
                    }
                }
            }
            Message::CloseFoxyDrop => { self.modal = None; }
            Message::FoxyDropStart => { return self.start_foxydrop(); }
            Message::FoxyDropStop => { return self.stop_foxydrop(false); }
            Message::FoxyDropIpSelected(ip) => {
                if self.sync_coordinator_lock { return Task::none(); }
                if self.drop_phase != crate::foxydrop::Phase::Stopped || !self.drop_ips.contains(&ip) { return Task::none(); }
                if self.drop_selected_ip == Some(ip) { return Task::none(); }
                self.drop_selected_ip = Some(ip);

            }
            Message::FoxyDropStarted(result) => {
                match result {
                    Ok(addr) => {
                        self.drop_address = Some(addr);
                        self.drop_phase = crate::foxydrop::Phase::Running;
                        self.drop_error = None;
                        self.status = format!("FoxyDrop: {}", crate::foxydrop::url(addr));
                        if self.sync_coordinator_lock {
                            return self.stop_foxydrop(false);
                        }
                    }
                    Err(e) => {
                        self.drop_phase = crate::foxydrop::Phase::Stopped;
                        self.drop_address = None;
                        self.drop_error = Some(e.clone());
                        self.status = format!("FoxyDrop: {e}");
                    }
                }
            }
            Message::FoxyDropStopped => {
                self.drop_phase = crate::foxydrop::Phase::Stopped;
                self.drop_address = None;
                self.status = crate::t!("msg_0384").into();
                if self.drop_restart_after_stop {
                    self.drop_restart_after_stop = false;
                    return self.start_foxydrop();
                }
            }
            Message::FoxyDropCopyUrl => {
                if let Some(addr) = self.drop_address {
                    return iced::clipboard::write(crate::foxydrop::url(addr));
                }
            }
            Message::FoxyDropHeartbeat => {
                if self.drop_phase == crate::foxydrop::Phase::Running
                    && !self.drop_service.is_running() {
                    let _ = self.drop_service.stop();
                    self.drop_phase = crate::foxydrop::Phase::Stopped;
                    self.drop_address = None;
                    self.drop_error = Some(crate::t!("msg_0383").into());
                }
            }
            _ => {}
        }
        Task::none() // <-- в самом конце
    }

    // =========================================================================
    // 3. Треки (Логика списка)
    // =========================================================================
    fn update_tracks(&mut self, m: Message) {
        if self.area_edit_is_blocked(&m) {
            self.status = t!("area_blocked").into();
            return;
        }
        if self.sync_edit_is_blocked(&m) {
            self.status = "FoxySync: данные от ОК доступны только для просмотра".into();
            return;
        }

        match m {
            Message::Layer(i) => {
                if i < self.layers.len() + crate::BasemapSource::MENU.len() {
                    self.garmin.deactivate();
                    self.tile_fail_count.clear();
                    self.active = i;
                    if let Some(src) = self.online_basemap() {
                        self.osm_cache.set_source(src);
                    } else {
                        self.osm_cache.abort_all_requests();
                    }
                    self.canvas_cache.clear();
                    self.grid_cache.clear(); self.wiki_cache.clear();
                    self.osm_canvas_cache.clear();
                    self.tracks_cache.clear();
                    self.refresh_status();
                }
            }
            Message::SelectTrack(id) => {
                self.search_focused = false;
                let now = Instant::now();
                let is_double_click = self.last_track_click.map_or(false, |(last_id, last_time)| {
                    last_id == id && now.duration_since(last_time).as_millis() < 300
                });

                if is_double_click {
                    self.last_track_click = None;
                    self.update_tracks(Message::OpenTrackProps(id));
                } else {
                    self.last_track_click = Some((id, now));
                    let ctrl = self.modifiers.control() || self.modifiers.command();
                    let shift = self.modifiers.shift();

                    if shift {
                        select_sidebar_range(
                            self.tracks.iter().map(|t| (t.id, t.name.as_str())),
                            &self.search_tracks, self.last_track_clicked, id,
                            &mut self.selection.tracks,
                        );
                    } else if ctrl {
                        if !self.selection.tracks.remove(&id) {
                            self.selection.tracks.insert(id);
                        }
                    } else {
                        self.selection.tracks.clear();
                        self.selection.waypoints.clear();
                        self.selection.tracks.insert(id);
                    }
                    self.last_track_clicked = Some(id);
                    self.tracks_cache.clear(); 
                }
            }
            Message::ToggleTrackVisible(id, v) => {
                if self.modifiers.alt() {
                    // Solo-режим: показываем только кликнутый, остальные скрываем
                    self.push_undo(t!("msg_0043"));
                    for t in &mut self.tracks {
                        let should_be_visible = t.id == id;
                        if t.visible != should_be_visible {
                            Arc::make_mut(t).visible = should_be_visible;
                        }
                    }
                } else {
                    // Обычное переключение
                    if let Some(t) = self.tracks.iter_mut().find(|t| t.id == id) {
                        if t.visible != v {
                            Arc::make_mut(t).visible = v;
                        }
                    }
                }
                self.tracks_cache.clear();
            }
            Message::ToggleAllTracksVisible => {
                let all_visible = self.tracks.iter().all(|t| t.visible);
                for t in &mut self.tracks {
                    Arc::make_mut(t).visible = !all_visible; 
                }
                self.tracks_cache.clear();
            }
             Message::DeleteSelectedTracks => {
                let ids = self.selection.tracks.clone();
                let has_local = self.tracks.iter().any(|t| ids.contains(&t.id)
                    && !matches!(&t.source, domain::FileSource::Synced { .. }));
                let has_synced = self.tracks.iter().any(|t| ids.contains(&t.id)
                    && matches!(&t.source, domain::FileSource::Synced { .. }));
                if has_local { self.push_undo(t!("msg_0044")); }
                let dismissed = ids.iter().any(|id| self.sync_track_slots.contains_key(id));
                for id in &ids { self.dismiss_sync_track(*id); }
                self.tracks.retain(|t| !ids.contains(&t.id));
                if has_synced {
                    self.status = "FoxySync: треки удалены из сеанса; файлы сохранены".into();
                }
                self.selection.tracks.clear();
                self.selection.waypoints.clear();
                self.tracks_cache.clear();
                if dismissed { save_session(self); }
            }
            Message::EditTrack(id) => { self.begin_track_edit(id); }
            Message::EditArea(id) => { self.begin_area_edit(id); }
            Message::ConvertAreaToTrack(id) => { self.convert_area_to_track(id); }
            Message::OpenTrackProps(id) => {
                self.modal_drag_offset = Point::ORIGIN;
                if let Some(t) = self.tracks.iter().find(|t| t.id == id) {
                    // 1. Сначала извлекаем и клонируем всё, что нужно
                    let backup = t.as_ref().clone();
                    let mut draft = backup.props.clone();
                    // Importers may store the name without populating template fields.
                    let recognized = crate::util::coords::parse_named_track(&draft.description);
                    if let Some(named) = recognized {
                        draft.date_str = named.date_str;
                        draft.callsign = named.callsign;
                        draft.num1 = named.num1;
                        draft.num2 = named.num2;
                        draft.suffix = named.suffix;
                    }
                    
                    // The preview is committed to history only when accepted.
                    self.track_backup = if self.readonly_track(id) { None } else { Some(backup) };
                    self.modal = Some(Modal::TrackProps { track_id: id, draft });
                }
            }
            Message::ApplyTrackProps => {
                self.modal_drag_offset = Point::ORIGIN;
                self.commit_track_properties_undo(t!("msg_0045"));
                self.track_backup = None;
                self.modal = None;
            }
            Message::CloseTrackProps => {
                self.modal_drag_offset = Point::ORIGIN;
                if let Some(backup) = self.track_backup.take() {
                    if let Some(t) = self.tracks.iter_mut().find(|t| t.id == backup.id) {
                        *t = Arc::new(backup);
                        self.tracks_cache.clear();
                    }
                }
                self.show_color_picker = None;
                self.modal = None;
            }
            Message::ToggleTrackSaveMenu => {
                self.show_track_save_menu = !self.show_track_save_menu;
                self.show_wp_save_menu = false;
            }
            Message::SimplifyTracks => {
                let ids = self.selection.tracks.clone();
                if ids.is_empty() { return; }

                // 1. ОБЯЗАТЕЛЬНО сохраняем состояние ДО изменений
                self.push_undo(t!("msg_0046"));
                
                // 2. Применяем фильтр
                for id in ids {
                    if let Some(t) = self.tracks.iter_mut().find(|t| t.id == id) {
                        domain::simplify::simplify_track(Arc::make_mut(t), self.simplify_tolerance);
                    }
                }
                
                // 3. Обновляем UI
                self.tracks_cache.clear();
                self.status = format!("{} {} {})", t!("msg_0231"), self.simplify_tolerance, t!("msg_0221"));
            }
            Message::MergeTracks => {
                // Нужно минимум 2 выделенных трека
                if self.selection.tracks.len() < 2 { return; }

                // «Первый» = самый верхний в списке (порядок `self.tracks`).
                // HashSet не хранит порядок, поэтому ориентируемся на позицию в UI.
                let Some(target_id) = self.tracks.iter()
                    .find(|t| self.selection.tracks.contains(&t.id))
                    .map(|t| t.id)
                else { return };

                self.push_undo(t!("msg_0047"));

                // Собираем сегменты и id остальных выделенных в порядке списка
                let mut extra_segments: Vec<domain::TrackSegment> = Vec::new();
                let mut other_ids: Vec<u64> = Vec::new();
                let mut needs_simplification = false;
                for t in &self.tracks {
                    if t.id == target_id { continue; }
                    if !self.selection.tracks.contains(&t.id) { continue; }
                    for seg in &t.segments {
                        extra_segments.push(domain::TrackSegment { points: seg.points.clone() });
                    }
                    needs_simplification |= t.needs_simplification;
                    other_ids.push(t.id);
                }

                if extra_segments.is_empty() && other_ids.is_empty() {
                    // Защита: если выделены только id, которых нет в списке
                    return;
                }

                // Дописываем сегменты в целевой трек, помечаем как New
                if let Some(t_mut) = self.tracks.iter_mut().find(|t| t.id == target_id) {
                    let t_m = Arc::make_mut(t_mut);
                    for seg in extra_segments {
                        t_m.segments.push(seg);
                    }
                    // После объединения источник-файл больше не соответствует содержимому
                    t_m.source = domain::FileSource::New;
                    t_m.needs_simplification |= needs_simplification;
                    domain::recompute_track_stats(t_m);
                }

                // Удаляем остальные
                self.tracks.retain(|t| !other_ids.contains(&t.id));

                // Выделение — только целевой трек
                self.selection.tracks.clear();
                self.selection.tracks.insert(target_id);

                self.tracks_cache.clear();
                self.status = format!("{} {}", t!("msg_0232"), other_ids.len() + 1);
            }
            
            Message::SplitTrackBySegments => {
                // Только для одного выделенного трека с >1 сегментов.
                if self.selection.tracks.len() != 1 { return; }
                let id = *self.selection.tracks.iter().next().unwrap();

                let Some(track_arc) = self.tracks.iter().find(|t| t.id == id).cloned() else { return };
                let track = track_arc.as_ref();
                let n_segments = track.segments.len();
                if n_segments <= 1 { return; }

                self.push_undo(t!("msg_0048"));

                let original_name = track.name.clone();
                let color = track.color;
                let visible = track.visible;
                let base_props = track.props.clone();
                let segments: Vec<_> = track.segments.to_vec();
                let pos = self.tracks.iter().position(|t| t.id == id).unwrap();

                let mut new_tracks: Vec<Arc<domain::Track>> = Vec::new();
                for (i, seg) in segments.into_iter().enumerate() {
                    let new_name = format!("{}_Segment_{}", original_name, i + 1);
                    let mut new_props = base_props.clone();
                    new_props.description = new_name.clone();

                    // Первый сегмент сохраняет исходный id (rename), остальные — новые.
                    // Source = New для всех: файл-источник больше не соответствует ни
                    // одному треку после разбиения. Save As — правильный путь.
                    let mut nt = domain::Track {
                        id: if i == 0 { id } else { self.next_id },
                        name: new_name,
                        color,
                        visible,
                        segments: vec![seg].into(),
                        source: domain::FileSource::New,
                        props: new_props,
                        area: None, needs_simplification: track.needs_simplification, cached_points: 0,
                        cached_distance_m: 0.0,
                    };
                    if i != 0 { self.next_id += 1; }
                    domain::recompute_track_stats(&mut nt);
                    new_tracks.push(Arc::new(nt));
                }

                // Вставляем разбиение на место оригинала, порядок сохраняется.
                self.tracks.remove(pos);
                for (i, t) in new_tracks.into_iter().enumerate() {
                    self.tracks.insert(pos + i, t);
                }

                self.selection.tracks.clear();
                self.tracks_cache.clear();
                self.status = format!("{} {} {}", t!("msg_0233"), n_segments, t!("msg_0234"));
            }
            action @ (Message::DeleteSelectedPoints { .. } | Message::BreakSelectedPointLinks | Message::JoinSelectedPointLinks) => {
                let break_only = matches!(&action, Message::BreakSelectedPointLinks);
                let join_only = matches!(&action, Message::JoinSelectedPointLinks);
                let leave_gap = matches!(&action, Message::DeleteSelectedPoints { leave_gap: true });
                if self.modal.is_some() || self.active_tool != crate::Tool::SelectPoints {
                    return;
                }
                if self.selection.points.is_empty() { return; }

                // The selection uses zero-based (track_id, segment, point) indices.
                // Keep a single Undo snapshot even if several tracks are edited.
                let mut by_track: std::collections::HashMap<u64, std::collections::HashSet<(usize, usize)>>
                    = std::collections::HashMap::new();
                for &(track_id, seg_idx, pt_idx) in &self.selection.points {
                    by_track.entry(track_id).or_default().insert((seg_idx, pt_idx));
                }
                // No-op selections must not create an Undo entry.
                let has_points = by_track.iter().any(|(id, points)| {
                    self.tracks.iter().find(|t| t.id == *id).is_some_and(|track| {
                        if join_only {
                            track.props.poly_type == domain::PolyType::Line
                                && !domain::selected_segment_joins(&track.segments, points).is_empty()
                        } else if break_only {
                            track.props.poly_type == domain::PolyType::Line
                                && domain::selected_track_link_count(&track.segments, points) > 0
                        } else {
                            points.iter().any(|&(seg, point)| track.segments
                                .get(seg).is_some_and(|s| point < s.points.len()))
                        }
                    })
                });
                if !has_points { return; }

                self.push_undo(if join_only { t!("join_track_links_undo") } else if break_only { t!("break_track_links_undo") }
                    else if leave_gap { t!("msg_0485") } else { t!("msg_0049") });
                let mut broken = 0;
                for (track_id, selected) in by_track {
                    if let Some(t) = self.tracks.iter_mut().find(|t| t.id == track_id) {
                        let track = Arc::make_mut(t);
                        if join_only {
                            if track.props.poly_type != domain::PolyType::Line { continue; }
                            let links = domain::selected_segment_joins(&track.segments, &selected);
                            broken += domain::join_segment_links(&mut track.segments, &links);
                        } else if break_only {
                            if track.props.poly_type != domain::PolyType::Line { continue; }
                            broken += domain::break_selected_track_links(&mut track.segments, &selected);
                        } else {
                            domain::remove_selected_track_points(&mut track.segments, &selected, leave_gap);
                        }
                        domain::recompute_track_stats(track);
                    }
                }
                self.selection.points.clear();
                self.last_point_clicked = None;
                self.tracks_cache.clear();
                self.status = if join_only { crate::tf!("join_track_links_status", count = broken) }
                    else if break_only { crate::tf!("break_track_links_status", count = broken) }
                    else { (if leave_gap { t!("msg_0486") } else { t!("msg_0050") }).into() };
            }
            Message::FitTrackToScreen => {
                let ids: Vec<u64> = if !self.selection.tracks.is_empty() {
                    self.selection.tracks.iter().copied().collect()
                } else {
                    self.tracks.iter().filter(|t| t.visible).map(|t| t.id).collect()
                };

                let mut min_x = f64::INFINITY;
                let mut max_x = f64::NEG_INFINITY;
                let mut min_y = f64::INFINITY;
                let mut max_y = f64::NEG_INFINITY;
                let mut found = false;

                for id in ids {
                    if let Some(t) = self.tracks.iter().find(|t| t.id == id) {
                        for seg in &t.segments {
                            for pt in &seg.points {
                                let (mx, my) = merc_of(pt.lon, pt.lat);
                                if mx < min_x { min_x = mx; }
                                if mx > max_x { max_x = mx; }
                                if my < min_y { min_y = my; }
                                if my > max_y { max_y = my; }
                                found = true;
                            }
                        }
                    }
                }

                if found {
                    let w = (max_x - min_x).max(0.001);
                    let h = (max_y - min_y).max(0.001);
                    let sz = self.last_bounds.get();
                    let vw = sz.width as f64;
                    let vh = sz.height as f64;

                    // Паддинг 100px на узкую сторону
                    let (pad_x, pad_y) = if vw < vh { (100.0, 0.0) } else { (0.0, 100.0) };

                    let scale_x = w / (vw - pad_x).max(1.0);
                    let scale_y = h / (vh - pad_y).max(1.0);

                    self.scale = scale_x.max(scale_y).max(0.1).min(10000.0);
                    self.cx = (min_x + max_x) / 2.0;
                    self.cy = (min_y + max_y) / 2.0;

                    self.canvas_cache.clear();
                    self.grid_cache.clear(); self.wiki_cache.clear();
                    self.osm_canvas_cache.clear();
                    self.tracks_cache.clear();
                    self.status = format!("Fit: {} {:.2} {}", t!("msg_0215"),  self.scale, t!("msg_0216"));
                } else {
                    self.status = t!("msg_0051").into();
                }
            }
            Message::FreehandReleased => {
                self.finish_freehand();
            }
            Message::DeleteTrackById(id) => {
                let synced = self.readonly_track(id);
                if !synced { self.push_undo(t!("msg_0052")); }
                let dismissed = self.dismiss_sync_track(id);
                self.tracks.retain(|t| t.id != id);
                self.selection.tracks.remove(&id);
                if synced {
                    self.status = "FoxySync: трек удалён из сеанса; файл сохранён".into();
                }
                self.tracks_cache.clear();
                if dismissed { save_session(self); }
            }
            Message::CopyTrackById(id) => {
                let Some(original) = self.tracks.iter().find(|t| t.id == id).cloned() else { return; };
                let name = unique_track_copy_name(&original.name,
                    self.tracks.iter().map(|t| t.name.as_str()));
                self.push_undo(t!("msg_0648"));
                let copy = independent_track_copy(original.as_ref(), self.next_id, name.clone());
                self.next_id = self.next_id.saturating_add(1);
                let new_id = copy.id;
                self.tracks.push(Arc::new(copy));
                self.selection = Selection::default();
                self.selection.tracks.insert(new_id);
                self.search_tracks.clear();
                self.tracks_cache.clear();
                self.status = format!("{}: {}", t!("msg_0648"), name);
            }
            Message::FitTrackById(id) => {
                self.selection.tracks.clear();
                self.selection.tracks.insert(id);
                self.update_tracks(Message::FitTrackToScreen);
            }
            Message::SplitTrackAt(id, seg_idx, pt_idx) => {
                self.push_undo(t!("msg_0053"));

                let Some(track_arc) = self.tracks.iter().find(|t| t.id == id).cloned() else { return };
                let track = track_arc.as_ref();

                // Собираем плоский список точек
                let mut all_points: Vec<domain::TrackPoint> = Vec::new();
                for seg in &track.segments {
                    all_points.extend(seg.points.iter().cloned());
                }

                // Глобальный индекс
                let mut global_idx = 0;
                for s in 0..seg_idx {
                    global_idx += track.segments[s].points.len();
                }
                global_idx += pt_idx;

                if global_idx == 0 || global_idx >= all_points.len() - 1 { return; }

                let part1: Vec<_> = all_points[..=global_idx].to_vec();
                let part2: Vec<_> = all_points[global_idx..].to_vec();

                let new_name = crate::tf!("msg_0387", name = track.name);
                let new_color = track.color;
                let new_props = track.props.clone();

                if let Some(t_mut) = self.tracks.iter_mut().find(|t| t.id == id) {
                    let t = Arc::make_mut(t_mut);
                    t.segments = vec![domain::TrackSegment { points: part1 }].into();
                    domain::recompute_track_stats(t);
                }

                let mut new_track = domain::Track {
                    id: self.next_id,
                    name: new_name,
                    color: new_color,
                    visible: true,
                    segments: vec![domain::TrackSegment { points: part2 }].into(),
                    source: domain::FileSource::New,
                    props: new_props,
                    area: None, needs_simplification: track.needs_simplification, cached_points: 0,
                    cached_distance_m: 0.0,
                };
                domain::recompute_track_stats(&mut new_track);
                self.next_id += 1;
                self.tracks.push(Arc::new(new_track));

                self.tracks_cache.clear();
                self.status = t!("msg_0054").into();
            }
            _ => {}
        }
    }

    // =========================================================================
    // 4. Модальное окно трека
    // =========================================================================
    fn update_track_modal(&mut self, m: Message) {
        if self.sync_edit_is_blocked(&m) {
            self.status = "FoxySync: данные от ОК доступны только для просмотра".into();
            return;
        }

        match m {
            Message::DraftDescChanged(s) => {
                let mut tid = None;
                if let Some(Modal::TrackProps { track_id, draft }) = &mut self.modal {
                    draft.description = s;
                    // Synchronize fields when an entire valid name was typed/pasted.
                    if let Some(named) = crate::util::coords::parse_named_track(&draft.description) {
                        draft.date_str = named.date_str;
                        draft.callsign = named.callsign;
                        draft.num1 = named.num1;
                        draft.num2 = named.num2;
                        draft.suffix = named.suffix;
                    }
                    tid = Some(*track_id);
                }
                if let Some(id) = tid { self.update_track_preview(id); }
            }
            Message::DraftDateChanged(s) => {
                let mut tid = None;
                if let Some(Modal::TrackProps { track_id, draft }) = &mut self.modal {
                    draft.date_str = s;
                    draft.description = build_template(draft);
                    tid = Some(*track_id);
                }
                if let Some(id) = tid { self.update_track_preview(id); }
            }
            Message::DraftCallsignChanged(cs) => {
                let mut tid = None;
                if let Some(Modal::TrackProps { track_id, draft }) = &mut self.modal {
                    draft.callsign = cs.clone();
                    crate::util::coords::apply_callsign_style(draft, &cs);
                    draft.description = build_template(draft);
                    tid = Some(*track_id);
                }
                if let Some(id) = tid { self.update_track_preview(id); }
            }
            Message::DraftNum1Changed(s) => {
                let mut tid = None;
                if let Some(Modal::TrackProps { track_id, draft }) = &mut self.modal {
                    if let Ok(n) = s.parse::<u32>() { draft.num1 = n; draft.description = build_template(draft); tid = Some(*track_id); }
                }
                if let Some(id) = tid { self.update_track_preview(id); }
            }
            Message::DraftNum2Changed(s) => {
                let mut tid = None;
                if let Some(Modal::TrackProps { track_id, draft }) = &mut self.modal {
                    draft.num2 = s.parse::<u32>().ok(); draft.description = build_template(draft); tid = Some(*track_id);
                }
                if let Some(id) = tid { self.update_track_preview(id); }
            }
            Message::DraftSuffixChanged(s) => {
                let mut tid = None;
                if let Some(Modal::TrackProps { track_id, draft }) = &mut self.modal {
                    draft.suffix = s; draft.description = build_template(draft); tid = Some(*track_id);
                }
                if let Some(id) = tid { self.update_track_preview(id); }
            }
            Message::DraftDateToday => {
                let mut tid = None;
                if let Some(Modal::TrackProps { track_id, draft }) = &mut self.modal {
                    draft.date_str = date_offset(0); draft.description = build_template(draft); tid = Some(*track_id);
                }
                if let Some(id) = tid { self.update_track_preview(id); }
            }
            Message::DraftDateYesterday => {
                let mut tid = None;
                if let Some(Modal::TrackProps { track_id, draft }) = &mut self.modal {
                    draft.date_str = date_offset(-1); draft.description = build_template(draft); tid = Some(*track_id);
                }
                if let Some(id) = tid { self.update_track_preview(id); }
            }
            Message::DraftColorChanged(c) => {
                let mut tid = None;
                if let Some(Modal::TrackProps { track_id, draft }) = &mut self.modal {
                    // Check the actual name, not whether this track was renamed in Foxy.
                    // A prohibited click on an ordinary callsign keeps its previous color.
                    draft.line_color = crate::util::coords::requested_track_color(
                        &draft.description, draft.line_color, c,
                    );
                    tid = Some(*track_id);
                }
                self.show_color_picker = None;
                if let Some(id) = tid { self.update_track_preview(id); }
            }

            Message::DraftFillColorChanged(c) => {
                let mut tid = None;
                if let Some(Modal::TrackProps { track_id, draft }) = &mut self.modal {
                    draft.fill_color = c;
                    tid = Some(*track_id);
                }
                self.show_color_picker = None;   // ← ЭТО, скорее всего, отсутствует
                if let Some(id) = tid { self.update_track_preview(id); }
            }
            Message::DraftWidthChanged(s) => {
                let mut tid = None;
                if let Some(Modal::TrackProps { track_id, draft }) = &mut self.modal {
                    if let Ok(w) = s.parse::<f32>() { draft.line_width = w; tid = Some(*track_id); }
                }
                if let Some(id) = tid { self.update_track_preview(id); }
            }
            Message::DraftStyleChanged(s) => {
                let mut tid = None;
                if let Some(Modal::TrackProps { track_id, draft }) = &mut self.modal { draft.line_style = s; tid = Some(*track_id); }
                if let Some(id) = tid { self.update_track_preview(id); }
            }
            Message::DraftTypeChanged(t) => {
                let mut tid = None;
                if let Some(Modal::TrackProps { track_id, draft }) = &mut self.modal { draft.poly_type = t; tid = Some(*track_id); }
                if let Some(id) = tid { self.update_track_preview(id); }
            }
            Message::DraftFillTypeChanged(t) => {
                let mut tid = None;
                if let Some(Modal::TrackProps { track_id, draft }) = &mut self.modal { draft.fill_type = t; tid = Some(*track_id); }
                if let Some(id) = tid { self.update_track_preview(id); }
            }
            Message::ToggleColorPicker(kind) => {
                self.show_color_picker = if self.show_color_picker == Some(kind) {
                    None
                } else {
                    Some(kind)
                };
            }
            _ => {}
        }
    }

    // =========================================================================
    // 5. Точки (Логика списка)
    // =========================================================================
    fn update_waypoints(&mut self, m: Message) -> Task<Message> {
        if self.sync_edit_is_blocked(&m) {
            self.status = "FoxySync: данные от ОК доступны только для просмотра".into();
            return Task::none();
        }

        match m {
            Message::SelectWaypoint(id) => {
                self.search_focused = false;
                let now = Instant::now();
                let is_double_click = self.last_waypoint_click.map_or(false, |(last_id, last_time)| {
                    last_id == id && now.duration_since(last_time).as_millis() < 300
                });

                if is_double_click {
                    self.last_waypoint_click = None;
                    return self.update_waypoints(Message::OpenWaypointProps(id));
                } else {
                    self.last_waypoint_click = Some((id, now));
                    let ctrl = self.modifiers.control() || self.modifiers.command();
                    let shift = self.modifiers.shift();

                    if shift {
                        select_sidebar_range(
                            self.waypoints.iter().map(|w| (w.id, w.name.as_str())),
                            &self.search_waypoints, self.last_waypoint_clicked, id,
                            &mut self.selection.waypoints,
                        );
                    } else if ctrl {
                        if !self.selection.waypoints.remove(&id) {
                            self.selection.waypoints.insert(id);
                        }
                    } else {
                        self.selection.waypoints.clear();
                        self.selection.tracks.clear();
                        self.selection.waypoints.insert(id);
                    }
                    self.last_waypoint_clicked = Some(id);
                    self.tracks_cache.clear();
                }
            }
            Message::ToggleWaypointVisible(id, v) => {
                if self.modifiers.alt() {
                    // Solo-режим: показываем только кликнутую, остальные скрываем
                    self.push_undo(t!("msg_0055"));
                    for w in &mut self.waypoints {
                        let should_be_visible = w.id == id;
                        if w.visible != should_be_visible {
                            Arc::make_mut(w).visible = should_be_visible;
                        }
                    }
                } else {
                    // Обычное переключение
                    if let Some(w) = self.waypoints.iter_mut().find(|w| w.id == id) {
                        if w.visible != v {
                            Arc::make_mut(w).visible = v;
                        }
                    }
                }
                self.tracks_cache.clear();
            }
            Message::ToggleAllWaypointsVisible => {
                let all_visible = self.waypoints.iter().all(|w| w.visible);
                for w in &mut self.waypoints {
                    Arc::make_mut(w).visible = !all_visible; 
                }
                self.tracks_cache.clear();
            }
            Message::DeleteSelectedWaypoints => {
                let ids = self.selection.waypoints.clone();
                let has_local = self.waypoints.iter().any(|w| ids.contains(&w.id)
                    && !matches!(&w.source, domain::FileSource::Synced { .. }));
                let has_synced = self.waypoints.iter().any(|w| ids.contains(&w.id)
                    && matches!(&w.source, domain::FileSource::Synced { .. }));
                if has_local { self.push_undo(t!("msg_0056")); }
                let dismissed = ids.iter().any(|id| self.sync_waypoint_slots.contains_key(id));
                for id in &ids { self.dismiss_sync_waypoint(*id); }
                self.waypoints.retain(|w| !ids.contains(&w.id));
                if has_synced {
                    self.status = "FoxySync: точки удалены из сеанса; файлы сохранены".into();
                }
                self.selection.waypoints.clear();
                self.selection.tracks.clear();
                self.tracks_cache.clear();
                if dismissed { save_session(self); }
            }
            Message::OpenWaypointProps(id) => {
                self.modal_drag_offset = Point::ORIGIN;
                if let Some(w) = self.waypoints.iter().find(|w| w.id == id) {
                    // 1. Сначала извлекаем
                    let backup = w.as_ref().clone();
                    let coord_input = format!("{:.6} {:.6}", backup.lat, backup.lon);
                    
                    // The preview is committed to history only when accepted.
                    self.waypoint_backup = if self.readonly_waypoint(id) { None } else { Some(backup.clone()) };
                    self.modal = Some(Modal::WaypointProps { 
                        waypoint_id: id, 
                        draft: backup,
                        coord_input,
                        is_new: false,
                    });
                }
            }
            Message::ApplyWaypointProps => {
                self.modal_drag_offset = Point::ORIGIN;
                self.commit_waypoint_properties_undo();
                self.waypoint_backup = None;
                self.modal = None;
                self.waypoint_crosshair = None;
            }
            Message::CloseWaypointProps => {
                self.modal_drag_offset = Point::ORIGIN;
                if let Some(Modal::WaypointProps { waypoint_id, is_new, .. }) = &self.modal {
                    if *is_new {
                        let id = *waypoint_id;
                        self.waypoints.retain(|w| w.id != id);
                    }
                }
                if let Some(backup) = self.waypoint_backup.take() {
                    if let Some(w) = self.waypoints.iter_mut().find(|w| w.id == backup.id) {
                        *w = Arc::new(backup);
                    }
                }
                self.tracks_cache.clear();
                self.show_color_picker = None;
                self.modal = None;
                self.waypoint_crosshair = None;
            }
            Message::ToggleWpSaveMenu => {
                self.show_wp_save_menu = !self.show_wp_save_menu;
                self.show_track_save_menu = false;
            }
            Message::ClearWaypointCrosshair => {
                self.waypoint_crosshair = None;
                self.tracks_cache.clear();
            }
            Message::CenterOnWaypoint(id) => {
                if let Some(w) = self.waypoints.iter().find(|w| w.id == id) {
                    let (mx, my) = merc_of(w.lon, w.lat);
                    self.cx = mx;
                    self.cy = my;
                    self.waypoint_crosshair = Some((w.lon, w.lat));
                    
                    self.canvas_cache.clear();
                    self.grid_cache.clear(); self.wiki_cache.clear();
                    self.osm_canvas_cache.clear();
                    self.tracks_cache.clear();
                    self.maybe_update_declination(true);

                    return Task::perform(
                        async {
                            tokio::time::sleep(std::time::Duration::from_secs(3)).await;
                        },
                        |_| Message::ClearWaypointCrosshair,
                    );
                }
            }
            Message::MeasureWaypoints => {
                if self.selection.waypoints.len() == 2 {
                    let mut iter = self.selection.waypoints.iter().copied();
                    let id1 = iter.next().unwrap();
                    let id2 = iter.next().unwrap();

                    // last_waypoint_clicked — это "вторая" точка (куда смотрим)
                    let (id_from, id_to) = if self.last_waypoint_clicked == Some(id1) {
                        (id2, id1)
                    } else {
                        (id1, id2)
                    };

                    if let (Some(w1), Some(w2)) = (
                        self.waypoints.iter().find(|w| w.id == id_from),
                        self.waypoints.iter().find(|w| w.id == id_to)
                    ) {
                        let dist_m = domain::haversine_m(w1.lat, w1.lon, w2.lat, w2.lon);
                        let true_az = crate::util::geo::true_bearing(w1.lat, w1.lon, w2.lat, w2.lon);
                        
                        let mut mag_az = true_az - self.declination;
                        if mag_az < 0.0 { mag_az += 360.0; }
                        if mag_az >= 360.0 { mag_az -= 360.0; }

                        self.modal = Some(Modal::WaypointMeasure {
                            from_name: w1.name.clone(),
                            from_lat: w1.lat, from_lon: w1.lon,
                            to_name: w2.name.clone(),
                            to_lat: w2.lat, to_lon: w2.lon,
                            dist_m,
                            mag_az,
                        });
                    }
                }
            }
            Message::CloseWaypointMeasure => {
                self.modal = None;
            }
            Message::DeleteWaypointById(id) => {
                let synced = self.readonly_waypoint(id);
                if !synced { self.push_undo(t!("msg_0060")); }
                let dismissed = self.dismiss_sync_waypoint(id);
                self.waypoints.retain(|w| w.id != id);
                self.selection.waypoints.remove(&id);
                if synced {
                    self.status = "FoxySync: точка удалена из сеанса; файл сохранён".into();
                }
                self.tracks_cache.clear();
                if dismissed { save_session(self); }
            }
            Message::AddWaypointAt(lon, lat) => {
                let new_wp = new_user_waypoint(
                    self.next_id, crate::tf!("msg_0376", id = self.next_id), lon, lat,
                );
                self.next_id += 1;
                self.waypoints.push(Arc::new(new_wp.clone()));
                self.waypoint_backup = Some(new_wp.clone());
                self.modal = Some(Modal::WaypointProps {
                    waypoint_id: new_wp.id,
                    draft: new_wp,
                    coord_input: format!("{:.6} {:.6}", lat, lon),
                    is_new: true,
                });
                self.tracks_cache.clear();
            }
            Message::AddNamedWaypoint(name, lon, lat) => {
                // Copy a grid node or Wiki-WPT into the editable waypoint list.
                // Do not modify the original grid or the informational Wiki layer.
                self.push_undo(t!("msg_0247"));
                let id = self.next_id;
                self.next_id += 1;
                self.waypoints.push(Arc::new(new_user_waypoint(id, name, lon, lat)));
                self.selection.tracks.clear();
                self.selection.points.clear();
                self.selection.waypoints.clear();
                self.selection.waypoints.insert(id);
                self.last_waypoint_clicked = Some(id);
                self.search_waypoints.clear(); // Ensure the new entry is not hidden by an old filter.
                self.tracks_cache.clear();
            }
            Message::OpenWaypointProjection(id) => {
                if self.waypoints.iter().any(|w| w.id == id) {
                    self.modal = Some(Modal::WaypointProjection {
                        from_id: id,
                        azimuth_input: "0".to_string(),
                        distance_input: "100".to_string(),
                    });
                }
            }
            Message::CloseWaypointProjection => {
                self.modal = None;
            }
            Message::ProjectAzimuthChanged(s) => {
                if let Some(Modal::WaypointProjection { azimuth_input, .. }) = &mut self.modal {
                    *azimuth_input = s;
                }
            }
            Message::ProjectDistanceChanged(s) => {
                if let Some(Modal::WaypointProjection { distance_input, .. }) = &mut self.modal {
                    *distance_input = s;
                }
            }

            Message::ExecuteProjection => {
                if let Some(Modal::WaypointProjection {
                    from_id,
                    azimuth_input,
                    distance_input,
                }) = &self.modal {
                    let from_id = *from_id;
                    let az = azimuth_input.parse::<f64>().ok();
                    let dist = distance_input.parse::<f64>().ok();

                    if let (Some(az), Some(dist)) = (az, dist) {
                        if !az.is_finite() || !dist.is_finite() || dist < 0.0 {
                            self.status = t!("msg_0061").into();
                            return Task::none();
                        }

                        if let Some(w) = self.waypoints.iter().find(|w| w.id == from_id) {
                            // Средний радиус Земли, метры
                            const EARTH_RADIUS: f64 = 6_371_008.8;

                            // Истинный азимут в радианах
                            let bearing = (az + self.declination).to_radians();

                            // Исходные координаты
                            let lat1 = w.lat.to_radians();
                            let lon1 = w.lon.to_radians();

                            // Угловое расстояние
                            let angular_distance = dist / EARTH_RADIUS;

                            // Новая широта
                            let lat2 = (
                                lat1.sin() * angular_distance.cos()
                                + lat1.cos() * angular_distance.sin() * bearing.cos()
                            ).clamp(-1.0, 1.0).asin();

                            // Новая долгота
                            let lon2 = lon1 + (
                                bearing.sin() * angular_distance.sin() * lat1.cos()
                            ).atan2(
                                angular_distance.cos() - lat1.sin() * lat2.sin()
                            );

                            // Перевод обратно в градусы
                            let new_lat = lat2.to_degrees();
                            let new_lon = (lon2.to_degrees() + 540.0)
                                .rem_euclid(360.0) - 180.0;

                            let new_wp = domain::Waypoint {
                                id: self.next_id,
                                name: format!("{}_proj", w.name),
                                lon: new_lon,
                                lat: new_lat,
                                ele: None,
                                time: None,
                                symbol: None,
                                description: None,
                                visible: true,
                                source: domain::FileSource::New,
                                text_color: w.text_color,
                                bg_color: w.bg_color,
                                category_code: None,
                                azimuth: None,
                                timezone_id: None,
                                utc_offset_minutes: None,
                            };

                            self.next_id += 1;
                            self.push_undo(t!("msg_0062"));
                            self.waypoints.push(Arc::new(new_wp));
                            self.modal = None;
                            self.tracks_cache.clear();

                            self.status = crate::tf!("msg_0408", distance = dist, azimuth = format!("{az:.0}"));
                        }
                    } else {
                        self.status = t!("msg_0063").into();
                    }
                }
            }

            _ => {}
        }
        Task::none()        
    }

    // =========================================================================
    // 6. Модальное окно точки
    // =========================================================================
    fn update_wp_modal(&mut self, m: Message) {
        if self.sync_edit_is_blocked(&m) {
            self.status = "FoxySync: данные от ОК доступны только для просмотра".into();
            return;
        }

        match m {
            Message::DraftWpNameChanged(s) => {
                let mut tid = None;
                if let Some(Modal::WaypointProps { waypoint_id, draft, .. }) = &mut self.modal {
                    draft.name = s; tid = Some(*waypoint_id);
                }
                if let Some(id) = tid { self.update_waypoint_preview(id); }
            }
            Message::DraftWpDescChanged(s) => {
                let mut tid = None;
                if let Some(Modal::WaypointProps { waypoint_id, draft, .. }) = &mut self.modal {
                    draft.description = Some(s); tid = Some(*waypoint_id);
                }
                if let Some(id) = tid { self.update_waypoint_preview(id); }
            }
            Message::DraftWpEleChanged(s) => {
                let mut tid = None;
                if let Some(Modal::WaypointProps { waypoint_id, draft, .. }) = &mut self.modal {
                    draft.ele = s.parse::<f64>().ok(); tid = Some(*waypoint_id);
                }
                if let Some(id) = tid { self.update_waypoint_preview(id); }
            }
            Message::DraftWpCategoryChanged(name) => {
                let mut tid = None;
                if let Some(Modal::WaypointProps { waypoint_id, draft, .. }) = &mut self.modal {
                    let category = crate::util::waypoint_categories::all()
                        .iter().find(|category| category.name == name);
                    draft.category_code = category.map(|category| category.code.clone());
                    // Категория задаёт цвет по умолчанию, но дальше его можно сменить вручную.
                    if let Some(color) = category.and_then(|category| category.color) {
                        draft.bg_color = color;
                    }
                    tid = Some(*waypoint_id);
                }
                if let Some(id) = tid { self.update_waypoint_preview(id); }
            }
            Message::DraftWpAzimuthChanged(value) => {
                let mut tid = None;
                if let Some(Modal::WaypointProps { waypoint_id, draft, .. }) = &mut self.modal {
                    let value = value.trim();
                    if value.is_empty() {
                        draft.azimuth = None;
                        tid = Some(*waypoint_id);
                    } else if let Some(azimuth) = value.parse::<u16>().ok().filter(|v| *v <= 359) {
                        draft.azimuth = Some(azimuth);
                        tid = Some(*waypoint_id);
                    }
                    // Недопустимый ввод отклоняем, не теряя прежнее значение.
                }
                if let Some(id) = tid { self.update_waypoint_preview(id); }
            }

            Message::DraftWpBgColorChanged(c) => {
                let mut tid = None;
                if let Some(Modal::WaypointProps { waypoint_id, draft, .. }) = &mut self.modal {
                    draft.bg_color = c;
                    tid = Some(*waypoint_id);
                }
                self.show_color_picker = None;   // ← добавить, если нет
                if let Some(id) = tid { self.update_waypoint_preview(id); }
            }
            
            Message::DraftWpTextColorChanged(c) => {
                let mut tid = None;
                if let Some(Modal::WaypointProps { waypoint_id, draft, .. }) = &mut self.modal {
                    draft.text_color = c;    // ← вот здесь читается поле
                    tid = Some(*waypoint_id);
                }
                self.show_color_picker = None;
                if let Some(id) = tid { self.update_waypoint_preview(id); }
            }
            Message::DraftWpCoordsChanged(s) => {
                let mut tid = None;
                if let Some(Modal::WaypointProps { waypoint_id, draft, coord_input, .. }) = &mut self.modal {
                    *coord_input = s.clone();
                    if let Some((lat, lon)) = parse_coords(&s, self.grid.as_ref(), self.declination) {
                        if lat.abs() <= 90.0 && lon.abs() <= 180.0 {
                            if draft.lat != lat || draft.lon != lon {
                                // A moved waypoint must use its new geographic time zone.
                                draft.timezone_id = None;
                                draft.utc_offset_minutes = None;
                            }
                            draft.lat = lat;
                            draft.lon = lon;
                            draft.ele = None;
                            tid = Some(*waypoint_id);
                        }
                    }
                }
                if let Some(id) = tid { self.update_waypoint_preview(id); }
            }
            _ => {}
        }
    }
    // =========================================================================
    // 7. Сохранение файлов
    // =========================================================================
    fn update_save(&mut self, m: Message) -> Task<Message> {
        if self.sync_edit_is_blocked(&m) {
            self.status = "FoxySync: данные от ОК доступны только для просмотра".into();
            return Task::none();
        }

        match m {
            Message::SaveTracksPlt => {
                let name = self.tracks.iter()
                    .find(|t| self.selection.tracks.contains(&t.id))
                    .map(|t| if t.props.description.is_empty() { t.name.clone() } else { t.props.description.clone() })
                    .unwrap_or_else(|| "track".to_string());

            let dialog = self.save_dialog_with_dir(
                &format!("{}.plt", name),
                crate::t!("msg_0421"),
                &["plt"],
            );
                return Task::perform(async move { dialog.save_file().await.map(|h| h.path().to_path_buf()) }, Message::SaveTracksPltPicked);
            }
            
            Message::SaveTracksPltPicked(Some(path)) => {
                let sel_tracks: Vec<_> = self.tracks.iter()
                    .filter(|t| self.selection.tracks.contains(&t.id))
                    .map(|t| t.as_ref()).collect();
                let sel_wps: Vec<_> = self.waypoints.iter()
                    .filter(|w| self.selection.waypoints.contains(&w.id))
                    .map(|w| w.as_ref()).collect();
                if let Err(e) = io::save_any(&sel_tracks, &sel_wps, &path) {
                    self.status = crate::tf!("msg_0389", error = e);
                } else {
                    self.status = crate::tf!("msg_0390", path = path.display());
                    // remember_save_dir НЕ вызывать
                }
            }
            
            Message::SaveTracksPltPicked(None) => {}
            
            Message::SaveTracksGpx => {
                let name = self.tracks.iter()
                    .find(|t| self.selection.tracks.contains(&t.id))
                    .map(|t| if t.props.description.is_empty() { t.name.clone() } else { t.props.description.clone() })
                    .unwrap_or_else(|| "tracks".to_string());
    
                let mut dialog = rfd::AsyncFileDialog::new()
                    .set_file_name(format!("{}.gpx", name))
                    .add_filter("GPX", &["gpx"]);
                
                if let Some(kit) = &self.last_kit {
                    let dir = kit.join("10-Tracks");
                    if dir.is_dir() { dialog = dialog.set_directory(&dir); } else { dialog = dialog.set_directory(kit); }
                }
                return Task::perform(async move { dialog.save_file().await.map(|h| h.path().to_path_buf()) }, Message::SaveTracksGpxPicked);
            }
            Message::SaveTracksGpxPicked(Some(path)) => {
                let sel_tracks: Vec<_> = self.tracks.iter().filter(|t| self.selection.tracks.contains(&t.id)).map(|t| t.as_ref()) .collect();
                let sel_wps: Vec<_> = self.waypoints.iter().filter(|w| self.selection.waypoints.contains(&w.id)).map(|w| w.as_ref()).collect();
                if let Err(e) = io::save_any(&sel_tracks, &sel_wps, &path) {
                    self.status = crate::tf!("msg_0389", error = e);
                } else {
                    self.status = crate::tf!("msg_0390", path = path.display());
                }
            }
            Message::SaveTracksGpxPicked(None) => {}
            
            Message::SaveTracksMs => {
                let name = self.tracks.iter()
                    .find(|t| self.selection.tracks.contains(&t.id))
                    .map(|t| if t.props.description.is_empty() { t.name.clone() } else { t.props.description.clone() })
                    .unwrap_or_else(|| "tracks".to_string());

                let dialog = self.save_dialog_with_dir(
                    &format!("{}.ms", name),
                    "Guru Maps",
                    &["ms"],
                );
                return Task::perform(
                    async move { dialog.save_file().await.map(|h| h.path().to_path_buf()) },
                    Message::SaveTracksMsPicked,
                );
            }
            
            Message::SaveTracksMsPicked(Some(path)) => {
                let sel_tracks: Vec<_> = self.tracks.iter().filter(|t| self.selection.tracks.contains(&t.id)).map(|t| t.as_ref()).collect();
                let sel_wps: Vec<_> = self.waypoints.iter().filter(|w| self.selection.waypoints.contains(&w.id)).map(|w| w.as_ref()).collect();
                if let Err(e) = io::save_any(&sel_tracks, &sel_wps, &path) {
                    self.status = crate::tf!("msg_0389", error = e);
                } else {
                    self.status = crate::tf!("msg_0390", path = path.display());
                }
            }
            Message::SaveTracksMsPicked(None) => {}
            
            Message::SaveTracksKml => {
                let name = self.tracks.iter()
                    .find(|t| self.selection.tracks.contains(&t.id))
                    .map(|t| if t.props.description.is_empty() { t.name.clone() } else { t.props.description.clone() })
                    .unwrap_or_else(|| "tracks".to_string());

                let dialog = self.save_dialog_with_dir(
                    &format!("{}.kml", name),
                    "KML",
                    &["kml"],
                );
                return Task::perform(
                    async move { dialog.save_file().await.map(|h| h.path().to_path_buf()) },
                    Message::SaveTracksKmlPicked,
                );
            }
            Message::SaveTracksKmlPicked(Some(path)) => {
                let sel_tracks: Vec<_> = self.tracks.iter()
                    .filter(|t| self.selection.tracks.contains(&t.id))
                    .map(|t| t.as_ref()).collect();
                let sel_wps: Vec<_> = self.waypoints.iter()
                    .filter(|w| self.selection.waypoints.contains(&w.id))
                    .map(|w| w.as_ref()).collect();
                if let Err(e) = io::save_any(&sel_tracks, &sel_wps, &path) {
                    self.status = crate::tf!("msg_0389", error = e);
                } else {
                    self.status = crate::tf!("msg_0390", path = path.display());
                }
            }
            Message::SaveTracksKmlPicked(None) => {}
            
            Message::SaveTracksFit => {
                let name = self.tracks.iter()
                    .find(|t| self.selection.tracks.contains(&t.id))
                    .map(|t| if t.props.description.is_empty() { t.name.clone() } else { t.props.description.clone() })
                    .unwrap_or_else(|| "Locations".to_owned());
                let dialog = self.save_dialog_with_dir(
                    &format!("{}.fit", name), "Garmin FIT", &["fit"]);
                return Task::perform(
                    async move { dialog.save_file().await.map(|h| h.path().to_path_buf()) },
                    Message::SaveTracksFitPicked,
                );
            }
            Message::SaveTracksFitPicked(Some(path)) => {
                let tracks: Vec<_> = self.tracks.iter()
                    .filter(|t| self.selection.tracks.contains(&t.id)).map(|t| t.as_ref()).collect();
                let waypoints: Vec<_> = self.waypoints.iter()
                    .filter(|w| self.selection.waypoints.contains(&w.id)).map(|w| w.as_ref()).collect();
                if let Err(e) = io::save_fit(&tracks, &waypoints, &path) {
                    self.status = crate::tf!("msg_0389", error = e);
                } else {
                    self.status = crate::tf!("msg_0390", path = path.display());
                }
            }
            Message::SaveTracksFitPicked(None) => {}

            Message::SaveWaypointsWptNew => {
                let date_str = date_offset(0).replace("-", "");
                let default_name = format!("Waypoints_{}.wpt", date_str);

                let mut dialog = rfd::AsyncFileDialog::new()
                    .set_file_name(&default_name)
                    .add_filter(crate::t!("msg_0422"), &["wpt"]);
                if let Some(kit) = &self.last_kit {
                    let dir = kit.join("10-Tracks");
                    if dir.is_dir() { dialog = dialog.set_directory(&dir); } else { dialog = dialog.set_directory(kit); }
                }
                return Task::perform(
                    async move { dialog.save_file().await.map(|h| h.path().to_path_buf()) },
                    Message::SaveWaypointsWptNewPicked,
                );
            }
            
            Message::SaveWaypointsWptNewPicked(Some(path)) => {
                let sel_wps: Vec<_> = self.waypoints.iter()
                    .filter(|w| self.selection.waypoints.contains(&w.id))
                    .map(|w| w.as_ref())
                    .collect();
            
                if let Err(e) = io::save_any(&[], &sel_wps, &path) {
                    self.status = crate::tf!("msg_0389", error = e);
                } else {
                    self.status = crate::tf!("msg_0390", path = path.display());
                }
            }            

            Message::SaveWaypointsWptAppend => {
                let mut dialog = rfd::AsyncFileDialog::new()
                    .add_filter(crate::t!("msg_0422"), &["wpt"]);
                if let Some(kit) = &self.last_kit {
                    let dir = kit.join("10-Tracks");
                    if dir.is_dir() { dialog = dialog.set_directory(&dir); } else { dialog = dialog.set_directory(kit); }
                }
                return Task::perform(
                    async move { dialog.pick_file().await.map(|h| h.path().to_path_buf()) },
                    Message::SaveWaypointsWptAppendPicked,
                );
            }


            Message::SaveWaypointsWptAppendPicked(Some(path)) => {
                let selected: Vec<_> = self.waypoints.iter()
                    .filter(|w| self.selection.waypoints.contains(&w.id))
                    .map(|w| w.as_ref())
                    .collect();
                match crate::wpt_import::append_to_wpt_file(&path, &selected, self.next_id) {
                    Ok(stats) => {
                        self.status = crate::tf!("msg_0647",
                            added = stats.added,
                            replaced = stats.replaced,
                            skipped = stats.skipped,
                            path = path.display());
                    }
                    Err(e) => self.status = crate::tf!("msg_0389", error = e),
                }
            }
            Message::SaveWaypointsWptAppendPicked(None) => {}

            Message::SaveTrackProps => {
                if let Some(Modal::TrackProps { draft, .. }) = &self.modal {
                    let default_name = format!("{}.plt", draft.description);
                    let mut dialog = rfd::AsyncFileDialog::new()
                        .set_file_name(&default_name)
                        .add_filter(crate::t!("msg_0421"), &["plt"])
                        .add_filter("GPX", &["gpx"])
                        .add_filter("Guru Maps (MS)", &["ms"])
                        .add_filter("KML", &["kml"])
                        .add_filter("Garmin FIT", &["fit"]);

                    if let Some(kit) = &self.last_kit {
                        let tracks_dir = kit.join("10-Tracks");
                        if tracks_dir.is_dir() {
                            dialog = dialog.set_directory(&tracks_dir);
                        } else if kit.is_dir() {
                            dialog = dialog.set_directory(kit);
                        }
                    }

                    return Task::perform(
                        async move { dialog.save_file().await.map(|h| h.path().to_path_buf()) },
                        Message::SaveTrackPropsPicked,
                    );
                }
            }
            
            Message::SaveTrackPropsPicked(Some(path)) => {
                self.modal_drag_offset = Point::ORIGIN;
                let track_id = if let Some(Modal::TrackProps { track_id, .. }) = &self.modal {
                    *track_id
                } else {
                    return Task::none();
                };

                let save_result = if let Some(t) = self.tracks.iter().find(|t| t.id == track_id) {
                    io::save_track_from_properties(t, &path)
                } else {
                    Err(t!("msg_0064").to_string())
                };

                match save_result {
                    Err(e) => {
                        self.status = crate::tf!("msg_0388", error = e);
                    }
                    Ok(_) => {
                        self.status = crate::tf!("msg_0390", path = path.display());
                        // remember_save_dir НЕ вызывать
                        if let Some(t_mut) = self.tracks.iter_mut().find(|t| t.id == track_id) {
                            let t_m = Arc::make_mut(t_mut);
                            if t_m.area.is_none() {
                                t_m.source = domain::FileSource::File {
                                    path: path.clone(),
                                    read_only: false
                                };
                            }
                            t_m.name = t_m.props.description.clone();
                        }
                        self.commit_track_properties_undo(t!("msg_0065"));
                        self.modal = None;
                        self.track_backup = None;
                    }
                }
            }
            
            Message::SaveTrackPropsPicked(None) => {}
            _ => {}
        }
        Task::none()
    }

    // =========================================================================
    // 8. Системные операции
    // =========================================================================
    /// Record only a real change; an all-duplicate WPT import with Skip has no Undo step.
    fn apply_wpt_import_batch(&mut self, mut batch: Batch, resolution: Resolution) {
        if !batch.would_change(&self.waypoints, resolution) {
            self.status = crate::tf!("msg_0646", added = 0, replaced = 0, skipped = batch.wpt_point_count());
            return;
        }
        batch.assign_ids(self.next_id);
        self.push_undo(t!("msg_0637"));
        let stats = batch.apply(&mut self.tracks, &mut self.waypoints, &mut self.next_id, resolution);
        self.prune_selection_after_history_restore();
        self.tracks_cache.clear();
        self.status = crate::tf!("msg_0646", added = stats.added, replaced = stats.replaced, skipped = stats.skipped);
    }

    fn start_geodata_import(&mut self, paths: Vec<PathBuf>, ftp_result: Option<Box<Modal>>) -> Task<Message> {
        if let Some(parent) = paths.first().and_then(|p| p.parent()) {
            self.last_open_dir = Some(parent.to_path_buf());
        }
        if paths.is_empty() {
            self.modal = ftp_result.map(|result| *result);
            return Task::none();
        }
        let job = crate::geodata_import::Job::new(paths.len());
        self.modal = Some(Modal::GeodataImport { job: job.clone(), ftp_result });
        self.begin_geodata_import(job, paths)
    }

    fn begin_geodata_import(&mut self, job: crate::geodata_import::Job, paths: Vec<PathBuf>) -> Task<Message> {
        if !matches!(&self.modal, Some(Modal::GeodataImport { job: active, .. }) if active.same(&job)) {
            return Task::none();
        }
        if !job.start() {
            if job.snapshot().cancelled {
                return Task::done(Message::GeodataImportFinished(job, Ok(None), Duration::ZERO));
            }
            return Task::none();
        }
        let worker = job.clone();
        let grid = self.grid.clone();
        if self.perf.is_some() { eprintln!("[perf] geodata: starting background read ({} files)", paths.len()); }
        let progress_job = job.clone();
        let read = Task::perform(async move {
            let started = Instant::now();
            let result = tokio::task::spawn_blocking(move || {
                crate::geodata_import::parse(paths, grid.as_ref(), &worker).map(Arc::new)
            }).await.map_err(|error| error.to_string());
            (result, started.elapsed())
        }, move |(result, elapsed)| Message::GeodataImportFinished(job.clone(), result, elapsed));
        // Start reading immediately. Only the progress display is delayed.
        let show_progress = Task::perform(async {
            tokio::time::sleep(Duration::from_millis(250)).await;
        }, move |_| Message::GeodataImportShowProgress(progress_job.clone()));
        Task::batch([read, show_progress])
    }

    fn finish_geodata_import(&mut self, parsed: crate::geodata_import::Parsed, ftp_result: Option<Box<Modal>>) {
        if let Some(notice) = parsed.notice { self.status = notice; }
        let batch = parsed.batch;
        if batch.files.is_empty() {
            self.modal = ftp_result.map(|result| *result);
        } else {
            let conflicts = batch.find_conflicts(&self.waypoints);
            if conflicts.total > 0 {
                self.modal = Some(Modal::WptImportConflicts { batch, conflicts, ftp_result });
            } else {
                self.apply_wpt_import_batch(batch, Resolution::LoadAll);
                self.modal = ftp_result.map(|result| *result);
            }
        }
        if let Some(error) = parsed.last_error {
            self.status = format!("{} | {}", self.status,
                crate::tf!("geodata_import_errors", count = parsed.failed, error = error));
        }
    }

    fn garmin_index_tick(&mut self) -> Task<Message> {
        let Some((generation, request, cancel)) = self.garmin.search.begin() else { return Task::none(); };
        Task::perform(async move {
            tokio::task::spawn_blocking(move || crate::garmin_search::prepare(request, &cancel))
                .await.unwrap_or_else(|e| Err(e.to_string()))
        }, move |result| Message::GarminIndexFinished(generation, result))
    }

    fn garmin_tick(&mut self) -> Task<Message> {
        if self.garmin.busy { return Task::none(); }
        if let Some(path)=self.garmin.pending.take() {
            let cancel=self.garmin.begin_cpu_job();
            let generation=self.garmin.generation;
            return Task::perform(async move {
                tokio::task::spawn_blocking(move || crate::garmin_map::Map::open(path,&cancel))
                    .await.unwrap_or_else(|e|Err(e.to_string()))
            }, move |result| Message::GarminOpened(generation,result));
        }
        if !self.garmin.active {return Task::none();}
        let Some(map)=self.garmin.map.clone() else {return Task::none();};
        let Some(view)=crate::garmin_map::Viewport::new(self.cx,self.cy,self.scale,self.last_bounds.get()) else {return Task::none();};
        if !self.garmin.next_view(view) {return Task::none();}
        let cancel=self.garmin.begin_cpu_job();
        let generation=self.garmin.generation;
        Task::perform(async move {
            tokio::task::spawn_blocking(move || crate::garmin_map::render(map,view,&cancel))
                .await.unwrap_or_else(|e|Err(e.to_string()))
        },move |result| Message::GarminRendered(generation,result))
    }

    fn garmin_refresh_view(&mut self) {
        self.canvas_cache.clear(); self.osm_canvas_cache.clear();
        self.grid_cache.clear(); self.wiki_cache.clear(); self.tracks_cache.clear();
        self.maybe_update_declination(true);
        self.refresh_status();
    }

    fn update_system(&mut self, m: Message) -> Task<Message> {
        match m {
            Message::GarminSelect => {
                if self.modal.is_some() || self.track_inspection.is_some() || self.session_alert.is_some() {return Task::none();}
                if !self.garmin.active && self.garmin.map.is_some() {
                    self.garmin.activate();
                    self.garmin_refresh_view();
                    return self.request_osm_tiles();
                }
            }
            Message::GarminOpened(generation,result) => {
                let Some(select)=self.garmin.finish_open(generation) else {
                    if let Some(perf)=&self.perf {perf.record_garmin_job(GarminJob::Open,GarminOutcome::Discarded);}
                    return Task::none();
                };
                if let Some(perf)=&self.perf {
                    perf.record_garmin_job(GarminJob::Open,if result.is_ok() {GarminOutcome::Ready} else {GarminOutcome::Error});
                }
                match result {
                    Ok(map) => {
                        self.garmin.search.request(map.path.clone(), map.index_options());
                        self.garmin.map=Some(map);
                        // The startup location or restored session view belongs to
                        // the user, not to the regional map's bounding rectangle.
                        if select { self.garmin.activate(); self.garmin_refresh_view(); }
                        self.status=t!("garmin_loaded").into();
                        return Task::batch([self.request_osm_tiles(), self.garmin_index_tick()]);
                    }
                    Err(error) => {
                        self.garmin.error=Some(error.clone());
                        self.status=format!("IMG: {error}");
                    }
                }
            }
            Message::GarminRendered(generation,result) => {
                if !self.garmin.finish_render(generation) {
                    if let Some(perf)=&self.perf {perf.record_garmin_job(GarminJob::Render,GarminOutcome::Discarded);}
                    return Task::none();
                }
                if let Some(perf)=&self.perf {
                    perf.record_garmin_job(GarminJob::Render,match &result {
                        Ok(Some(_))=>GarminOutcome::Ready,
                        Ok(None)=>GarminOutcome::Empty,
                        Err(_)=>GarminOutcome::Error,
                    });
                }
                match result {
                    Ok(Some(frame)) => {
                        if let Some(perf)=&self.perf {perf.record_garmin_frame(&frame);}
                        let handle=self.garmin.begin_upload(frame);
                        return iced::widget::image::allocate(handle).map(move |result|
                            Message::GarminAllocated(generation,result.map_err(|e|format!("Image allocation failed: {e:?}"))));
                    }
                    Ok(None) => {
                        self.garmin.clear_frames();self.garmin.error=None;self.canvas_cache.clear();
                    }
                    Err(error) => {self.garmin.error=Some(error.clone());self.status=format!("IMG: {error}");}
                }
            }
            Message::GarminAllocated(generation,result) => {
                // The old allocation is still pinned while the new image is uploaded.
                let Some(frame)=self.garmin.finish_upload(generation) else {
                    if let Some(perf)=&self.perf {perf.record_garmin_job(GarminJob::Upload,GarminOutcome::Discarded);}
                    return Task::none();
                };
                if let Some(perf)=&self.perf {
                    perf.record_garmin_job(GarminJob::Upload,if result.is_ok() {GarminOutcome::Ready} else {GarminOutcome::Error});
                }
                match result {
                    Ok(allocation) => {
                        self.garmin.install_frame(frame.pin(allocation));
                        self.garmin.error=None;self.canvas_cache.clear();
                    }
                    Err(error) => {self.garmin.error=Some(error.clone());self.status=format!("IMG: {error}");}
                }
            }
            Message::StatusNoticeTick => {
                if self.status_notice.as_ref()
                    .is_some_and(|(_, deadline)| Instant::now() >= *deadline) {
                    self.status_notice = None;
                    // Remove the notice even when the mouse is stationary.
                    self.status = self.cursor_status.clone();
                }
            }
            Message::ExternalPathDropped(path) => {
                // Do not replace map layers while an unrelated editor is open.
                if self.modal.is_some() || self.track_inspection.is_some() {
                    return Task::none();
                }
                if path.is_dir() {
                    if crate::looks_like_map_kit(&path) {
                        return self.update_system(Message::KitPicked(Some(path)));
                    }
                    self.status = crate::tf!("msg_0611", path = path.display());
                } else if path.extension().and_then(|ext| ext.to_str())
                    .is_some_and(|ext| ext.eq_ignore_ascii_case("img")) {
                    self.status = t!("garmin_use_settings").into();
                } else if path.extension().and_then(|ext| ext.to_str())
                    .is_some_and(|ext| ext.eq_ignore_ascii_case("map")) {
                    if let Some(parent) = path.parent() {
                        return self.update_system(Message::KitPicked(Some(parent.to_path_buf())));
                    }
                } else if path.extension().and_then(|ext| ext.to_str())
                    .is_some_and(|ext| matches!(ext.to_ascii_lowercase().as_str(),
                        "gpx" | "plt" | "wpt" | "ms" | "kml" | "klm" | "fit" | "trk")) {
                    if let Some(parent) = path.parent() { self.last_open_dir = Some(parent.to_path_buf()); }
                    let job = crate::geodata_import::Job::new(1);
                    if let Some(parsed) = crate::geodata_import::parse(vec![path], self.grid.as_ref(), &job) {
                        self.finish_geodata_import(parsed, None);
                    }
                    return Task::none();
                } else {
                    self.status = crate::tf!("msg_0402", path = path.display());
                }
            }
            Message::OpenKitDownload => {
                if self.modal.is_none() {
                    self.modal = Some(Modal::KitDownload {
                        input: String::new(), stage: crate::kit_download::Stage::Input, error: None,
                        progress: crate::kit_download::Progress::default(),
                        ftp_progress: crate::kit_download::Progress::default(),
                        ftp_profile: if self.ftp_enabled { crate::foxyupload::load_profile().ok().flatten() } else { None },
                        check_ftp: false, ftp_offer: None, ftp_read_job: None,
                    });
                }
            }
            Message::CloseKitDownload => {
                use crate::kit_download::Stage;
                if let Some(Modal::KitDownload { stage, progress, ftp_progress, .. }) = &self.modal {
                    match stage {
                        Stage::Downloading => { progress.cancel(); ftp_progress.cancel(); }
                        Stage::FtpFetching => ftp_progress.cancel(),
                        Stage::Input | Stage::FtpOffer => self.modal = None,
                        _ => {}
                    }
                }
            }
            Message::KitDownloadCopyFtpLog => {
                if let Some(Modal::KitDownload { ftp_read_job: Some(job), .. }) = &self.modal {
                    return iced::clipboard::write(job.snapshot().log.into_iter().rev().collect::<Vec<_>>().join("\n"));
                }
            }
            Message::KitDownloadCheckFtp(value) => {
                if let Some(Modal::KitDownload { stage: crate::kit_download::Stage::Input, ftp_profile, check_ftp, .. }) = &mut self.modal {
                    *check_ftp = value && self.ftp_enabled && ftp_profile.is_some();
                }
            }
            Message::KitDownloadInput(value) => {
                if let Some(Modal::KitDownload { input, stage: crate::kit_download::Stage::Input, error, .. }) = &mut self.modal {
                    *input = value;
                    *error = None;
                }
            }
            Message::KitDownloadStart => {
                use crate::kit_download::Stage;
                if let Some(Modal::KitDownload { input, stage, error, progress, ftp_read_job, .. }) = &mut self.modal {
                    if *stage != Stage::Input || input.trim().is_empty() { return Task::none(); }
                    *stage = Stage::Checking;
                    *error = None;
                    *progress = crate::kit_download::Progress::default();
                    *ftp_read_job = None;
                    let input = input.clone();
                    return Task::perform(crate::kit_download::check(input), Message::KitDownloadChecked);
                }
            }
            Message::KitDownloadChecked(result) => {
                use crate::kit_download::Stage;
                if let Some(Modal::KitDownload { stage, error, .. }) = &mut self.modal {
                    if *stage != Stage::Checking { return Task::none(); }
                    match result {
                        Ok(plan) => {
                            *stage = Stage::Choosing;
                            let directory = self.last_kit.as_deref().and_then(Path::parent).map(Path::to_path_buf);
                            return Task::perform(async move {
                                let mut dialog = rfd::AsyncFileDialog::new().set_title(t!("kit_download_choose"));
                                if let Some(dir) = directory { dialog = dialog.set_directory(dir); }
                                dialog.pick_folder().await.map(|h| h.path().to_path_buf())
                            }, move |folder| Message::KitDownloadFolderPicked(plan.clone(), folder));
                        }
                        Err(e) => { *stage = Stage::Input; *error = Some(e.message()); }
                    }
                }
            }
            Message::KitDownloadFolderPicked(plan, folder) => {
                use crate::kit_download::Stage;
                if let Some(Modal::KitDownload { stage, progress, ftp_progress, ftp_profile, check_ftp, .. }) = &mut self.modal {
                    if *stage != Stage::Choosing { return Task::none(); }
                    if let Some(parent) = folder {
                        *stage = Stage::Downloading;
                        *progress = crate::kit_download::Progress::default();
                        *ftp_progress = crate::kit_download::Progress::default();
                        let profile = if *check_ftp && self.ftp_enabled { ftp_profile.clone() } else { None };
                        return Task::perform(crate::kit_download::download_with_ftp(plan, parent, progress.clone(),
                            profile, ftp_progress.clone()), Message::KitDownloadFinished);
                    }
                    *stage = Stage::Input;
                }
            }
            // The view reads the latest shared snapshot. No map/cache updates.
            Message::KitDownloadProgressTick => return Task::none(),
            Message::KitDownloadFinished(result) => {
                use crate::kit_download::{Stage, FtpOffer};
                if !matches!(&self.modal, Some(Modal::KitDownload { stage: Stage::Downloading, .. })) {
                    return Task::none();
                }
                match result {
                    Ok(outcome) => {
                        let Some(Modal::KitDownload { input, progress, ftp_progress, ftp_profile, check_ftp, .. }) = self.modal.take() else { return Task::none(); };
                        let path = outcome.path;
                        // Same path as Maps: kit, grid, map layers, last kit,
                        // FTP and sync lifecycle. Compare against the actual loaded grid.
                        let task = self.update_system(Message::KitPicked(Some(path.clone())));
                        if self.last_kit.as_deref() == Some(path.as_path()) && !progress.snapshot().cancelled {
                            if let Some(result) = outcome.ftp {
                                let result = if self.ftp_enabled { result } else { Err(t!("kit_ftp_setup").into()) };
                                let offer = FtpOffer::new(path, result, self.grid.as_ref());
                                self.modal = Some(Modal::KitDownload { input, stage: Stage::FtpOffer,
                                    error: None, progress, ftp_progress, ftp_profile, check_ftp, ftp_offer: Some(offer), ftp_read_job: None });
                            }
                        }
                        return task;
                    }
                    Err(e) => {
                        if let Some(Modal::KitDownload { stage, error, .. }) = &mut self.modal {
                            *stage = Stage::Input;
                            *error = Some(e.message());
                        }
                    }
                }
            }
            Message::KitDownloadAcceptFtp => {
                use crate::kit_download::Stage;
                if let Some(Modal::KitDownload { stage, ftp_offer: Some(offer), ftp_profile: Some(profile), ftp_progress,
                    ftp_read_job, .. }) = &mut self.modal {
                    if *stage != Stage::FtpOffer || !self.ftp_enabled || self.last_kit.as_ref() != Some(&offer.kit) { return Task::none(); }
                    if let Some(manifest) = offer.manifest.as_ref() {
                        use crate::foxyupload::GridMatch;
                        if manifest.compare_grid(self.grid.as_ref()) == GridMatch::Different { return Task::none(); }
                        if manifest.counts() == (0, 0) { return Task::none(); }
                        *stage = Stage::FtpFetching;
                        *ftp_progress = crate::kit_download::Progress::default();
                        let job = crate::foxyupload::Job::new(0);
                        let worker = crate::foxyupload::fetch_kit(profile.clone(), manifest.clone(), offer.kit.clone(), job.clone());
                        *ftp_read_job = Some(job);
                        let progress = ftp_progress.clone();
                        return Task::perform(async move { worker.wait(&progress).await }, Message::KitDownloadFtpFinished);
                    }
                }
            }
            Message::KitDownloadFtpFinished(result) => {
                use crate::kit_download::Stage;
                let Some(Modal::KitDownload { stage, ftp_offer: Some(offer), .. }) = &mut self.modal else { return Task::none(); };
                if *stage != Stage::FtpFetching { return Task::none(); }
                *stage = Stage::FtpOffer;
                offer.manifest = None;
                match result {
                    Ok(paths) if self.ftp_enabled && self.last_kit.as_ref() == Some(&offer.kit) => {
                        offer.message = crate::tf!("kit_ftp_saved", count = paths.len());
                        // Keep the FTP result available after the ordinary import,
                        // including its optional waypoint-conflict dialog.
                        let ftp_result = self.modal.take().map(Box::new);
                        return self.start_geodata_import(paths, ftp_result);
                    }
                    result => {
                        offer.message = match result {
                            Ok(_) => t!("kit_ftp_import_skipped").into(),
                            Err(error) => crate::tf!("kit_ftp_error", error = error),
                        };
                    }
                }
            }
            Message::PickKit => {
                return Task::perform(
                    async {
                        rfd::AsyncFileDialog::new()
                            .pick_folder()
                            .await
                            .map(|h| h.path().to_path_buf())
                    },
                    Message::KitPicked,
                );
            }
            Message::KitPicked(Some(path)) => {
                if matches!(&self.modal, Some(Modal::GeodataImport { .. })) { return Task::none(); }
                if self.apply_kit(load_kit(&path)) {
                    // Pending parses may have captured the previous grid.
                    self.sync_import_jobs.invalidate();
                    if self.last_kit.as_deref() != Some(path.as_path()) {
                        // A new kit gets a new default remote folder; the first
                        // confirmed upload may replace it with the user's choice.
                        self.ftp_remote_folder.clear();
                        self.drop_service.set_directory(PathBuf::new());
                    }
                    self.last_kit = Some(path.clone());
                    session::save_last_kit(&path);
                    // A mapless kit uses the regular online basemap.
                    if self.layers.is_empty() { return self.request_osm_tiles(); }
                }
            }
            Message::KitPicked(None) => {}
            
            Message::PickTrack => {
                // The Geodata dialog starts in the loaded kit's 10-Tracks folder.
                // Without a kit, keep the existing last-opened-directory behavior.
                let dir = self.last_kit.as_ref()
                    .filter(|kit| kit.is_dir())
                    .map(|kit| {
                        let tracks_dir = kit.join("10-Tracks");
                        if tracks_dir.is_dir() {
                            tracks_dir
                        } else {
                            kit.to_path_buf()
                        }
                    })
                    .or_else(|| self.last_open_dir.clone());
                return Task::perform(
                    async move {
                        let mut dialog = rfd::AsyncFileDialog::new()
                            .add_filter("Track/Points", &["gpx", "plt", "ms", "wpt", "kml", "klm", "fit", "trk"]);
                        if let Some(d) = dir {
                            dialog = dialog.set_directory(&d);
                        }
                        dialog.pick_files().await
                    },
                    |files| Message::TracksPicked(
                        files.map(|fs| fs.into_iter().map(|f| f.path().to_path_buf()).collect())
                    ),
                );
            }
            Message::TracksPicked(Some(paths)) => {
                if self.modal.is_none() {
                    if self.perf.is_some() { eprintln!("[perf] geodata: native picker returned {} files", paths.len()); }
                    return self.start_geodata_import(paths, None);
                }
            }
            Message::TracksPicked(None) => {}
            Message::CancelGeodataImport => {
                if let Some(Modal::GeodataImport { job, .. }) = &self.modal { job.cancel(); }
            }
            Message::GeodataImportFinished(finished, result, elapsed) => {
                // Ignore completions from a superseded modal/job.
                if !matches!(&self.modal, Some(Modal::GeodataImport { job, .. }) if job.same(&finished)) {
                    return Task::none();
                }
                let Some(Modal::GeodataImport { job, ftp_result }) = self.modal.take() else { return Task::none(); };
                if let Some(perf) = &self.perf {
                    if job.snapshot().started { perf.import_read.record(elapsed); }
                    eprintln!("[perf] geodata: background read completed in {:.2} ms", elapsed.as_secs_f64() * 1000.0);
                }
                if job.snapshot().cancelled || matches!(&result, Ok(None)) {
                    self.status = t!("geodata_import_cancelled").into();
                    self.modal = ftp_result.map(|result| *result);
                } else if ftp_result.is_some() && !self.ftp_enabled {
                    self.status = t!("kit_ftp_import_skipped").into();
                    self.modal = ftp_result.map(|result| *result);
                } else {
                    match result {
                        Ok(Some(parsed)) => {
                            let started = Instant::now();
                            self.finish_geodata_import(
                                Arc::try_unwrap(parsed).unwrap_or_else(|shared| (*shared).clone()), ftp_result);
                            if let Some(perf) = &self.perf {
                                let elapsed = started.elapsed();
                                perf.import_apply.record(elapsed);
                                eprintln!("[perf] geodata: batch checked/applied in {:.2} ms", elapsed.as_secs_f64() * 1000.0);
                            }
                        }
                        Err(error) => {
                            self.status = crate::tf!("msg_0392", error = error);
                            self.modal = ftp_result.map(|result| *result);
                        }
                        Ok(None) => unreachable!("handled above"),
                    }
                }
            }
            Message::ResolveWptImport(resolution) => {
                if !matches!(self.modal.as_ref(), Some(Modal::WptImportConflicts { .. })) {
                    return Task::none();
                }
                if let Some(Modal::WptImportConflicts { batch, ftp_result, .. }) = self.modal.take() {
                    let started = Instant::now();
                    self.apply_wpt_import_batch(batch, resolution);
                    if let Some(perf) = &self.perf { perf.import_apply.record(started.elapsed()); }
                    self.modal = ftp_result.map(|result| *result);
                }
            }
            Message::CancelWptImport => {
                if matches!(self.modal.as_ref(), Some(Modal::WptImportConflicts { .. })) {
                    if let Some(Modal::WptImportConflicts { ftp_result, .. }) = self.modal.take() {
                        self.modal = ftp_result.map(|result| *result);
                    }
                    self.status = t!("msg_0249").to_owned();
                }
            }

            Message::ModifiersChanged(mods) => {
                self.modifiers = mods;
                self.capture_marquee_alt();
            }
            Message::WikimapiaTick => {
                let view = crate::wikimapia::viewport(self);
                let now = Instant::now();
                self.wikimapia.observe(view, crate::i18n::current_lang(), now);
                if let Some(Modal::WikimapiaInfo { id, ticket, status, .. }) = &mut self.modal {
                    if status.pending() {
                        match self.wikimapia.begin_details(*ticket, now) {
                            Ok(Some(key)) => {
                                let (id, ticket) = (*id, *ticket);
                                status.loading();
                                return Task::perform(crate::wikimapia::fetch_details(key, id, crate::i18n::current_lang()),
                                    move |result| Message::WikimapiaDetails(ticket, result));
                            }
                            Ok(None) => {}
                            Err(e) => status.error(e),
                        }
                    }
                }
                if !self.dragging && !self.middle_panning && self.modal.is_none() {
                    if let Some((generation,key,bbox,page,lang)) = self.wikimapia.begin(now) {
                        return Task::perform(crate::wikimapia::fetch(key,bbox,page,lang),
                            move |result| Message::WikimapiaPage(generation,result));
                    }
                }
            }
            Message::WikimapiaPage(generation,result) => {
                self.wikimapia.complete(generation,result,Instant::now());
            }
            Message::WikimapiaDetails(ticket, result) => {
                if self.wikimapia.complete_details(ticket, &result, Instant::now()) {
                    if let Some(Modal::WikimapiaInfo { id, ticket: current, status, .. }) = &mut self.modal {
                        if *current == ticket {
                            match result {
                                Ok(details) => {
                                    self.wikimapia.save_details(*id, crate::i18n::current_lang(), &details);
                                    *status = crate::wikimapia::DetailStatus::Ready(details);
                                }
                                Err(e) => status.error(e),
                            }
                        }
                    }
                }
            }
            Message::DemTick => {
                // The first deadline reads only local DEM data (300 ms).
                // Missing blocks may trigger HTTP only at the 1 s deadline.
                let current = self.current_dem_view();
                self.dem.sync(current);
                if let Some((generation, view, mode)) = self.dem.begin_if_ready(Instant::now()) {
                    let cancel = self.dem.cancellation(generation).expect("new DEM load has a cancellation channel");
                    return match mode {
                        crate::dem::LoadMode::CacheOnly => Task::perform(
                            async move { crate::dem::load_and_render_cached(view, cancel).await },
                            move |result| Message::DemRendered(generation, result),
                        ),
                        crate::dem::LoadMode::Network => {
                            let client = self.osm_client.clone();
                            Task::perform(
                                async move { crate::dem::load_and_render(view, client, cancel).await.map(Some) },
                                move |result| Message::DemRendered(generation, result),
                            )
                        }
                    };
                }
            }
            Message::DemRendered(generation, result) => {
                if let Some(error) = self.dem.complete(generation, result) {
                    self.status = crate::tf!("msg_0617", error = error);
                } else if self.dem.visible(self.current_dem_view()).is_some() {
                    // Update the stationary cursor when the DEM image becomes
                    // ready; no mouse movement or additional IO is needed.
                    self.refresh_status();
                }
            }
            Message::OsmRetryTick => {
                return self.request_osm_tiles();
            }
            Message::OsmTileLoaded(source, id, token, result) => {
                // A late response from an aborted task must not complete a
                // newer request for the same tile or a different basemap.
                if Some(source) != self.online_basemap()
                    || source != self.osm_cache.source
                    || !self.osm_cache.finish_request(id, token)
                {
                    return Task::none();
                }
                match result {
                    Ok(tile) => {
                        self.tile_fail_count.remove(&id);
                        self.osm_cache.insert_decoded(id, tile);
                    }
                    Err(e) if crate::osm::is_permanently_missing_tile_error(&e) => {
                        // HTTP 404/410: the tile genuinely does not exist.
                        self.tile_fail_count.remove(&id);
                        self.osm_cache.insert(id, None, 1);
                    }
                    Err(e) => {
                        // A temporary network failure never poisons memory
                        // with a permanent missing-tile marker.
                        let now = Instant::now();
                        let mut retry = crate::osm::TileRetry::after_failure(
                            self.tile_fail_count.get(&id), now);
                        if source == crate::BasemapSource::OpenTopoMap {
                            if let Some(deadline) = self.osm_cache.otm_pause.deadline(now) {
                                retry.defer_until(deadline);
                            }
                        }
                        if retry.attempts() <= 3 {
                            eprintln!("tile {:?} failed (try {}): {}", id, retry.attempts(), e);
                        }
                        self.tile_fail_count.insert(id, retry);
                    }
                }
                self.osm_canvas_cache.clear();
                // Schedule the next visible tile immediately. Previously the
                // queue stopped after the first four until a map gesture.
                return self.request_osm_tiles();
            }
            Message::RefreshSystemTheme => {
                // User-selected themes are pinned; OS notifications must not override them.
                let theme = theme_for(&self.ui_theme, self.current_theme);
                self.theme = theme;

                self.canvas_cache.clear();
                self.grid_cache.clear(); self.wiki_cache.clear();
                self.osm_canvas_cache.clear();
                self.tracks_cache.clear();
            }
            Message::None => {}
            _ => {}
        }
        Task::none()
    }
    
    // The map selection (0-based segment number) is the persistent source of truth.
    // TrackList stores a 1-based view of the same selected points for its UI.
    fn sync_tracklist_selection(&mut self) {
        let Some(Modal::TrackList(state)) = &mut self.modal else { return };
        state.refresh_selected_links();
        let id = state.track_id;
        // Do not remove selections belonging to other tracks.
        self.selection.points.retain(|(track_id, _, _)| *track_id != id);
        for &(sect, pt_idx) in &state.selected_points {
            if sect > 0 {
                self.selection.points.insert((id, sect - 1, pt_idx));
            }
        }
        self.finish_tracklist_selection();
    }

    fn finish_tracklist_selection(&mut self) {
        let Some(Modal::TrackList(state)) = &self.modal else { return };
        let id = state.track_id;
        let last = state.last_clicked;
        let newly_selected_track = !state.selected_points.is_empty()
            && self.selection.tracks.insert(id);
        if let Some((sect, pt_idx)) = last.filter(|(sect, _)| *sect > 0) {
            self.last_point_clicked = Some((id, sect - 1, pt_idx));
        } else if self.last_point_clicked.is_some_and(|(track_id, _, _)| track_id == id) {
            self.last_point_clicked = None;
        }
        if newly_selected_track {
            // The white track outline and marker eligibility can change.
            self.tracks_cache.clear();
        } else {
            self.tracks_cache.clear_point_selection();
        }
    }

    // Structural changes shift segment/point indices, so stale selections must go.
    fn clear_track_point_selection(&mut self, id: u64) {
        self.selection.points.retain(|(track_id, _, _)| *track_id != id);
        if self.last_point_clicked.is_some_and(|(track_id, _, _)| track_id == id) {
            self.last_point_clicked = None;
        }
    }

    fn update_track_list(&mut self, m: Message) -> Task<Message> {
        if self.area_edit_is_blocked(&m) {
            self.status = t!("area_blocked").into();
            return Task::none();
        }
        if self.sync_edit_is_blocked(&m) {
            self.status = "FoxySync: данные от ОК доступны только для просмотра".into();
            return Task::none();
        }

        match m {
            Message::OpenTrackList(id) => {
                if !matches!(self.modal, Some(Modal::TrackList(_))) {
                    self.modal_drag_offset = Point::ORIGIN;
                }
                if let Some(t) = self.tracks.iter().find(|t| t.id == id) {
                    let (old_y, viewport_height) = match &self.modal {
                        Some(Modal::TrackList(state)) if state.track_id == id =>
                            (state.scroll_y, state.viewport_height),
                        _ => (0.0, crate::TRACK_LIST_VIEW_HEIGHT),
                    };
                    let mut rows = Vec::with_capacity(t.segments.iter().map(|s| s.points.len()).sum());
                    let mut segment_offsets = Vec::with_capacity(t.segments.len() + 1);
                    let mut pid = 1;
                    
                    for (sect_idx, seg) in t.segments.iter().enumerate() {
                        segment_offsets.push(rows.len());
                        let mut prev_pt: Option<&domain::TrackPoint> = None;
                        for (pt_idx, pt) in seg.points.iter().enumerate() {
                            let mut dist_m = 0.0;
                            let mut kph = 0.0;
                            if let Some(prev) = prev_pt {
                                dist_m = domain::haversine_m(prev.lat, prev.lon, pt.lat, pt.lon);
                                if let (Some(t1), Some(t2)) = (prev.time, pt.time) {
                                    let dt = t2 - t1;
                                    if dt > 0.0 {
                                        kph = (dist_m / dt) * 3.6;
                                    }
                                }
                            }
                            rows.push(TrackRowData {
                                pid, sect: sect_idx + 1, pt_idx,
                                lat: pt.lat, lon: pt.lon, ele: pt.ele, time: pt.time,
                                dist_m, kph,
                                speed_m_s: pt.speed_m_s, hdop: pt.hdop,
                            });
                            pid += 1;
                            prev_pt = Some(pt);
                        }
                    }

                    segment_offsets.push(rows.len());
                    // Reuse map selections instead of starting with an empty list.
                    let selected_points: HashSet<(usize, usize)> = self.selection.points
                        .iter()
                        .filter_map(|&(track_id, seg_idx, pt_idx)| {
                            if track_id != id { return None; }
                            let sect = seg_idx.checked_add(1)?;
                            crate::track_list_row_index(&segment_offsets, sect, pt_idx)?;
                            Some((sect, pt_idx))
                        }).collect();
                    let first_selected = selected_points.iter().filter_map(|&(sect, point)| {
                        crate::track_list_row_index(&segment_offsets, sect, point)
                            .map(|index| (index, (sect, point)))
                    }).min_by_key(|&(index, _)| index);
                    let scroll_y = if let Some((index, _)) = first_selected {
                        crate::track_list_center_offset(rows.len(), index, viewport_height)
                    } else {
                        crate::track_list_clamp_offset(rows.len(), old_y, viewport_height)
                    };

                    let mut state = TrackListState {
                        track_id: id,
                        source_track: Arc::clone(t),
                        rows,
                        segment_offsets,
                        scroll_y,
                        viewport_height,
                        selected_points,
                        selected_links: 0,
                        selected_joins: 0,
                        last_clicked: first_selected.map(|(_, point)| point),
                    };
                    state.refresh_selected_links();
                    self.modal = Some(Modal::TrackList(state));
                    self.tracks_cache.clear();
                    // Set the virtual window before moving the native scrollbar.
                    // Always issue the operation, including when resetting to zero.
                    return iced::widget::operation::scroll_to(
                        crate::TRACK_LIST_SCROLL_ID,
                        iced::widget::operation::AbsoluteOffset { x: None, y: Some(scroll_y) },
                    );
                }
            }
            Message::CloseTrackList => {
                self.modal_drag_offset = Point::ORIGIN;
                self.modal = None;
                self.tracks_cache.clear();
            }
            Message::TrackListScrollTo { track_id, y } => {
                if let Some(Modal::TrackList(state)) = &mut self.modal {
                    if state.track_id == track_id {
                        let y = crate::track_list_clamp_offset(state.rows.len(), y, state.viewport_height);
                        state.scroll_y = y;
                        return iced::widget::operation::scroll_to(
                            crate::TRACK_LIST_SCROLL_ID,
                            iced::widget::operation::AbsoluteOffset { x: None, y: Some(y) },
                        );
                    }
                }
            }
            Message::TrackListScrolled { track_id, y, height } => {
                if let Some(Modal::TrackList(state)) = &mut self.modal {
                    if state.track_id == track_id && height.is_finite() && height > 0.0 {
                        state.viewport_height = height.min(crate::TRACK_LIST_VIEW_HEIGHT);
                        state.scroll_y = crate::track_list_clamp_offset(state.rows.len(), y, state.viewport_height);
                    }
                }
                // Scrolling only changes the virtual row window, not the map.
            }
            Message::SelectTrackPoint(sect, pt_idx) => {
                if let Some(Modal::TrackList(state)) = &mut self.modal {
                    let ctrl = self.modifiers.control() || self.modifiers.command();
                    let shift = self.modifiers.shift();
                    let clicked = (sect, pt_idx);
                    let Some(end) = state.row_index(sect, pt_idx) else { return Task::none(); };
                    let id = state.track_id;
                    let key = (id, sect - 1, pt_idx);

                    if shift {
                        if let Some(start) = state.last_clicked.and_then(|(s, p)| state.row_index(s, p)) {
                            for i in start.min(end)..=start.max(end) {
                                let row = &state.rows[i];
                                let point = (row.sect, row.pt_idx);
                                state.set_point_selected(point, true);
                                self.selection.points.insert((id, point.0 - 1, point.1));
                            }
                        } else {
                            state.set_point_selected(clicked, true);
                            self.selection.points.insert(key);
                        }
                    } else if ctrl {
                        let selected = !state.selected_points.contains(&clicked);
                        state.set_point_selected(clicked, selected);
                        if selected {
                            self.selection.points.insert(key);
                        } else {
                            self.selection.points.remove(&key);
                        }
                        state.last_clicked = Some(clicked);
                    } else {
                        // Remove only this track's old selection. Other tracks
                        // retain their selected points, as before.
                        state.clear_selected_points();
                        self.selection.points.retain(|(track_id, _, _)| *track_id != id);
                        state.set_point_selected(clicked, true);
                        self.selection.points.insert(key);
                        state.last_clicked = Some(clicked);
                    }
                }
                self.finish_tracklist_selection();
            }
            action @ (Message::DeleteSelectedTrackPoints { .. } | Message::BreakSelectedTrackPointLinks | Message::JoinSelectedTrackPointLinks) => {
                let break_only = matches!(&action, Message::BreakSelectedTrackPointLinks);
                let join_only = matches!(&action, Message::JoinSelectedTrackPointLinks);
                let leave_gap = matches!(&action, Message::DeleteSelectedTrackPoints { leave_gap: true });
                if let Some(Modal::TrackList(state)) = &self.modal {
                    let id = state.track_id;
                    // TrackList uses 1-based section numbers; domain uses zero-based.
                    let selected: std::collections::HashSet<(usize, usize)> = state.selected_points
                        .iter()
                        .filter_map(|&(sect, point)| sect.checked_sub(1).map(|seg| (seg, point)))
                        .collect();
                    if selected.is_empty() { return Task::none(); }
                    let valid = self.tracks.iter().find(|t| t.id == id).is_some_and(|t| {
                        if join_only {
                            t.props.poly_type == domain::PolyType::Line
                                && !domain::selected_segment_joins(&t.segments, &selected).is_empty()
                        } else if break_only {
                            t.props.poly_type == domain::PolyType::Line
                                && domain::selected_track_link_count(&t.segments, &selected) > 0
                        } else {
                            selected.iter().any(|&(seg, point)| t.segments
                                .get(seg).is_some_and(|s| point < s.points.len()))
                        }
                    });
                    if !valid { return Task::none(); }

                    self.push_undo(if join_only { t!("join_track_links_undo") } else if break_only { t!("break_track_links_undo") }
                        else if leave_gap { t!("msg_0485") } else { t!("msg_0066") });
                    let mut broken = 0;
                    if let Some(t_mut) = self.tracks.iter_mut().find(|t| t.id == id) {
                        let track = Arc::make_mut(t_mut);
                        if join_only {
                            let links = domain::selected_segment_joins(&track.segments, &selected);
                            broken = domain::join_segment_links(&mut track.segments, &links);
                        } else if break_only {
                            broken = domain::break_selected_track_links(&mut track.segments, &selected);
                        } else {
                            domain::remove_selected_track_points(&mut track.segments, &selected, leave_gap);
                        }
                        domain::recompute_track_stats(track);
                    }
                    // After splitting, point and section indices have changed.
                    self.clear_track_point_selection(id);
                    let scroll_task = self.update_track_list(Message::OpenTrackList(id));
                    self.tracks_cache.clear();
                    if join_only {
                        self.status = crate::tf!("join_track_links_status", count = broken);
                    } else if break_only {
                        self.status = crate::tf!("break_track_links_status", count = broken);
                    } else if leave_gap { self.status = t!("msg_0486").into(); }
                    return scroll_task;
                }
            }
            Message::CenterOnTrackPoint(sect, pt_idx) => {
                if let Some(Modal::TrackList(state)) = &self.modal {
                    if let Some(row) = state.row_index(sect, pt_idx).and_then(|i| state.rows.get(i)) {
                        let (cx, cy) = merc_of(row.lon, row.lat);
                        self.cx = cx;
                        self.cy = cy;
                        self.canvas_cache.clear();
                        self.grid_cache.clear(); self.wiki_cache.clear();
                        self.osm_canvas_cache.clear();
                        self.tracks_cache.clear();
                        return self.request_osm_tiles();
                    }
                }
            }
            Message::CenterOnSelectedTrackPoints => {
                let target = match &self.modal {
                    Some(Modal::TrackList(state)) if state.selected_points.len() > 1 => {
                        viewport_for_selected_track_points(
                            &state.rows, &state.selected_points,
                            self.last_bounds.get(),
                        )
                    }
                    _ => None,
                };
                if let Some((cx, cy, scale)) = target {
                    self.cx = cx;
                    self.cy = cy;
                    self.scale = scale;
                    self.canvas_cache.clear();
                    self.grid_cache.clear(); self.wiki_cache.clear();
                    self.osm_canvas_cache.clear();
                    self.tracks_cache.clear();
                    return self.request_osm_tiles();
                }
            }
            Message::SplitTrackAtPoint(sect, pt_idx) => {
                let Some(Modal::TrackList(state)) = &self.modal else { return Task::none(); };
                let id = state.track_id;
                let Some(seg_idx) = sect.checked_sub(1) else { return Task::none(); };
                let can_split = self.tracks.iter()
                    .find(|track| track.id == id)
                    .and_then(|track| track.segments.get(seg_idx))
                    .is_some_and(|seg| pt_idx > 0 && pt_idx < seg.points.len().saturating_sub(1));
                if !can_split { return Task::none(); }

                self.push_undo(t!("msg_0053"));
                if let Some(t_mut) = self.tracks.iter_mut().find(|track| track.id == id) {
                    let track = Arc::make_mut(t_mut);
                    if split_segment_at_shared_point(&mut track.segments, seg_idx, pt_idx) {
                        domain::recompute_track_stats(track);
                    }
                }
                self.clear_track_point_selection(id);
                return self.update_track_list(Message::OpenTrackList(id));
            }
            Message::StitchSegments => {
                    let Some(Modal::TrackList(state)) = &self.modal else {
                        return Task::none();
                    };
                let id = state.track_id;

                let mut points: Vec<(usize, usize)> = state.selected_points.iter().copied().collect();
                if points.len() != 2 {
                    self.status = t!("msg_0067").into();
                    return Task::none();
                }
                points.sort();
                let (sect_a, pt_a) = points[0];
                let (sect_b, pt_b) = points[1];

                if sect_b != sect_a + 1 {
                    self.status = t!("msg_0068").into();
                    return Task::none();
                }

                let seg_a_idx = sect_a - 1;
                let seg_b_idx = sect_b - 1;

                // Валидация + расстояние — до мутации, чтобы не держать заимствование
                let (dist, err) = {
                    let Some(t) = self.tracks.iter().find(|t| t.id == id) else { return  Task::none() };
                    if seg_a_idx >= t.segments.len() || seg_b_idx >= t.segments.len() {
                        (0.0, Some(t!("msg_0069")))
                    } else if pt_a + 1 != t.segments[seg_a_idx].points.len() {
                        (0.0, Some(t!("msg_0070")))
                    } else if pt_b != 0 {
                        (0.0, Some(t!("msg_0071")))
                    } else {
                        let last_a = &t.segments[seg_a_idx].points[pt_a];
                        let first_b = &t.segments[seg_b_idx].points[pt_b];
                        let d = domain::haversine_m(last_a.lat, last_a.lon, first_b.lat, first_b.lon);
                        (d, None)
                    }
                };
                if let Some(msg) = err {
                    self.status = msg.into();
                    return Task::none();
                }

                self.push_undo(t!("msg_0072"));

                // Допуск «это одна и та же точка» — 1.5 метра. Увеличить — если
                // на стыках бывают более заметные GPS-расхождения, которые
                // пользователь всё равно хочет схлопнуть.
                const DUP_TOLERANCE_M: f64 = 1.5;
                let dedup = dist < DUP_TOLERANCE_M;

                if let Some(t_mut) = self.tracks.iter_mut().find(|t| t.id == id) {
                    let t_m = Arc::make_mut(t_mut);
                    let mut seg_b_points = t_m.segments[seg_b_idx].points.clone();
                    if dedup {
                        seg_b_points.remove(0);
                    }
                    t_m.segments[seg_a_idx].points.extend(seg_b_points);
                    t_m.segments.remove(seg_b_idx);
                    domain::recompute_track_stats(t_m);
                }

                // Segment indices changed: discard invalid selections before rebuilding.
                self.clear_track_point_selection(id);
                // Переоткрыть TrackList, чтобы обновить индексы строк
                let scroll_task = self.update_track_list(Message::OpenTrackList(id));
                self.tracks_cache.clear();

                self.status = if dedup {
                    crate::tf!("msg_0395", distance = format!("{dist:.1}"))
                } else {
                    crate::tf!("msg_0396", distance = format!("{dist:.1}"))
                };
                return scroll_task;
            }
            Message::SelectPointsOutsideGrid => {
                if let Some(Modal::TrackList(state)) = &mut self.modal {
                    state.selected_points.clear();
                    if let Some(g) = &self.grid {
                        for r in &state.rows {
                            // Простейшая эвристика: если дальше 500 метров от ближайшего узла сетки
                            if let Some(n) = g.nearest(r.lat, r.lon, self.declination) {
                                if n.distance_m > 500.0 {
                                    state.selected_points.insert((r.sect, r.pt_idx));
                                }
                            }
                        }
                    }
                }
                self.sync_tracklist_selection();
            }
            Message::TrackListUp | Message::TrackListDown => {
                let mut scroll_target = None;
                if let Some(Modal::TrackList(state)) = &mut self.modal {
                    if state.rows.is_empty() { return Task::none(); }
                    let current_idx = state.last_clicked.and_then(|(s, p)| state.row_index(s, p));
                    let next_idx = match current_idx {
                        None => 0,
                        Some(idx) if matches!(m, Message::TrackListUp) => idx.saturating_sub(1),
                        Some(idx) => (idx + 1).min(state.rows.len() - 1),
                    };
                    let row = &state.rows[next_idx];
                    let new_clicked = (row.sect, row.pt_idx);
                    let id = state.track_id;
                    if !self.modifiers.shift() {
                        state.clear_selected_points();
                        self.selection.points.retain(|(track_id, _, _)| *track_id != id);
                    }
                    state.set_point_selected(new_clicked, true);
                    self.selection.points.insert((id, new_clicked.0 - 1, new_clicked.1));
                    state.last_clicked = Some(new_clicked);
                    let y = crate::track_list_reveal_offset(state.rows.len(), next_idx,
                        state.scroll_y, state.viewport_height);
                    if y != state.scroll_y {
                        state.scroll_y = y;
                        scroll_target = Some(y);
                    }
                }
                self.finish_tracklist_selection();
                if let Some(y) = scroll_target {
                    return iced::widget::operation::scroll_to(
                        crate::TRACK_LIST_SCROLL_ID,
                        iced::widget::operation::AbsoluteOffset { x: None, y: Some(y) },
                    );
                }
            }
            Message::DeleteTrackById(id) => {
                let synced = self.readonly_track(id);
                if !synced { self.push_undo(t!("msg_0052")); }
                let dismissed = self.dismiss_sync_track(id);
                self.tracks.retain(|t| t.id != id);
                self.selection.tracks.remove(&id);
                if synced {
                    self.status = "FoxySync: трек удалён из сеанса; файл сохранён".into();
                }
                self.tracks_cache.clear();
                if dismissed { save_session(self); }
            }
            Message::FitTrackById(id) => {
                self.selection.tracks.clear();
                self.selection.tracks.insert(id);
                self.update_tracks(Message::FitTrackToScreen);
            }
            _ => {}
        }
        Task::none()
    }
    
    // =========================================================================
    // Восстановление выделения трека на карте
    // =========================================================================
    
    fn hit_test_track_at(&self, p: Point, threshold: f32) -> Option<u64> {
        let sz = self.last_bounds.get();
        let hw = sz.width as f64 / 2.0;
        let hh = sz.height as f64 / 2.0;

        let to_screen = |(mx, my): (f64, f64)| Point::new(
            (hw + (mx - self.cx) / self.scale) as f32,
            (hh - (my - self.cy) / self.scale) as f32,
        );
        self.tracks_cache.hit_track_line(self, p, threshold, to_screen).or_else(|| self.tracks.iter().rev().find(|t|
            t.visible && crate::area::hit_interior(t, p, sz, self.cx, self.cy, self.scale))
            .map(|t| t.id))
    }

    // =========================================================================
    // 9. Вспомогательные методы
    // =========================================================================
    pub(crate) fn update_track_preview(&mut self, id: u64) {
        if let Some(Modal::TrackProps { draft, .. }) = &mut self.modal {
            if let Some(t) = self.tracks.iter_mut().find(|t| t.id == id) {
                // Opening properties or changing unrelated fields must not migrate old tracks.
                crate::util::coords::enforce_named_track_style_if_changed(draft, &t.props);
                let t_mut = Arc::make_mut(t);
                if t_mut.area.is_some() { draft.poly_type = domain::PolyType::Polygon; }
                t_mut.props = draft.clone();
                t_mut.name = draft.description.clone();
                t_mut.color = draft.line_color;
                self.tracks_cache.clear();
            }
        }
    }

    /// Пересчитывает магнитное склонение по центру карты не чаще раза в 10 сек.
    /// `force = true` — вычислить немедленно (после fit, конца панорамирования,
    /// загрузки комплекта).
    pub(crate) fn maybe_update_declination(&mut self, force: bool) {
        const THROTTLE: Duration = Duration::from_secs(10);
        let now = Instant::now();
        let should_calc = force
            || self.last_declination_calc
                .map_or(true, |t| now.duration_since(t) >= THROTTLE);
        if !should_calc {
            return;
        }
        let (y, ord) = crate::util::coords::today();
        let (lon, lat) = lonlat_of(self.cx, self.cy);
        if let Ok(d) = declination::declination_deg(lat, lon, y, ord) {
            self.declination = d;
        }
        self.last_declination_calc = Some(now);
    }

    pub(crate) fn update_waypoint_preview(&mut self, id: u64) {
        if let Some(Modal::WaypointProps { draft, .. }) = &self.modal {
            if let Some(w) = self.waypoints.iter_mut().find(|w| w.id == id) {
                *w = Arc::new(draft.clone());
                self.tracks_cache.clear();
            }
        }
    }
    
    fn save_dialog_with_dir(
        &self,
        default_name: &str,
        filter_name: &str,
        filter_ext: &[&str],
    ) -> rfd::AsyncFileDialog {
        let mut dialog = rfd::AsyncFileDialog::new()
            .set_file_name(default_name)
            .add_filter(filter_name, filter_ext);
        if let Some(dir) = &self.last_save_dir {
            dialog = dialog.set_directory(dir);
        } else if let Some(kit) = &self.last_kit {
            let sub = kit.join("10-Tracks");
            if sub.is_dir() {
                dialog = dialog.set_directory(&sub);
            } else {
                dialog = dialog.set_directory(kit);
            }
        }
        dialog
    }

    
    fn fit_to_grid(&mut self) -> bool {
        if self.grid.is_none() {
            return false;
        }
        
        let mut min_x = f64::INFINITY;
        let mut max_x = f64::NEG_INFINITY;
        let mut min_y = f64::INFINITY;
        let mut max_y = f64::NEG_INFINITY;
        let mut found = false;
        
        for line in &self.lines {
            for &(mx, my) in line {
                if !mx.is_finite() || !my.is_finite() {
                    continue;
                }
                if mx < min_x { min_x = mx; }
                if mx > max_x { max_x = mx; }
                if my < min_y { min_y = my; }
                if my > max_y { max_y = my; }
                found = true;
            }
        }
        
        if !found {
            return false;
        }
        
        let w = (max_x - min_x).max(0.001);
        let h = (max_y - min_y).max(0.001);
        let sz = self.last_bounds.get();
        let vw = sz.width as f64;
        let vh = sz.height as f64;
        
        let (pad_x, pad_y) = if vw < vh { (100.0, 0.0) } else { (0.0, 100.0) };
        let scale_x = w / (vw - pad_x).max(1.0);
        let scale_y = h / (vh - pad_y).max(1.0);
        
        self.scale = scale_x.max(scale_y).max(0.1).min(10000.0);
        self.cx = (min_x + max_x) / 2.0;
        self.cy = (min_y + max_y) / 2.0;
        
        true
    }
    
}


#[cfg(test)]
mod marquee_selection_tests {
    use super::{apply_marquee_selection, line_intersects_marquee, point_in_marquee};
    use std::collections::HashSet;

    #[test]
    fn subtractive_marquee_removes_only_points_inside_rectangle() {
        let mut selection = HashSet::from([(7u64, 0usize, 1usize), (7, 0, 2), (7, 0, 3)]);
        apply_marquee_selection(&mut selection, (7, 0, 2), true);
        apply_marquee_selection(&mut selection, (7, 0, 9), true);
        assert_eq!(selection, HashSet::from([(7, 0, 1), (7, 0, 3)]));
    }

    #[test]
    fn alt_marquee_keeps_selected_items_outside_the_rectangle() {
        let mut selected = HashSet::from([1u64, 2, 3, 4]);
        let items = [(1, 5.0, 5.0), (2, 15.0, 15.0), (3, 25.0, 25.0), (4, -2.0, 5.0)];
        for (id, x, y) in items {
            if point_in_marquee(x, y, 0.0, 20.0, 0.0, 20.0) {
                apply_marquee_selection(&mut selected, id, true);
            }
        }
        assert_eq!(selected, HashSet::from([3, 4]));
    }

    #[test]
    fn line_crossing_alt_marquee_is_hit_even_without_internal_vertices() {
        // The track runs through the box, but both endpoints are outside it.
        assert!(line_intersects_marquee(-10.0, 10.0, 30.0, 10.0,
            0.0, 20.0, 0.0, 20.0));
        // Tangency with the border also counts as intersecting.
        assert!(line_intersects_marquee(-10.0, 0.0, 30.0, 0.0,
            0.0, 20.0, 0.0, 20.0));
        assert!(!line_intersects_marquee(-10.0, 25.0, 30.0, 25.0,
            0.0, 20.0, 0.0, 20.0));
    }

    #[test]
    fn normal_marquee_still_includes_only_items_within_its_bounds() {
        assert!(point_in_marquee(10.0, 10.0, 0.0, 20.0, 0.0, 20.0));
        assert!(!point_in_marquee(25.0, 10.0, 0.0, 20.0, 0.0, 20.0));
    }

    #[test]
    fn additive_marquee_remains_idempotent() {
        let mut selection = HashSet::from([3u64, 5]);
        apply_marquee_selection(&mut selection, 5, false);
        apply_marquee_selection(&mut selection, 7, false);
        assert_eq!(selection, HashSet::from([3, 5, 7]));
    }
}

#[cfg(test)]
mod named_waypoint_tests {
    use super::*;

    #[test]
    fn reference_point_becomes_standard_editable_waypoint() {
        let wp = new_user_waypoint(42, "H12".into(), 83.084312, 54.945816);
        assert_eq!(wp.id, 42);
        assert_eq!(wp.name, "H12");
        assert_eq!((wp.lon, wp.lat), (83.084312, 54.945816));
        assert!(wp.visible);
        assert!(matches!(wp.source, domain::FileSource::New));
        assert_eq!(wp.text_color, [0, 0, 0]);
        assert_eq!(wp.bg_color, [0, 255, 255]);
        assert!(wp.description.is_none());
    }
}

#[cfg(test)]
mod tracklist_shared_boundary_split_tests {
    use super::*;

    fn point(n: i32) -> domain::TrackPoint {
        domain::TrackPoint {
            lon: n as f64,
            lat: 50.0,
            ele: Some(100.0 + n as f64),
            time: Some(1_000.0 + n as f64),
            hdop: Some(1.5 + n as f64 / 10.0),
            speed_m_s: Some(n as f64 / 2.0),
        }
    }

    #[test]
    fn tracklist_split_preserves_boundary_fix_on_both_sides() {
        let mut segments = vec![domain::TrackSegment {
            points: (0..5).map(point).collect(),
        }];
        assert!(split_segment_at_shared_point(&mut segments, 0, 2));
        assert_eq!(segments.len(), 2);
        assert_eq!(segments[0].points.iter().map(|p| p.lon).collect::<Vec<_>>(), vec![0.0, 1.0, 2.0]);
        assert_eq!(segments[1].points.iter().map(|p| p.lon).collect::<Vec<_>>(), vec![2.0, 3.0, 4.0]);

        let left = segments[0].points.last().unwrap();
        let right = segments[1].points.first().unwrap();
        assert_eq!((left.lat, left.lon, left.ele, left.time, left.hdop, left.speed_m_s),
                   (right.lat, right.lon, right.ele, right.time, right.hdop, right.speed_m_s));
        // The existing StitchSegments deduplicates coincident endpoints.
        let mut joined = segments[0].points.clone();
        joined.extend(segments[1].points.iter().skip(1).cloned());
        assert_eq!(joined.iter().map(|p| p.lon).collect::<Vec<_>>(),
                   vec![0.0, 1.0, 2.0, 3.0, 4.0]);
    }

    #[test]
    fn tracklist_split_does_not_cross_existing_segment_boundaries() {
        let mut segments = vec![
            domain::TrackSegment { points: vec![point(10), point(11)] },
            domain::TrackSegment { points: vec![point(20), point(21), point(22), point(23)] },
        ];
        assert!(split_segment_at_shared_point(&mut segments, 1, 1));
        assert_eq!(segments.len(), 3);
        assert_eq!(segments[0].points.iter().map(|p| p.lon).collect::<Vec<_>>(), vec![10.0, 11.0]);
        assert_eq!(segments[1].points.iter().map(|p| p.lon).collect::<Vec<_>>(), vec![20.0, 21.0]);
        assert_eq!(segments[2].points.iter().map(|p| p.lon).collect::<Vec<_>>(), vec![21.0, 22.0, 23.0]);
    }

    #[test]
    fn tracklist_split_at_endpoints_or_missing_segment_is_noop() {
        let mut segments = vec![domain::TrackSegment { points: (0..4).map(point).collect() }];
        assert!(!split_segment_at_shared_point(&mut segments, 0, 0));
        assert!(!split_segment_at_shared_point(&mut segments, 0, 3));
        assert!(!split_segment_at_shared_point(&mut segments, 0, usize::MAX));
        assert!(!split_segment_at_shared_point(&mut segments, 1, 1));
        assert_eq!(segments.len(), 1);
        assert_eq!(segments[0].points.len(), 4);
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
mod tracklist_center_tests {
    use super::viewport_for_selected_track_points;
    use crate::{util::geo::merc_of, TrackRowData};
    use std::collections::HashSet;

    fn row(sect: usize, pt_idx: usize, lat: f64, lon: f64) -> TrackRowData {
        TrackRowData {
            pid: pt_idx + 1, sect, pt_idx, lat, lon,
            ele: None, time: None, dist_m: 0.0, kph: 0.0,
            speed_m_s: None, hdop: None,
        }
    }

    #[test]
    fn multiple_points_fit_viewport_and_ignore_unselected_rows() {
        let rows = [
            row(1, 0, 47.25, 11.35),
            row(1, 1, 47.27, 11.40),
            row(2, 0, -33.0, 151.0), // Not selected: must not affect view.
        ];
        let selected = HashSet::from([(1, 0), (1, 1)]);
        let viewport = iced::Size::new(900.0, 600.0);
        let (cx, cy, scale) = viewport_for_selected_track_points(
            &rows, &selected, viewport,
        ).unwrap();
        let (x1, y1) = merc_of(11.35, 47.25);
        let (x2, y2) = merc_of(11.40, 47.27);
        assert!((cx - (x1 + x2) / 2.0).abs() < 1e-6);
        assert!((cy - (y1 + y2) / 2.0).abs() < 1e-6);
        // 100 px from every edge: 900x600 -> usable area 700x400.
        let expected_scale = ((x2 - x1).abs().max(0.001) / 700.0)
            .max((y2 - y1).abs().max(0.001) / 400.0)
            .clamp(0.1, 10000.0);
        assert!((scale - expected_scale).abs() < 1e-9);
        for (x, y) in [(x1, y1), (x2, y2)] {
            assert!((x - cx).abs() / scale <= 350.0 + 1e-6);
            assert!((y - cy).abs() / scale <= 200.0 + 1e-6);
        }
    }

    #[test]
    fn nearby_selected_points_zoom_in_even_if_they_already_fit() {
        let rows = [row(1, 0, 47.2, 11.4), row(1, 1, 47.2005, 11.4005)];
        let selected = HashSet::from([(1, 0), (1, 1)]);
        let (_, _, scale) = viewport_for_selected_track_points(
            &rows, &selected, iced::Size::new(800.0, 600.0),
        ).unwrap();
        // Previous zoom was 20 m/pixel: the former algorithm kept it.
        // This must fit the selection closely, not preserve the old zoom.
        assert!(scale < 20.0);
        let (x1, y1) = merc_of(11.4, 47.2);
        let (x2, y2) = merc_of(11.4005, 47.2005);
        let expected = ((x2 - x1).abs().max(0.001) / 600.0)
            .max((y2 - y1).abs().max(0.001) / 400.0)
            .clamp(0.1, 10000.0);
        assert!((scale - expected).abs() < 1e-9);
    }

    #[test]
    fn portrait_viewport_keeps_100_pixel_margins_on_both_axes() {
        let rows = [row(1, 0, 47.25, 11.35), row(1, 1, 47.27, 11.40)];
        let selected = HashSet::from([(1, 0), (1, 1)]);
        let (cx, cy, scale) = viewport_for_selected_track_points(
            &rows, &selected, iced::Size::new(600.0, 900.0),
        ).unwrap();
        for row in &rows {
            let (x, y) = merc_of(row.lon, row.lat);
            assert!((x - cx).abs() / scale <= 200.0 + 1e-6);
            assert!((y - cy).abs() / scale <= 350.0 + 1e-6);
        }
    }

    #[test]
    fn very_small_viewport_still_has_positive_space_to_fit() {
        let rows = [row(1, 0, 47.25, 11.35), row(1, 1, 47.27, 11.40)];
        let selected = HashSet::from([(1, 0), (1, 1)]);
        let (cx, cy, scale) = viewport_for_selected_track_points(
            &rows, &selected, iced::Size::new(250.0, 180.0),
        ).unwrap();
        assert!(scale.is_finite() && scale > 0.0);
        for row in &rows {
            let (x, y) = merc_of(row.lon, row.lat);
            assert!((x - cx).abs() / scale <= 62.5 + 1e-6);
            assert!((y - cy).abs() / scale <= 45.0 + 1e-6);
        }
    }

    #[test]
    fn coincident_selected_points_use_the_track_fit_maximum_zoom() {
        let rows = [row(1, 0, 47.2, 11.4), row(1, 1, 47.2, 11.4)];
        let selected = HashSet::from([(1, 0), (1, 1)]);
        let (_, _, scale) = viewport_for_selected_track_points(
            &rows, &selected, iced::Size::new(800.0, 600.0),
        ).unwrap();
        assert_eq!(scale, 0.1);
    }

    #[test]
    fn empty_or_invalid_selection_never_repositions_map() {
        let rows = [row(1, 0, 47.2, 11.4)];
        let empty = HashSet::new();
        let selected = HashSet::from([(1, 0)]);
        let viewport = iced::Size::new(800.0, 600.0);
        assert!(viewport_for_selected_track_points(&rows, &empty, viewport).is_none());
        assert!(viewport_for_selected_track_points(&rows, &selected, iced::Size::new(0.0, 600.0)).is_none());
        let invalid = [row(1, 0, f64::NAN, 11.4)];
        assert!(viewport_for_selected_track_points(&invalid, &selected, viewport).is_none());
    }
}

#[cfg(test)]
mod select_all_objects_tests {
    use super::*;
    use iced::keyboard::{key::Named, Key};

    fn track(id: u64, visible: bool, area: Option<domain::AreaKind>) -> Arc<domain::Track> {
        Arc::new(domain::Track {
            id, name: format!("Track {id}"), color: [0, 0, 255], visible,
            segments: Default::default(), source: domain::FileSource::New,
            props: domain::TrackProps::default(), area,
            needs_simplification: false, cached_points: 0, cached_distance_m: 0.0,
        })
    }

    #[test]
    fn selects_only_enabled_tracks_areas_and_waypoints_not_vertices() {
        let tracks = [track(1, true, None), track(2, false, None),
            track(3, true, Some(domain::AreaKind::Polygon)),
            track(4, false, Some(domain::AreaKind::Polygon))];
        let mut hidden = new_user_waypoint(6, "Hidden".into(), 83.0, 54.0);
        hidden.visible = false;
        let waypoints = [Arc::new(new_user_waypoint(5, "Visible".into(), 83.0, 54.0)),
            Arc::new(hidden)];
        let selection = selection_for_visible_objects(&tracks, &waypoints);
        assert_eq!(selection.tracks, HashSet::from([1, 3]));
        assert_eq!(selection.waypoints, HashSet::from([5]));
        assert!(selection.points.is_empty());
    }

    #[test]
    fn search_selection_shows_objects_replaces_or_appends_without_range() {
        let mut tracks = [track(1, false, None), track(2, false, None),
            track(3, false, Some(domain::AreaKind::Polygon)),
            track(4, false, Some(domain::AreaKind::Circle {
                center_lon: 83.0, center_lat: 54.0, radius_m: 50.0 }))];
        let mut wp = new_user_waypoint(5, "Hidden".into(), 83.0, 54.0);
        wp.visible = false;
        let mut waypoints = [Arc::new(wp)];
        let mut selection = Selection { tracks: HashSet::from([2]),
            waypoints: HashSet::from([5]), points: HashSet::from([(2, 0, 0)]) };
        assert!(select_search_object(&mut selection, &mut tracks, &mut waypoints, false, 1, false));
        assert_eq!(selection.tracks, HashSet::from([1]));
        assert!(selection.waypoints.is_empty() && selection.points.is_empty());
        assert!(tracks[0].visible && !tracks[1].visible);
        assert!(select_search_object(&mut selection, &mut tracks, &mut waypoints, false, 3, true));
        assert!(select_search_object(&mut selection, &mut tracks, &mut waypoints, true, 5, true));
        assert!(select_search_object(&mut selection, &mut tracks, &mut waypoints, true, 5, true));
        assert_eq!(selection.tracks, HashSet::from([1, 3]));
        assert_eq!(selection.waypoints, HashSet::from([5]));
        assert!(tracks[2].visible && waypoints[0].visible && !tracks[1].visible);
        assert!(!select_search_object(&mut selection, &mut tracks, &mut waypoints, false, 99, false));
        assert_eq!(selection.tracks, HashSet::from([1, 3]));
        assert_eq!(selection.waypoints, HashSet::from([5]));
        assert!(select_search_object(&mut selection, &mut tracks, &mut waypoints, false, 4, false));
        assert_eq!(selection.tracks, HashSet::from([4]));
        assert!(selection.waypoints.is_empty());
        // Deselecting an object must not hide it.
        assert!(tracks[0].visible && tracks[2].visible && tracks[3].visible && waypoints[0].visible);
    }

    #[test]
    fn no_visible_objects_yields_an_empty_selection() {
        let selection = selection_for_visible_objects(&[track(1, false, None)], &[]);
        assert!(selection.tracks.is_empty());
        assert!(selection.waypoints.is_empty());
        assert!(selection.points.is_empty());
    }

    #[test]
    fn track_processing_shortcuts_work_in_both_layouts_and_cases() {
        for (chars, expected) in [(["f", "F", "а", "А"], TrackProcessingShortcut::Filter),
            (["r", "R", "к", "К"], TrackProcessingShortcut::Clean)] {
            for c in chars {
                let key = Key::Character(c.into());
                assert_eq!(track_processing_shortcut(&key), Some(expected));
                assert!(is_map_object_shortcut(&key));
            }
        }
        assert_eq!(track_processing_shortcut(&Key::Character("g".into())), None);
    }

    #[test]
    fn track_processing_shortcuts_respect_selection() {
        let empty = HashSet::new();
        let one = HashSet::from([42]);
        let multiple = HashSet::from([42, 43]);
        let filter = TrackProcessingShortcut::Filter;
        let clean = TrackProcessingShortcut::Clean;
        assert!(filter.action(&empty, false).is_none());
        assert!(clean.action(&empty, false).is_none());
        assert!(matches!(filter.action(&one, false), Some(Message::SimplifyTracks)));
        assert!(matches!(filter.action(&multiple, false), Some(Message::SimplifyTracks)));
        assert!(matches!(clean.action(&one, false), Some(Message::InspectTrack(42))));
        assert!(clean.action(&multiple, false).is_none());
        assert!(filter.action(&one, true).is_none());
        assert!(clean.action(&one, true).is_none());
    }

    #[test]
    fn selection_shortcuts_work_in_both_layouts_and_cases() {
        for c in ["a", "A", "ф", "Ф"] {
            let key = Key::Character(c.into());
            assert!(matches!(map_selection_shortcut(&key), Some(Message::SelectAllMapObjects)));
            assert!(is_map_object_shortcut(&key));
        }
        for c in ["d", "D", "в", "В"] {
            let key = Key::Character(c.into());
            assert!(matches!(map_selection_shortcut(&key), Some(Message::ClearMapSelection)));
            assert!(is_map_object_shortcut(&key));
        }
        assert!(is_map_object_shortcut(&Key::Named(Named::Delete)));
        assert!(!is_map_object_shortcut(&Key::Named(Named::Backspace)));
        assert!(!is_map_object_shortcut(&Key::Character("s".into())));
    }
}

#[cfg(test)]
mod delete_objects_shortcut_tests {
    use super::is_delete_objects_shortcut;
    use iced::keyboard::{key::Named, Key};

    #[test]
    fn only_modified_delete_removes_map_objects() {
        let delete = Key::Named(Named::Delete);
        assert!(is_delete_objects_shortcut(&delete, true, false));
        assert!(!is_delete_objects_shortcut(&delete, false, false));
        assert!(!is_delete_objects_shortcut(&Key::Named(Named::Backspace), true, false));
    }

    #[test]
    fn text_editing_and_dialogs_block_global_delete() {
        assert!(!is_delete_objects_shortcut(&Key::Named(Named::Delete), true, true));
    }
}

#[cfg(test)]
mod ftp_without_kit_tests {
    use super::{ftp_kit_tracks_dir, ftp_work_dir_for};

    #[test]
    fn missing_kit_uses_standalone_directory_and_has_no_grid() {
        let standalone = std::env::temp_dir().join("foxy-ftp-standalone-test");
        assert_eq!(ftp_work_dir_for(None, &standalone), standalone);
        assert!(ftp_kit_tracks_dir(None).is_none());

        let missing = standalone.join("nonexistent-kit");
        assert_eq!(ftp_work_dir_for(Some(&missing), &standalone), standalone);
        assert!(ftp_kit_tracks_dir(Some(&missing)).is_none());
    }

    #[test]
    fn existing_kit_retains_ten_tracks_as_its_upload_directory() {
        let kit = std::env::temp_dir().join(format!(
            "foxy-ftp-kit-test-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos(),
        ));
        std::fs::create_dir_all(&kit).unwrap();
        let standalone = std::env::temp_dir().join("foxy-ftp-standalone-test");
        let expected = kit.join("10-Tracks");
        assert_eq!(ftp_kit_tracks_dir(Some(&kit)), Some(expected.clone()));
        assert_eq!(ftp_work_dir_for(Some(&kit), &standalone), expected);
        std::fs::remove_dir(&kit).unwrap();
    }
}

#[cfg(test)]
mod ftp_kit_folder_tests {
    use super::ftp_folder_name;
    use std::path::Path;

    #[test]
    fn kit_basename_is_default_but_user_choice_wins() {
        let kit = Path::new("/somewhere/2026-11-29_Location");
        assert_eq!(ftp_folder_name(Some(kit), ""), "2026-11-29_Location");
        assert_eq!(ftp_folder_name(Some(kit), "Team-Route"), "Team-Route");
        assert_eq!(ftp_folder_name(None, ""), "");
        assert_eq!(ftp_folder_name(None, "Manual"), "Manual");
    }

    #[test]
    fn unusable_kit_name_does_not_generate_an_invalid_ftp_folder() {
        let kit = Path::new("/");
        assert_eq!(ftp_folder_name(Some(kit), ""), "");
    }
}

#[cfg(test)]
mod foxysync_session_removal_tests {
    use super::{is_session_removal_message, Message};

    #[test]
    fn full_track_and_waypoint_removal_is_not_a_geometry_edit() {
        assert!(is_session_removal_message(&Message::DeleteTrackById(42)));
        assert!(is_session_removal_message(&Message::DeleteSelectedTracks));
        assert!(is_session_removal_message(&Message::DeleteWaypointById(42)));
        assert!(is_session_removal_message(&Message::DeleteSelectedWaypoints));
        assert!(is_session_removal_message(&Message::DeleteSelectedMapObjects));
    }

    #[test]
    fn removing_track_points_is_still_an_edit() {
        assert!(!is_session_removal_message(&Message::DeleteSelectedPoints { leave_gap: false }));
        assert!(!is_session_removal_message(&Message::SplitTrackAt(42, 0, 0)));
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
        let first = unique_track_copy_name("Route", ["Route"]);
        assert_ne!(first, "Route");
        let second = unique_track_copy_name("Route", ["Route", &first]);
        assert_ne!(second, first);
        let third = unique_track_copy_name("Route", ["Route", &first, &second]);
        assert_ne!(third, first);
        assert_ne!(third, second);
    }
}

#[cfg(test)]
mod property_history_tests {
    use super::*;

    fn track(id: u64) -> Arc<domain::Track> {
        Arc::new(domain::Track {
            id, name: format!("Track {id}"), color: [255, 0, 0], visible: true,
            segments: vec![domain::TrackSegment { points: vec![domain::TrackPoint {
                lon: 37.0, lat: 55.0, ele: None, time: None, hdop: None, speed_m_s: None,
            }] }].into(),
            source: domain::FileSource::New, props: domain::TrackProps::default(),
            area: None, needs_simplification: false, cached_points: 1, cached_distance_m: 0.0,
        })
    }

    #[test]
    fn confirmed_track_properties_restore_original_color_type_and_name() {
        let original = track(1);
        let backup = original.as_ref().clone();
        let mut edited = original.clone();
        let t = Arc::make_mut(&mut edited);
        t.color = [0, 0, 255];
        t.props.line_color = t.color;
        t.props.poly_type = domain::PolyType::Polygon;
        t.props.line_style = domain::LineStyle::Dash;
        t.props.line_width = 4.0;
        t.name = "Renamed".into();
        t.props.description = t.name.clone();
        let other = track(2);
        let live = vec![other.clone(), edited.clone()];
        let before = track_properties_before(&live, backup).unwrap();
        assert!(Arc::ptr_eq(&before[0], &other));
        assert_eq!(before[1].segments.identity(), live[1].segments.identity());
        let mut undo = vec![HistoryEntry::Memory(UndoState {
            tracks: before, waypoints: Vec::new(), next_id: 3, label: "properties".into(),
        })];
        let restored = undo::pop(&mut undo).unwrap().unwrap();
        assert_eq!(restored.tracks[1].props, original.props);
        assert_eq!(restored.tracks[1].color, original.color);
        assert_eq!(restored.tracks[1].name, original.name);
        // The inverse snapshot still has the edited properties and shares geometry.
        let mut redo = vec![HistoryEntry::Memory(UndoState {
            tracks: live, waypoints: Vec::new(), next_id: 3, label: "properties".into(),
        })];
        let reapplied = undo::pop(&mut redo).unwrap().unwrap();
        assert_eq!(reapplied.tracks[1].props, edited.props);
        assert_eq!(reapplied.tracks[1].color, [0, 0, 255]);
        assert_eq!(reapplied.tracks[1].props.poly_type, domain::PolyType::Polygon);
    }

    #[test]
    fn unchanged_missing_and_synced_tracks_do_not_create_property_history() {
        let original = track(1);
        assert!(track_properties_before(&[original.clone()], original.as_ref().clone()).is_none());
        assert!(track_properties_before(&[track(2)], original.as_ref().clone()).is_none());
        let mut synced = original.clone();
        Arc::make_mut(&mut synced).source = domain::FileSource::Synced { path: PathBuf::from("track.plt") };
        assert!(track_properties_before(&[synced], original.as_ref().clone()).is_none());
    }

    #[test]
    fn save_property_snapshot_preserves_original_file_source() {
        let original = track(1);
        let mut saved = original.clone();
        Arc::make_mut(&mut saved).source = domain::FileSource::File {
            path: PathBuf::from("new.plt"), read_only: false,
        };
        let before = track_properties_before(&[saved], original.as_ref().clone()).unwrap();
        assert_eq!(before[0].source, domain::FileSource::New);
    }

    #[test]
    fn waypoint_properties_record_original_and_keep_other_objects() {
        let original = Arc::new(new_user_waypoint(1, "Original".into(), 37.0, 55.0));
        assert!(waypoint_properties_before(&[original.clone()], original.as_ref().clone()).is_none());
        let mut edited = original.clone();
        let w = Arc::make_mut(&mut edited);
        w.name = "Edited".into();
        w.lon += 0.01;
        w.text_color = [255, 0, 0];
        let other = Arc::new(new_user_waypoint(2, "Other".into(), 38.0, 55.0));
        let before = waypoint_properties_before(&[edited.clone(), other.clone()], original.as_ref().clone()).unwrap();
        assert_eq!(before[0].as_ref(), original.as_ref());
        assert!(Arc::ptr_eq(&before[1], &other));
        assert_ne!(before[0].as_ref(), edited.as_ref());
    }
    #[test]
    fn new_waypoint_snapshot_removes_only_uncommitted_object() {
        let draft = Arc::new(new_user_waypoint(1, "Draft".into(), 37.0, 55.0));
        let other = Arc::new(new_user_waypoint(2, "Concurrent import".into(), 38.0, 55.0));
        let live = vec![draft.clone(), other.clone()];
        let before = crate::waypoints_before_creation(&live, 1).unwrap();
        assert_eq!(before.len(), 1);
        assert!(Arc::ptr_eq(&before[0], &other));
        assert!(crate::waypoints_before_creation(&live, 3).is_none());
        let mut protected = draft.clone();
        Arc::make_mut(&mut protected).source = domain::FileSource::Synced { path: "remote.gpx".into() };
        assert!(crate::waypoints_before_creation(&[protected], 1).is_none());
    }

    #[test]
    fn session_snapshot_excludes_new_waypoint_until_confirmed() {
        let draft = Arc::new(new_user_waypoint(1, "Draft".into(), 37.0, 55.0));
        let other = Arc::new(new_user_waypoint(2, "Other".into(), 38.0, 55.0));
        let live = vec![draft.clone(), other.clone()];
        let modal = Modal::WaypointProps { waypoint_id: 1, draft: draft.as_ref().clone(),
            coord_input: String::new(), is_new: true };
        let saved = crate::committed_waypoints(&live, Some(&modal), Some(draft.as_ref()));
        assert_eq!(saved.len(), 1);
        assert!(Arc::ptr_eq(&saved[0], &other));
        let saved = crate::committed_waypoints(&live, None, None);
        assert_eq!(saved.len(), 2);
        assert!(Arc::ptr_eq(&saved[0], &draft));
    }

    #[test]
    fn session_snapshot_saves_original_waypoint_during_preview() {
        let original = new_user_waypoint(1, "Original".into(), 37.0, 55.0);
        let mut draft = original.clone();
        draft.name = "Preview".into();
        let modal = Modal::WaypointProps { waypoint_id: 1, draft: draft.clone(),
            coord_input: String::new(), is_new: false };
        let live = vec![Arc::new(draft), Arc::new(new_user_waypoint(2, "Other".into(), 38.0, 55.0))];
        let saved = crate::committed_waypoints(&live, Some(&modal), Some(&original));
        assert_eq!(saved[0].as_ref(), &original);
        assert!(Arc::ptr_eq(&saved[1], &live[1]));
        assert_eq!(live[0].name, "Preview");
    }

    #[test]
    fn session_snapshot_saves_original_track_and_keeps_shared_geometry() {
        let original = track(1);
        let mut edited = original.clone();
        Arc::make_mut(&mut edited).name = "Preview".into();
        let modal = Modal::TrackProps { track_id: 1, draft: edited.props.clone() };
        let live = vec![edited, track(2)];
        let saved = crate::committed_tracks(&live, Some(&modal), Some(original.as_ref()));
        assert_eq!(saved[0].name, original.name);
        assert_eq!(saved[0].segments.identity(), live[0].segments.identity());
        assert!(Arc::ptr_eq(&saved[1], &live[1]));
        assert_eq!(live[0].name, "Preview");
        let mut synced = live[0].clone();
        Arc::make_mut(&mut synced).source = domain::FileSource::Synced { path: "remote.gpx".into() };
        let saved = crate::committed_tracks(&[synced.clone()], Some(&modal), Some(original.as_ref()));
        assert!(Arc::ptr_eq(&saved[0], &synced));
    }
}
