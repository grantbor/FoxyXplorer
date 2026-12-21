//! Desktop map resources and profile-local preferences. Portable v4 files
//! store basemap names independently of platform-local raster paths.
//! No network permissions are persisted here.
use crate::{DesktopWindow, PreviewState, desktop_grid::GridDisplay,
    desktop_ozf::LocalCache, desktop_garmin::GarminCache};
use foxy_core::{map::{self, xyz::{Camera, Viewport}}, session::{GridData, WikiPoint}};
use foxy_services::{local_kit, online_tiles::BasemapSource};
use slint::{Model, VecModel};
use std::{io::{self, Write}, path::{Path, PathBuf}, rc::Rc};

const FILE: &str = "desktop-maps.json";

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct MapPreferences {
    pub(crate) xyz_index: i32,
    pub(crate) garmin_path: Option<PathBuf>,
    // Keep the v1 profile layout. Last selection no longer overrides the
    // default when a regional map is opened.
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

    pub(crate) fn reopen_garmin(&self, ui: &DesktopWindow, cache: &mut GarminCache) {
        if let Some(path) = self.garmin_path.clone() {
            cache.request_open(path);
            ui.set_garmin_opening(true);
            ui.set_garmin_error("".into());
            select_default(ui, ui.get_local_active());
        }
    }
}

// Only choose a default when changing the map set. A user switching to
// Ozi or XYZ while an IMG is opening must retain that choice on completion.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum DefaultMap { Img, Ozi, Xyz }

fn default_map(img_name: &str, opening: bool, has_local_selection: bool) -> DefaultMap {
    if has_local_selection { DefaultMap::Ozi }
    else if opening || !img_name.is_empty() { DefaultMap::Img }
    else { DefaultMap::Xyz }
}

fn select_default(ui: &DesktopWindow, has_local_selection: bool) {
    let source = default_map(ui.get_garmin_name().as_str(), ui.get_garmin_opening(), has_local_selection);
    ui.set_local_active(source == DefaultMap::Ozi);
    ui.set_garmin_active(source == DefaultMap::Img);
}

/// Shared preparation path for manual opening and session restoration. Never
/// copies a grid or changes any file in the kit directory.
pub(crate) struct PreparedKit {
    cache: Option<LocalCache>,
    names: Vec<String>,
    grid: Option<GridData>,
    wiki: Vec<WikiPoint>,
    grid_warning: bool,
}

impl PreparedKit {
    pub(crate) fn read(path: &Path) -> io::Result<Self> {
        Self::read_impl(path, false)
    }

    pub(crate) fn read_downloaded(path: &Path) -> io::Result<Self> {
        Self::read_impl(path, true)
    }

    fn read_impl(path: &Path, downloaded: bool) -> io::Result<Self> {
        if !local_kit::looks_like_map_kit(path) { return Err(io::Error::other("not a map kit")); }
        let kit = if downloaded { local_kit::read_downloaded_kit(path) } else { local_kit::read_kit_prefer_points(path) }
            .map_err(|error| io::Error::other(format!("{error:?}")))?;
        for note in &kit.notes { eprintln!("[desktop-ozf] {note:?}"); }
        let grid_warning = kit.grid.is_none() && (downloaded || std::fs::symlink_metadata(path.join("3-Points.zip")).is_ok());
        let wiki = foxy_services::wiki::load_for_kit(path, &kit)
            .unwrap_or_else(|error| { eprintln!("[desktop-wiki] {error}"); Vec::new() });
        eprintln!("[desktop-wiki] grid={:?}, wiki points={}",
            kit.grid_member.as_deref().or_else(|| kit.grid_source.as_deref()?.strip_prefix(path).ok()), wiki.len());
        let (cache, names) = if kit.layers.is_empty() { (None, Vec::new()) } else {
            let (cache, names) = LocalCache::new(kit.layers)?;
            (Some(cache), names)
        };
        Ok(Self { cache, names, grid: kit.grid, wiki, grid_warning })
    }

    pub(crate) fn install(self, ui: &DesktopWindow, path: &Path, local: &mut Option<LocalCache>,
        grids: &mut GridDisplay, session_slot: Option<usize>) -> Option<Camera> {
        let selected = match session_slot {
            Some(slot) => self.cache.as_ref().and_then(|cache| cache.index_for_session_layer(slot)),
            None => self.cache.as_ref().map(|_| 0),
        };
        let fit = if session_slot.is_none() {
            crate::viewport(ui).and_then(|v| {
                // Preserve the established raster fit. Minimal kits have no
                // raster; use their own reference grid, not the old camera.
                self.cache.as_ref().and_then(|cache| cache.fit_camera(0, v))
                    .or_else(|| self.grid.as_ref().and_then(|(grid, _)| fit_reference_grid(grid, v)))
            })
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
        // The extra IMG row never changes the Ozi indices used by sessions.
        select_default(ui, selected.is_some());
        ui.invoke_reveal_kit_map();
        ui.set_local_limited(false);
        ui.set_kit_name(path.file_name().unwrap_or(path.as_os_str()).to_string_lossy().as_ref().into());
        ui.set_kit_error("".into());
        ui.set_kit_grid_warning(self.grid_warning);
        fit
    }
}

/// Fit reference nodes in logical pixels, leaving context around a single
/// node or tiny grid. No raster, tile request or previous-session data.
pub(crate) fn fit_reference_grid(grid: &grid::Grid, v: Viewport) -> Option<Camera> {
    let points = grid.nodes.iter()
        .filter(|node| Camera::from_lat_lon(node.lat, node.lon, 0.0).is_some())
        .map(|node| map::merc_of(node.lon, node.lat));
    let mut xyz = map::fit_mercator_points(points, (v.w, v.h))?.to_xyz()?;
    xyz.x = xyz.x.clamp(0.0, 1.0);
    xyz.y = xyz.y.clamp(0.0, 1.0);
    xyz.zoom = xyz.zoom.min(16.0);
    Camera::from_xyz_clamped_zoom(xyz)
}

fn clear_kit(ui: &DesktopWindow, local: &mut Option<LocalCache>, grids: &mut GridDisplay) {
    *local = None;
    grids.restore_kit(None);
    ui.set_local_maps(Rc::new(VecModel::<slint::SharedString>::default()).into());
    ui.set_local_index(-1);
    select_default(ui, false);
    ui.set_local_limited(false);
    ui.set_kit_name("".into());
    ui.set_kit_error("".into());
    ui.set_kit_grid_warning(false);
}

/// A session replaces the previous kit, even if its own kit is absent or
/// unavailable. Preserve the metadata path for a future retry, but do not
/// advertise an unavailable directory as an export destination.
pub(crate) fn restore_session_kit(ui: &DesktopWindow, state: &PreviewState, local: &mut Option<LocalCache>,
    grids: &mut GridDisplay, export_kit: &mut Option<PathBuf>) {
    *export_kit = None;
    ui.set_upload_kit_open(false);
    if let Some((path, slot)) = state.session_metadata.as_ref()
        .and_then(|session| session.last_kit.as_deref().map(|path| (path, session.view.active))) {
        match PreparedKit::read(path) {
            Ok(kit) => {
                kit.install(ui, path, local, grids, Some(slot));
                *export_kit = Some(path.to_path_buf());
                ui.set_upload_kit_open(true);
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
    if let Some(name) = state.session_metadata.as_ref()
        .and_then(|s| s.portable.as_ref()).and_then(|p| p.kit_name.as_deref()) {
        ui.set_kit_error(name.into());
    }
}

/// Apply the portable map identity after the local kit and the regional IMG
/// have been resolved. A missing raster never substitutes an unrelated slot.
pub(crate) fn restore_portable_layer(ui: &DesktopWindow, state: &PreviewState, cache: Option<&LocalCache>) {
    use foxy_core::session::SessionLayer;
    let Some(view) = state.session_metadata.as_ref().and_then(|s| s.portable.as_ref()) else { return; };
    let online = match &view.layer {
        SessionLayer::Osm => Some(BasemapSource::Osm), SessionLayer::OpenTopoMap => Some(BasemapSource::OpenTopoMap),
        SessionLayer::Esri => Some(BasemapSource::Esri), SessionLayer::Sentinel2 => Some(BasemapSource::Sentinel2),
        SessionLayer::Img => {
            if !ui.get_garmin_name().is_empty() || ui.get_garmin_opening() {
                ui.set_local_active(false); ui.set_garmin_active(true); return;
            }
            ui.set_status_notice((if ui.get_english() { "Saved IMG unavailable" } else { "Сохранённая подложка IMG недоступна" }).into());
            Some(BasemapSource::Osm)
        }
        SessionLayer::Kit { name, slot } => {
            let maps = ui.get_local_maps();
            let candidates: Vec<_> = (0..maps.row_count()).filter(|&i| maps.row_data(i).is_some_and(|n| n.as_str() == name.as_str())).collect();
            let index = match candidates.as_slice() {
                [index] => Some(*index),
                _ => cache.and_then(|cache| cache.index_for_session_layer(*slot))
                    .filter(|i| candidates.contains(i)),
            };
            if let Some(index) = index {
                ui.set_local_index(index as i32); ui.set_local_active(true); ui.set_garmin_active(false); return;
            }
            ui.set_status_notice((if ui.get_english() { "Saved kit map unavailable" } else { "Сохранённая карта комплекта недоступна" }).into());
            Some(BasemapSource::Osm)
        }
    };
    if let Some(source) = online {
        ui.set_local_active(false); ui.set_garmin_active(false); ui.set_basemap_index(source.index() as i32);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn first_or_restored_kit_layer_wins_even_while_img_is_opening() {
        for name in ["", "Region.img"] {
            for opening in [false, true] {
                assert_eq!(default_map(name, opening, true), DefaultMap::Ozi);
            }
        }
    }

    #[test]
    fn without_selected_kit_layer_prefer_img_then_xyz() {
        assert_eq!(default_map("Region.img", false, false), DefaultMap::Img);
        assert_eq!(default_map("", true, false), DefaultMap::Img);
        assert_eq!(default_map("Region.img", true, false), DefaultMap::Img);
        assert_eq!(default_map("", false, false), DefaultMap::Xyz);
    }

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
    fn mapless_grid_fits_reference_nodes_without_a_raster() {
        let v = Viewport::new(900.0, 600.0, 1.0).unwrap();
        let grid = grid::Grid::from_gpx(r#"<gpx><wpt lat="55" lon="83"><name>A1</name></wpt><wpt lat="55.01" lon="83.02"><name>B2</name></wpt></gpx>"#).unwrap();
        let camera = fit_reference_grid(&grid, v).unwrap();
        let (lat, lon) = camera.lat_lon();
        assert!((lat - 55.005).abs() < 0.00001 && (lon - 83.01).abs() < 0.00001);
        let view = camera.to_mercator().unwrap();
        for node in &grid.nodes {
            let (x, y) = view.mercator_to_screen((v.w, v.h), map::merc_of(node.lon, node.lat));
            assert!((0.0..=v.w).contains(&x) && (0.0..=v.h).contains(&y));
        }
        let one = grid::Grid { nodes: vec![grid.nodes[0].clone()] };
        assert!(fit_reference_grid(&one, v).unwrap().zoom <= 16.0);
        assert!(fit_reference_grid(&grid::Grid { nodes: Vec::new() }, v).is_none());
    }

    #[test]
    fn wiki_is_prepared_on_manual_open_without_a_raster_or_archive() {
        let dir = tempfile::tempdir().unwrap();
        let data = dir.path().join("Data");
        std::fs::create_dir(dir.path().join("10-Tracks")).unwrap();
        std::fs::create_dir(&data).unwrap();
        std::fs::write(data.join("points.gpx"),
            r#"<gpx><wpt lat="55" lon="83"><name>A3</name></wpt></gpx>"#).unwrap();
        std::fs::write(data.join("Wiki_Topo.wpt"),
            "OziExplorer Waypoint File Version 1.1\nWGS 84\nReserved 2\ngarmin\n1,Bridge,55,83,0,0,1,3,0,0,,,,,\n").unwrap();
        let kit = PreparedKit::read(dir.path()).unwrap();
        assert_eq!(kit.wiki.len(), 1);
        assert_eq!(kit.wiki[0].name, "Bridge");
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
