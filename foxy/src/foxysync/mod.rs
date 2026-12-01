//! FoxySync: local file policy and authenticated LAN peer connection.
//! File transmission and automatic map import are staged separately.
use std::collections::{BTreeMap, HashMap};
use std::fs;
use std::path::{Component, Path, PathBuf};
use std::time::UNIX_EPOCH;

use serde::{Deserialize, Serialize};

pub mod network;
pub mod transfer;
pub mod exchange;
pub mod auto_import;
pub mod dismissed;

pub const FOLDER: &str = "10-Tracks";
pub const EXCHANGE: &str = "2OK";
pub const MAX_EXCHANGE_FILE: u64 = 100 * 1024 * 1024;
pub const MAX_EXCHANGE_TOTAL: u64 = 2 * 1024 * 1024 * 1024;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum Role {
    Coordinator,
    Cartographer,
}

impl std::fmt::Display for Role {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Role::Coordinator => "Координатор поиска",
            Role::Cartographer => "Оперативный картограф",
        })
    }
}

impl Role {
    pub fn from_config(value: &str) -> Self {
        if value == "cartographer" { Self::Cartographer } else { Self::Coordinator }
    }

    pub fn as_config(self) -> &'static str {
        match self { Self::Coordinator => "coordinator", Self::Cartographer => "cartographer" }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Phase {
    Off,
    Waiting,
    Pairing,
    Connected,
    Lost,
}

/// The two independent logical channels inside 10-Tracks.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum Channel {
    /// Only geographic data, sourced on the operational cartographer machine.
    Tracks,
    /// Restricted exchange files, sourced on either machine.
    Exchange,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FileStamp {
    pub channel: Channel,
    /// Relative to `10-Tracks`, in native path notation.
    pub path: PathBuf,
    pub size: u64,
    pub modified_ns: u128,
}

/// Reject traversal, absolute paths and empty file names BEFORE using paths
/// provided over a network. This validation is required again at every write.
pub fn safe_relative(path: &Path) -> bool {
    !path.as_os_str().is_empty()
        && path.components().all(|part| matches!(part, Component::Normal(_)))
}

pub fn is_geo_extension(path: &Path) -> bool {
    path.extension().and_then(|e| e.to_str())
        .is_some_and(|e| matches!(e.to_ascii_lowercase().as_str(),
            "gpx" | "plt" | "wpt" | "ms" | "fit" | "kml"))
}

pub fn is_exchange_extension(path: &Path) -> bool {
    is_geo_extension(path) || path.extension().and_then(|e| e.to_str())
        .is_some_and(|e| matches!(e.to_ascii_lowercase().as_str(),
            "jpg" | "jpeg" | "png" | "webp" | "pdf" | "txt" | "md" | "csv" | "zip"))
}

/// Returns the channel of an eligible RELATIVE path, or None if it must never
/// cross the wire. Internally generated files, hidden folders and symlinks are
/// also excluded by scan() below.
pub fn classify(relative: &Path) -> Option<Channel> {
    if !safe_relative(relative) { return None; }
    let mut components = relative.components();
    let first = components.next()?.as_os_str();
    if first.to_string_lossy().starts_with('.') { return None; }
    if first.to_string_lossy().eq_ignore_ascii_case(EXCHANGE) {
        // 2OK itself is not a transferable file.
        if components.next().is_none() { return None; }
        if relative.components().any(|c| c.as_os_str().to_string_lossy().starts_with('.')) {
            return None;
        }
        return is_exchange_extension(relative).then_some(Channel::Exchange);
    }
    // Regular 10-Tracks is flat: directories such as YYYYMMDD contain raw
    // source tracks and must never be mirrored to the coordinator. 2OK is
    // handled separately above and retains its own exchange-folder rules.
    if components.next().is_some() { return None; }
    is_geo_extension(relative).then_some(Channel::Tracks)
}

pub fn tracks_dir(kit: &Path) -> PathBuf { kit.join(FOLDER) }

pub fn prepare_kit(kit: &Path) -> Result<PathBuf, String> {
    if !kit.is_dir() {
        return Err(format!("Не найдена папка комплекта: {}", kit.display()));
    }
    let tracks = tracks_dir(kit);
    if !tracks.is_dir() {
        return Err(format!("В комплекте нет папки {}: {}", FOLDER, kit.display()));
    }
    let exchange = tracks.join(EXCHANGE);
    fs::create_dir_all(&exchange)
        .map_err(|e| format!("Не удалось создать {}: {e}", exchange.display()))?;
    if exchange.symlink_metadata().map(|m| m.file_type().is_symlink()).unwrap_or(false) {
        return Err("Папка 2OK не может быть символической ссылкой".into());
    }
    Ok(tracks)
}

/// Metadata-only scan; no SHA-256/BLAKE3 work in the 1 Hz polling path.
/// If size or mtime changes, the transport phase will hash the changed file.
pub fn scan(tracks: &Path) -> Result<BTreeMap<PathBuf, FileStamp>, String> {
    scan_impl(tracks, true)
}

/// The transfer stage must not be blocked by the size of the unrelated 2OK
/// exchange folder, which is not yet synchronised in stage 3.
pub fn scan_geodata(tracks: &Path) -> Result<BTreeMap<PathBuf, FileStamp>, String> {
    scan_impl(tracks, false)
}

fn scan_impl(tracks: &Path, include_exchange: bool) -> Result<BTreeMap<PathBuf, FileStamp>, String> {
    if !tracks.is_dir() { return Err("Нет каталога 10-Tracks".into()); }
    let mut entries = BTreeMap::new();
    let mut dirs = vec![tracks.to_path_buf()];
    let mut total_exchange = 0u64;
    while let Some(dir) = dirs.pop() {
        for entry in fs::read_dir(&dir).map_err(|e| format!("{}: {e}", dir.display()))? {
            let entry = entry.map_err(|e| e.to_string())?;
            let path = entry.path();
            let metadata = fs::symlink_metadata(&path).map_err(|e| e.to_string())?;
            // Never descend into symlinks: directory traversal must remain in kit.
            if metadata.file_type().is_symlink() { continue; }
            let rel = path.strip_prefix(tracks).map_err(|e| e.to_string())?;
            if metadata.is_dir() {
                // Do not even scan ordinary subfolders of 10-Tracks. Only
                // 2OK can be traversed when its separate exchange channel is
                // enabled. This avoids walking large YYYYMMDD archives.
                let in_exchange = rel.components().next().is_some_and(|c|
                    c.as_os_str().to_string_lossy().eq_ignore_ascii_case(EXCHANGE));
                if include_exchange && in_exchange && safe_relative(rel)
                    && !rel.components().any(|c| c.as_os_str().to_string_lossy().starts_with('.')) {
                    dirs.push(path);
                }
                continue;
            }
            if !metadata.is_file() { continue; }
            let Some(channel) = classify(rel) else { continue };
            if !include_exchange && channel == Channel::Exchange { continue; }
            let size = metadata.len();
            if channel == Channel::Exchange {
                if size > MAX_EXCHANGE_FILE { continue; }
                total_exchange = total_exchange.saturating_add(size);
            }
            let modified_ns = metadata.modified().ok()
                .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
                .map_or(0, |d| d.as_nanos());
            entries.insert(rel.to_path_buf(), FileStamp {
                channel, path: rel.to_path_buf(), size, modified_ns,
            });
        }
    }
    if total_exchange > MAX_EXCHANGE_TOTAL {
        return Err(format!("Папка 2OK больше лимита {} МиБ", MAX_EXCHANGE_TOTAL / (1024*1024)));
    }
    Ok(entries)
}

/// A coordinator's local file is never overwritten by the first incoming
/// OK file with the same name. The chosen alias must be persisted and reused
/// for all subsequent updates, rather than inventing a new suffix each time.
pub fn choose_incoming_name(
    incoming_relative: &Path,
    existing_names: &mut HashMap<PathBuf, PathBuf>,
    tracks: &Path,
) -> Result<PathBuf, String> {
    if !safe_relative(incoming_relative) || classify(incoming_relative) != Some(Channel::Tracks) {
        return Err("Неподдерживаемый путь полученного трека".into());
    }
    if let Some(mapped) = existing_names.get(incoming_relative) {
        if safe_relative(mapped) { return Ok(mapped.clone()); }
        return Err("Повреждённая таблица соответствия FoxySync".into());
    }
    let original = tracks.join(incoming_relative);
    let selected = if !original.exists() {
        incoming_relative.to_path_buf()
    } else {
        let parent = incoming_relative.parent().unwrap_or(Path::new(""));
        let stem = incoming_relative.file_stem().unwrap_or_default().to_string_lossy();
        let ext = incoming_relative.extension().unwrap_or_default().to_string_lossy();
        let mut candidate = None;
        for number in 1..=10_000 {
            let suffix = if number == 1 { "_fromOK".to_string() } else { format!("_fromOK_{number}") };
            let name = format!("{stem}{suffix}.{ext}");
            let rel = parent.join(name);
            if !tracks.join(&rel).exists() && !existing_names.values().any(|v| v == &rel) {
                candidate = Some(rel);
                break;
            }
        }
        candidate.ok_or_else(|| "Не удаётся подобрать свободное имя _fromOK".to_string())?
    };
    existing_names.insert(incoming_relative.to_path_buf(), selected.clone());
    Ok(selected)
}

/// When the `fromOK` collision alias is used, reflect that same suffix in
/// the imported Track::props.description and Track::name for the sidebar.
pub fn alias_track_description(
    description: &str,
    source_relative: &Path,
    mapped_relative: &Path,
) -> String {
    if source_relative == mapped_relative { return description.to_owned(); }
    let source_stem = source_relative.file_stem().unwrap_or_default().to_string_lossy();
    let mapped_stem = mapped_relative.file_stem().unwrap_or_default().to_string_lossy();
    let Some(suffix) = mapped_stem.strip_prefix(source_stem.as_ref()) else {
        return description.to_owned();
    };
    if suffix.starts_with("_fromOK") && !description.ends_with(suffix) {
        format!("{description}{suffix}")
    } else {
        description.to_owned()
    }
}

/// The kit grid GPX is allowed on the wire, but is never re-imported as a
/// regular track by the coordinator. Detection is performed on receipt, not
/// during the one-second metadata scan.
pub fn is_grid_gpx(path: &Path, loaded_grid: Option<&grid::Grid>) -> bool {
    // Any ordinary GPX containing named waypoints can be parsed as a Grid.
    // Only the *specific grid already loaded for this kit* must be excluded.
    let Some(active) = loaded_grid else { return false; };
    if !path.extension().and_then(|e| e.to_str())
        .is_some_and(|ext| ext.eq_ignore_ascii_case("gpx")) {
        return false;
    }
    let Ok(bytes) = fs::read(path) else { return false; };
    grid::Grid::from_gpx(&geoio::text::decode(&bytes))
        .is_ok_and(|candidate| candidate.nodes == active.nodes)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn prevents_path_traversal_and_excludes_non_geodata() {
        assert_eq!(classify(Path::new("../some.gpx")), None);
        assert_eq!(classify(Path::new("/tmp/some.gpx")), None);
        assert_eq!(classify(Path::new("image.jpg")), None);
        assert_eq!(classify(Path::new("route.PLT")), Some(Channel::Tracks));
        assert_eq!(classify(Path::new("20261123/route.PLT")), None);
        assert_eq!(classify(Path::new("subdir/route.PLT")), None);
        assert_eq!(classify(Path::new("2OK/image.jpg")), Some(Channel::Exchange));
        assert_eq!(classify(Path::new("2OK/notes/image.jpg")), Some(Channel::Exchange));
        assert_eq!(classify(Path::new("2OK/script.exe")), None);
        assert_eq!(classify(Path::new("2OK/.hidden/secret.txt")), None);
        assert_eq!(classify(Path::new("2OK")), None);
    }

    #[test]
    fn collision_alias_is_stable_and_never_overwrites() {
        let unique = std::env::temp_dir().join(format!("foxysync-test-{}-{}",
            std::process::id(), std::time::SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_nanos()));
        fs::create_dir_all(&unique).unwrap();
        fs::write(unique.join("Route.plt"), b"local").unwrap();
        fs::write(unique.join("Route_fromOK.plt"), b"local alias").unwrap();
        let mut map = HashMap::new();
        let first = choose_incoming_name(Path::new("Route.plt"), &mut map, &unique).unwrap();
        assert_eq!(first, PathBuf::from("Route_fromOK_2.plt"));
        let second = choose_incoming_name(Path::new("Route.plt"), &mut map, &unique).unwrap();
        assert_eq!(first, second);
        assert_eq!(alias_track_description("Route", Path::new("Route.plt"), &first), "Route_fromOK_2");
        assert_eq!(alias_track_description("Route", Path::new("Route.plt"), Path::new("Route.plt")), "Route");
        assert_eq!(fs::read(unique.join("Route.plt")).unwrap(), b"local");
        fs::remove_dir_all(unique).unwrap();
    }

    #[test]
    fn scan_respects_one_way_geo_and_bilateral_exchange_policy() {
        let unique = std::env::temp_dir().join(format!("foxysync-scan-{}-{}",
            std::process::id(), std::time::SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_nanos()));
        let tracks = unique.join("10-Tracks");
        fs::create_dir_all(tracks.join("2OK")).unwrap();
        fs::write(tracks.join("Route.GPX"), b"gpx").unwrap();
        fs::write(tracks.join("Photo.jpg"), b"photo").unwrap();
        fs::write(tracks.join("2OK/Photo.jpg"), b"photo").unwrap();
        fs::write(tracks.join("2OK/Unknown.exe"), b"exe").unwrap();
        fs::create_dir_all(tracks.join("20261123/raw")).unwrap();
        fs::write(tracks.join("20261123/Track.gpx"), b"raw gpx").unwrap();
        fs::write(tracks.join("20261123/raw/Track.plt"), b"raw plt").unwrap();
        fs::create_dir_all(tracks.join("2OK/notes")).unwrap();
        fs::write(tracks.join("2OK/notes/photo.jpg"), b"photo").unwrap();
        let files = scan(&tracks).unwrap();
        assert_eq!(files.len(), 3);
        assert_eq!(files.get(Path::new("Route.GPX")).unwrap().channel, Channel::Tracks);
        assert_eq!(files.get(Path::new("2OK/Photo.jpg")).unwrap().channel, Channel::Exchange);
        assert_eq!(files.get(Path::new("2OK/notes/photo.jpg")).unwrap().channel, Channel::Exchange);
        assert!(!files.contains_key(Path::new("20261123/Track.gpx")));
        assert!(!files.contains_key(Path::new("20261123/raw/Track.plt")));
        let only_geodata = scan_geodata(&tracks).unwrap();
        assert_eq!(only_geodata.len(), 1);
        assert!(only_geodata.contains_key(Path::new("Route.GPX")));
        fs::remove_dir_all(unique).unwrap();
    }

    #[test]
    fn prepare_creates_2ok_but_does_not_create_arbitrary_kit() {
        let unique = std::env::temp_dir().join(format!("foxysync-kit-{}-{}",
            std::process::id(), std::time::SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_nanos()));
        assert!(prepare_kit(&unique).is_err());
        fs::create_dir_all(unique.join("10-Tracks")).unwrap();
        prepare_kit(&unique).unwrap();
        assert!(unique.join("10-Tracks/2OK").is_dir());
        fs::remove_dir_all(unique).unwrap();
    }
}
