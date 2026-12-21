//! WPT publication through the original SAF tree. Only the platform bridge
//! touches the public documents; the shared desktop codec merges a private copy.
use crate::document::{FtpStorage, WptDestination};
use foxy_core::domain::Waypoint;
use foxy_services::{geodata, wpt_import};
use std::{fs, path::{Path, PathBuf}};

const MAX_WPT_BYTES: u64 = 64 * 1024 * 1024;

pub struct Target {
    stage: tempfile::TempDir,
    destination: WptDestination,
    append: bool,
}

impl Target {
    pub fn new(stage: tempfile::TempDir, destination: WptDestination, append: bool)
        -> Result<Self, String> {
        let name = &destination.name;
        if name.starts_with('.') || !name.to_ascii_lowercase().ends_with(".wpt")
            || name.chars().any(|c| c.is_control() || c == '/' || c == '\\')
            || destination.parent_id.is_empty() || (append && destination.file_id.is_empty()) {
            return Err("Некорректный выбор WPT".into());
        }
        let original = stage.path().join("original.wpt");
        if !destination.file_id.is_empty() &&
            !fs::metadata(&original).is_ok_and(|m| m.is_file() && m.len() <= MAX_WPT_BYTES) {
            return Err("Исходный WPT недоступен".into());
        }
        Ok(Self { stage, destination, append })
    }

    pub fn name(&self) -> &str { &self.destination.name }
    pub fn relative(&self) -> String { self.destination.relative() }

    pub fn encode(&self, points: &[&Waypoint]) -> Result<Encoded, String> {
        if points.is_empty() { return Err("Выберите точки".into()); }
        let path = self.stage.path().join("merged.wpt");
        let (changed, message) = if self.append {
            fs::copy(self.stage.path().join("original.wpt"), &path).map_err(|e| e.to_string())?;
            let stats = wpt_import::append_to_wpt_file(&path, points, 0).map_err(|e| e.to_string())?;
            (stats.added > 0 || stats.replaced > 0, format!(
                "WPT+: добавлено {} · заменено {} · пропущено {}",
                stats.added, stats.replaced, stats.skipped))
        } else {
            geodata::save_wpt(points, &path).map_err(|e| e.to_string())?;
            (true, "WPT сохранён".into())
        };
        if fs::metadata(&path).map_err(|e| e.to_string())?.len() > MAX_WPT_BYTES {
            return Err("Результат WPT превышает 64 МиБ".into());
        }
        Ok(Encoded { path, changed, message })
    }

    pub fn publish(&self, storage: &FtpStorage, encoded: &Encoded) -> Result<String, String> {
        let warning = storage.publish_wpt(self.stage.path(), &self.destination, encoded.changed)?;
        let mut message = format!("{} · {}", encoded.message, self.relative());
        if !warning.is_empty() { message.push_str(&format!(" · {warning}")); }
        Ok(message)
    }
}

pub struct Encoded {
    pub path: PathBuf,
    changed: bool,
    message: String,
}

impl Encoded {
    // Prepare the exact complete document for FTP or the Android sharesheet,
    // with its real basename, before committing the public replacement.
    pub fn copy_to(&self, directory: &Path, name: &str) -> Result<PathBuf, String> {
        let path = directory.join(name);
        fs::copy(&self.path, &path).map_err(|e| e.to_string())?;
        Ok(path)
    }
}
