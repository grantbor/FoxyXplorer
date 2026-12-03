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

pub fn write_session_to(session: &Session, path: &std::path::Path) {
    if let Ok(json) = serde_json::to_string_pretty(session) {
        atomic_write(path, json.as_bytes());
    }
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

