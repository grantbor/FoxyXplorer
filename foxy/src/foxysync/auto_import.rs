//! Coordinator-side silent import of stable on-disk geographic files.
//! No networking, no import-conflict dialogs, and no UI/Undo mutation here.
use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::time::UNIX_EPOCH;

use super::{Channel, FileStamp, scan_geodata, scan_exchange, transfer};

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

fn matches_stamp(path: &Path, expected: &FileStamp) -> bool {
    let Ok(meta) = fs::symlink_metadata(path) else { return false; };
    if !meta.is_file() || meta.file_type().is_symlink() || meta.len() != expected.size { return false; }
    let modified = meta.modified().ok()
        .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
        .map_or(0, |d| d.as_nanos());
    modified == expected.modified_ns
}

/// The input may be replaced atomically by FoxySync while parsing. Reject
/// a stale parse and retry on the next scan. Skips kit grid GPX files.
pub fn load_stable(tracks: &Path, stamp: &FileStamp, active_grid: Option<&grid::Grid>) -> Result<Option<crate::io::LoadedContent>, String> {
    if stamp.channel != Channel::Tracks || super::classify(&stamp.path) != Some(Channel::Tracks) {
        return Err("Файл вне обычного геокаталога FoxySync".into());
    }
    if stamp.size > transfer::MAX_GEO_FILE {
        return Err(format!("Геофайл слишком велик: {}", stamp.path.display()));
    }
    let path = tracks.join(&stamp.path);
    if !matches_stamp(&path, stamp) { return Err("Файл изменился перед импортом; повторим сканирование".into()); }
    if super::is_grid_gpx(&path, active_grid) {
        if !matches_stamp(&path, stamp) { return Err("Сетка изменилась во время проверки".into()); }
        return Ok(None);
    }
    let mut next_id = 0;
    let content = crate::io::load_user_file(&path, &mut next_id)?;
    if !matches_stamp(&path, stamp) { return Err("Файл изменился во время импорта; повторим сканирование".into()); }
    Ok(Some(content))
}

#[cfg(test)]
mod tests {
    use super::*;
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
    fn skips_only_the_actual_kit_grid_and_loads_other_waypoint_gpx() {
        let root = std::env::temp_dir().join(format!("foxysync-grid-{}-{}",
            std::process::id(),
            std::time::SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_nanos()));
        fs::create_dir_all(&root).unwrap();
        let grid_file = root.join("grid.gpx");
        let other_file = root.join("task.gpx");
        let grid_xml = r#"<?xml version="1.0"?><gpx><wpt lat="55.0" lon="83.0"><name>A10</name></wpt></gpx>"#;
        let task_xml = r#"<?xml version="1.0"?><gpx><wpt lat="55.1" lon="83.1"><name>Task</name></wpt></gpx>"#;
        fs::write(&grid_file, grid_xml).unwrap();
        fs::write(&other_file, task_xml).unwrap();
        let active = grid::Grid::from_gpx(grid_xml).unwrap();
        assert!(super::super::is_grid_gpx(&grid_file, Some(&active)));
        assert!(!super::super::is_grid_gpx(&other_file, Some(&active)));
        assert!(!super::super::is_grid_gpx(&grid_file, None));
        fs::remove_dir_all(root).unwrap();
    }
}
