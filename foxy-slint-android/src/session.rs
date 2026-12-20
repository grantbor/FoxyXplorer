//! Small private mobile session. A stored path is relative to the import root;
//! The persistent IMG and workspace are settings, not part of this session.
use crate::{geodata::Dataset, map::Camera, settings::DocumentRef};
use serde::{Deserialize, Serialize};
use std::{
    fs,
    io::{self, BufReader, BufWriter, Read, Write},
    path::{Component, Path, PathBuf},
};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum Layer {
    #[default]
    Xyz,
    Img,
    Kit(usize),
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
    /// None means an A5.4 snapshot with embedded visibility; Some(empty)
    /// explicitly shows every retained object. IDs belong to this kit only.
    #[serde(default)]
    pub geo_hidden: Option<Vec<u64>>,
    pub layer: Layer,
    pub position: [f64; 3],
}

impl Session {
    pub fn new(camera: Camera) -> Self {
        let (lat, lon) = camera.lat_lon();
        Self {
            version: 1,
            name: None,
            kit: None,
            kit_source: None,
            geo_hidden: None,
            layer: Layer::Xyz,
            position: [lat, lon, camera.zoom],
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
// The original kit is referenced by its folder name inside the selected
// workspace, not a private cache path or a device-specific SAF URI.
pub const NAMED_SUFFIX: &str = ".foxy-mobile";
pub fn display_name(name: &str) -> &str {
    if name.to_ascii_lowercase().ends_with(NAMED_SUFFIX) {
        &name[..name.len() - NAMED_SUFFIX.len()]
    } else {
        name
    }
}
const NAMED_FORMAT: &str = "FoxyXplorer mobile session";
const MAX_NAMED_BYTES: u64 = 512 * 1024 * 1024;

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct NamedView {
    pub kit: Option<String>,
    pub layer: Layer,
    pub map_name: Option<String>,
    pub position: [f64; 3],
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
            || (self.view.kit.is_none()
                && (self.data.counts().0 != 0 || matches!(self.view.layer, Layer::Kit(_))))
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
            rmp_serde::encode::write_named(&mut writer, self).map_err(|e| e.to_string())?;
            writer.flush().map_err(|e| e.to_string())?;
        }
        let length = file.as_file().metadata().map_err(|e| e.to_string())?.len();
        if length > MAX_NAMED_BYTES {
            return Err("Мобильная сессия слишком большая".into());
        }
        file.as_file().sync_all().map_err(|e| e.to_string())?;
        Ok(file)
    }

    pub fn read(file: fs::File) -> Result<Self, String> {
        if file.metadata().is_ok_and(|m| m.len() > MAX_NAMED_BYTES) {
            return Err("Мобильная сессия слишком большая".into());
        }
        // Providers may return a stream rather than a seekable file.
        let mut reader = BufReader::new(file.take(MAX_NAMED_BYTES + 1));
        let mut result: Self = rmp_serde::from_read(&mut reader).map_err(|e| e.to_string())?;
        if reader.read(&mut [0u8; 1]).map_err(|e| e.to_string())? != 0
            || reader.into_inner().limit() == 0
        {
            return Err("Некорректный размер мобильной сессии".into());
        }
        result.validate()?;
        result.data.refresh_restored();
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
