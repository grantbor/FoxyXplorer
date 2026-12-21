//! Shared session snapshot for portable saves and profile-local autosave.
//! Portable files never contain the local last-session pointer.
use crate::{ConfirmationPrompt, DestinationChoice, DesktopWindow, PreviewState};
use foxy_core::{map::xyz::Camera, session::{self, KitOverlays, Session, SessionView, SESSION_VERSION}};
use slint::ComponentHandle;
use std::{io, path::{Path, PathBuf}};

#[derive(Clone, Copy)]
pub(crate) struct ViewFlags {
    pub grid: bool,
    pub utm: bool,
    pub labels: bool,
    pub wiki: bool,
    pub area_labels: bool,
    pub dem: bool,
    pub dark: bool,
}

impl ViewFlags {
    pub(crate) fn from_ui(ui: &DesktopWindow) -> Self {
        Self { grid: ui.get_show_grid(), utm: ui.get_show_utm_grid(),
            labels: ui.get_show_grid_labels(), wiki: ui.get_show_wiki(),
            area_labels: ui.get_show_area_labels(),
            dem: ui.get_show_dem(), dark: ui.get_dark_mode() }
    }
}

pub(crate) fn empty_session() -> Session {
    Session {
        version: SESSION_VERSION, last_kit: None, last_session_file: None,
        view: SessionView { cx: 0.0, cy: 0.0, scale: 1.0, active: 0,
            show_grid: true, show_utm_grid: false, show_labels: true,
            show_wiki: true, show_area_labels: true, show_dem: false,
            format_str: "Decimal".into(), window_size: None, window_pos: None },
        theme: None, tracks: Vec::new(), waypoints: Vec::new(), next_id: 0,
        sync_dismissed: Default::default(), sync_track_slots: Default::default(),
        sync_waypoint_slots: Default::default(), last_open_dir: None,
        last_save_dir: None, ftp_remote_folder: String::new(),
        foxydrop_folder: String::new(), kit_overlays: None, portable: None,
    }
}

/// Start from the opened session's metadata, not a reconstruction that drops
/// fields the Slint interface does not yet expose. Only the live data and
/// implemented view settings are changed. Active layer IDs refer to Iced's
/// original kit order, not to the XYZ provider menu.
pub(crate) fn snapshot(state: &PreviewState, camera: Camera, flags: ViewFlags,
    overlays: Option<KitOverlays>, kit: Option<(&Path, usize)>) -> io::Result<Session> {
    let mut result = state.session_metadata.clone().unwrap_or_else(empty_session);
    let view = camera.to_mercator().ok_or_else(|| io::Error::other("invalid camera"))?;
    result.version = SESSION_VERSION;
    result.last_session_file = None; // same portable-file rule as Iced
    result.tracks = state.tracks.clone();
    result.waypoints = state.waypoints.clone();
    result.next_id = state.local_id_floor();
    if let Some(dir) = &state.last_open_dir { result.last_open_dir = Some(dir.clone()); }
    if let Some(dir) = &state.last_save_dir { result.last_save_dir = Some(dir.clone()); }
    result.ftp_remote_folder = state.upload_remote_folder().to_owned();
    result.view.cx = view.cx;
    result.view.cy = view.cy;
    result.view.scale = view.scale;
    result.view.show_grid = flags.grid;
    result.view.show_utm_grid = flags.utm;
    result.view.show_labels = flags.labels;
    result.view.show_wiki = flags.wiki;
    result.view.show_area_labels = flags.area_labels;
    result.view.show_dem = flags.dem;
    result.theme = Some(if flags.dark { "dark" } else { "light" }.into());
    if let Some((path, active)) = kit {
        result.last_kit = Some(path.to_path_buf());
        result.view.active = active;
    }
    // None on an old session means unknown, not explicitly empty. Keep that
    // distinction when no real kit has been opened in this process.
    result.kit_overlays = overlays.or_else(|| state.session_metadata.is_none()
        .then(|| KitOverlays::capture(None, &[], &[])));
    Ok(result)
}

/// The local checkpoint remembers the last portable file, but does not
/// write it. Keep this pointer out of portable saves themselves.
pub(crate) fn local_snapshot(state: &PreviewState, camera: Camera, flags: ViewFlags,
    overlays: Option<KitOverlays>, kit: Option<(&Path, usize)>) -> io::Result<Session> {
    let mut result = snapshot(state, camera, flags, overlays, kit)?;
    result.last_session_file = state.session_path.clone();
    Ok(result)
}

/// Resolve the portable kit name against local candidates. Never scan an
/// arbitrary tree or follow a foreign absolute path just because it exists.
pub(crate) fn resolve_portable_kit(session: &mut Session, file: &Path, current: Option<&Path>) {
    let Some(portable) = session.portable.as_ref() else { return; };
    let Some(name) = portable.kit_name.as_deref().filter(|n| session::safe_kit_name(n)) else { return; };
    let matches = |p: &Path| p.file_name().and_then(|n| n.to_str()) == Some(name)
        && foxy_services::local_kit::looks_like_map_kit(p);
    let sibling = file.parent().map(|p| p.join(name));
    let candidate = current.filter(|p| matches(p)).map(Path::to_path_buf)
        .or_else(|| sibling.filter(|p| matches(p)))
        .or_else(|| session.last_kit.as_deref().filter(|p| p.is_absolute() && matches(p)).map(Path::to_path_buf));
    // The old path is only a same-device hint. No unrelated kit becomes an
    // FTP/export destination when the referenced kit is unavailable.
    let relocated = candidate != session.last_kit;
    session.last_kit = candidate;
    if relocated {
        // A foreign/custom receive directory and file-dialog paths are not
        // permissions for the new device or a different copy of the kit.
        session.foxydrop_folder.clear();
        session.last_open_dir = None;
        session.last_save_dir = None;
    }
    if let Some(kit) = &session.last_kit {
        use foxy_core::domain::FileSource;
        let rebase = |p: &Path| -> Option<PathBuf> {
            let text = p.to_str()?.replace('\\', "/");
            if !text.split('/').any(|p| p.eq_ignore_ascii_case("10-Tracks")) { return None; }
            Some(kit.join("10-Tracks").join(session::relative_source(p)?))
        };
        let source = |s: &mut FileSource| match s {
            FileSource::File { path, read_only } => {
                if relocated { *read_only = true; }
                if let Some(new) = rebase(path) { if *path != new { *read_only = true; *path = new; } }
            }
            FileSource::Synced { path } => { if let Some(new) = rebase(path) { *path = new; } }
            FileSource::New => {},
        };
        for t in &mut session.tracks { source(&mut std::sync::Arc::make_mut(t).source); }
        for w in &mut session.waypoints { source(&mut std::sync::Arc::make_mut(w).source); }
        for map in [&mut session.sync_dismissed.tracks, &mut session.sync_dismissed.waypoints] {
            let old = std::mem::take(map);
            for (p, ids) in old {
                let p = rebase(&p).or_else(|| session::relative_source(&p).map(|name| kit.join("10-Tracks").join(name))).unwrap_or(p);
                map.entry(p).or_default().extend(ids);
            }
        }
    } else if relocated {
        use foxy_core::domain::FileSource;
        for t in &mut session.tracks {
            if let FileSource::File { read_only, .. } = &mut std::sync::Arc::make_mut(t).source {
                *read_only = true;
            }
        }
        for w in &mut session.waypoints {
            if let FileSource::File { read_only, .. } = &mut std::sync::Arc::make_mut(w).source {
                *read_only = true;
            }
        }
    }
}

fn destination(mut path: PathBuf) -> io::Result<PathBuf> {
    if path.extension().is_none() { path.set_extension("foxy"); }
    if !path.extension().and_then(|ext| ext.to_str()).is_some_and(|ext| ext.eq_ignore_ascii_case("foxy")) {
        return Err(io::Error::new(io::ErrorKind::InvalidInput, "expected .foxy extension"));
    }
    Ok(path)
}

// The native Save dialog confirms overwriting the path it returns. Only
// ask again if normalization changed that path to a different existing file.
fn checked_destination(selected: PathBuf) -> io::Result<(PathBuf, bool)> {
    let path = destination(selected.clone())?;
    let confirm = match std::fs::symlink_metadata(&path) {
        Ok(metadata) => {
            if !metadata.is_file() { return Err(io::Error::other("destination is not a regular file")); }
            path != selected
        }
        Err(error) if error.kind() == io::ErrorKind::NotFound => false,
        Err(error) => return Err(error),
    };
    Ok((path, confirm))
}

pub(crate) fn choose_destination(ui: &DesktopWindow, previous: Option<&Path>, kit: Option<&Path>) -> io::Result<Option<DestinationChoice>> {
    let english = ui.get_english();
    let parent = ui.window().window_handle();
    let (name, dir) = session::suggested_save_file(kit, previous);
    let mut dialog = rfd::FileDialog::new().set_parent(&parent)
        .set_title(if english { "Save session as" } else { "Сохранить сессию как" })
        .add_filter("FoxyXplorer (.foxy)", &["foxy", "FOXY"]).set_file_name(&name);
    if let Some(dir) = dir { dialog = dialog.set_directory(dir); }
    let Some(path) = dialog.save_file() else { return Ok(None); };
    let (path, confirm) = checked_destination(path)?;
    let prompt = confirm.then(|| ConfirmationPrompt::new(
        if english { "Replace session?" } else { "Перезаписать сессию?" },
        format!("{}\n{}", if english { "Replace this existing file?" } else { "Перезаписать существующий файл?" }, path.display())));
    Ok(Some((path, prompt)))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn flags() -> ViewFlags {
        ViewFlags { grid: true, utm: true, labels: false, wiki: false, area_labels: false, dem: true, dark: true }
    }

    #[test]
    fn mobile_kit_is_resolved_locally_and_source_remains_read_only() {
        let dir = tempfile::tempdir().unwrap();
        let kit = dir.path().join("2026-12-20_Test");
        std::fs::create_dir_all(kit.join("10-Tracks")).unwrap();
        let mut saved = empty_session();
        saved.portable = Some(session::PortableView {
            kit_name: Some("2026-12-20_Test".into()),
            layer: session::SessionLayer::Esri, wikimapia: false,
            palette: session::SessionPalette::Properties,
        });
        let mut point = foxy_core::domain::new_user_waypoint(9, "test".into(), 83.0, 55.0);
        point.source = foxy_core::domain::FileSource::File {
            path: "10-Tracks/2OK/test.wpt".into(), read_only: true,
        };
        saved.waypoints.push(std::sync::Arc::new(point));
        resolve_portable_kit(&mut saved, &dir.path().join("mobile.foxy"), None);
        assert_eq!(saved.last_kit.as_deref(), Some(kit.as_path()));
        assert_eq!(saved.waypoints[0].source, foxy_core::domain::FileSource::File {
            path: kit.join("10-Tracks/2OK/test.wpt"), read_only: true,
        });
        std::fs::remove_dir_all(&kit).unwrap();
        resolve_portable_kit(&mut saved, &dir.path().join("mobile.foxy"), None);
        assert!(saved.last_kit.is_none());
        assert_eq!(saved.waypoints.len(), 1);
    }

    #[test]
    fn new_session_round_trip_preserves_camera_and_overlay_flags() {
        let camera = crate::default_camera();
        let snapshot = snapshot(&PreviewState::default(), camera, flags(), None, None).unwrap();
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("new.foxy");
        session::write_session_to(&snapshot, &path).unwrap();
        let loaded = session::load_session_from(&path).unwrap();
        assert_eq!(loaded.version, SESSION_VERSION);
        assert!(loaded.view == snapshot.view);
        assert_eq!(loaded.theme.as_deref(), Some("dark"));
        assert_eq!(loaded.kit_overlays, snapshot.kit_overlays);
        assert!(loaded.kit_overlays.is_some());
        assert!(loaded.last_session_file.is_none());
    }

    #[test]
    fn area_label_visibility_is_now_a_live_session_flag() {
        let mut original=empty_session();original.view.show_area_labels=false;
        let state=PreviewState {session_metadata:Some(original),..Default::default()};
        let mut live_flags=flags();live_flags.area_labels=true;
        let result=snapshot(&state,crate::default_camera(),live_flags,None,None).unwrap();
        assert!(result.view.show_area_labels);
        let preview=crate::preview_from_session(Path::new("area-labels.foxy"),result);
        assert!(preview.show_area_labels);
    }

    #[test]
    fn portable_save_keeps_unimplemented_metadata() {
        let mut original = empty_session();
        original.last_kit = Some("old-kit".into());
        original.last_session_file = Some("foreign.foxy".into());
        original.view.active = 4;
        original.view.show_area_labels = false;
        original.view.window_pos = Some((10.0,20.0));
        original.ftp_remote_folder = "remote".into();
        original.foxydrop_folder = "drop".into();
        original.sync_track_slots.insert(77, 3);
        let state = PreviewState { session_metadata: Some(original), next_id: 78, ..Default::default() };
        let result = snapshot(&state, crate::default_camera(), flags(), None, None).unwrap();
        assert_eq!(result.last_kit.as_deref(), Some(Path::new("old-kit")));
        assert_eq!(result.view.active, 4);
        assert!(!result.view.show_area_labels);
        assert_eq!(result.view.window_pos, Some((10.0,20.0)));
        assert_eq!(result.ftp_remote_folder, "remote");
        assert_eq!(result.foxydrop_folder, "drop");
        assert_eq!(result.sync_track_slots.get(&77), Some(&3));
        assert!(result.last_session_file.is_none() && result.kit_overlays.is_none());
        let overlays = KitOverlays::capture(None, &[], &[]);
        let result = snapshot(&state, crate::default_camera(), flags(), Some(overlays.clone()), Some((Path::new("new-kit"), 2))).unwrap();
        assert_eq!(result.last_kit.as_deref(), Some(Path::new("new-kit")));
        assert_eq!(result.view.active, 2);
        assert_eq!(result.kit_overlays, Some(overlays));
    }

    #[test]
    fn upload_folder_override_round_trips_and_can_explicitly_reset_metadata() {
        let mut original = empty_session();
        original.ftp_remote_folder = "old-remote".into();
        let mut state = PreviewState { session_metadata: Some(original), ..Default::default() };
        let camera = crate::default_camera();
        assert_eq!(snapshot(&state, camera, flags(), None, None).unwrap().ftp_remote_folder, "old-remote");
        state.ftp_remote_folder_override = Some("new-remote".into());
        let session = snapshot(&state, camera, flags(), None, None).unwrap();
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("test.foxy");
        session::write_session_to(&session, &path).unwrap();
        assert_eq!(session::load_session_from(&path).unwrap().ftp_remote_folder, "new-remote");
        state.ftp_remote_folder_override = Some(String::new());
        assert!(local_snapshot(&state, camera, flags(), None, None).unwrap().ftp_remote_folder.is_empty());
    }

    #[test]
    fn confirmation_only_for_changed_existing_destination() {
        let dir = tempfile::tempdir().unwrap();
        let selected = dir.path().join("example");
        let target = selected.with_extension("foxy");
        assert_eq!(checked_destination(selected.clone()).unwrap(), (target.clone(), false));
        std::fs::write(&target, b"existing session").unwrap();
        assert_eq!(checked_destination(target.clone()).unwrap(), (target.clone(), false));
        assert_eq!(checked_destination(selected).unwrap(), (target.clone(), true));
        assert_eq!(std::fs::read(&target).unwrap().as_slice(), b"existing session");
        let directory = dir.path().join("directory.foxy");
        std::fs::create_dir(&directory).unwrap();
        assert!(checked_destination(directory).is_err());
    }

    #[test]
    fn local_checkpoint_does_not_replace_portable_file() {
        use foxy_core::session::{Autosave, SessionPaths};
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("portable.foxy");
        let state = PreviewState { session_path: Some(path.clone()), next_id: 12, ..Default::default() };
        let camera = crate::default_camera();
        let portable = snapshot(&state, camera, flags(), None, None).unwrap();
        session::write_session_to(&portable, &path).unwrap();
        let before = std::fs::read(&path).unwrap();
        let profile = dir.path().join("foxy-slint-dev");
        let paths = SessionPaths::new(&profile);
        let saver = Autosave::new(paths.clone());
        let mut local = local_snapshot(&state, camera, flags(), None, None).unwrap();
        local.next_id = 20;
        assert_eq!(local.last_session_file.as_deref(), Some(path.as_path()));
        assert!(portable.last_session_file.is_none());
        saver.run(saver.begin(), local.clone(), false).unwrap().1.unwrap();
        assert!(saver.run(saver.begin(), local, false).is_none());
        let (restored, issue) = paths.load_session();
        let restored = restored.unwrap();
        assert!(issue.is_none());
        assert_eq!(restored.last_session_file.as_deref(), Some(path.as_path()));
        assert_eq!(restored.next_id, 20);
        assert_eq!(std::fs::read(&path).unwrap(), before);
        assert_eq!(session::load_session_from(&path).unwrap().next_id, 12);
    }

    #[test]
    fn session_extension_is_explicit() {
        assert_eq!(destination("example".into()).unwrap(), PathBuf::from("example.foxy"));
        assert!(destination("example.FOXY".into()).is_ok());
        assert!(destination("example.gpx".into()).is_err());
    }
}
