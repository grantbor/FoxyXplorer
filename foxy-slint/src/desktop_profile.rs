//! One-time import of the installed desktop settings. Called only with the
//! autosave lock held. Never copy secrets or read the experimental profile.
use crate::{
    MapPreferences, Preferences, desktop_foxysync, desktop_settings, normalize_simplify_tolerance,
    parse_dimension,
};
use foxy_services::foxysync::Role;
use std::{
    fs, io,
    path::{Path, PathBuf},
};

const MARKER: &str = "desktop-profile-v1";
const BACKUP: &str = "before-slint-v1";

pub(crate) fn directory() -> io::Result<PathBuf> {
    dirs::config_dir()
        .map(|root| root.join("foxy"))
        .ok_or_else(|| io::Error::other("no system config directory"))
}

fn preserve(profile: &Path) -> io::Result<()> {
    let dest = profile.join(BACKUP);
    if dest.is_dir() && dest.join("complete").is_file() {
        return Ok(());
    }
    if dest.try_exists()? {
        return Err(io::Error::other("incomplete before-slint-v1 backup"));
    }
    let stage = tempfile::Builder::new()
        .prefix(".profile-backup-")
        .tempdir_in(profile)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(stage.path(), fs::Permissions::from_mode(0o700))?;
    }
    for name in ["config.json", "session.foxy", "session.json", "last_kit"] {
        let path = profile.join(name);
        if !path.try_exists()? {
            continue;
        }
        if !path.is_file() {
            return Err(io::Error::other(format!("invalid profile entry: {name}")));
        }
        let mut copy = fs::File::create_new(stage.path().join(name))?;
        io::copy(&mut fs::File::open(path)?, &mut copy)?;
        copy.sync_all()?;
    }
    fs::File::create_new(stage.path().join("complete"))?.sync_all()?;
    #[cfg(unix)]
    fs::File::open(stage.path())?.sync_all()?;
    fs::rename(stage.path(), dest)?;
    #[cfg(unix)]
    fs::File::open(profile)?.sync_all()?;
    Ok(())
}

// The marker is the last write. Interrupted runs can resume without
// replacing settings already written by the desktop or rotating the backup.
pub(crate) fn initialize(profile: &Path, size: Option<(f32, f32)>) -> io::Result<Option<PathBuf>> {
    let marker = profile.join(MARKER);
    if marker.try_exists()? {
        if fs::read(&marker)? != b"1\n" {
            return Err(io::Error::other("invalid desktop profile marker"));
        }
        return Ok(None);
    }
    let config = match fs::read(profile.join("config.json")) {
        Ok(bytes) => serde_json::from_slice::<serde_json::Map<String, serde_json::Value>>(&bytes)
            .map_err(|e| {
            io::Error::new(io::ErrorKind::InvalidData, format!("config.json: {e}"))
        })?,
        Err(e) if e.kind() == io::ErrorKind::NotFound => Default::default(),
        Err(e) => return Err(e),
    };
    preserve(profile)?;
    let string = |key: &str| config.get(key).and_then(|v| v.as_str()).unwrap_or_default();
    let number = |key: &str| config.get(key).and_then(|v| v.as_f64());
    let boolean = |key: &str| config.get(key).and_then(|v| v.as_bool());
    if !profile.join("desktop-prefs.txt").try_exists()? {
        let mut p = Preferences::default();
        p.english = string("lang").eq_ignore_ascii_case("en");
        p.dark = string("ui_theme").eq_ignore_ascii_case("dark");
        if let Some((lat, lon)) = number("default_lat").zip(number("default_lon")) {
            if let Some(center) = desktop_settings::location(&format!("{lat} {lon}")) {
                p.start = center;
            }
        }
        if let Some(t) = number("simplify_tolerance").and_then(normalize_simplify_tolerance) {
            p.simplify_tolerance_m = t;
        }
        if let Some(rgb) = config
            .get("grid_color")
            .and_then(|v| serde_json::from_value::<[u8; 3]>(v.clone()).ok())
        {
            p.grid_rgb = rgb;
            if boolean("grid_color_manual") == Some(true) {
                p.grid_color = 6;
            }
        }
        p.key_mode = match boolean("wikimapia_use_app_key") {
            Some(true) => 1,
            Some(false) => 0,
            None => -1,
        };
        if let Some(port) = config
            .get("drop_port")
            .and_then(|v| v.as_u64())
            .and_then(|n| u16::try_from(n).ok())
        {
            p.drop_port = port;
        }
        p.ftp_enabled = boolean("ftp_enabled") == Some(true);
        if let Some((w, h)) = size {
            p.window_width = parse_dimension(&w.to_string(), 860.0).unwrap_or(p.window_width);
            p.window_height = parse_dimension(&h.to_string(), 560.0).unwrap_or(p.window_height);
        }
        p.save(profile)?;
    }
    if !profile.join("desktop-maps.json").try_exists()? {
        let path = string("garmin_path").trim();
        MapPreferences {
            garmin_path: (!path.is_empty()).then(|| PathBuf::from(path)),
            ..Default::default()
        }
        .save(profile)?;
    }
    if !profile.join("foxysync.txt").try_exists()? {
        desktop_foxysync::remember(
            profile,
            Role::from_config(string("foxysync_role")),
            string("foxysync_peer_ip"),
        )?;
    }
    foxy_services::atomic_write::write(&marker, b"1\n")?;
    let drop = string("drop_folder");
    Ok((!drop.is_empty()).then(|| PathBuf::from(drop)))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn imports_once_preserves_sources_and_respects_later_changes() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let data = br#"{"lang":"en","default_lat":55.5,"default_lon":82.5,"grid_color":[10,20,30],
            "grid_color_manual":true,"wikimapia_use_app_key":false,"simplify_tolerance":3.4,
            "ftp_enabled":true,"drop_port":8123,"drop_folder":"old drop","garmin_path":"a b.img",
            "foxysync_role":"coordinator","foxysync_peer_ip":"192.168.1.1","unknown":42}"#;
        fs::write(root.join("config.json"), data).unwrap();
        fs::write(root.join("session.foxy"), b"original").unwrap();
        assert_eq!(
            initialize(root, Some((1300., 900.))).unwrap(),
            Some(PathBuf::from("old drop"))
        );
        let mut p = Preferences::load(root);
        assert!(p.english && p.ftp_enabled);
        assert_eq!(
            (p.start, p.grid_rgb, p.grid_color, p.key_mode),
            ((55.5, 82.5), [10, 20, 30], 6, 0)
        );
        assert_eq!(
            (p.window_width, p.simplify_tolerance_m, p.drop_port),
            (1300., 3.4, 8123)
        );
        assert_eq!(
            MapPreferences::load(root).garmin_path,
            Some(PathBuf::from("a b.img"))
        );
        assert_eq!(
            fs::read_to_string(root.join("foxysync.txt")).unwrap(),
            "coordinator\n192.168.1.1\n"
        );
        p.ftp_enabled = false;
        p.save(root).unwrap();
        fs::write(root.join("session.foxy"), b"new").unwrap();
        assert!(initialize(root, None).unwrap().is_none());
        assert_eq!(Preferences::load(root), p);
        assert_eq!(fs::read(root.join("config.json")).unwrap(), data);
        assert_eq!(
            fs::read(root.join(BACKUP).join("session.foxy")).unwrap(),
            b"original"
        );
    }

    #[test]
    fn fresh_install_and_resume_keep_explicit_consent_off() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        initialize(root, None).unwrap();
        assert_eq!(Preferences::load(root), Preferences::default());
        assert_eq!(MapPreferences::load(root), MapPreferences::default());
        assert!(!root.join("session.foxy").exists());
        fs::remove_file(root.join(MARKER)).unwrap();
        fs::write(root.join("config.json"), br#"{"ftp_enabled":true}"#).unwrap();
        initialize(root, None).unwrap();
        assert!(!Preferences::load(root).ftp_enabled);
        assert!(!root.join(BACKUP).join("config.json").exists());
    }

    #[test]
    fn broken_json_does_not_commit_defaults() {
        let dir = tempfile::tempdir().unwrap();
        fs::write(dir.path().join("config.json"), b"{").unwrap();
        assert!(initialize(dir.path(), None).is_err());
        assert!(!dir.path().join(MARKER).exists());
        assert!(!dir.path().join("desktop-prefs.txt").exists());
    }
}
