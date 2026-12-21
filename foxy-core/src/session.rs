//! Portable session model, codec and profile-bound autosave, independent of GUI.

use std::fs::File;
use std::io::{self, BufRead, BufReader, BufWriter, Read, Write};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, Weak};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};
use serde::{Deserialize, Serialize};
use crate::domain::{Track, Waypoint};

// The seven-byte signature identifies Foxy binary sessions; the last byte
// is the encoding/schema version. Compact MessagePack structs are positional:
// bump this version and provide a decoder or reject files if their layout changes.
const BINARY_MAGIC: &[u8; 8] = b"FOXYSES\x04";
const V3_BINARY_MAGIC: &[u8; 8] = b"FOXYSES\x03";
const V2_BINARY_MAGIC: &[u8; 8] = b"FOXYSES\x02";
const LEGACY_BINARY_MAGIC: &[u8; 8] = b"FOXYSES\x01";
pub const SESSION_VERSION: u32 = 4;
const IO_BUFFER_SIZE: usize = 64 * 1024;

fn default_show_wiki() -> bool { true }

#[derive(Clone, PartialEq, Serialize, Deserialize)]
pub struct SessionView {
    pub cx: f64,
    pub cy: f64,
    pub scale: f64,
    pub active: usize,
    pub show_grid: bool,
    #[serde(default)]
    pub show_utm_grid: bool,
    pub show_labels: bool,
    #[serde(default = "default_show_wiki")]
    pub show_wiki: bool,
    #[serde(default = "default_show_wiki")]
    pub show_area_labels: bool,
    #[serde(default)]
    pub show_dem: bool,
    pub format_str: String,
    pub window_size: Option<(f32, f32)>,
    pub window_pos: Option<(f32, f32)>,
}

/// Reference grid and its drawing lines, without any GUI state.
pub type GridData = (grid::Grid, Vec<Vec<(f64, f64)>>);

/// Local Wiki-WPT point, separate from user-editable waypoints.
#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct WikiPoint {
    pub name: String,
    pub lat: f64,
    pub lon: f64,
}

/// Embedded reference grid and local Wiki-WPT layer, independent of the kit's path.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct KitOverlays {
    // (name, latitude, longitude); None explicitly means no reference grid.
    grid_nodes: Option<Vec<(String, f64, f64)>>,
    lines: Vec<Vec<(f64, f64)>>,
    wiki_points: Vec<WikiPoint>,
}

impl KitOverlays {
    pub fn capture(grid: Option<&grid::Grid>, lines: &[Vec<(f64, f64)>],
        wiki_points: &[WikiPoint]) -> Self {
        Self {
            grid_nodes: grid.map(|g| g.nodes.iter().map(|n| (n.name.clone(), n.lat, n.lon)).collect()),
            lines: lines.to_vec(),
            wiki_points: wiki_points.to_vec(),
        }
    }

    pub fn install(self, grid: &mut Option<grid::Grid>, lines: &mut Vec<Vec<(f64, f64)>>,
        wiki_points: &mut Vec<WikiPoint>) {
        *grid = self.grid_nodes.map(|nodes| grid::Grid {
            nodes: nodes.into_iter().map(|(name, lat, lon)| grid::Node { name, lat, lon }).collect(),
        });
        *lines = self.lines;
        *wiki_points = self.wiki_points;
    }
}

/// The same named nodes with exactly the same coordinates identify a reference
/// grid, independently of GPX order and the drawing geometry of its lines.
fn same_grid(a: &grid::Grid, b: &grid::Grid) -> bool {
    if a.nodes.len() != b.nodes.len() { return false; }
    fn ordered(g: &grid::Grid) -> Vec<&grid::Node> {
        let mut nodes: Vec<_> = g.nodes.iter().collect();
        nodes.sort_by(|a, b| a.name.cmp(&b.name)
            .then_with(|| a.lat.total_cmp(&b.lat)).then_with(|| a.lon.total_cmp(&b.lon)));
        nodes
    }
    ordered(a) == ordered(b)
}

/// Ordinary kit loads replace their overlays as before. In a restored portable
/// session a kit without a grid must not erase the embedded reference data;
/// Wiki points without a replacement survive only if the grid is unchanged.
pub fn replace_kit_overlays(grid: &mut Option<grid::Grid>, lines: &mut Vec<Vec<(f64, f64)>>,
    wiki_points: &mut Vec<WikiPoint>, retain: bool,
    incoming: Option<GridData>, incoming_wiki: Vec<WikiPoint>) {
    if !retain {
        *grid = None;
        lines.clear();
        *wiki_points = incoming_wiki;
        if let Some((g, new_lines)) = incoming { *grid = Some(g); *lines = new_lines; }
        return;
    }
    if let Some((g, new_lines)) = incoming {
        let unchanged = grid.as_ref().is_some_and(|old| same_grid(old, &g));
        *grid = Some(g);
        *lines = new_lines;
        if !unchanged { wiki_points.clear(); }
    }
    if !incoming_wiki.is_empty() { *wiki_points = incoming_wiki; }
}

/// Portable basemap identity, not a platform-specific index or file handle.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SessionLayer {
    Osm, OpenTopoMap, Esri, Sentinel2, Img,
    Kit { name: String, slot: usize },
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SessionPalette { #[default] Properties, Rainbow(u64), Chronology }

/// The same presentation semantics on all platforms. Actual file paths and
/// SAF grants remain local; a name is a hint, not a path or a permission.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PortableView {
    pub kit_name: Option<String>,
    pub layer: SessionLayer,
    pub wikimapia: bool,
    pub palette: SessionPalette,
}

pub fn safe_kit_name(name: &str) -> bool {
    !name.is_empty() && name.len() <= 255 && name != "." && name != ".."
        && !name.chars().any(|c| c.is_control() || matches!(c, '/' | '\\' | ':'))
}

/// Portable provenance: preserve the hierarchy below 10-Tracks; otherwise
/// preserve the basename. Backslashes are interpreted on every OS.
pub fn relative_source(path: &Path) -> Option<String> {
    let text = path.to_str()?.replace('\\', "/");
    let parts: Vec<_> = text.split('/').collect();
    let start = parts.iter().rposition(|p| p.eq_ignore_ascii_case("10-Tracks"))
        .map_or(parts.len().saturating_sub(1), |i| i + 1);
    let tail = &parts[start..];
    if tail.is_empty() || tail.len() > 33 || !tail.iter().all(|p| safe_kit_name(p)) { return None; }
    let name = tail.join("/");
    (name.len() <= 3072).then_some(name)
}

#[derive(Clone, Serialize, Deserialize)]
pub struct Session {
    pub version: u32,
    pub last_kit: Option<PathBuf>,
    /// Last explicitly opened/saved session, retained by the local autosave.
    #[serde(default)]
    pub last_session_file: Option<PathBuf>,
    pub view: SessionView,
    #[serde(default)]
    pub theme: Option<String>,
    pub tracks: Vec<Arc<Track>>,
    pub waypoints: Vec<Arc<Waypoint>>,
    pub next_id: u64,
    /// User-dismissed FoxySync map objects persist between connection and app restarts.
    #[serde(default)]
    pub sync_dismissed: crate::dismissed::Dismissed,
    /// Original zero-based slot in the source file, indexed by runtime object ID.
    /// Absent managed IDs remain reserved until the session is cleared.
    #[serde(default)]
    pub sync_track_slots: std::collections::HashMap<u64, usize>,
    #[serde(default)]
    pub sync_waypoint_slots: std::collections::HashMap<u64, usize>,
    #[serde(default)]
    pub last_open_dir: Option<PathBuf>,

    #[serde(default)]
    pub last_save_dir: Option<PathBuf>,
    #[serde(default)]
    pub ftp_remote_folder: String,
    #[serde(default)]
    pub foxydrop_folder: String,
    // Keep at the end: the compact v1 MessagePack array has no such field.
    // None means legacy/unknown; Some(empty) means explicitly no overlays.
    #[serde(default)]
    pub kit_overlays: Option<KitOverlays>,
    /// Added in v4, after all v3 positional fields.
    #[serde(default)]
    pub portable: Option<PortableView>,
}

/// Paths for one application profile. The UI chooses the root directory;
/// core never discovers or opens the production profile implicitly.
#[derive(Clone, Debug)]
pub struct SessionPaths {
    root: PathBuf,
}

impl SessionPaths {
    pub fn new(root: impl Into<PathBuf>) -> Self {
        Self { root: root.into() }
    }

    pub fn last_kit_path(&self) -> PathBuf {
        self.root.join("last_kit")
    }

    pub fn load_last_kit(&self) -> Option<PathBuf> {
        std::fs::read_to_string(self.last_kit_path())
            .ok()
            .map(|s| PathBuf::from(s.trim()))
            .filter(|p| p.is_dir())
    }

    pub fn save_last_kit(&self, path: &Path) {
        let _ = std::fs::create_dir_all(&self.root);
        let _ = std::fs::write(self.last_kit_path(), path.to_string_lossy().as_bytes());
    }

    pub fn session_path(&self) -> PathBuf {
        self.root.join("session.foxy")
    }

    fn legacy_session_path(&self) -> PathBuf {
        self.root.join("session.json")
    }

    pub fn load_session(&self) -> (Option<Session>, Option<StartupIssue>) {
        load_startup(&self.session_path(), &self.legacy_session_path())
    }

    fn clear_session_files(&self) {
        let _ = std::fs::remove_file(self.session_path());
        // Do not allow a reset session to resurrect its legacy autosave.
        let _ = std::fs::remove_file(self.legacy_session_path());
        let _ = std::fs::remove_file(self.last_kit_path());
    }
}

/// The old autosave is a migration source only when no new autosave exists.
/// Never silently replace a broken new autosave with an outdated JSON one.
fn load_autosave(path: &Path, legacy: &Path) -> Result<Session, (PathBuf, io::Error)> {
    // A dangling symlink or an inaccessible entry is not a missing autosave.
    let source = match std::fs::symlink_metadata(path) {
        Err(e) if e.kind() == io::ErrorKind::NotFound => legacy,
        _ => path,
    };
    let read = || -> io::Result<Session> {
        if !std::fs::metadata(source)?.is_file() {
            return Err(io::Error::new(io::ErrorKind::InvalidData, "autosave is not a regular file"));
        }
        read_session(File::open(source)?)
    };
    read().map_err(|e| (source.to_path_buf(), e))
}

pub struct StartupIssue {
    pub path: PathBuf,
    pub error: String,
    pub backup: Result<PathBuf, String>,
}

// Keep the unreadable bytes, not a decoded/re-encoded approximation. Use a
// unique name in the same directory; an earlier recovery copy is never lost.
fn backup_unreadable(path: &Path) -> io::Result<PathBuf> {
    if !std::fs::metadata(path)?.is_file() {
        return Err(io::Error::new(io::ErrorKind::InvalidData, "autosave is not a regular file"));
    }
    let parent = path.parent().filter(|p| !p.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    let suffix = if path.extension().is_some_and(|ext| ext == "json") { ".json" } else { ".foxy" };
    let mut backup = tempfile::Builder::new().prefix("session-recovery-").suffix(suffix).tempfile_in(parent)?;
    io::copy(&mut File::open(path)?, backup.as_file_mut())?;
    backup.as_file().sync_all()?;
    let (_, saved_path) = backup.keep().map_err(|e| e.error)?;
    #[cfg(unix)]
    File::open(parent)?.sync_all()?;
    Ok(saved_path)
}

fn load_startup(path: &Path, legacy: &Path) -> (Option<Session>, Option<StartupIssue>) {
    match load_autosave(path, legacy) {
        Ok(session) => (Some(session), None),
        Err((source, e)) if e.kind() == io::ErrorKind::NotFound
            && matches!(std::fs::symlink_metadata(&source), Err(ref missing) if missing.kind() == io::ErrorKind::NotFound) => (None, None),
        Err((source, e)) => {
            let backup = backup_unreadable(&source).map_err(|e| e.to_string());
            eprintln!("FoxyXplorer: autosave read failed: {}: {e}; recovery copy: {backup:?}", source.display());
            (None, Some(StartupIssue { path: source, error: e.to_string(), backup }))
        }
    }
}

// Remember a successful autosave without retaining strong references to its
// geometry. Arc::make_mut dissociates weak references even when it can mutate
// without cloning the value; a changed object therefore has a new identity.
struct SessionStamp {
    metadata: Session,
    tracks: Vec<Weak<Track>>,
    waypoints: Vec<Weak<Waypoint>>,
}

impl SessionStamp {
    fn new(mut session: Session) -> Self {
        let tracks = std::mem::take(&mut session.tracks).into_iter()
            .map(|track| Arc::downgrade(&track)).collect();
        let waypoints = std::mem::take(&mut session.waypoints).into_iter()
            .map(|waypoint| Arc::downgrade(&waypoint)).collect();
        Self { metadata: session, tracks, waypoints }
    }

    fn matches(&self, session: &Session) -> bool {
        // Exhaustive destructuring deliberately makes new persistent fields
        // a compile-time reminder to update this comparison.
        let Session { version, last_kit, last_session_file, view, theme,
            tracks, waypoints, next_id, sync_dismissed, sync_track_slots,
            sync_waypoint_slots, last_open_dir, last_save_dir,
            ftp_remote_folder, foxydrop_folder, kit_overlays, portable } = session;
        let m = &self.metadata;
        m.version == *version && m.last_kit == *last_kit
            && m.last_session_file == *last_session_file && m.view == *view
            && m.theme == *theme && m.next_id == *next_id
            && m.sync_dismissed == *sync_dismissed
            && m.sync_track_slots == *sync_track_slots
            && m.sync_waypoint_slots == *sync_waypoint_slots
            && m.last_open_dir == *last_open_dir && m.last_save_dir == *last_save_dir
            && m.ftp_remote_folder == *ftp_remote_folder
            && m.foxydrop_folder == *foxydrop_folder
            && m.kit_overlays == *kit_overlays && m.portable == *portable
            && self.tracks.len() == tracks.len()
            && self.waypoints.len() == waypoints.len()
            && self.tracks.iter().zip(tracks).all(|(a, b)| a.as_ptr() == Arc::as_ptr(b))
            && self.waypoints.iter().zip(waypoints).all(|(a, b)| a.as_ptr() == Arc::as_ptr(b))
    }
}

struct AutosaveState {
    paths: SessionPaths,
    generation: AtomicU64,
    blocked: Option<String>,
    // Serializes disk writes, including forced saves and session reset.
    last_saved: Mutex<Option<SessionStamp>>,
}

#[derive(Clone)]
pub struct Autosave(Arc<AutosaveState>);

impl Autosave {
    /// Each instance (and its clones) is bound to exactly one profile.
    pub fn new(paths: SessionPaths) -> Self {
        Self::with_block(paths, None)
    }

    pub fn blocked(paths: SessionPaths, reason: String) -> Self {
        Self::with_block(paths, Some(reason))
    }

    fn with_block(paths: SessionPaths, blocked: Option<String>) -> Self {
        Self(Arc::new(AutosaveState {
            paths, generation: AtomicU64::new(0), blocked,
            last_saved: Mutex::new(None),
        }))
    }

    pub fn is_blocked(&self) -> bool { self.0.blocked.is_some() }

    pub fn is_current(&self, generation: u64) -> bool {
        self.0.generation.load(Ordering::SeqCst) == generation
    }

    // Allocate on the UI thread, not when a worker eventually starts.
    pub fn begin(&self) -> u64 {
        self.0.generation.fetch_add(1, Ordering::SeqCst).wrapping_add(1)
    }

    pub fn run(&self, generation: u64, session: Session, force: bool)
        -> Option<(Duration, Result<(), String>)>
    {
        let path = self.0.paths.session_path();
        self.write(generation, session, force, &path).map(|(elapsed, result)| {
            let result = result.map_err(|e| format!("{}: {e}", path.display()));
            if let Err(e) = &result { eprintln!("FoxyXplorer: autosave write failed: {e}"); }
            (elapsed, result)
        })
    }

    fn write(&self, generation: u64, session: Session, force: bool, path: &Path)
        -> Option<(Duration, io::Result<()>)>
    {
        let mut last_saved = self.0.last_saved.lock().unwrap_or_else(|e| e.into_inner());
        if self.0.generation.load(Ordering::SeqCst) != generation {
            return None;
        }
        if let Some(reason) = &self.0.blocked {
            return Some((Duration::ZERO, Err(io::Error::other(reason.clone()))));
        }
        if !force && path.is_file() && last_saved.as_ref().is_some_and(|s| s.matches(&session)) {
            return None;
        }
        let started = Instant::now();
        let result = write_session_to(&session, path);
        if result.is_ok() { *last_saved = Some(SessionStamp::new(session)); }
        Some((started.elapsed(), result))
    }

    // Invalidate queued snapshots before waiting for a running write. The
    // lock is held across deletion, so no old worker can resurrect the file.
    fn reset_with(&self, clear: impl FnOnce()) {
        self.begin();
        let mut last_saved = self.0.last_saved.lock().unwrap_or_else(|e| e.into_inner());
        if !self.is_blocked() { clear(); }
        *last_saved = None;
    }

    pub fn clear(&self) {
        self.reset_with(|| self.0.paths.clear_session_files());
    }
}

/// Keep the native dialog's original directory on the first save. On later
/// saves, prefer the previous session's directory if it is still available.
pub fn suggested_save_file(kit: Option<&Path>, previous: Option<&Path>) -> (String, Option<PathBuf>) {
    if let Some(previous) = previous {
        if let Some(stem) = previous.file_stem() {
            // Legacy .json sessions are readable, but new saves use .foxy.
            let name = format!("{}.foxy", stem.to_string_lossy());
            let directory = previous.parent().filter(|p| p.is_dir()).map(Path::to_path_buf);
            return (name, directory);
        }
    }
    let name = kit.and_then(Path::file_name)
        .map(|name| format!("{}.foxy", name.to_string_lossy()))
        .unwrap_or_else(|| "session.foxy".to_owned());
    (name, None)
}

pub fn write_session_to(session: &Session, path: &Path) -> io::Result<()> {
    if session.version != SESSION_VERSION {
        return Err(io::Error::new(io::ErrorKind::InvalidData, "unsupported session version"));
    }
    let parent = path.parent().filter(|p| !p.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    std::fs::create_dir_all(parent)?;
    // Stream the binary payload into a unique temporary file on the same
    // filesystem. Never truncate the existing session on a failed write.
    let mut tmp = tempfile::NamedTempFile::new_in(parent)?;
    {
        let mut writer = BufWriter::with_capacity(IO_BUFFER_SIZE, tmp.as_file_mut());
        write_session_stream(session, &mut writer)?;
        writer.flush()?;
    }
    tmp.as_file().sync_all()?;
    tmp.persist(path).map_err(|e| e.error)?;
    Ok(())
}

pub fn write_session_stream(session: &Session, mut writer: impl Write) -> io::Result<()> {
    if session.version != SESSION_VERSION { return Err(io::Error::new(io::ErrorKind::InvalidData, "unsupported session version")); }
    writer.write_all(BINARY_MAGIC)?;
    rmp_serde::encode::write(&mut writer, session).map_err(io::Error::other)
}

fn read_session(file: File) -> io::Result<Session> { read_session_stream(file) }

pub fn read_session_stream(input: impl Read) -> io::Result<Session> {
    let mut reader = BufReader::with_capacity(IO_BUFFER_SIZE, input);
    // Peek at the format without loading the complete file into memory.
    let mut header = [0u8; BINARY_MAGIC.len()];
    reader.read_exact(&mut header)?;
    let mut session: Session = if &header == BINARY_MAGIC || &header == V3_BINARY_MAGIC || &header == V2_BINARY_MAGIC || &header == LEGACY_BINARY_MAGIC {
        let session: Session = rmp_serde::decode::from_read(&mut reader).map_err(io::Error::other)?;
        if session.version != u32::from(header[7]) {
            return Err(io::Error::new(io::ErrorKind::InvalidData, "session header/version mismatch"));
        }
        if !reader.fill_buf()?.is_empty() {
            return Err(io::Error::new(io::ErrorKind::InvalidData, "trailing binary session data"));
        }
        session
    } else if header.starts_with(&BINARY_MAGIC[..7]) {
        return Err(io::Error::new(io::ErrorKind::InvalidData, "unsupported binary session version"));
    } else {
        // Existing .json and JSON-encoded .foxy files remain readable.
        serde_json::from_reader(std::io::Cursor::new(header).chain(reader)).map_err(io::Error::other)?
    };
    if !matches!(session.version, 1 | 2 | 3 | SESSION_VERSION) {
        return Err(io::Error::new(io::ErrorKind::InvalidData, "unsupported session version"));
    }
    if session.version == 1 { session.kit_overlays = None; }
    if session.version < 3 {
        // Older files did not record whether the user had run the filter.
        // Conservatively mark imported non-PLT tracks, but not local areas.
        for track in &mut session.tracks {
            let needs = track.area.is_none() && crate::domain::source_needs_simplification(&track.source);
            Arc::make_mut(track).needs_simplification = needs;
        }
    }
    session.version = SESSION_VERSION;
    Ok(session)
}

pub fn load_session_from(path: &Path) -> Option<Session> {
    read_session(File::open(path).ok()?).ok()
}

#[cfg(test)]
mod session_save_name_tests {
    use super::*;

    #[test]
    fn first_save_uses_entire_kit_name_or_default() {
        let kit = Path::new("maps").join("2026-12-05_Kit.v2");
        assert_eq!(suggested_save_file(Some(&kit), None), ("2026-12-05_Kit.v2.foxy".into(), None));
        assert_eq!(suggested_save_file(None, None), ("session.foxy".into(), None));
    }

    #[test]
    fn previous_session_takes_precedence_and_retains_directory() {
        let dir = tempfile::tempdir().unwrap();
        let kit = dir.path().join("Another kit");
        let previous = dir.path().join("Search.2.foxy");
        assert_eq!(suggested_save_file(Some(&kit), Some(&previous)),
            ("Search.2.foxy".into(), Some(dir.path().to_path_buf())));
        let legacy = dir.path().join("Search.2.json");
        assert_eq!(suggested_save_file(Some(&kit), Some(&legacy)),
            ("Search.2.foxy".into(), Some(dir.path().to_path_buf())));
        let missing = dir.path().join("missing").join("Search.foxy");
        assert_eq!(suggested_save_file(Some(&kit), Some(&missing)), ("Search.foxy".into(), None));
    }

    #[test]
    fn legacy_session_and_remembered_path_round_trip() {
        let mut session: Session = serde_json::from_value(serde_json::json!({
            "version": SESSION_VERSION,
            "last_kit": null,
            "view": {
                "cx": 0.0, "cy": 0.0, "scale": 1.0, "active": 0,
                "show_grid": true, "show_labels": true, "format_str": "Decimal"
            },
            "tracks": [], "waypoints": [], "next_id": 0
        })).unwrap();
        assert!(session.last_session_file.is_none());
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("Search.foxy");
        session.last_session_file = Some(path.clone());
        let json = serde_json::to_string(&session).unwrap();
        let restored: Session = serde_json::from_str(&json).unwrap();
        assert_eq!(restored.last_session_file.as_deref(), Some(path.as_path()));

        // Portable session: no remembered local filename inside the export.
        session.last_session_file = None;
        write_session_to(&session, &path).unwrap();
        assert!(load_session_from(&path).unwrap().last_session_file.is_none());
        session.next_id = 42;
        write_session_to(&session, &path).unwrap();
        assert_eq!(load_session_from(&path).unwrap().next_id, 42);
        assert!(write_session_to(&session, dir.path()).is_err());
        assert_eq!(load_session_from(&path).unwrap().next_id, 42);
    }

}

#[cfg(test)]
mod binary_session_tests {
    use super::*;
    use crate::domain::{AreaKind, FileSource, TrackPoint, TrackProps, TrackSegment};

    fn sample() -> Session {
        let mut session: Session = serde_json::from_value(serde_json::json!({
            "version": SESSION_VERSION,
            "last_kit": "maps/kit",
            "last_session_file": "previous.foxy",
            "view": {
                "cx": 123.5, "cy": -345.25, "scale": 2.0, "active": 2,
                "show_grid": false, "show_utm_grid": true, "show_labels": false,
                "show_wiki": false, "show_area_labels": true, "show_dem": true,
                "format_str": "Decimal", "window_size": [1130.0, 880.0],
                "window_pos": [100.0, 200.0]
            },
            "theme": "light", "tracks": [], "waypoints": [], "next_id": 9,
            "last_open_dir": "open", "last_save_dir": "save",
            "ftp_remote_folder": "kit", "foxydrop_folder": "drop"
        })).unwrap();
        let track = Track {
            id: 1, name: "Маршрут".into(), color: [15, 25, 35], visible: true,
            segments: vec![
                TrackSegment { points: vec![TrackPoint {
                    lon: f64::from_bits(0x4054_c123_4567_89ab), lat: 55.0,
                    ele: Some(123.456), time: Some(1_700_000_000.123),
                    hdop: Some(0.7), speed_m_s: Some(3.2),
                }] },
                TrackSegment { points: vec![TrackPoint {
                    lon: 83.1, lat: 55.1, ele: None, time: None,
                    hdop: None, speed_m_s: None,
                }] },
            ].into(),
            source: FileSource::File { path: "test.trk".into(), read_only: true },
            props: TrackProps::default(), area: None,
            needs_simplification: true, cached_points: 2, cached_distance_m: 123.0,
        };
        let mut circle = track.clone();
        circle.id = 2;
        circle.source = FileSource::New;
        circle.needs_simplification = false;
        circle.area = Some(AreaKind::Circle { center_lon: 83.0, center_lat: 55.0, radius_m: 100.0 });
        session.tracks = vec![Arc::new(track), Arc::new(circle)];
        let path = PathBuf::from("kit/10-Tracks/synced.wpt");
        session.waypoints = vec![Arc::new(Waypoint {
            id: 3, name: "Точка".into(), lon: 83.0, lat: 55.0,
            ele: None, time: Some(1_700_000_000.123), symbol: Some("flag".into()),
            description: Some("описание".into()), visible: true,
            source: FileSource::Synced { path: path.clone() },
            text_color: [1, 2, 3], bg_color: [4, 5, 6], category_code: Some("A".into()),
            azimuth: Some(270), timezone_id: Some("Asia/Novosibirsk".into()),
            utc_offset_minutes: Some(420),
        })];
        session.sync_dismissed.hide_waypoint(&path, 4);
        session.sync_track_slots.insert(1, 0);
        session.sync_waypoint_slots.insert(3, 5);
        let grid = grid::Grid { nodes: vec![grid::Node { name: "A1".into(), lat: 55.0, lon: 83.0 }] };
        session.kit_overlays = Some(KitOverlays::capture(Some(&grid), &[vec![(1.0, 2.0), (3.0, 4.0)]],
            &[WikiPoint { name: "Wiki".into(), lat: 55.1, lon: 83.1 }]));
        session
    }

    #[test]
    fn retired_slot_reservations_and_dismissals_round_trip_without_schema_change() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("retired.foxy");
        let mut session = sample();
        session.sync_track_slots.insert(70, 2);
        session.sync_waypoint_slots.insert(80, 4);
        session.next_id = 9; // deliberately stale legacy counter
        write_session_to(&session, &path).unwrap();
        let restored = load_session_from(&path).unwrap();
        assert_eq!(restored.sync_track_slots, session.sync_track_slots);
        assert_eq!(restored.sync_waypoint_slots, session.sync_waypoint_slots);
        assert_eq!(restored.sync_dismissed, session.sync_dismissed);
        let slots = crate::sync_policy::Slots { tracks: &restored.sync_track_slots,
            waypoints: &restored.sync_waypoint_slots };
        assert_eq!(slots.id_floor(restored.next_id, &restored.tracks, &restored.waypoints), 81);
    }

    // Exact eight-field Track representation used before version 3.
    fn legacy_tracks(s: &Session) -> Vec<(u64, &str, [u8; 3], bool,
        &crate::domain::SharedSegments, &FileSource, &TrackProps, &Option<AreaKind>)> {
        s.tracks.iter().map(|t| (t.id, t.name.as_str(), t.color, t.visible,
            &t.segments, &t.source, &t.props, &t.area)).collect()
    }

    #[test]
    fn old_binary_array_and_json_upgrade_without_embedded_overlays() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("v1.foxy");
        let s = sample();
        // Exactly the v1 positional schema, not a v2 value with its header changed.
        let mut bytes = LEGACY_BINARY_MAGIC.to_vec();
        rmp_serde::encode::write(&mut bytes, &(1u32, &s.last_kit, &s.last_session_file,
            &s.view, &s.theme, legacy_tracks(&s), &s.waypoints, s.next_id, &s.sync_dismissed,
            &s.sync_track_slots, &s.sync_waypoint_slots, &s.last_open_dir,
            &s.last_save_dir, &s.ftp_remote_folder, &s.foxydrop_folder)).unwrap();
        std::fs::write(&path, bytes).unwrap();
        let old = load_session_from(&path).unwrap();
        assert_eq!(old.version, SESSION_VERSION);
        assert!(old.kit_overlays.is_none());
        assert_eq!(old.tracks.len(), s.tracks.len());
        assert!(old.tracks[0].needs_simplification);
        assert!(!old.tracks[1].needs_simplification);
        let mut json = serde_json::to_value(&s).unwrap();
        json["version"] = serde_json::json!(1);
        json.as_object_mut().unwrap().remove("kit_overlays");
        std::fs::write(&path, serde_json::to_vec(&json).unwrap()).unwrap();
        let old = load_session_from(&path).unwrap();
        assert_eq!(old.version, SESSION_VERSION);
        assert!(old.kit_overlays.is_none());
        write_session_to(&old, &path).unwrap();
        assert!(std::fs::read(&path).unwrap().starts_with(BINARY_MAGIC));
    }

    #[test]
    fn v2_tracks_migrate_and_v3_preserves_explicit_marker() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("v2.foxy");
        let mut s = sample();
        let mut plt = s.tracks[0].as_ref().clone();
        plt.id = 4;
        plt.source = FileSource::File { path: "old.PLT".into(), read_only: false };
        s.tracks.push(Arc::new(plt));
        let mut bytes = V2_BINARY_MAGIC.to_vec();
        rmp_serde::encode::write(&mut bytes, &(2u32, &s.last_kit, &s.last_session_file,
            &s.view, &s.theme, legacy_tracks(&s), &s.waypoints, s.next_id, &s.sync_dismissed,
            &s.sync_track_slots, &s.sync_waypoint_slots, &s.last_open_dir,
            &s.last_save_dir, &s.ftp_remote_folder, &s.foxydrop_folder, &s.kit_overlays)).unwrap();
        std::fs::write(&path, bytes).unwrap();
        let mut restored = load_session_from(&path).unwrap();
        assert_eq!(restored.version, SESSION_VERSION);
        assert_eq!(restored.kit_overlays, s.kit_overlays);
        assert!(restored.tracks[0].needs_simplification);
        assert!(!restored.tracks[1].needs_simplification);
        assert!(!restored.tracks[2].needs_simplification);
        // A simplified TRK must not be re-marked on reading a v3 session.
        Arc::make_mut(&mut restored.tracks[0]).needs_simplification = false;
        write_session_to(&restored, &path).unwrap();
        assert!(!load_session_from(&path).unwrap().tracks[0].needs_simplification);
    }

    #[test]
    fn v4_portable_identity_and_palette_roundtrip() {
        let mut s = sample();
        s.portable = Some(PortableView { kit_name: Some("2026-12-20_Test".into()),
            layer: SessionLayer::Kit { name: "Topo".into(), slot: 2 },
            wikimapia: true, palette: SessionPalette::Rainbow(18446744073709551614) });
        let mut bytes = Vec::new();
        write_session_stream(&s, &mut bytes).unwrap();
        assert_eq!(&bytes[..8], BINARY_MAGIC);
        let restored = read_session_stream(bytes.as_slice()).unwrap();
        assert_eq!(restored.portable, s.portable);
        assert_eq!(restored.kit_overlays, s.kit_overlays);
        assert_eq!(relative_source(Path::new(r"C:\maps\kit\10-Tracks\2OK\track.plt")).as_deref(), Some("2OK/track.plt"));
        assert!(relative_source(Path::new("10-Tracks/../track.plt")).is_none());
    }

    #[test]
    fn embedded_overlays_restore_without_kit_and_trigger_autosave() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("portable.foxy");
        let saver = Autosave::new(SessionPaths::new(dir.path()));
        let mut s = sample();
        s.last_kit = Some(dir.path().join("missing-kit"));
        saver.write(saver.begin(), s.clone(), false, &path).unwrap().1.unwrap();
        let mut restored = load_session_from(&path).unwrap();
        let mut grid = None;
        let mut lines = Vec::new();
        let mut wiki = Vec::new();
        restored.kit_overlays.take().unwrap().install(&mut grid, &mut lines, &mut wiki);
        assert_eq!(grid.as_ref().unwrap().nodes[0].name, "A1");
        assert_eq!(lines, vec![vec![(1.0, 2.0), (3.0, 4.0)]]);
        assert_eq!(wiki[0].name, "Wiki");
        assert!(saver.write(saver.begin(), s.clone(), false, &path).is_none());
        wiki[0].name = "Updated".into();
        s.kit_overlays = Some(KitOverlays::capture(grid.as_ref(), &lines, &wiki));
        saver.write(saver.begin(), s, false, &path).unwrap().1.unwrap();
        assert_eq!(load_session_from(&path).unwrap().kit_overlays.unwrap().wiki_points[0].name, "Updated");
    }

    #[test]
    fn portable_kit_replacement_preserves_only_compatible_old_overlays() {
        fn grid(offset: f64) -> grid::Grid {
            grid::Grid { nodes: vec![grid::Node { name: "A1".into(), lat: 55.0 + offset, lon: 83.0 },
                grid::Node { name: "A2".into(), lat: 55.1 + offset, lon: 83.0 }] }
        }
        fn wiki(name: &str) -> WikiPoint {
            WikiPoint { name: name.into(), lat: 55.0, lon: 83.0 }
        }
        let mut current = Some(grid(0.0));
        let mut lines = vec![vec![(1.0, 2.0)]];
        let mut points = vec![wiki("old")];
        replace_kit_overlays(&mut current, &mut lines, &mut points, true, None, vec![]);
        assert_eq!(current.as_ref().unwrap().nodes, grid(0.0).nodes);
        assert_eq!(points[0].name, "old");
        let mut reordered = grid(0.0);
        reordered.nodes.reverse();
        replace_kit_overlays(&mut current, &mut lines, &mut points, true,
            Some((reordered, vec![vec![(3.0, 4.0)]])), vec![]);
        assert_eq!(points[0].name, "old");
        assert_eq!(lines, vec![vec![(3.0, 4.0)]]);
        replace_kit_overlays(&mut current, &mut lines, &mut points, true,
            Some((grid(1.0), vec![])), vec![]);
        assert!(points.is_empty());
        assert_eq!(current.as_ref().unwrap().nodes, grid(1.0).nodes);
        replace_kit_overlays(&mut current, &mut lines, &mut points, true,
            Some((grid(2.0), vec![])), vec![wiki("new")]);
        assert_eq!(points[0].name, "new");
        assert_eq!(current.as_ref().unwrap().nodes, grid(2.0).nodes);
        replace_kit_overlays(&mut current, &mut lines, &mut points, false, None, vec![]);
        assert!(current.is_none() && lines.is_empty() && points.is_empty());
    }

    #[test]
    fn autosave_skips_unchanged_state_but_detects_view_and_object_changes() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("session.foxy");
        let saver = Autosave::new(SessionPaths::new(dir.path()));
        let mut current = sample();
        let write = |session: &Session| saver.write(saver.begin(), session.clone(), false, &path);
        write(&current).unwrap().1.unwrap();
        assert!(write(&current).is_none());
        assert_eq!(Arc::strong_count(&current.tracks[0]), 1);
        assert_eq!(Arc::strong_count(&current.waypoints[0]), 1);
        current.view.cx += 10.0;
        write(&current).unwrap().1.unwrap();
        assert!(write(&current).is_none());
        Arc::make_mut(&mut current.tracks[0]).name = "changed".into();
        write(&current).unwrap().1.unwrap();
        assert_eq!(load_session_from(&path).unwrap().tracks[0].name, "changed");
        Arc::make_mut(&mut current.waypoints[0]).lon += 0.1;
        write(&current).unwrap().1.unwrap();
        assert_eq!(load_session_from(&path).unwrap().waypoints[0].lon, current.waypoints[0].lon);
        current.tracks.reverse();
        write(&current).unwrap().1.unwrap();
        assert_eq!(load_session_from(&path).unwrap().tracks[0].id, current.tracks[0].id);
        assert!(write(&current).is_none());
    }

    #[test]
    fn autosave_snapshot_is_isolated_from_later_edits() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("session.foxy");
        let saver = Autosave::new(SessionPaths::new(dir.path()));
        let mut current = sample();
        let snapshot = current.clone();
        let generation = saver.begin();
        let previous_name = snapshot.tracks[0].name.clone();
        Arc::make_mut(&mut current.tracks[0]).name = "later edit".into();
        let worker = saver.clone();
        let target = path.clone();
        std::thread::spawn(move || worker.write(generation, snapshot, false, &target))
            .join().unwrap().unwrap().1.unwrap();
        assert_eq!(load_session_from(&path).unwrap().tracks[0].name, previous_name);
        saver.write(saver.begin(), current, false, &path).unwrap().1.unwrap();
        assert_eq!(load_session_from(&path).unwrap().tracks[0].name, "later edit");
    }

    #[test]
    fn autosave_failed_write_is_retried_and_missing_file_recreated() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("session.foxy");
        let saver = Autosave::new(SessionPaths::new(dir.path()));
        let current = sample();
        std::fs::create_dir(&path).unwrap();
        assert!(saver.write(saver.begin(), current.clone(), false, &path).unwrap().1.is_err());
        std::fs::remove_dir(&path).unwrap();
        saver.write(saver.begin(), current.clone(), false, &path).unwrap().1.unwrap();
        assert!(saver.write(saver.begin(), current.clone(), false, &path).is_none());
        std::fs::remove_file(&path).unwrap();
        saver.write(saver.begin(), current, false, &path).unwrap().1.unwrap();
        assert!(path.is_file());
    }

    #[test]
    fn autosave_old_worker_cannot_overwrite_forced_save_or_resurrect_reset() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("session.foxy");
        let saver = Autosave::new(SessionPaths::new(dir.path()));
        let old = sample();
        let queued = saver.begin();
        let mut current = old.clone();
        current.next_id = 123;
        saver.write(saver.begin(), current.clone(), true, &path).unwrap().1.unwrap();
        assert!(saver.write(queued, old, false, &path).is_none());
        assert_eq!(load_session_from(&path).unwrap().next_id, 123);
        let queued = saver.begin();
        saver.reset_with(|| std::fs::remove_file(&path).unwrap());
        assert!(saver.write(queued, current.clone(), false, &path).is_none());
        assert!(!path.exists());
        saver.write(saver.begin(), current, false, &path).unwrap().1.unwrap();
        assert!(path.is_file());
    }

    #[test]
    fn autosave_detects_sync_metadata_and_forced_save_is_not_skipped() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("session.foxy");
        let saver = Autosave::new(SessionPaths::new(dir.path()));
        let mut current = sample();
        saver.write(saver.begin(), current.clone(), false, &path).unwrap().1.unwrap();
        current.sync_dismissed.hide_track(Path::new("kit/10-Tracks/test.plt"), 2);
        saver.write(saver.begin(), current.clone(), false, &path).unwrap().1.unwrap();
        assert!(load_session_from(&path).unwrap().sync_dismissed.track_hidden(Path::new("kit/10-Tracks/test.plt"), 2));
        assert!(saver.write(saver.begin(), current.clone(), false, &path).is_none());
        saver.write(saver.begin(), current, true, &path).unwrap().1.unwrap();
    }

    #[test]
    fn binary_round_trip_preserves_all_persistent_fields_and_float_bits() {
        let original = sample();
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("session.foxy");
        write_session_to(&original, &path).unwrap();
        let bytes = std::fs::read(&path).unwrap();
        assert!(bytes.starts_with(BINARY_MAGIC));
        let restored = load_session_from(&path).unwrap();
        // JSON Value is used solely to compare every serialized field;
        // the actual file above is MessagePack, not JSON.
        assert_eq!(serde_json::to_value(&original).unwrap(), serde_json::to_value(&restored).unwrap());
        let a = &original.tracks[0].segments[0].points[0];
        let b = &restored.tracks[0].segments[0].points[0];
        assert_eq!(a.lon.to_bits(), b.lon.to_bits());
        assert_eq!(a.time.unwrap().to_bits(), b.time.unwrap().to_bits());
        assert_eq!(restored.tracks[0].cached_points, 0);
        assert_eq!(restored.tracks[0].cached_distance_m, 0.0);
        assert!(restored.tracks[0].area.is_none());
        assert_eq!(restored.tracks[1].area, original.tracks[1].area);
    }

    #[test]
    fn legacy_autosave_is_used_only_if_new_file_does_not_exist() {
        let dir = tempfile::tempdir().unwrap();
        let legacy = dir.path().join("session.json");
        let path = dir.path().join("session.foxy");
        let mut original = sample();
        let json = serde_json::to_vec_pretty(&original).unwrap();
        std::fs::write(&legacy, &json).unwrap();
        assert_eq!(load_autosave(&path, &legacy).unwrap().next_id, 9);
        // The same old JSON encoding may have been stored in a named .foxy file.
        std::fs::write(&path, &json).unwrap();
        assert_eq!(load_session_from(&path).unwrap().next_id, 9);
        original.next_id = 42;
        write_session_to(&original, &path).unwrap();
        assert_eq!(load_autosave(&path, &legacy).unwrap().next_id, 42);
        assert_eq!(std::fs::read(&legacy).unwrap(), json);
        std::fs::write(&path, BINARY_MAGIC).unwrap();
        assert!(load_autosave(&path, &legacy).is_err());
    }

    #[test]
    fn startup_preserves_unreadable_autosave_before_replacement() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("session.foxy");
        let legacy = dir.path().join("session.json");
        let damaged = b"FOXYSES\x01truncated";
        std::fs::write(&path, damaged).unwrap();
        std::fs::write(&legacy, serde_json::to_vec(&sample()).unwrap()).unwrap();
        let (session, issue) = load_startup(&path, &legacy);
        assert!(session.is_none());
        let issue = issue.unwrap();
        assert_eq!(issue.path, path);
        let backup = issue.backup.unwrap();
        assert_ne!(backup, path);
        assert_eq!(std::fs::read(&backup).unwrap(), damaged);
        // A second recovery attempt must not replace the first copy.
        let second = load_startup(&path, &legacy).1.unwrap().backup.unwrap();
        assert_ne!(backup, second);
        let saver = Autosave::new(SessionPaths::new(dir.path()));
        saver.write(saver.begin(), sample(), true, &path).unwrap().1.unwrap();
        assert!(load_session_from(&path).is_some());
        assert_eq!(std::fs::read(&backup).unwrap(), damaged);
    }

    #[test]
    fn startup_distinguishes_missing_files_and_unreadable_legacy() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("session.foxy");
        let legacy = dir.path().join("session.json");
        let (session, issue) = load_startup(&path, &legacy);
        assert!(session.is_none() && issue.is_none());
        std::fs::write(&legacy, b"invalid json").unwrap();
        let (session, issue) = load_startup(&path, &legacy);
        assert!(session.is_none());
        let issue = issue.unwrap();
        assert_eq!(issue.path, legacy);
        let backup = issue.backup.unwrap();
        assert_eq!(backup.extension().unwrap(), "json");
        assert_eq!(std::fs::read(backup).unwrap(), b"invalid json");
    }

    #[test]
    fn blocked_autosave_cannot_write_or_clear_original() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("session.foxy");
        std::fs::create_dir(&path).unwrap();
        let issue = load_startup(&path, &dir.path().join("session.json")).1.unwrap();
        assert!(issue.backup.is_err());
        std::fs::remove_dir(&path).unwrap();
        std::fs::write(&path, b"protected bytes").unwrap();
        let saver = Autosave::blocked(SessionPaths::new(dir.path()), "recovery copy failed".into());
        assert!(saver.is_blocked());
        for force in [false, true] {
            assert!(saver.write(saver.begin(), sample(), force, &path).unwrap().1.is_err());
        }
        saver.reset_with(|| panic!("blocked autosave must not delete files"));
        assert_eq!(std::fs::read(&path).unwrap(), b"protected bytes");
        // Explicit saving to an unrelated file remains possible.
        let manual = dir.path().join("manual.foxy");
        write_session_to(&sample(), &manual).unwrap();
        assert!(load_session_from(&manual).is_some());
    }

    #[cfg(unix)]
    #[test]
    fn dangling_autosave_symlink_is_not_treated_as_missing() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("session.foxy");
        let legacy = dir.path().join("session.json");
        std::os::unix::fs::symlink(dir.path().join("missing"), &path).unwrap();
        std::fs::write(&legacy, serde_json::to_vec(&sample()).unwrap()).unwrap();
        let (session, issue) = load_startup(&path, &legacy);
        assert!(session.is_none());
        assert!(issue.unwrap().backup.is_err());
        assert!(std::fs::symlink_metadata(&path).unwrap().file_type().is_symlink());
    }

    #[test]
    fn binary_rejects_truncation_trailing_data_and_unknown_version() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("session.foxy");
        write_session_to(&sample(), &path).unwrap();
        let valid = std::fs::read(&path).unwrap();
        for len in [0, 7, 8, valid.len() / 2, valid.len() - 1] {
            std::fs::write(&path, &valid[..len]).unwrap();
            assert!(load_session_from(&path).is_none(), "accepted truncation at {len}");
        }
        let mut invalid = valid.clone();
        invalid.push(0);
        std::fs::write(&path, invalid).unwrap();
        assert!(load_session_from(&path).is_none());
        let mut invalid = valid;
        invalid[7] = (SESSION_VERSION + 1) as u8;
        std::fs::write(&path, invalid).unwrap();
        assert!(load_session_from(&path).is_none());
    }

    #[test]
    fn invalid_version_cannot_replace_existing_file() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("session.foxy");
        let mut original = sample();
        write_session_to(&original, &path).unwrap();
        let valid = std::fs::read(&path).unwrap();
        original.version = SESSION_VERSION + 1;
        assert!(write_session_to(&original, &path).is_err());
        assert_eq!(std::fs::read(&path).unwrap(), valid);
    }

    #[test]
    fn compact_binary_is_smaller_than_previous_pretty_json() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("large.foxy");
        let mut session = sample();
        let track = Arc::make_mut(&mut session.tracks[0]);
        track.segments[0].points = (0..4096).map(|i| TrackPoint {
            lon: 83.0 + f64::from(i) * 0.00001, lat: 55.0 + f64::from(i) * 0.00001,
            ele: Some(100.0), time: Some(1_700_000_000.0 + f64::from(i)),
            hdop: Some(0.9), speed_m_s: None,
        }).collect();
        let json_len = serde_json::to_vec_pretty(&session).unwrap().len() as u64;
        write_session_to(&session, &path).unwrap();
        let binary_len = std::fs::metadata(&path).unwrap().len();
        assert!(binary_len < json_len);
        assert_eq!(load_session_from(&path).unwrap().tracks[0].segments[0].points.len(), 4096);
    }

    #[test]
    fn v3_positional_layout_matches_pre_extraction_schema() {
        let s = sample();
        let v = &s.view;
        let view = (v.cx, v.cy, v.scale, v.active, v.show_grid, v.show_utm_grid,
            v.show_labels, v.show_wiki, v.show_area_labels, v.show_dem, &v.format_str,
            v.window_size, v.window_pos);
        let dismissed = (&s.sync_dismissed.tracks, &s.sync_dismissed.waypoints);
        let overlays = s.kit_overlays.as_ref().map(|o| {
            let wiki: Vec<_> = o.wiki_points.iter().map(|p| (&p.name, p.lat, p.lon)).collect();
            (&o.grid_nodes, &o.lines, wiki)
        });
        // The pre-extraction positional v3 layout, with all nested DTO fields
        // specified independently. Track/Waypoint codecs are unchanged.
        let expected = (3u32, &s.last_kit, &s.last_session_file, view, &s.theme,
            &s.tracks, &s.waypoints, s.next_id, dismissed, &s.sync_track_slots,
            &s.sync_waypoint_slots, &s.last_open_dir, &s.last_save_dir,
            &s.ftp_remote_folder, &s.foxydrop_folder, overlays);
        let mut bytes = b"FOXYSES\x03".to_vec();
        rmp_serde::encode::write(&mut bytes, &expected).unwrap();
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("v3.foxy");
        std::fs::write(&path, bytes).unwrap();
        let restored = load_session_from(&path).unwrap();
        assert_eq!(restored.version, SESSION_VERSION);
        assert!(restored.portable.is_none());
        assert!(restored.view == s.view);
        assert!(restored.sync_dismissed.waypoint_hidden(Path::new("kit/10-Tracks/synced.wpt"), 4));
        assert_eq!(restored.kit_overlays, s.kit_overlays);
    }

    #[test]
    fn autosave_profiles_are_isolated_and_reset_invalidates_queued_worker() {
        let dir = tempfile::tempdir().unwrap();
        let a = SessionPaths::new(dir.path().join("iced"));
        let b = SessionPaths::new(dir.path().join("slint-dev"));
        let iced = Autosave::new(a.clone());
        let slint = Autosave::new(b.clone());
        let mut other = sample();
        other.next_id = 42;
        iced.run(iced.begin(), sample(), true).unwrap().1.unwrap();
        slint.run(slint.begin(), other.clone(), true).unwrap().1.unwrap();
        a.save_last_kit(dir.path());
        b.save_last_kit(dir.path());
        std::fs::write(a.legacy_session_path(), serde_json::to_vec(&sample()).unwrap()).unwrap();
        std::fs::write(b.legacy_session_path(), serde_json::to_vec(&other).unwrap()).unwrap();
        let queued = slint.begin();
        slint.clear();
        assert!(slint.run(queued, other.clone(), false).is_none());
        assert!(b.load_session().0.is_none());
        assert!(b.load_last_kit().is_none());
        assert!(!b.legacy_session_path().exists());
        assert_eq!(a.load_session().0.unwrap().next_id, 9);
        assert_eq!(a.load_last_kit().as_deref(), Some(dir.path()));
        assert!(a.legacy_session_path().is_file());
        slint.run(slint.begin(), other, false).unwrap().1.unwrap();
        let blocked = Autosave::blocked(b.clone(), "recovery copy failed".into());
        assert!(blocked.run(blocked.begin(), sample(), true).unwrap().1.is_err());
        blocked.clear();
        assert_eq!(b.load_session().0.unwrap().next_id, 42);
    }

}
