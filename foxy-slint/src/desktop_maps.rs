//! Desktop map resources and profile-local preferences. Portable v3 files
//! retain the Iced kit slot; the global IMG path and XYZ provider are not
//! encoded into that slot. No network permissions are persisted here.
use crate::{DesktopWindow, PreviewState, desktop_grid::GridDisplay,
    desktop_ozf::LocalCache, desktop_garmin::GarminCache};
use foxy_core::{map::xyz::Camera, session::{GridData, WikiPoint}};
use foxy_services::{local_kit, online_tiles::BasemapSource};
use slint::VecModel;
use std::{io::{self, Write}, path::{Path, PathBuf}, rc::Rc};

const FILE: &str = "desktop-maps.json";

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct MapPreferences {
    pub(crate) xyz_index: i32,
    pub(crate) garmin_path: Option<PathBuf>,
    pub(crate) garmin_selected: bool,
}

impl MapPreferences {
    fn decode(bytes: &[u8]) -> io::Result<Self> {
        let (version, xyz_index, garmin_path, garmin_selected): (u32, i32, Option<PathBuf>, bool) =
            serde_json::from_slice(bytes).map_err(io::Error::other)?;
        if version != 1 { return Err(io::Error::other("unsupported desktop map preferences version")); }
        let xyz_index = usize::try_from(xyz_index).ok().and_then(BasemapSource::from_index)
            .unwrap_or(BasemapSource::Osm).index() as i32;
        let garmin_path = garmin_path.filter(|path| !path.as_os_str().is_empty());
        Ok(Self { xyz_index, garmin_selected: garmin_selected && garmin_path.is_some(), garmin_path })
    }

    pub(crate) fn load(profile: &Path) -> Self {
        let result = std::fs::read(profile.join(FILE));
        match result.and_then(|bytes| Self::decode(&bytes)) {
            Ok(prefs) => prefs,
            Err(error) => {
                if error.kind() != io::ErrorKind::NotFound { eprintln!("[desktop-maps] preferences not loaded: {error}"); }
                Self::default()
            }
        }
    }

    pub(crate) fn capture(ui: &DesktopWindow, garmin: &GarminCache) -> Self {
        let garmin_path = garmin.preferred_path().map(Path::to_path_buf);
        Self { xyz_index: ui.get_basemap_index(),
            garmin_selected: garmin_path.is_some() && ui.get_garmin_active() && !ui.get_local_active(), garmin_path }
    }

    // Called only by the profile-locked autosave worker or its final flush.
    // Avoid a second write when only the session changed (or neither did).
    pub(crate) fn save(&self, profile: &Path) -> io::Result<bool> {
        let bytes = serde_json::to_vec_pretty(&(1u32, self.xyz_index, &self.garmin_path, self.garmin_selected))
            .map_err(io::Error::other)?;
        let path = profile.join(FILE);
        match std::fs::read(&path) {
            Ok(old) if old == bytes => return Ok(false),
            Ok(_) => {},
            Err(error) if error.kind() == io::ErrorKind::NotFound => {},
            Err(error) => return Err(error),
        }
        let mut tmp = tempfile::NamedTempFile::new_in(profile)?;
        tmp.write_all(&bytes)?;
        tmp.as_file().sync_all()?;
        tmp.persist(&path).map_err(|error| error.error)?;
        #[cfg(unix)]
        std::fs::File::open(profile)?.sync_all()?;
        Ok(true)
    }

    pub(crate) fn reopen_garmin(&self, ui: &DesktopWindow, cache: &mut GarminCache, restore_selection: bool) {
        if let Some(path) = self.garmin_path.clone() {
            cache.request_open(path);
            ui.set_garmin_opening(true);
            ui.set_garmin_error("".into());
            ui.set_garmin_active(restore_selection && self.garmin_selected && !ui.get_local_active());
        }
    }
}

/// Shared preparation path for manual opening and session restoration. Never
/// copies a grid or changes any file in the kit directory.
pub(crate) struct PreparedKit {
    cache: Option<LocalCache>,
    names: Vec<String>,
    grid: Option<GridData>,
    wiki: Vec<WikiPoint>,
}

impl PreparedKit {
    pub(crate) fn read(path: &Path) -> io::Result<Self> {
        if !local_kit::looks_like_map_kit(path) { return Err(io::Error::other("not a map kit")); }
        let kit = local_kit::read_kit(path).map_err(|error| io::Error::other(format!("{error:?}")))?;
        for note in &kit.notes { eprintln!("[desktop-ozf] {note:?}"); }
        let (cache, names) = if kit.layers.is_empty() { (None, Vec::new()) } else {
            let (cache, names) = LocalCache::new(kit.layers)?;
            (Some(cache), names)
        };
        let wiki = kit.grid_source.as_deref().map(|source| foxy_services::wiki::load_for_grid(source)
            .unwrap_or_else(|error| { eprintln!("[desktop-wiki] {error}"); Vec::new() })).unwrap_or_default();
        Ok(Self { cache, names, grid: kit.grid, wiki })
    }

    pub(crate) fn install(self, ui: &DesktopWindow, path: &Path, local: &mut Option<LocalCache>,
        grids: &mut GridDisplay, session_slot: Option<usize>) -> Option<Camera> {
        let selected = match session_slot {
            Some(slot) => self.cache.as_ref().and_then(|cache| cache.index_for_session_layer(slot)),
            None => self.cache.as_ref().map(|_| 0),
        };
        let fit = if session_slot.is_none() {
            self.cache.as_ref().and_then(|cache| crate::viewport(ui).and_then(|v| cache.fit_camera(0, v)))
        } else { None }; // restoration must not recenter the saved camera
        let index = selected.or_else(|| self.cache.as_ref().map(|_| 0)).map_or(-1, |i| i as i32);
        *local = self.cache;
        if session_slot.is_some() {
            grids.restore_kit(Some((self.grid, self.wiki)));
        } else {
            grids.set_kit(self.grid, self.wiki);
        }
        let rows = Rc::new(VecModel::<slint::SharedString>::default());
        rows.set_vec(self.names.iter().map(|name| name.as_str().into()).collect::<Vec<slint::SharedString>>());
        ui.set_local_maps(rows.into());
        ui.set_local_index(index);
        ui.set_local_active(selected.is_some());
        ui.set_garmin_active(false);
        ui.set_local_limited(false);
        ui.set_kit_name(path.file_name().unwrap_or(path.as_os_str()).to_string_lossy().as_ref().into());
        ui.set_kit_error("".into());
        if selected.is_some() { ui.set_network_enabled(false); }
        fit
    }
}

fn clear_kit(ui: &DesktopWindow, local: &mut Option<LocalCache>, grids: &mut GridDisplay) {
    *local = None;
    grids.restore_kit(None);
    ui.set_local_maps(Rc::new(VecModel::<slint::SharedString>::default()).into());
    ui.set_local_index(-1);
    ui.set_local_active(false);
    ui.set_local_limited(false);
    ui.set_garmin_active(false);
    ui.set_kit_name("".into());
    ui.set_kit_error("".into());
}

/// A session replaces the previous kit, even if its own kit is absent or
/// unavailable. Preserve the metadata path for a future retry, but do not
/// advertise an unavailable directory as an export destination.
pub(crate) fn restore_session_kit(ui: &DesktopWindow, state: &PreviewState, local: &mut Option<LocalCache>,
    grids: &mut GridDisplay, export_kit: &mut Option<PathBuf>) {
    ui.set_network_enabled(false);
    *export_kit = None;
    if let Some((path, slot)) = state.session_metadata.as_ref()
        .and_then(|session| session.last_kit.as_deref().map(|path| (path, session.view.active))) {
        match PreparedKit::read(path) {
            Ok(kit) => {
                kit.install(ui, path, local, grids, Some(slot));
                *export_kit = Some(path.to_path_buf());
                println!("[desktop-ozf] session kit restored: {}", path.display());
                return;
            }
            Err(error) => {
                clear_kit(ui, local, grids);
                eprintln!("[desktop-ozf] cannot restore {}: {error}", path.display());
                ui.set_kit_error(path.to_string_lossy().as_ref().into());
                return;
            }
        }
    }
    clear_kit(ui, local, grids);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn map_preferences_round_trip_and_skip_unchanged() {
        let dir = tempfile::tempdir().unwrap();
        assert_eq!(MapPreferences::load(dir.path()), MapPreferences::default());
        let prefs = MapPreferences { xyz_index: 3, garmin_path: Some("maps/\u{041a}\u{0430}\u{0440}\u{0442}\u{0430}.img".into()), garmin_selected: true };
        assert!(prefs.save(dir.path()).unwrap());
        assert_eq!(MapPreferences::load(dir.path()), prefs);
        assert!(!prefs.save(dir.path()).unwrap());
        let changed = MapPreferences { xyz_index: 2, garmin_selected: false, ..prefs };
        assert!(changed.save(dir.path()).unwrap());
        assert_eq!(MapPreferences::load(dir.path()), changed);
    }

    #[test]
    fn invalid_provider_or_empty_img_path_has_safe_defaults() {
        assert_eq!(MapPreferences::decode(br#"[1,99,"",true]"#).unwrap(), MapPreferences::default());
        assert!(MapPreferences::decode(br#"[2,0,null,false]"#).is_err());
        assert!(MapPreferences::decode(b"not json").is_err());
    }

    #[test]
    fn missing_and_mapless_kits_are_distinct() {
        let dir = tempfile::tempdir().unwrap();
        assert!(PreparedKit::read(&dir.path().join("missing")).is_err());
        std::fs::create_dir(dir.path().join("10-Tracks")).unwrap();
        let kit = PreparedKit::read(dir.path()).unwrap();
        assert!(kit.cache.is_none() && kit.names.is_empty());
    }
}
