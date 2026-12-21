//! Small private mobile session. A stored path is relative to the import root;
//! The persistent IMG and workspace are settings, not part of this session.
use crate::{geodata::Dataset, map::Camera, settings::DocumentRef};
use foxy_services::{online_tiles::BasemapSource, track_display::Mode as TrackDisplay};
use foxy_core::session::{self as common, KitOverlays, PortableView, SessionLayer, SessionView};
use serde::{Deserialize, Serialize};
use std::{
    fs,
    io::{self, BufReader, BufWriter, Read, Write},
    path::{Component, Path, PathBuf},
};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum Layer {
    // Keep the original serialized unit variant: older mobile sessions
    // use "Xyz" to mean Esri, not the first entry in the online menu.
    #[default]
    Xyz,
    Img,
    Kit(usize),
    Osm,
    OpenTopoMap,
    Sentinel2,
}

impl Layer {
    pub const fn from_basemap(source: BasemapSource) -> Self {
        match source {
            BasemapSource::Osm => Self::Osm,
            BasemapSource::OpenTopoMap => Self::OpenTopoMap,
            BasemapSource::Sentinel2 => Self::Sentinel2,
            BasemapSource::Esri => Self::Xyz,
        }
    }

    pub const fn basemap_source(self) -> Option<BasemapSource> {
        match self {
            Self::Osm => Some(BasemapSource::Osm),
            Self::OpenTopoMap => Some(BasemapSource::OpenTopoMap),
            Self::Sentinel2 => Some(BasemapSource::Sentinel2),
            Self::Xyz => Some(BasemapSource::Esri),
            Self::Img | Self::Kit(_) => None,
        }
    }
}

/// Session-local view preferences. Store the requested visibility even if
/// the current kit/viewport cannot render that layer yet. Never store API
/// keys, cached images, selection or transient dialogs here.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct DisplayState {
    pub grid: bool,
    pub grid_labels: bool,
    pub utm: bool,
    pub wiki: bool,
    pub area_labels: bool,
    pub dem: bool,
    pub wikimapia: bool,
    pub track_display: TrackDisplay,
}

impl Default for DisplayState {
    fn default() -> Self {
        Self {
            grid: true,
            grid_labels: true,
            utm: false,
            wiki: true,
            area_labels: true,
            dem: false,
            wikimapia: false,
            track_display: TrackDisplay::default(),
        }
    }
}

/// The private map copy is separate from the granted original kit. User
/// imports must always come from this source, never from another kit.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct KitSource {
    pub root: String,
    pub document: DocumentRef,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Session {
    pub version: u32,
    #[serde(default)]
    pub name: Option<String>,
    pub kit: Option<PathBuf>,
    #[serde(default)]
    pub kit_source: Option<KitSource>,
    #[serde(default)]
    pub kit_hint: Option<String>,
    /// None means an A5.4 snapshot with embedded visibility; Some(empty)
    /// explicitly shows every retained object. IDs belong to this kit only.
    #[serde(default)]
    pub geo_hidden: Option<Vec<u64>>,
    pub layer: Layer,
    pub position: [f64; 3],
    #[serde(default)]
    pub display: DisplayState,
}

impl Session {
    pub fn new(camera: Camera) -> Self {
        let (lat, lon) = camera.lat_lon();
        Self {
            version: 1,
            name: None,
            kit: None,
            kit_source: None,
            kit_hint: None,
            geo_hidden: None,
            layer: Layer::Xyz,
            position: [lat, lon, camera.zoom],
            display: DisplayState::default(),
        }
    }

    pub fn camera(&self) -> Option<Camera> {
        Camera::from_lat_lon(self.position[0], self.position[1], self.position[2])
    }

    pub fn set_camera(&mut self, camera: Camera) {
        let (lat, lon) = camera.lat_lon();
        self.position = [lat, lon, camera.zoom];
    }

    pub fn load(path: &Path) -> io::Result<Option<Self>> {
        let bytes = match fs::read(path) {
            Ok(bytes) => bytes,
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(None),
            Err(e) => return Err(e),
        };
        let session: Self = serde_json::from_slice(&bytes).map_err(io::Error::other)?;
        if session.version != 1
            || session.camera().is_none()
            || session.kit.as_deref().is_some_and(|p| !valid_kit(p))
        {
            return Err(io::Error::other("Некорректная мобильная сессия"));
        }
        Ok(Some(session))
    }

    pub fn save(&self, path: &Path) -> io::Result<()> {
        let mut file = tempfile::NamedTempFile::new_in(
            path.parent()
                .ok_or_else(|| io::Error::other("Нет папки сессии"))?,
        )?;
        serde_json::to_writer(&mut file, self).map_err(io::Error::other)?;
        file.flush()?;
        file.as_file().sync_all()?;
        file.persist(path).map_err(|e| e.error)?;
        Ok(())
    }
}

// Unlike private autosave, an exported session owns its decoded geodata.
// Common .foxy contains decoded geodata, overlays and the original kit name.
// No private cache path or device-specific SAF URI is exported.
pub const NAMED_SUFFIX: &str = ".foxy";
const LEGACY_SUFFIX: &str = ".foxy-mobile";
pub fn display_name(name: &str) -> &str {
    for suffix in [LEGACY_SUFFIX, NAMED_SUFFIX] {
        if name.to_ascii_lowercase().ends_with(suffix) { return &name[..name.len() - suffix.len()]; }
    }
    name
}
const NAMED_FORMAT: &str = "FoxyXplorer mobile session";
const MAX_NAMED_BYTES: u64 = 512 * 1024 * 1024;

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct NamedView {
    pub kit: Option<String>,
    pub layer: Layer,
    pub map_name: Option<String>,
    pub position: [f64; 3],
    #[serde(default)]
    pub display: DisplayState,
    #[serde(default)]
    pub overlays: Option<KitOverlays>,
}

impl NamedView {
    pub fn camera(&self) -> Option<Camera> {
        Camera::from_lat_lon(self.position[0], self.position[1], self.position[2])
    }
}

#[derive(Serialize, Deserialize)]
pub struct NamedSession {
    format: String,
    version: u32,
    pub view: NamedView,
    pub data: Dataset,
}

fn safe_folder(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= 255
        && name != "."
        && name != ".."
        && !name.contains(['/', '\\', '\0'])
}

impl NamedSession {
    pub fn new(view: NamedView, data: Dataset) -> Self {
        Self {
            format: NAMED_FORMAT.into(),
            version: 1,
            view,
            data,
        }
    }

    fn validate(&self) -> Result<(), String> {
        if self.format != NAMED_FORMAT
            || self.version != 1
            || self.view.camera().is_none()
            || self.view.kit.as_deref().is_some_and(|s| !safe_folder(s))
            || (matches!(self.view.layer, Layer::Kit(_)) && self.view.map_name.is_none())
        {
            return Err("Некорректная или неподдерживаемая мобильная сессия".into());
        }
        self.data.validate()
    }

    pub fn write(&self, dir: &Path) -> Result<tempfile::NamedTempFile, String> {
        self.validate()?;
        let mut file = tempfile::Builder::new()
            .prefix("named-")
            .tempfile_in(dir)
            .map_err(|e| e.to_string())?;
        {
            let mut writer = BufWriter::new(file.as_file_mut());
            common::write_session_stream(&self.to_common()?, &mut writer).map_err(|e| e.to_string())?;
            writer.flush().map_err(|e| e.to_string())?;
        }
        let length = file.as_file().metadata().map_err(|e| e.to_string())?.len();
        if length > MAX_NAMED_BYTES {
            return Err("Мобильная сессия слишком большая".into());
        }
        file.as_file().sync_all().map_err(|e| e.to_string())?;
        Ok(file)
    }

    fn to_common(&self) -> Result<common::Session, String> {
        let view = self.view.camera().and_then(|c| c.to_mercator()).ok_or("Некорректная камера")?;
        let d = self.view.display;
        let layer = match self.view.layer {
            Layer::Xyz => SessionLayer::Esri, Layer::Osm => SessionLayer::Osm,
            Layer::OpenTopoMap => SessionLayer::OpenTopoMap, Layer::Sentinel2 => SessionLayer::Sentinel2,
            Layer::Img => SessionLayer::Img,
            Layer::Kit(slot) => SessionLayer::Kit { slot, name: self.view.map_name.clone().unwrap_or_default() },
        };
        let mut session = common::Session {
            version: common::SESSION_VERSION, last_kit: None, last_session_file: None,
            view: SessionView { cx: view.cx, cy: view.cy, scale: view.scale,
                active: match self.view.layer { Layer::Kit(i) => i, _ => usize::MAX },
                show_grid: d.grid, show_utm_grid: d.utm, show_labels: d.grid_labels,
                show_wiki: d.wiki, show_area_labels: d.area_labels, show_dem: d.dem,
                format_str: "Decimal".into(), window_size: None, window_pos: None },
            theme: None, tracks: Vec::new(), waypoints: Vec::new(), next_id: 0,
            sync_dismissed: Default::default(), sync_track_slots: Default::default(),
            sync_waypoint_slots: Default::default(), last_open_dir: None, last_save_dir: None,
            ftp_remote_folder: String::new(), foxydrop_folder: String::new(),
            kit_overlays: self.view.overlays.clone(),
            portable: Some(PortableView { kit_name: self.view.kit.clone(), layer,
                wikimapia: d.wikimapia, palette: d.track_display.into() }),
        };
        self.data.export_session(&mut session)?;
        Ok(session)
    }

    fn from_common(session: common::Session) -> Result<Self, String> {
        let v = &session.view;
        let camera = Camera::from_mercator(foxy_core::map::MercatorView { cx: v.cx, cy: v.cy, scale: v.scale })
            .ok_or("Некорректная камера")?;
        let (lat, lon) = camera.lat_lon();
        let kit = session.portable.as_ref().and_then(|p| p.kit_name.clone()).or_else(|| {
            session.last_kit.as_deref().and_then(|p| p.to_str()).and_then(|p| p.trim_end_matches(['/', '\\']).rsplit(['/', '\\']).next()).map(str::to_owned)
        }).filter(|n| common::safe_kit_name(n));
        let (layer, map_name) = match session.portable.as_ref().map(|p| &p.layer) {
            Some(SessionLayer::Osm) => (Layer::Osm, None), Some(SessionLayer::Esri) => (Layer::Xyz, None),
            Some(SessionLayer::OpenTopoMap) => (Layer::OpenTopoMap, None), Some(SessionLayer::Sentinel2) => (Layer::Sentinel2, None),
            Some(SessionLayer::Img) => (Layer::Img, None), Some(SessionLayer::Kit { slot, name }) => (Layer::Kit(*slot), Some(name.clone())),
            None => (Layer::Img, None), // legacy desktop file did not identify online/IMG sources
        };
        let display = DisplayState { grid: v.show_grid, grid_labels: v.show_labels, utm: v.show_utm_grid,
            wiki: v.show_wiki, area_labels: v.show_area_labels, dem: v.show_dem,
            wikimapia: session.portable.as_ref().is_some_and(|p| p.wikimapia),
            track_display: session.portable.as_ref().map(|p| p.palette.into()).unwrap_or_default() };
        let data = Dataset::import_session(&session)?;
        let result = Self::new(NamedView { kit, layer, map_name, position: [lat, lon, camera.zoom], display,
            overlays: session.kit_overlays }, data);
        result.validate()?;
        Ok(result)
    }

    pub fn read(file: fs::File) -> Result<Self, String> {
        if file.metadata().is_ok_and(|m| m.len() > MAX_NAMED_BYTES) { return Err("Мобильная сессия слишком большая".into()); }
        // A SAF provider may return a stream. Peek without seeking and
        // retain the byte limit across both common and legacy decoders.
        let mut reader = BufReader::new(file.take(MAX_NAMED_BYTES + 1));
        let mut header = [0u8; 8]; reader.read_exact(&mut header).map_err(|e| e.to_string())?;
        let mut input = io::Cursor::new(header).chain(&mut reader);
        let result = if header.starts_with(b"FOXYSES") || header.iter().copied().find(|b| !b.is_ascii_whitespace()) == Some(b'{') {
            Self::from_common(common::read_session_stream(&mut input).map_err(|e| e.to_string())?)?
        } else {
            let mut old: Self = rmp_serde::from_read(&mut input).map_err(|e| e.to_string())?;
            old.validate()?; old.data.refresh_restored(); old
        };
        if input.read(&mut [0u8; 1]).map_err(|e| e.to_string())? != 0 || reader.into_inner().limit() == 0 {
            return Err("Некорректный размер мобильной сессии".into());
        }
        Ok(result)
    }

}

pub fn valid_kit(path: &Path) -> bool {
    let parts: Vec<_> = path.components().collect();
    matches!(parts.as_slice(), [Component::Normal(dir), Component::Normal(_)]
        if dir.to_str().is_some_and(|s| s.starts_with("kit-") && s.len() > 4))
}

pub fn relative_kit(root: &Path, candidate: &Path) -> io::Result<PathBuf> {
    let root = root.canonicalize()?;
    let candidate = candidate.canonicalize()?;
    let path = candidate.strip_prefix(root).map_err(io::Error::other)?;
    if !valid_kit(path) {
        return Err(io::Error::other("Некорректная папка комплекта"));
    }
    Ok(path.to_owned())
}

pub fn remove_kit(root: &Path, relative: &Path) {
    if valid_kit(relative) {
        if let Some(dir) = relative.parent() {
            if let Err(e) = fs::remove_dir_all(root.join(dir)) {
                eprintln!("[android-kit] cleanup: {e}");
            }
        }
    }
}

/// Only remove abandoned directories created by the Android importer.
/// The session's current directory is preserved even if its map cannot load.
pub fn cleanup_orphans(root: &Path, keep: Option<&Path>) {
    let Some(entries) = fs::read_dir(root).ok() else {
        return;
    };
    let kept = keep.and_then(Path::parent);
    for entry in entries.flatten() {
        let name = entry.file_name();
        let Some(id) = name.to_str().and_then(|n| n.strip_prefix("kit-")) else {
            continue;
        };
        if id.len() != 36
            || !id.bytes().enumerate().all(|(i, b)| {
                if matches!(i, 8 | 13 | 18 | 23) {
                    b == b'-'
                } else {
                    b.is_ascii_hexdigit()
                }
            })
            || kept == Some(Path::new(&name))
        {
            continue;
        }
        if entry.file_type().is_ok_and(|t| t.is_dir()) {
            if let Err(e) = fs::remove_dir_all(entry.path()) {
                eprintln!("[android-kit] cleanup: {e}");
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn basemap_layers_roundtrip_and_preserve_legacy_esri() {
        let legacy: Layer = serde_json::from_str(r#""Xyz""#).unwrap();
        assert_eq!(legacy.basemap_source(), Some(BasemapSource::Esri));
        assert_eq!(Layer::default(), legacy);
        assert!(Layer::Img.basemap_source().is_none());
        assert!(Layer::Kit(0).basemap_source().is_none());
        let camera=Camera::from_lat_lon(55.0,83.0,16.0).unwrap();
        for source in BasemapSource::MENU {
            let layer=Layer::from_basemap(source);
            assert_eq!(layer.basemap_source(),Some(source));
            let mut session=Session::new(camera);
            session.layer=layer;
            let stored=serde_json::to_vec(&session).unwrap();
            let restored:Session=serde_json::from_slice(&stored).unwrap();
            assert_eq!(restored.layer,layer);
            let named=NamedSession::new(NamedView {
                kit:None, layer, map_name:None, position:session.position,
                display: session.display, overlays: None,
            }, Dataset::default());
            let bytes=rmp_serde::to_vec_named(&named).unwrap();
            let restored:NamedSession=rmp_serde::from_slice(&bytes).unwrap();
            restored.validate().unwrap();
            assert_eq!(restored.view.layer,layer);
        }
    }

    #[test]
    fn display_roundtrips_in_private_and_named_sessions() {
        let camera=Camera::from_lat_lon(55.,83.,14.).unwrap();
        for track_display in [TrackDisplay::Properties, TrackDisplay::Rainbow(u64::MAX - 1), TrackDisplay::Chronology] {
            let display = DisplayState {
                grid: false, grid_labels: true, utm: true, wiki: false,
                area_labels: false, dem: true, wikimapia: true, track_display,
            };
            let mut session=Session::new(camera);
            session.display=display;
            let stored=serde_json::to_vec(&session).unwrap();
            let restored:Session=serde_json::from_slice(&stored).unwrap();
            assert_eq!(restored.display,display);
            let named=NamedSession::new(NamedView {
                kit:None, layer:Layer::Osm, map_name:None, position:session.position, display, overlays: None,
            }, Dataset::default());
            let bytes=rmp_serde::to_vec_named(&named).unwrap();
            let restored:NamedSession=rmp_serde::from_slice(&bytes).unwrap();
            restored.validate().unwrap();
            assert_eq!(restored.view.display,display);
        }
    }

    #[test]
    fn named_file_uses_common_desktop_codec_in_both_directions() {
        let dir = tempfile::tempdir().unwrap();
        let data = Dataset::default();
        let point = data.new_waypoint_draft(83.1, 55.1).unwrap();
        // Keep a real hidden object through the shared codec.
        let mut point = point;
        point.visible = false;
        let view = NamedView { kit: Some("2026-12-20_Test".into()), layer: Layer::Sentinel2,
            map_name: None, position: [55.0, 83.0, 14.0],
            display: DisplayState { wikimapia: true, track_display: TrackDisplay::Rainbow(17), ..Default::default() },
            overlays: Some(KitOverlays::capture(None, &[], &[])) };
        let mut desktop = NamedSession::new(view.clone(), data).to_common().unwrap();
        desktop.waypoints.push(std::sync::Arc::new(point));
        let path = dir.path().join("desktop.foxy");
        common::write_session_to(&desktop, &path).unwrap();
        let mobile = NamedSession::read(fs::File::open(&path).unwrap()).unwrap();
        assert_eq!(mobile.view.layer, view.layer);
        assert_eq!(mobile.view.display, view.display);
        assert_eq!(mobile.view.overlays, view.overlays);
        let file = mobile.write(dir.path()).unwrap();
        let decoded = common::load_session_from(file.path()).unwrap();
        assert_eq!(decoded.portable, desktop.portable);
        assert_eq!(decoded.waypoints.len(), 1);
        assert!(!decoded.waypoints[0].visible);
        assert_eq!(decoded.waypoints[0].id, desktop.waypoints[0].id);
    }

    #[test]
    fn older_sessions_without_display_use_original_defaults() {
        let camera=Camera::from_lat_lon(55.,83.,14.).unwrap();
        let session=Session::new(camera);
        let mut old=serde_json::to_value(&session).unwrap();
        old.as_object_mut().unwrap().remove("display");
        let restored:Session=serde_json::from_value(old).unwrap();
        assert_eq!(restored.display,DisplayState::default());
        let named=NamedSession::new(NamedView {
            kit:None, layer:Layer::Xyz, map_name:None, position:session.position,
            display: DisplayState::default(), overlays: None,
        }, Dataset::default());
        // Old portable v1 files use named MessagePack fields, just without
        // the display entry in the nested view.
        let mut old=serde_json::to_value(&named).unwrap();
        old["view"].as_object_mut().unwrap().remove("display");
        let bytes=rmp_serde::to_vec_named(&old).unwrap();
        let restored:NamedSession=rmp_serde::from_slice(&bytes).unwrap();
        restored.validate().unwrap();
        assert_eq!(restored.view.display,DisplayState::default());
        let partial:DisplayState=serde_json::from_str(r#"{"utm":true}"#).unwrap();
        assert_eq!(partial,DisplayState{utm:true,..DisplayState::default()});
    }

    #[test]
    fn only_private_import_paths() {
        assert!(valid_kit(Path::new("kit-123/2026-12-20_Test")));
        for path in [
            "/kit-123/test",
            "kit-123/../test",
            "kit-123",
            "../test",
            "other/test",
        ] {
            assert!(!valid_kit(Path::new(path)));
        }
    }
}
