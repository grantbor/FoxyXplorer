//! Iced session facade. Only this adapter knows the production config path.
use std::path::{Path, PathBuf};

pub use foxy_core::session::{Autosave, KitOverlays, SESSION_VERSION, Session, SessionView,
    load_session_from, replace_kit_overlays, suggested_save_file, write_session_to};
use foxy_core::session::{SessionPaths, StartupIssue};

pub fn foxy_config_dir() -> PathBuf {
    dirs::config_dir()
        .unwrap_or_else(|| PathBuf::from("."))
        .join("foxy")
}

fn paths() -> SessionPaths {
    SessionPaths::new(foxy_config_dir())
}

pub fn load_last_kit() -> Option<PathBuf> {
    paths().load_last_kit()
}

pub fn save_last_kit(path: &Path) {
    paths().save_last_kit(path);
}

pub(crate) fn load_session() -> (Option<Session>, Option<StartupIssue>) {
    paths().load_session()
}

pub(crate) fn new_autosave() -> Autosave {
    Autosave::new(paths())
}

pub(crate) fn blocked_autosave(reason: String) -> Autosave {
    Autosave::blocked(paths(), reason)
}

#[cfg(test)]
mod trk_session_tests {
    use super::*;
    use std::sync::Arc;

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
            "version": SESSION_VERSION, "last_kit": null,
            "view": { "cx": 0.0, "cy": 0.0, "scale": 1.0, "active": 0,
                "show_grid": true, "show_labels": true, "format_str": "Decimal" },
            "tracks": [], "waypoints": [], "next_id": 0
        })).unwrap();
        let loaded = crate::io::load_user_file(&source, &mut session.next_id).unwrap();
        session.tracks = loaded.tracks.into_iter().map(Arc::new).collect();
        session.waypoints = loaded.waypoints.into_iter().map(Arc::new).collect();
        assert_eq!(session.tracks[0].name, "Field");
        assert!(matches!(&session.tracks[0].source,
            crate::domain::FileSource::File { read_only: true, .. }));
        assert!(crate::io::save_any(&[session.tracks[0].as_ref()], &[], &source).is_err());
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
