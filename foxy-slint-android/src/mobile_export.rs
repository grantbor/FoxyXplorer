//! Shared exporters; the mobile controller snapshots the selected objects, then
//! delegates encoding to a worker and delivery to the native platform.
use crate::geodata::Dataset;
use foxy_core::domain::{Track, Waypoint};
use foxy_services::{calendar, ftp, geodata};
use std::{path::{Path, PathBuf}, time::{Duration, SystemTime}};

#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum ObjectId { Track(u64), Waypoint(u64) }

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Format { Plt, Wpt, Append, Gpx, Ms, Kml, Fit }

impl Format {
    pub const ALL: [Self; 7] = [Self::Plt, Self::Wpt, Self::Append, Self::Gpx, Self::Ms, Self::Kml, Self::Fit];
    pub fn extension(self) -> &'static str {
        match self { Self::Plt => "plt", Self::Wpt => "wpt", Self::Append => "wpt+", Self::Gpx => "gpx",
            Self::Ms => "ms", Self::Kml => "kml", Self::Fit => "fit" }
    }
    pub fn parse(ext: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|f| f.extension() == ext)
    }
    pub fn valid(self, tracks: usize, points: usize) -> bool {
        if tracks == 0 && points == 0 { return false; }
        match self {
            Self::Plt => tracks == 1 && points == 0,
            Self::Wpt | Self::Append => tracks == 0 && points > 0,
            Self::Fit => tracks <= 1,
            _ => true,
        }
    }
}

pub struct Plan {
    format: Format,
    tracks: Vec<Track>,
    points: Vec<Waypoint>,
}

impl Plan {
    pub fn new(data: &Dataset, ids: &[ObjectId], format: Format) -> Result<Self, String> {
        let ids: std::collections::HashSet<_> = ids.iter().copied().collect();
        let tracks: Vec<_> = data.tracks().filter(|t| ids.contains(&ObjectId::Track(t.id))).cloned().collect();
        let points: Vec<_> = data.waypoints().filter(|w| ids.contains(&ObjectId::Waypoint(w.id))).cloned().collect();
        if tracks.len() + points.len() != ids.len() {
            return Err("Состав выделения изменился. Выберите объекты заново.".into());
        }
        if !format.valid(tracks.len(), points.len()) {
            return Err("Этот формат недоступен для выбранных объектов".into());
        }
        Ok(Self { format, tracks, points })
    }

    pub fn track(mut track: Track, format: Format) -> Result<Self,String> {
        if !format.valid(1,0) { return Err("Формат недоступен для трека".into()); }
        foxy_core::properties::finish_track_save(&mut track);
        Ok(Self { format, tracks: vec![track], points: Vec::new() })
    }

    fn filename(&self) -> String {
        if self.format == Format::Wpt {
            return format!("Waypoints_{}.wpt", calendar::local_date_offset(0).replace('-', ""));
        }
        let fallback = match self.format {
            Format::Fit => "Locations",
            Format::Plt => "track",
            _ => "tracks",
        };
        let base = self.tracks.first().map(|t| {
            let description = t.props.description.trim();
            if description.is_empty() { t.name.trim() } else { description }
        }).filter(|s| !s.is_empty()).unwrap_or(fallback);
        let mut name = ftp::safe_filename(base);
        // Android's underlying filesystem limits the basename in bytes.
        while name.len() > 200 { name.pop(); }
        format!("{}.{}", name, self.format.extension())
    }

    pub fn write_append(self, root: &Path, storage: crate::document::FtpStorage,
        target: crate::mobile_wpt::Target, share: bool) -> Result<AppendOutcome, String> {
        if self.format != Format::Append || !self.tracks.is_empty() {
            return Err("WPT+ доступен только для точек".into());
        }
        let refs: Vec<_> = self.points.iter().collect();
        let encoded = target.encode(&refs)?;
        // Prepare the granted read-only copy first; if that fails the original
        // is not changed. The completed public file is identical to this copy.
        let delivery = if share {
            std::fs::create_dir_all(root).map_err(|e| e.to_string())?;
            cleanup(root);
            let dir = tempfile::Builder::new().prefix("export-").tempdir_in(root).map_err(|e| e.to_string())?;
            let path = encoded.copy_to(dir.path(), target.name())?;
            Some((dir, path))
        } else { None };
        let message = target.publish(&storage, &encoded)?;
        let path = delivery.map(|(dir, path)| { let _ = dir.keep(); path });
        Ok(AppendOutcome { message, path })
    }

    pub fn write(self, root: &Path) -> Result<PathBuf, String> {
        if self.format == Format::Append { return Err("Выберите существующий WPT".into()); }
        std::fs::create_dir_all(root).map_err(|e| e.to_string())?;
        cleanup(root);
        let dir = tempfile::Builder::new().prefix("export-").tempdir_in(root).map_err(|e| e.to_string())?;
        let path = dir.path().join(self.filename());
        let tracks = self.tracks.iter().collect::<Vec<_>>();
        let points = self.points.iter().collect::<Vec<_>>();
        geodata::save_any(&tracks, &points, &path).map_err(|e| e.to_string())?;
        // A receiving app may open the content URI after Foxy returns or exits.
        // Keep the unique copy until a later export cleans old staging files.
        let _ = dir.keep();
        Ok(path)
    }
}

pub struct AppendOutcome {
    pub message: String,
    pub path: Option<PathBuf>,
}

fn cleanup(root: &Path) {
    let Ok(entries) = std::fs::read_dir(root) else { return; };
    for entry in entries.flatten() {
        let name = entry.file_name();
        if !name.to_string_lossy().starts_with("export-") { continue; }
        let Ok(kind) = entry.file_type() else { continue; };
        if !kind.is_dir() || kind.is_symlink() { continue; }
        let expired = entry.metadata().ok().and_then(|m| m.modified().ok())
            .and_then(|time| SystemTime::now().duration_since(time).ok())
            .is_some_and(|age| age > Duration::from_secs(7 * 86400));
        if expired { let _ = std::fs::remove_dir_all(entry.path()); }
    }
}
