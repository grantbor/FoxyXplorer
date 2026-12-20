//! Shared FoxySync file policy, receipt stores and authenticated LAN transport.
//! No GUI or editor mutation; identity storage uses the caller's profile path.
use std::collections::{BTreeMap, HashMap};
use std::fs;
use std::path::{Component, Path, PathBuf};
use std::time::UNIX_EPOCH;

use serde::{Deserialize, Serialize};

pub mod transfer;
pub mod exchange;
pub mod network;
pub mod auto_import;
pub mod client;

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
        if value == "coordinator" { Self::Coordinator } else { Self::Cartographer }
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

/// Optional adapter for a document-backed mirror such as Android SAF.
/// The network worker serializes refresh and receive operations. Desktop
/// peers keep using their ordinary filesystem directly.
pub trait Storage: Send + Sync {
    fn refresh(&self, channel: Channel) -> Result<(), String>;
    /// Validate a receipt or identical local copy against public storage.
    fn matches_public(&self, relative: &Path) -> Result<bool, String>;
    /// Publish verified bytes before the local receipt/positive wire Ack.
    /// When replacing, compare the public file against the existing mirror.
    fn publish(&self, temp: &Path, relative: &Path, replace_owned: bool) -> Result<(), String>;
}

/// Reject traversal, absolute paths and empty file names BEFORE using paths
/// provided over a network. This validation is required again at every write.
pub fn safe_relative(path: &Path) -> bool {
    !path.as_os_str().is_empty()
        && path.components().all(|part| matches!(part, Component::Normal(_)))
}

// Check existing parent directories without creating them. A receipt must not
// follow a symlink introduced into the exchange tree after it was recorded.
fn existing_safe_parents(root: &Path, relative: &Path) -> bool {
    if !safe_relative(relative) { return false; }
    let is_dir = |path: &Path| fs::symlink_metadata(path)
        .is_ok_and(|m| m.is_dir() && !m.file_type().is_symlink());
    if !is_dir(root) { return false; }
    let mut at = root.to_path_buf();
    for component in relative.parent().into_iter().flat_map(|p| p.components()) {
        at.push(component.as_os_str());
        if !is_dir(&at) { return false; }
    }
    true
}

// A fresh receipt must never replace a file that appeared after choosing its
// name. Existing, still-owned receipts retain their atomic replacement path.
fn install_received(temp: &Path, target: &Path, replace_owned: bool) -> std::io::Result<()> {
    if replace_owned {
        fs::rename(temp, target)
    } else {
        tempfile::TempPath::try_from_path(temp)?
            .persist_noclobber(target).map_err(|e| e.error)
    }
}

pub fn is_geo_extension(path: &Path) -> bool {
    path.extension().and_then(|e| e.to_str())
        .is_some_and(|e| matches!(e.to_ascii_lowercase().as_str(),
            "gpx" | "plt" | "wpt" | "ms" | "fit" | "kml" | "trk"))
}

pub fn is_exchange_extension(path: &Path) -> bool {
    is_geo_extension(path) || path.extension().and_then(|e| e.to_str())
        .is_some_and(|e| matches!(e.to_ascii_lowercase().as_str(),
            "jpg" | "jpeg" | "png" | "webp" | "pdf" | "txt" | "md" | "csv" | "zip"))
}

/// Returns the channel of an eligible RELATIVE path, or None if it must never
/// cross the wire. Internally generated files, hidden folders and symlinks are
/// also excluded by the scanners below.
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
    // 2OK is optional for operational geodata. Try to create it as before,
    // but report any failure through the independent exchange scanner.
    if matches!(fs::symlink_metadata(&exchange), Err(e) if e.kind() == std::io::ErrorKind::NotFound) {
        let _ = fs::create_dir(&exchange);
    }
    Ok(tracks)
}

/// Metadata-only scan of the flat geodata directory. Never inspect 2OK,
/// even if its contents or permissions change during synchronization.
pub fn scan_geodata(tracks: &Path) -> Result<BTreeMap<PathBuf, FileStamp>, String> {
    let mut files = BTreeMap::new();
    for entry in fs::read_dir(tracks).map_err(|e| format!("{}: {e}", tracks.display()))? {
        let entry = entry.map_err(|e| e.to_string())?;
        let rel = PathBuf::from(entry.file_name());
        if classify(&rel) != Some(Channel::Tracks) { continue; }
        let metadata = fs::symlink_metadata(entry.path()).map_err(|e| e.to_string())?;
        if metadata.is_file() && !metadata.file_type().is_symlink() {
            insert_stamp(&mut files, &rel, Channel::Tracks, &metadata);
        }
    }
    Ok(files)
}

/// Separate 2OK scan. Count all regular files for the quota, just as the
/// receiving side does; only eligible files are included in the manifest.
/// No partially scanned manifest is returned on an error or overflow.
pub fn scan_exchange(tracks: &Path) -> Result<BTreeMap<PathBuf, FileStamp>, String> {
    let mut files = BTreeMap::new();
    let mut dirs = Vec::new();
    for entry in fs::read_dir(tracks).map_err(|e| format!("{}: {e}", tracks.display()))? {
        let entry = entry.map_err(|e| e.to_string())?;
        if !entry.file_name().to_string_lossy().eq_ignore_ascii_case(EXCHANGE) { continue; }
        let path = entry.path();
        let metadata = fs::symlink_metadata(&path).map_err(|e| e.to_string())?;
        if !metadata.is_dir() || metadata.file_type().is_symlink() {
            return Err("Папка 2OK недоступна или является символической ссылкой".into());
        }
        dirs.push(path);
    }
    if dirs.is_empty() { return Err("Нет каталога 2OK".into()); }
    let mut total = 0u64;
    while let Some(dir) = dirs.pop() {
        for entry in fs::read_dir(&dir).map_err(|e| format!("{}: {e}", dir.display()))? {
            let path = entry.map_err(|e| e.to_string())?.path();
            let metadata = fs::symlink_metadata(&path).map_err(|e| e.to_string())?;
            if metadata.file_type().is_symlink() { continue; }
            if metadata.is_dir() {
                dirs.push(path);
            } else if metadata.is_file() {
                total = total.saturating_add(metadata.len());
                if total > MAX_EXCHANGE_TOTAL {
                    return Err(format!("Папка 2OK больше лимита {} МиБ", MAX_EXCHANGE_TOTAL / (1024*1024)));
                }
                let rel = path.strip_prefix(tracks).map_err(|e| e.to_string())?;
                if metadata.len() <= MAX_EXCHANGE_FILE && classify(rel) == Some(Channel::Exchange) {
                    insert_stamp(&mut files, rel, Channel::Exchange, &metadata);
                }
            }
        }
    }
    Ok(files)
}

fn insert_stamp(entries: &mut BTreeMap<PathBuf, FileStamp>, rel: &Path,
    channel: Channel, metadata: &fs::Metadata) {
    let modified_ns = metadata.modified().ok()
        .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
        .map_or(0, |d| d.as_nanos());
    entries.insert(rel.to_path_buf(), FileStamp {
        channel, path: rel.to_path_buf(), size: metadata.len(), modified_ns,
    });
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

#[derive(Debug, Clone)]
pub struct Inventory {
    pub tracks: usize,
    pub exchange: Option<usize>,
    pub files: Vec<FileStamp>,
    /// local relative file path => sender's original relative path
    pub owned: HashMap<PathBuf, PathBuf>,
}

/// The ordinary scan runs in an asynchronous blocking worker; no full
/// geodata file is parsed until its stamp changes.
pub fn inventory(tracks: &Path, coordinator: bool) -> Result<Inventory, String> {
    let geo: Vec<FileStamp> = scan_geodata(tracks)?.into_values().collect();
    let exchange = scan_exchange(tracks).ok().map(|files| files.len());
    let owned = if coordinator {
        transfer::Store::load(tracks.to_path_buf())?.owned_local_sources()
    } else { HashMap::new() };
    Ok(Inventory {
        tracks: geo.len(), exchange,
        files: if coordinator { geo } else { Vec::new() }, owned,
    })
}

pub fn matches_stamp(path: &Path, expected: &FileStamp) -> bool {
    let Ok(meta) = fs::symlink_metadata(path) else { return false; };
    if !meta.is_file() || meta.file_type().is_symlink() || meta.len() != expected.size { return false; }
    let modified = meta.modified().ok()
        .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
        .map_or(0, |d| d.as_nanos());
    modified == expected.modified_ns
}

#[cfg(test)]
mod tests {
    #[test]
    fn fresh_receipt_cannot_overwrite_file_created_after_name_selection() {
        let dir = tempfile::tempdir().unwrap();
        let temp = dir.path().join("staged.part");
        let target = dir.path().join("route.plt");
        std::fs::write(&temp, b"remote").unwrap();
        std::fs::write(&target, b"local").unwrap();
        assert!(super::install_received(&temp, &target, false).is_err());
        assert_eq!(std::fs::read(&target).unwrap(), b"local");
        std::fs::write(&temp, b"remote").unwrap();
        super::install_received(&temp, &target, true).unwrap();
        assert_eq!(std::fs::read(&target).unwrap(), b"remote");
    }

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
        let files = scan_exchange(&tracks).unwrap();
        assert_eq!(files.len(), 2);
        assert!(!files.contains_key(Path::new("Route.GPX")));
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
    fn over_quota_exchange_does_not_hide_geodata_or_break_inventory() {
        let root = std::env::temp_dir().join(format!("foxysync-quota-{}-{}",
            std::process::id(), std::time::SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_nanos()));
        let tracks = root.join(FOLDER);
        fs::create_dir_all(tracks.join(EXCHANGE)).unwrap();
        fs::write(tracks.join("Route.gpx"), b"gpx").unwrap();
        fs::write(tracks.join("2OK/task.txt"), b"task").unwrap();
        // Metadata only: no 2 GiB allocation or actual network transfer.
        let filler = tracks.join("2OK/.filler.bin");
        fs::File::create(&filler).unwrap().set_len(MAX_EXCHANGE_TOTAL).unwrap();
        assert!(scan_exchange(&tracks).is_err());
        assert_eq!(scan_geodata(&tracks).unwrap().len(), 1);
        let report = inventory(&tracks, true).unwrap();
        assert_eq!(report.tracks, 1);
        assert_eq!(report.exchange, None);
        assert_eq!(report.files[0].path, PathBuf::from("Route.gpx"));
        fs::remove_file(filler).unwrap();
        assert_eq!(inventory(&tracks, true).unwrap().exchange, Some(1));
        assert_eq!(scan_exchange(&tracks).unwrap().len(), 1);
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn unavailable_exchange_does_not_prevent_geodata_start() {
        let root = std::env::temp_dir().join(format!("foxysync-unavailable-{}-{}",
            std::process::id(), std::time::SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_nanos()));
        let tracks = root.join(FOLDER);
        fs::create_dir_all(&tracks).unwrap();
        fs::write(tracks.join(EXCHANGE), b"not a directory").unwrap();
        fs::write(tracks.join("Route.gpx"), b"gpx").unwrap();
        assert_eq!(prepare_kit(&root).unwrap(), tracks);
        assert!(scan_exchange(&tracks).is_err());
        assert_eq!(inventory(&tracks, true).unwrap().tracks, 1);
        fs::remove_dir_all(root).unwrap();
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

    #[test]
    fn stamp_detects_changes_and_ignores_non_geodata() {
        let root = std::env::temp_dir().join(format!("foxysync-auto-{}-{}",
            std::process::id(),
            std::time::SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_nanos()));
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(root.join("2OK")).unwrap();
        fs::write(root.join("route.gpx"), b"not-a-gpx").unwrap();
        fs::write(root.join("photo.jpg"), b"png").unwrap();
        let report = inventory(&root, false).unwrap();
        assert_eq!(report.tracks, 1);
        assert_eq!(report.exchange, Some(0));
        assert!(report.files.is_empty());
        let report = inventory(&root, true).unwrap();
        assert_eq!(report.files.len(), 1);
        let file = &report.files[0];
        assert!(matches_stamp(&root.join("route.gpx"), file));
        fs::write(root.join("route.gpx"), b"changed-data").unwrap();
        assert!(!matches_stamp(&root.join("route.gpx"), file));
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn legacy_serialized_role_channel_and_stamp_are_unchanged() {
        assert_eq!(serde_json::to_value(Role::Coordinator).unwrap(), serde_json::json!("Coordinator"));
        assert_eq!(serde_json::to_value(Role::Cartographer).unwrap(), serde_json::json!("Cartographer"));
        assert_eq!(serde_json::to_value(Channel::Exchange).unwrap(), serde_json::json!("Exchange"));
        let legacy = serde_json::json!({"channel":"Tracks","path":"route.plt","size":17,"modified_ns":42});
        let stamp: FileStamp = serde_json::from_value(legacy.clone()).unwrap();
        assert_eq!(stamp.channel, Channel::Tracks);
        assert_eq!(stamp.path, PathBuf::from("route.plt"));
        assert_eq!(serde_json::to_value(stamp).unwrap(), legacy);
        assert_eq!(Role::from_config("coordinator").as_config(), "coordinator");
        assert_eq!(Role::from_config("cartographer").as_config(), "cartographer");
    }
}
