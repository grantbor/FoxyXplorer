use std::path::{Path, PathBuf};
use serde::{Deserialize, Serialize};
use crate::domain::{Track, Waypoint};

fn default_show_wiki() -> bool { true }

#[derive(Serialize, Deserialize)]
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

#[derive(Serialize, Deserialize)]
pub struct Session {
    pub version: u32,
    pub last_kit: Option<PathBuf>,
    /// Last explicitly opened/saved session, retained by the local autosave.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_session_file: Option<PathBuf>,
    pub view: SessionView,
    #[serde(default)]
    pub theme: Option<String>, 
    pub tracks: Vec<Track>,
    pub waypoints: Vec<Waypoint>,
    pub next_id: u64,
    /// User-dismissed FoxySync map objects persist between connection and app restarts.
    #[serde(default)]
    pub sync_dismissed: crate::foxysync::dismissed::Dismissed,
    /// Original zero-based slot in the source file, indexed by runtime object ID.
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
}

pub fn foxy_config_dir() -> PathBuf {
    dirs::config_dir()
        .unwrap_or_else(|| PathBuf::from("."))
        .join("foxy")
}

pub fn last_kit_path() -> PathBuf {
    foxy_config_dir().join("last_kit")
}

pub fn load_last_kit() -> Option<PathBuf> {
    std::fs::read_to_string(last_kit_path())
        .ok()
        .map(|s| PathBuf::from(s.trim()))
        .filter(|p| p.is_dir())
}

pub fn save_last_kit(path: &Path) {
    let _ = std::fs::create_dir_all(foxy_config_dir());
    let _ = std::fs::write(last_kit_path(), path.to_string_lossy().as_bytes());
}

pub fn session_path() -> PathBuf {
    foxy_config_dir().join("session.json")
}

pub fn load_session() -> Option<Session> {
    let path = session_path();
    let content = std::fs::read_to_string(path).ok()?;
    let session: Session = serde_json::from_str(&content).ok()?;
    if session.version == 1 {
        Some(session)
    } else {
        None
    }
}

fn atomic_write(path: &Path, bytes: &[u8]) {
    if let Some(parent) = path.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    let tmp = path.with_extension("json.tmp");
    if std::fs::write(&tmp, bytes).is_ok() {
        let _ = std::fs::rename(&tmp, path);
    }
}

pub fn write_session(session: &Session) {
    if let Ok(json) = serde_json::to_string_pretty(session) {
        atomic_write(&session_path(), json.as_bytes());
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

pub fn write_session_to(session: &Session, path: &Path) -> std::io::Result<()> {
    use std::io::Write;
    let json = serde_json::to_string_pretty(session).map_err(std::io::Error::other)?;
    let parent = path.parent().filter(|p| !p.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    std::fs::create_dir_all(parent)?;
    // Use a unique temporary file in the same directory, so an error cannot
    // leave a half-written session or overwrite an unrelated .json.tmp file.
    let mut tmp = tempfile::NamedTempFile::new_in(parent)?;
    tmp.write_all(json.as_bytes())?;
    tmp.flush()?;
    tmp.persist(path).map_err(|e| e.error)?;
    Ok(())
}

pub fn load_session_from(path: &std::path::Path) -> Option<Session> {
    let content = std::fs::read_to_string(path).ok()?;
    let session: Session = serde_json::from_str(&content).ok()?;
    if session.version == 1 { Some(session) } else { None }
}

pub fn clear_session_files() {
    let _ = std::fs::remove_file(session_path());
    let _ = std::fs::remove_file(last_kit_path());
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
            "version": 1,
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
mod trk_session_tests {
    use super::*;

    #[test]
    fn imported_trk_survives_without_original_file() {
        let dir = tempfile::tempdir().unwrap();
        let source = dir.path().join("Field.TRK");
        let session_path = dir.path().join("Field.foxy");
        // Minimal MultiTrack: no metadata, one embedded waypoint, two segments.
        let mut bytes = Vec::new();
        fn int(bytes: &mut Vec<u8>, value: i32) { bytes.extend(value.to_be_bytes()); }
        fn point(bytes: &mut Vec<u8>, lon: i32, time: i64) {
            int(bytes, 22); int(bytes, lon); int(bytes, 550_000_000);
            bytes.push(b'e'); int(bytes, 123_456);
            bytes.push(b't'); bytes.extend(time.to_be_bytes());
        }
        for value in [0x5050_0e01, 8, -1, -1, 1, -1] { int(&mut bytes, value); }
        point(&mut bytes, 830_000_000, 1_700_000_000_123);
        int(&mut bytes, 2);
        for i in 0..2 {
            int(&mut bytes, -1); int(&mut bytes, 1);
            point(&mut bytes, 830_000_000 + i * 100, 1_700_000_000_123 + i as i64 * 1000);
        }
        std::fs::write(&source, &bytes).unwrap();
        let mut session: Session = serde_json::from_value(serde_json::json!({
            "version": 1, "last_kit": null,
            "view": { "cx": 0.0, "cy": 0.0, "scale": 1.0, "active": 0,
                "show_grid": true, "show_labels": true, "format_str": "Decimal" },
            "tracks": [], "waypoints": [], "next_id": 0
        })).unwrap();
        let loaded = crate::io::load_user_file(&source, &mut session.next_id).unwrap();
        session.tracks = loaded.tracks;
        session.waypoints = loaded.waypoints;
        assert_eq!(session.tracks[0].name, "Field");
        assert!(matches!(&session.tracks[0].source,
            crate::domain::FileSource::File { read_only: true, .. }));
        assert!(crate::io::save_any(&[&session.tracks[0]], &[], &source).is_err());
        assert_eq!(std::fs::read(&source).unwrap(), bytes);
        write_session_to(&session, &session_path).unwrap();
        std::fs::remove_file(&source).unwrap();
        let restored = load_session_from(&session_path).unwrap();
        assert_eq!(restored.tracks.len(), 1);
        assert_eq!(restored.tracks[0].segments.len(), 2);
        assert_eq!(restored.waypoints.len(), 1);
        let p = &restored.tracks[0].segments[0].points[0];
        assert_eq!((p.lat, p.lon, p.ele, p.time), (55.0, 83.0, Some(123.456), Some(1_700_000_000.123)));
        assert_eq!((p.hdop, p.speed_m_s), (None, None));
        assert_eq!(restored.waypoints[0].time, Some(1_700_000_000.123));
    }
}
