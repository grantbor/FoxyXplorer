//! Пользовательские настройки: ~/.foxy/config.json
use serde::{Deserialize, Serialize};
use std::fs;
use std::path::PathBuf;
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Config {
    pub default_lon: f64,
    pub default_lat: f64,
    pub lang: String,
    pub simplify_tolerance: f64,
    #[serde(default = "default_grid_color")]
    pub grid_color: [u8; 3],
    /// Manual override; keep the chosen color even while automatic mode is active.
    #[serde(default)]
    pub grid_color_manual: bool,
    /// None preserves automatic selection for installations predating app keys.
    #[serde(default)]
    pub wikimapia_use_app_key: Option<bool>,
    #[serde(default)]
    pub drop_folder: String,
    #[serde(default = "default_drop_port")]
    pub drop_port: u16,
    #[serde(default = "default_ui_theme")]
    pub ui_theme: String,
    /// False for existing installations: FoxyUpload is opt-in.
    #[serde(default)]
    pub ftp_enabled: bool,
    /// Last FoxySync role; the service is always off on application startup.
    #[serde(default = "default_sync_role")]
    pub foxysync_role: String,
    #[serde(default)]
    pub foxysync_peer_ip: String,
    /// A single regional Garmin basemap, independent of sessions and kits.
    #[serde(default)]
    pub garmin_path: String,
}

fn default_sync_role() -> String { "cartographer".into() }
fn default_drop_port() -> u16 { 8070 }
fn default_ui_theme() -> String { "Default".to_string() }

fn default_grid_color() -> [u8; 3] {
    [255, 70, 70]
}

impl Default for Config {
    fn default() -> Self {
        Self {
            default_lon: crate::DEFAULT_CENTER_LON,
            default_lat: crate::DEFAULT_CENTER_LAT,
            lang: "ru".into(),
            simplify_tolerance: crate::domain::simplify::DEFAULT_TOLERANCE_M,
            grid_color: default_grid_color(),
            grid_color_manual: false,
            wikimapia_use_app_key: None,
            drop_folder: String::new(),
            drop_port: default_drop_port(),
            ui_theme: default_ui_theme(),
            ftp_enabled: false,
            foxysync_role: default_sync_role(),
            foxysync_peer_ip: String::new(),
            garmin_path: String::new(),
        }
    }
}
fn config_dir() -> PathBuf {
    let mut p = dirs::config_dir()
        .or_else(dirs::home_dir)
        .unwrap_or_else(|| PathBuf::from("."));

    p.push("foxy");
    p
}
pub fn path() -> PathBuf {
    config_dir().join("config.json")
}
pub fn load() -> Config {
    let p = path();
    match fs::read_to_string(&p) {
        Ok(s) => serde_json::from_str(&s).unwrap_or_else(|e| {
            eprintln!("{}: {e}", crate::t!("msg_0407"));
            Config::default()
        }),
        Err(_) => Config::default(),
    }
}
pub fn save(cfg: &Config) -> Result<(), String> {
    let dir = config_dir();
    fs::create_dir_all(&dir).map_err(|e| format!("mkdir: {e}"))?;
    let s = serde_json::to_string_pretty(cfg).map_err(|e| e.to_string())?;
    crate::util::atomic_write::write(&path(), s).map_err(|e| format!("write: {e}"))
}

#[cfg(test)]
mod grid_color_config_tests {
    use super::Config;

    #[test]
    fn legacy_config_defaults_to_auto_but_keeps_saved_color() {
        let mut cfg = Config::default();
        cfg.grid_color = [12, 34, 56];
        let mut json = serde_json::to_value(&cfg).unwrap();
        json.as_object_mut().unwrap().remove("grid_color_manual");
        let restored: Config = serde_json::from_value(json).unwrap();
        assert!(!restored.grid_color_manual);
        assert_eq!(restored.grid_color, cfg.grid_color);
    }

    #[test]
    fn garmin_path_defaults_to_empty_and_round_trips() {
        let mut cfg = Config::default();
        let mut json = serde_json::to_value(&cfg).unwrap();
        json.as_object_mut().unwrap().remove("garmin_path");
        let legacy: Config = serde_json::from_value(json).unwrap();
        assert!(legacy.garmin_path.is_empty());
        cfg.garmin_path = "maps/Region 2026.img".into();
        let restored: Config = serde_json::from_str(&serde_json::to_string(&cfg).unwrap()).unwrap();
        assert_eq!(restored.garmin_path, cfg.garmin_path);
    }

    #[test]
    fn manual_mode_round_trips() {
        let mut cfg = Config::default();
        cfg.grid_color_manual = true;
        cfg.grid_color = [12, 34, 56];
        let restored: Config = serde_json::from_str(&serde_json::to_string(&cfg).unwrap()).unwrap();
        assert!(restored.grid_color_manual);
        assert_eq!(restored.grid_color, cfg.grid_color);
    }
}
