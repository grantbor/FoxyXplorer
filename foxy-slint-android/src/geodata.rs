//! Mobile data snapshots use the same domain types and importer as desktop.
//! Android provides a private, short-lived copy of the explicitly chosen
//! source documents. No source directory is scanned during session restore.
use foxy_core::domain::{FileSource, Track, Waypoint, recompute_track_stats};
use foxy_render::scene::Geometry;
use serde::{Deserialize, Serialize};
use std::{
    collections::HashSet,
    fs,
    io::{BufReader, BufWriter, Write},
    path::{Path, PathBuf},
    sync::Arc,
};

const MAX_FILES: usize = 4096;
const MAX_POINTS: usize = 2_000_000;
const MAX_SOURCE_FILE: u64 = 64 * 1024 * 1024;
const MAX_SOURCE_BATCH: u64 = 256 * 1024 * 1024;
const MAX_SNAPSHOT: u64 = 512 * 1024 * 1024;
const SNAPSHOT: &str = "mobile-geodata.msgpack";

#[derive(Clone, Serialize, Deserialize)]
struct Imported {
    name: String,
    tracks: Vec<Track>,
    waypoints: Vec<Waypoint>,
}

impl Imported {
    fn points(&self) -> usize {
        self.tracks
            .iter()
            .flat_map(|t| t.segments.iter())
            .fold(self.waypoints.len(), |n, s| {
                n.saturating_add(s.points.len())
            })
    }
}

#[derive(Clone, Serialize, Deserialize)]
pub struct Dataset {
    version: u32,
    files: Vec<Imported>,
}

impl Default for Dataset {
    fn default() -> Self {
        Self {
            version: 1,
            files: Vec::new(),
        }
    }
}

fn safe_component(name: &str) -> bool {
    !name.is_empty() && name != "." && name != ".." && !name.contains(['/', '\\', '\0'])
}

const MAX_FOLDER_DEPTH: usize = 32;
const MAX_RELATIVE_BYTES: usize = 3072;

// The relative path below 10-Tracks is the logical source identity.
// Old snapshots contain a plain filename, which is still a valid path.
fn supported_relative(name: &str) -> bool {
    if name.len() > MAX_RELATIVE_BYTES {
        return false;
    }
    let mut parts = name.split('/');
    let count = parts.clone().count();
    if count > MAX_FOLDER_DEPTH + 1 || !parts.clone().all(safe_component) {
        return false;
    }
    parts.next_back().is_some_and(|file| {
        Path::new(file)
            .extension()
            .and_then(|e| e.to_str())
            .is_some_and(|e| {
                matches!(
                    e.to_ascii_lowercase().as_str(),
                    "gpx" | "plt" | "wpt" | "kml" | "klm" | "fit" | "trk" | "ms"
                )
            })
    })
}

impl Dataset {
    pub fn counts(&self) -> (usize, usize, usize) {
        (
            self.files.len(),
            self.files.iter().map(|f| f.tracks.len()).sum(),
            self.files.iter().map(|f| f.waypoints.len()).sum(),
        )
    }

    pub fn tracks(&self) -> impl Iterator<Item = &Track> {
        self.files.iter().flat_map(|f| &f.tracks)
    }

    pub fn waypoints(&self) -> impl Iterator<Item = &Waypoint> {
        self.files.iter().flat_map(|f| &f.waypoints)
    }

    /// The visibility override is saved with the small session metadata.
    /// Geometry snapshots remain unchanged when an eye button is toggled.
    pub fn hidden_ids(&self) -> Vec<u64> {
        self.tracks()
            .filter(|t| !t.visible)
            .map(|t| t.id)
            .chain(self.waypoints().filter(|w| !w.visible).map(|w| w.id))
            .collect()
    }

    pub fn apply_hidden(&mut self, ids: &[u64]) {
        let hidden: HashSet<_> = ids.iter().copied().collect();
        for file in &mut self.files {
            for track in &mut file.tracks {
                track.visible = !hidden.contains(&track.id);
            }
            for point in &mut file.waypoints {
                point.visible = !hidden.contains(&point.id);
            }
        }
    }

    pub fn toggle_tracks(&mut self, belongs: impl Fn(&Track) -> bool) -> bool {
        let show = !self.tracks().filter(|t| belongs(t)).all(|t| t.visible);
        let mut changed = false;
        for track in self.files.iter_mut().flat_map(|f| &mut f.tracks) {
            if belongs(track) && track.visible != show {
                track.visible = show;
                changed = true;
            }
        }
        changed
    }

    pub fn toggle_waypoints(&mut self, belongs: impl Fn(&Waypoint) -> bool) -> bool {
        let show = !self.waypoints().filter(|w| belongs(w)).all(|w| w.visible);
        let mut changed = false;
        for point in self.files.iter_mut().flat_map(|f| &mut f.waypoints) {
            if belongs(point) && point.visible != show {
                point.visible = show;
                changed = true;
            }
        }
        changed
    }

    pub fn visible_tracks(&self) -> Vec<Arc<Track>> {
        self.tracks()
            .filter(|t| t.visible)
            .cloned()
            .map(Arc::new)
            .collect()
    }

    pub fn track_geometry(tracks: &[Arc<Track>]) -> Result<Arc<Geometry>, String> {
        Geometry::from_session_objects(tracks, &[])
            .map(Arc::new)
            .map_err(|e| e.to_string())
    }

    fn points(&self) -> usize {
        self.files
            .iter()
            .fold(0usize, |n, f| n.saturating_add(f.points()))
    }

    pub(crate) fn validate(&self) -> Result<(), String> {
        let mut names = HashSet::new();
        let mut ids = HashSet::new();
        if self.version != 1
            || self.files.len() > MAX_FILES
            || self.points() > MAX_POINTS
            || self
                .files
                .iter()
                .any(|f| !supported_relative(&f.name) || !names.insert(&f.name))
            || self
                .tracks()
                .map(|t| t.id)
                .chain(self.waypoints().map(|w| w.id))
                .any(|id| id == 0 || !ids.insert(id))
        {
            return Err("Некорректный или слишком большой снимок геоданных".into());
        }
        Ok(())
    }

    fn next_id(&self) -> Result<u64, String> {
        self.tracks()
            .map(|t| t.id)
            .chain(self.waypoints().map(|w| w.id))
            .max()
            .unwrap_or(0)
            .checked_add(1)
            // Bound even a malformed restored ID before the shared importer increments it.
            .filter(|&id| id < u64::MAX - MAX_POINTS as u64)
            .ok_or_else(|| "Исчерпан диапазон идентификаторов".into())
    }

    fn replace(&mut self, data: Imported) -> Result<(), String> {
        let prior = self.files.iter().position(|f| f.name == data.name);
        let old_points = prior.map_or(0, |i| self.files[i].points());
        if (prior.is_none() && self.files.len() >= MAX_FILES)
            || self
                .points()
                .saturating_sub(old_points)
                .saturating_add(data.points())
                > MAX_POINTS
        {
            return Err("Превышен лимит геоданных мобильной сессии".into());
        }
        if let Some(i) = prior {
            self.files[i] = data;
        } else {
            self.files.push(data);
        }
        Ok(())
    }

    pub fn save(&self, kit: &Path) -> Result<(), String> {
        self.validate()?;
        let mut temp = tempfile::NamedTempFile::new_in(kit).map_err(|e| e.to_string())?;
        {
            let mut writer = BufWriter::new(temp.as_file_mut());
            rmp_serde::encode::write_named(&mut writer, self).map_err(|e| e.to_string())?;
            writer.flush().map_err(|e| e.to_string())?;
        }
        let length = temp.as_file().metadata().map_err(|e| e.to_string())?.len();
        if length > MAX_SNAPSHOT {
            return Err("Снимок геоданных слишком большой".into());
        }
        temp.as_file().sync_all().map_err(|e| e.to_string())?;
        temp.persist(kit.join(SNAPSHOT))
            .map_err(|e| e.to_string())?;
        Ok(())
    }

    /// Recompute skipped caches and normalize read-only logical source paths
    /// after deserialization (both autosave and portable named sessions).
    pub(crate) fn refresh_restored(&mut self) {
        for file in &mut self.files {
            let source = FileSource::File {
                path: Path::new("10-Tracks").join(&file.name),
                read_only: true,
            };
            for track in &mut file.tracks {
                track.source = source.clone();
                recompute_track_stats(track);
            }
            for waypoint in &mut file.waypoints {
                waypoint.source = source.clone();
            }
        }
    }

    fn load(kit: &Path) -> Result<Self, String> {
        let path = kit.join(SNAPSHOT);
        let meta = match fs::symlink_metadata(&path) {
            Ok(meta) => meta,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Self::default()),
            Err(e) => return Err(e.to_string()),
        };
        if !meta.is_file() || meta.len() > MAX_SNAPSHOT {
            return Err("Недопустимый снимок геоданных".into());
        }
        let mut reader = BufReader::new(fs::File::open(path).map_err(|e| e.to_string())?);
        let mut result: Self = rmp_serde::from_read(&mut reader).map_err(|e| e.to_string())?;
        result.validate()?;
        result.refresh_restored();
        Ok(result)
    }
}

/// A prepared render scene, constructed on the import/restore worker.
pub struct Prepared {
    pub data: Dataset,
    pub geometry: Arc<Geometry>,
}

impl Prepared {
    pub fn new(data: Dataset) -> Result<Self, String> {
        data.validate()?;
        let geometry = Dataset::track_geometry(&data.visible_tracks())?;
        Ok(Self { data, geometry })
    }

    pub fn restore(kit: &Path, hidden: Option<&[u64]>) -> Result<Self, String> {
        let mut data = Dataset::load(kit)?;
        if let Some(hidden) = hidden {
            data.apply_hidden(hidden);
        }
        Self::new(data)
    }
}

fn staging_name(name: &str) -> bool {
    name.strip_prefix("geo-").is_some_and(|id| {
        id.len() == 36
            && id.bytes().enumerate().all(|(i, b)| {
                if matches!(i, 8 | 13 | 18 | 23) {
                    b == b'-'
                } else {
                    b.is_ascii_hexdigit()
                }
            })
    })
}

/// Own exactly one staging directory, deleted even if reading fails.
pub struct Stage(PathBuf);

impl Stage {
    pub fn open(root: &Path, candidate: &Path) -> Result<Self, String> {
        let root = root.canonicalize().map_err(|e| e.to_string())?;
        let path = candidate.canonicalize().map_err(|e| e.to_string())?;
        if path.parent() != Some(root.as_path())
            || !path
                .file_name()
                .and_then(|s| s.to_str())
                .is_some_and(staging_name)
            || !fs::symlink_metadata(candidate).is_ok_and(|m| m.is_dir())
        {
            return Err("Некорректная папка импорта геоданных".into());
        }
        Ok(Self(path))
    }

    fn files(&self) -> Result<Vec<(String, PathBuf)>, String> {
        let mut paths = Vec::new();
        let mut total = 0u64;
        let mut folders = vec![(self.0.clone(), 0usize)];
        let mut directory_count = 1;
        while let Some((dir, depth)) = folders.pop() {
            for entry in fs::read_dir(dir).map_err(|e| e.to_string())? {
                let entry = entry.map_err(|e| e.to_string())?;
                let path = entry.path();
                let meta = fs::symlink_metadata(&path).map_err(|e| e.to_string())?;
                let relative = path
                    .strip_prefix(&self.0)
                    .ok()
                    .and_then(Path::to_str)
                    .ok_or_else(|| "Некорректный путь импорта".to_string())?;
                if !entry.file_name().to_str().is_some_and(safe_component)
                    || relative.len() > MAX_RELATIVE_BYTES
                {
                    return Err("Некорректный путь импорта".into());
                }
                if meta.is_dir() {
                    directory_count += 1;
                    if depth >= MAX_FOLDER_DEPTH || directory_count > 1 + 512 * MAX_FOLDER_DEPTH {
                        return Err("Слишком много вложенных папок импорта".into());
                    }
                    folders.push((path, depth + 1));
                    continue;
                }
                if !meta.is_file() || !supported_relative(relative) {
                    return Err("Папка импорта содержит недопустимый файл".into());
                }
                total = total.saturating_add(meta.len());
                if paths.len() >= 512 || meta.len() > MAX_SOURCE_FILE || total > MAX_SOURCE_BATCH {
                    return Err("Превышен размер пакета геоданных".into());
                }
                paths.push((relative.to_owned(), path));
            }
        }
        paths.sort_by(|a, b| a.0.cmp(&b.0));
        Ok(paths)
    }
}
impl Drop for Stage {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

pub fn cleanup_stages(root: &Path) {
    if let Ok(entries) = fs::read_dir(root) {
        for entry in entries.flatten() {
            if entry.file_name().to_str().is_some_and(staging_name)
                && entry.file_type().is_ok_and(|t| t.is_dir())
            {
                let _ = fs::remove_dir_all(entry.path());
            }
        }
    }
}

/// Add successful files, and replace the old contribution of a manually
/// reselected file. Bad/empty files never remove previously loaded objects.
pub fn import(
    stage: Stage,
    kit: &Path,
    mut data: Dataset,
    grid: Option<&grid::Grid>,
    excluded: Option<&str>,
) -> Result<(Prepared, String), String> {
    let paths = stage.files()?;
    let mut next_id = data.next_id()?;
    let mut loaded = 0;
    let mut errors = Vec::new();
    for (name, path) in paths {
        // The reference grid may also have been uploaded under another
        // filename. Only an exact copy of the active nodes is excluded;
        // arbitrary GPX waypoint files are still ordinary geodata.
        let grid_copy = grid.is_some_and(|active| {
            path.extension()
                .and_then(|e| e.to_str())
                .is_some_and(|e| e.eq_ignore_ascii_case("gpx"))
                && fs::read(&path).ok().is_some_and(|bytes| {
                    grid::Grid::from_gpx(&geoio::text::decode(&bytes))
                        .is_ok_and(|candidate| candidate.nodes == active.nodes)
                })
        });
        if excluded == Some(name.as_str()) || grid_copy {
            errors.push(format!("{name}: файл сетки"));
            continue;
        }
        let result = foxy_services::geodata::load_user_file(&path, &mut next_id)
            .map_err(|e| e.to_string())
            .and_then(|mut content| {
                content.strip_locations_grid_nodes(grid);
                if content.tracks.is_empty() && content.waypoints.is_empty() {
                    return Err("файл не содержит геообъектов".into());
                }
                // Opaque SAF access is owned by KitSource. The domain path
                // records the source's logical name, never a deleted staging
                // path or a guessed writable Android filesystem location.
                let source = FileSource::File {
                    path: Path::new("10-Tracks").join(&name),
                    read_only: true,
                };
                for track in &mut content.tracks {
                    track.source = source.clone();
                }
                for waypoint in &mut content.waypoints {
                    waypoint.source = source.clone();
                }
                for warning in &content.notes {
                    eprintln!("[android-geodata] {name}: {warning}");
                }
                data.replace(Imported {
                    name: name.clone(),
                    tracks: content.tracks,
                    waypoints: content.waypoints,
                })
            });
        match result {
            Ok(()) => loaded += 1,
            Err(e) => {
                eprintln!("[android-geodata] {name}: {e}");
                errors.push(format!("{name}: {e}"));
            }
        }
    }
    let error = errors
        .first()
        .map_or_else(String::new, |e| format!(" · {e}"));
    if loaded == 0 {
        return Err(format!("Геоданные не загружены{error}"));
    }
    let prepared = Prepared::new(data)?;
    prepared.data.save(kit)?;
    let (_, tracks, points) = prepared.data.counts();
    let message = format!(
        "Файлов загружено: {loaded} · треков: {tracks} · точек: {points}{}",
        if errors.is_empty() {
            String::new()
        } else {
            format!(" · ошибок: {}{error}", errors.len())
        }
    );
    Ok((prepared, message))
}
