//! Неинтерактивный слой точек Wiki из WPT комплекта.
use std::collections::HashSet;
use std::path::{Path, PathBuf};

pub use foxy_core::session::WikiPoint;

/// Ищем WPT рядом с GPX. Встречаются оба варианта префикса:
/// `DATE_Kit_500m_Wiki_Topo.wpt` (полное имя GPX-сетки) и
/// `DATE_Kit_Wiki_Topo.wpt` (имя комплекта без размера), а также `Wiki_*.wpt`.
/// Сначала рассматриваем файлы с суффиксом `_4ozi`, затем обычные WPT.
/// Satell и Topo равноценны: оформление точек задаётся самим Wiki-слоем.
/// Имя файла и расширение сравниваются без учёта регистра.
fn without_size(stem: &str) -> Option<&str> {
    let (kit, size) = stem.rsplit_once('_')?;
    let distance = size.to_ascii_lowercase();
    let digits = distance.strip_suffix("km").or_else(|| distance.strip_suffix('m'))?;
    (!digits.is_empty() && digits.bytes().all(|c| c.is_ascii_digit())).then_some(kit)
}

type Rank = (u8, u8, String);

fn rank(path: &Path, stem: &str, kit: Option<&str>) -> Option<Rank> {
    if !path.extension()?.eq_ignore_ascii_case("wpt") { return None; }
    let lower = path.file_stem()?.to_str()?.to_lowercase();
    let (suffix, source) = if let Some(s) = lower.strip_prefix(&format!("{stem}_wiki_")) {
        (s, 0)
    } else if let Some(s) = kit.and_then(|k| lower.strip_prefix(&format!("{k}_wiki_"))) {
        (s, 1)
    } else {
        (lower.strip_prefix("wiki_")?, 2)
    };
    if suffix.is_empty() { return None; }
    Some((u8::from(!suffix.ends_with("_4ozi")), source, lower))
}

fn disk_candidates(dir: &Path, stem: &str, kit: Option<&str>, follow_links: bool)
    -> Result<Vec<(Rank, PathBuf)>, String> {
    let entries = std::fs::read_dir(dir).map_err(|e| format!("{}: {e}", dir.display()))?;
    Ok(entries.flatten().filter_map(|entry| {
        let path = entry.path();
        let priority = rank(&path, stem, kit)?;
        let regular = if follow_links { path.is_file() } else { entry.file_type().ok()?.is_file() };
        regular.then_some((priority, path))
    }).collect())
}

/// Типичное имя узла: A3, H12, AA3, AE30 (регистр неважен).
/// На очень больших сетках допускаются также более длинные буквенные префиксы.
fn looks_like_grid_node(name: &str) -> bool {
    let bytes = name.trim().as_bytes();
    let letters = bytes.iter().take_while(|c| c.is_ascii_alphabetic()).count();
    letters > 0 && letters < bytes.len() && bytes[letters..].iter().all(u8::is_ascii_digit)
}

/// Удаляем только узлы, действительно присутствующие в выбранной GPX-сетке.
/// Так не теряются Wiki-объекты с похожим коротким именем из другой области.
fn grid_node_names(grid: &grid::Grid) -> HashSet<String> {
    grid.nodes.iter()
        .map(|n| n.name.trim())
        .filter(|name| looks_like_grid_node(name))
        .map(str::to_ascii_uppercase)
        .collect()
}

/// Share the exact Wiki grid-node name rule with FIT Locations imports.
/// Only names found in the loaded grid are removed; non-node lookalikes stay.
pub fn strip_grid_nodes<T>(
    points: &mut Vec<T>,
    grid: &grid::Grid,
    name: impl Fn(&T) -> &str,
) -> usize {
    let node_names = grid_node_names(grid);
    let before = points.len();
    points.retain(|p| !node_names.contains(&name(p).trim().to_ascii_uppercase()));
    before - points.len()
}

/// Не смешиваем Wiki с обычными пользовательскими Waypoint: только имя и геопозиция.
/// При отсутствии подходящего WPT (или при наличии одних узлов сетки) получаем
/// пустой список, а не ошибку. Повреждённый файл не мешает загрузить запасной.
pub fn load_for_grid(grid_gpx: &Path) -> Result<Vec<WikiPoint>, String> {
    let Some(stem) = grid_gpx.file_stem().and_then(|s| s.to_str()) else { return Ok(Vec::new()); };
    let stem = stem.to_lowercase();
    let Some(kit) = without_size(&stem) else { return Ok(Vec::new()); };
    let candidates = disk_candidates(grid_gpx.parent().ok_or("msg_0248")?, &stem, Some(kit), true)?;
    if candidates.is_empty() { return Ok(Vec::new()); }

    // GPX уже был проверен в load_kit(); повторное чтение позволяет сохранить
    // неизменным интерфейс load_for_grid и не затрагивать другие модули.
    let bytes = std::fs::read(grid_gpx)
        .map_err(|e| format!("{}: {e}", grid_gpx.display()))?;
    let grid = grid::Grid::from_gpx(&geoio::text::decode(&bytes))
        .map_err(|e| format!("{}: {e}", grid_gpx.display()))?;
    load_disk(candidates, &grid)
}

fn load_disk(mut candidates: Vec<(Rank, PathBuf)>, grid: &grid::Grid) -> Result<Vec<WikiPoint>, String> {
    candidates.sort();
    candidates.dedup();
    first_wiki(candidates.into_iter().map(|(_, path)| {
        let bytes = std::fs::read(&path).map_err(|e| e.to_string());
        (path, bytes)
    }), grid)
}

fn first_wiki(files: impl Iterator<Item = (PathBuf, Result<Vec<u8>, String>)>,
    grid: &grid::Grid) -> Result<Vec<WikiPoint>, String> {
    let node_names = grid_node_names(grid);
    let mut failures = Vec::new();
    let mut parsed_any = false;
    for (path, bytes) in files {
        let loaded = bytes.and_then(|bytes| geoio::wpt::read(&bytes).map_err(|e| e.to_string()));
        match loaded {
            Ok(data) => {
                parsed_any = true;
                let points: Vec<_> = data.waypoints.into_iter()
                    .filter_map(|w| {
                        let name = w.name.trim();
                        if name.is_empty() || node_names.contains(&name.to_ascii_uppercase()) {
                            return None;
                        }
                        Some(WikiPoint { name: name.to_string(), lat: w.lat, lon: w.lon })
                    })
                    .collect();
                if !points.is_empty() { return Ok(points); }
            }
            Err(err) => failures.push(format!("{}: {err}", path.display())),
        }
    }
    if parsed_any || failures.is_empty() { Ok(Vec::new()) } else { Err(failures.join("; ")) }
}

/// A points archive can name its grid simply points.gpx while Ozi uses
/// Kit_500m.gpx. Only accept that alias if its actual nodes agree.
#[cfg(feature = "kit-download")]
fn ozi_aliases(dir: &Path, grid: &grid::Grid) -> Vec<(Rank, PathBuf)> {
    let mut files = Vec::new();
    let Ok(entries) = std::fs::read_dir(dir) else { return files; };
    for entry in entries.flatten() {
        let path = entry.path();
        if !path.extension().is_some_and(|ext| ext.eq_ignore_ascii_case("gpx"))
            || !entry.file_type().is_ok_and(|t| t.is_file()) { continue; }
        let Some(stem) = path.file_stem().and_then(|s| s.to_str()).map(str::to_lowercase) else { continue; };
        let Some(prefix) = without_size(&stem) else { continue; };
        let Ok(mut matches) = disk_candidates(dir, &stem, Some(prefix), false) else { continue; };
        matches.retain(|((_, kind, _), _)| *kind != 2);
        if matches.is_empty() || !entry.metadata().is_ok_and(|m| m.len() <= 32 * 1024 * 1024) { continue; }
        let Ok(bytes) = std::fs::read(path) else { continue; };
        if grid::Grid::from_gpx(&geoio::text::decode(&bytes)).is_ok_and(|g| g.nodes == grid.nodes) {
            files.extend(matches);
        }
    }
    files
}

/// The selected GPX can exist only inside 3-Points.zip. Use its name for
/// pairing, and its already parsed nodes for filtering, even if a different
/// GPX has since been extracted under the same name.
#[cfg(feature = "kit-download")]
pub fn load_for_kit(root: &Path, kit: &crate::local_kit::LocalKit) -> Result<Vec<WikiPoint>, String> {
    let Some((grid, _)) = &kit.grid else { return Ok(Vec::new()); };
    let source = kit.grid_member.as_ref().map(|p| root.join(p)).or_else(|| kit.grid_source.clone());
    let Some(source) = source else { return Ok(Vec::new()); };
    let stem = source.file_stem().and_then(|s| s.to_str()).unwrap_or_default().to_lowercase();
    let folder = root.file_name().and_then(|s| s.to_str()).map(str::to_lowercase);
    let prefix = without_size(&stem).or(folder.as_deref());

    // Legacy Ozi kits use Data or <Ozi directory>/Data. Do not recurse
    // through user tracks or follow directory links into another kit.
    let mut dirs = std::collections::BTreeSet::new();
    dirs.insert(root.to_path_buf());
    dirs.insert(root.join("Data"));
    if let Some(parent) = source.parent() { dirs.insert(parent.to_path_buf()); }
    for entry in std::fs::read_dir(root).map_err(|e| e.to_string())?.flatten() {
        if entry.file_type().is_ok_and(|t| t.is_dir())
            && !entry.file_name().eq_ignore_ascii_case("10-Tracks") {
            dirs.insert(entry.path().join("Data"));
        }
    }
    let mut candidates = Vec::new();
    let mut failures = Vec::new();
    for dir in dirs {
        let Ok(parts) = dir.strip_prefix(root) else { continue; };
        let mut current = root.to_path_buf();
        if !parts.iter().all(|part| {
            current.push(part);
            !part.eq_ignore_ascii_case("10-Tracks")
                && std::fs::symlink_metadata(&current).is_ok_and(|m| m.is_dir())
        }) { continue; }
        if kit.grid_member.is_some() && without_size(&stem).is_none() && dir.ends_with("Data") {
            candidates.extend(ozi_aliases(&dir, grid));
        }
        match disk_candidates(&dir, &stem, prefix, false) {
            Ok(paths) => candidates.extend(paths),
            Err(error) => failures.push(error),
        }
    }
    if !candidates.is_empty() {
        match load_disk(candidates, grid) {
            Ok(points) if !points.is_empty() => return Ok(points),
            Ok(_) => {}
            Err(error) => failures.push(error),
        }
    }

    // Only read matching files, without extracting anything. An unprefixed
    // Wiki_*.wpt in an unrelated archive folder is not this grid's layer.
    if let Some(member) = &kit.grid_member {
        let matches = |path: &Path| {
            !path.iter().any(|part| part.eq_ignore_ascii_case("10-Tracks"))
                && rank(path, &stem, prefix).is_some_and(|(_, kind, _)|
                    kind != 2 || path.parent() == member.parent())
        };
        let files = crate::kit_download::points_entries(root, matches).map_err(|e| e.to_string())?;
        let mut ranked: Vec<_> = files.into_iter().filter_map(|(path, _, bytes)| {
            Some((rank(&path, &stem, prefix)?, path, bytes))
        }).collect();
        ranked.sort_by(|a, b| a.0.cmp(&b.0));
        if !ranked.is_empty() {
            return first_wiki(ranked.into_iter().map(|(_, path, bytes)| (path, Ok(bytes))), grid);
        }
    }
    if failures.is_empty() { Ok(Vec::new()) } else { Err(failures.join("; ")) }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};
    static NEXT: AtomicUsize = AtomicUsize::new(0);

    struct TempDir(PathBuf);
    impl TempDir {
        fn new() -> Self {
            let id = NEXT.fetch_add(1, Ordering::Relaxed);
            let dir = std::env::temp_dir().join(format!("foxy-wiki-{}-{id}", std::process::id()));
            std::fs::create_dir_all(&dir).unwrap();
            Self(dir)
        }
        fn path(&self) -> &Path { &self.0 }
    }
    impl Drop for TempDir {
        fn drop(&mut self) { let _ = std::fs::remove_dir_all(&self.0); }
    }

    fn grid_gpx(dir: &Path, name: &str) -> PathBuf {
        let path = dir.join(name);
        std::fs::write(&path, "<?xml version=\"1.0\"?><gpx>\
            <wpt lat=\"55.0\" lon=\"83.0\"><name>A3</name></wpt>\
            <wpt lat=\"55.1\" lon=\"83.1\"><name>AB12</name></wpt>\
            <wpt lat=\"55.2\" lon=\"83.2\"><name>AE30</name></wpt>\
            </gpx>").unwrap();
        path
    }

    fn wpt(names: &[&str]) -> String {
        let mut s = String::from("OziExplorer Waypoint File Version 1.1\r\nWGS 84\r\nReserved 2\r\ngarmin\r\n");
        for (i, name) in names.iter().enumerate() {
            s.push_str(&format!("{},{name},55.123,83.456,0,0,1,3,0,0,,,,,\r\n", i + 1));
        }
        s
    }

    #[cfg(feature = "kit-download")]
    mod kit_wiki {
        use super::*;
        use crate::local_kit::{read_downloaded_kit, read_kit_prefer_points};
        use std::{fs, io::Write};

        const GPX: &str = r#"<gpx><wpt lat="55" lon="83"><name>A3</name></wpt></gpx>"#;

        fn archive(root: &Path, entries: &[(&str, &str)]) {
            fs::create_dir_all(root.join("10-Tracks")).unwrap();
            let file = fs::File::create(root.join("3-Points.zip")).unwrap();
            let mut writer = zip::ZipWriter::new(file);
            for &(name, content) in entries {
                writer.start_file(name, zip::write::SimpleFileOptions::default()).unwrap();
                writer.write_all(content.as_bytes()).unwrap();
            }
            writer.finish().unwrap();
        }

        #[test]
        fn archive_only_pairs_with_selected_member_without_extracting() {
            let dir = TempDir::new();
            let root = dir.path();
            archive(root, &[
                ("Other/Other_1km.gpx", GPX),
                ("Other/Wiki_Topo_4ozi.wpt", &wpt(&["Wrong"])),
                ("Points/Kit_500m.gpx", r#"<gpx><wpt lat="55" lon="83"><name>A3</name></wpt>
                    <wpt lat="56" lon="84"><name>B2</name></wpt></gpx>"#),
                ("Points/Kit_1km_Wiki_Topo_4ozi.wpt", &wpt(&["Wrong size"])),
                ("Points/Kit_500m_Wiki_Topo_4ozi.wpt", &wpt(&["A3", "b2"])),
                ("Points/Kit_Wiki_Satell.WPT", &wpt(&["A3", "Bridge"])),
            ]);
            for kit in [read_downloaded_kit(root).unwrap(), read_kit_prefer_points(root).unwrap()] {
                assert!(kit.grid_source.is_none());
                assert_eq!(kit.grid_member.as_deref(), Some(Path::new("Points/Kit_500m.gpx")));
                let points = load_for_kit(root, &kit).unwrap();
                assert_eq!(points.len(), 1);
                assert_eq!(points[0].name, "Bridge");
            }
            assert!(!root.join("Points").exists());
        }

        #[test]
        fn separate_ozi_data_uses_archive_nodes_even_with_replaced_gpx() {
            let dir = TempDir::new();
            let root = dir.path();
            archive(root, &[("Kit_500m.gpx", GPX)]);
            fs::write(root.join("Kit_500m.gpx"), GPX.replace("A3", "A99")).unwrap();
            let data = root.join("6-Ozi/Data");
            fs::create_dir_all(&data).unwrap();
            fs::write(data.join("Kit_500m_Wiki_Topo.WpT"), wpt(&["a3", "A99"])).unwrap();
            let kit = read_kit_prefer_points(root).unwrap();
            let points = load_for_kit(root, &kit).unwrap();
            assert_eq!(points.len(), 1);
            assert_eq!(points[0].name, "A99");
        }

        #[test]
        fn missing_extracted_gpx_and_no_distance_suffix_allow_adjacent_wiki() {
            let dir = TempDir::new();
            let root = dir.path();
            archive(root, &[("Nested/points.gpx", GPX)]);
            fs::create_dir(root.join("Nested")).unwrap();
            fs::write(root.join("Nested/Wiki_Topo.wpt"), wpt(&["A3", "Lake"])).unwrap();
            let kit = read_downloaded_kit(root).unwrap();
            assert_eq!(load_for_kit(root, &kit).unwrap()[0].name, "Lake");
            assert!(!root.join("Nested/points.gpx").exists());
        }

        #[test]
        fn alternate_ozi_grid_name_requires_matching_nodes() {
            let dir = TempDir::new();
            let root = dir.path();
            archive(root, &[("points.gpx", GPX)]);
            let data = root.join("6-Ozi/Data");
            fs::create_dir_all(&data).unwrap();
            fs::write(data.join("Kit_500m_Wiki_Topo.wpt"), wpt(&["Bridge"])).unwrap();
            let gpx = data.join("Kit_500m.gpx");
            fs::write(&gpx, GPX.replace("A3", "A99")).unwrap();
            let kit = read_kit_prefer_points(root).unwrap();
            assert!(load_for_kit(root, &kit).unwrap().is_empty());
            fs::write(gpx, GPX).unwrap();
            assert_eq!(load_for_kit(root, &kit).unwrap()[0].name, "Bridge");
        }

        #[test]
        fn no_layer_from_user_files_other_kits_or_grid_nodes() {
            let dir = TempDir::new();
            let root = dir.path();
            archive(root, &[("Data/Kit_500m.gpx", GPX),
                ("Data/Kit_Wiki_Topo.wpt", &wpt(&["A3"])),
                ("Data/Other_Wiki_Topo.wpt", &wpt(&["Wrong"]))]);
            fs::write(root.join("10-Tracks/Wiki_Topo_4ozi.wpt"), wpt(&["Tracks"])).unwrap();
            fs::write(root.join("user.wpt"), wpt(&["User"])).unwrap();
            let kit = read_kit_prefer_points(root).unwrap();
            assert!(load_for_kit(root, &kit).unwrap().is_empty());
        }
    }

    #[test]
    fn loads_prefixed_4ozi_file_and_strips_actual_nodes() {
        let dir = TempDir::new();
        let gpx = grid_gpx(dir.path(), "2026-11-24_Vyuny_500m.gpx");
        std::fs::write(dir.path().join("2026-11-24_Vyuny_Wiki_Satell_4ozi.WPT"),
            wpt(&["A3", "ab12", "AE30", "Дом", "A99"])).unwrap();
        let points = load_for_grid(&gpx).unwrap();
        assert_eq!(points.iter().map(|p| p.name.as_str()).collect::<Vec<_>>(), ["Дом", "A99"]);
        assert_eq!(points[0].lat, 55.123);
        assert_eq!(points[0].lon, 83.456);
    }

    #[test]
    fn falls_back_to_topo_and_ignores_other_kits() {
        let dir = TempDir::new();
        let gpx = grid_gpx(dir.path(), "2026-11-24_Vyuny_1km.gpx");
        std::fs::write(dir.path().join("2026-11-24_Other_Wiki_Satell_4ozi.wpt"), wpt(&["Чужой"])).unwrap();
        std::fs::write(dir.path().join("2026-11-24_Vyuny_Wiki_Topo_4ozi.wpt"), wpt(&["Узел"])).unwrap();
        assert_eq!(load_for_grid(&gpx).unwrap()[0].name, "Узел");
    }

    #[test]
    fn plain_wiki_file_without_4ozi_is_loaded_and_filtered() {
        let dir = TempDir::new();
        let gpx = grid_gpx(dir.path(), "2026-10-31_Nizhniy_Novgorod_250m.gpx");
        std::fs::write(dir.path().join("Wiki_Nizhniy-Novgorod.WpT"),
            wpt(&["a3", "AB12", "ae30", "Мост", "Лагерь"])).unwrap();
        let points = load_for_grid(&gpx).unwrap();
        assert_eq!(points.iter().map(|p| p.name.as_str()).collect::<Vec<_>>(), ["Мост", "Лагерь"]);
    }

    #[test]
    fn prefers_4ozi_to_plain_wpt_even_if_unprefixed() {
        let dir = TempDir::new();
        let gpx = grid_gpx(dir.path(), "2026-11-24_Vyuny_500m.gpx");
        std::fs::write(dir.path().join("Wiki_Topo_4ozi.wpt"), wpt(&["Приоритет"])).unwrap();
        std::fs::write(dir.path().join("2026-11-24_Vyuny_Wiki_Satell.wpt"), wpt(&["Обычный"])).unwrap();
        assert_eq!(load_for_grid(&gpx).unwrap()[0].name, "Приоритет");
    }

    #[test]
    fn only_nodes_are_not_an_error_and_allow_fallback() {
        let dir = TempDir::new();
        let gpx = grid_gpx(dir.path(), "2026-11-24_Vyuny_500m.gpx");
        std::fs::write(dir.path().join("2026-11-24_Vyuny_Wiki_Satell_4ozi.wpt"),
            wpt(&["A3", "ab12", "AE30"])).unwrap();
        std::fs::write(dir.path().join("Wiki_other.wpt"), wpt(&["Новая точка"])).unwrap();
        assert_eq!(load_for_grid(&gpx).unwrap()[0].name, "Новая точка");
        std::fs::remove_file(dir.path().join("Wiki_other.wpt")).unwrap();
        assert!(load_for_grid(&gpx).unwrap().is_empty());
    }

    #[test]
    fn absence_is_not_error_and_broken_primary_falls_back() {
        let dir = TempDir::new();
        let gpx = grid_gpx(dir.path(), "2026-11-24_Vyuny_500m.gpx");
        assert!(load_for_grid(&gpx).unwrap().is_empty());
        std::fs::write(dir.path().join("2026-11-24_Vyuny_Wiki_Satell_4ozi.wpt"), "bad").unwrap();
        std::fs::write(dir.path().join("2026-11-24_Vyuny_Wiki_Topo_4ozi.wpt"), wpt(&["Запасной"])).unwrap();
        assert_eq!(load_for_grid(&gpx).unwrap()[0].name, "Запасной");
    }

    #[test]
    fn recognizes_full_grid_filename_without_4ozi_and_filters_nodes() {
        // Real kit naming: size (`500m`) is part of the WPT prefix, not omitted.
        let dir = TempDir::new();
        let gpx = grid_gpx(dir.path(), "2026-07-27_Petropavlovka_500m.gpx");
        std::fs::write(dir.path().join("2026-07-27_Petropavlovka_500m_Wiki_Topo.wpt"),
            wpt(&["A3", "ab12", "AE30", "Петропавловка", "Пруд"])).unwrap();
        let points = load_for_grid(&gpx).unwrap();
        assert_eq!(points.iter().map(|p| p.name.as_str()).collect::<Vec<_>>(),
            ["Петропавловка", "Пруд"]);
    }

    #[test]
    fn full_grid_4ozi_is_preferred_to_plain_wpt_and_other_grid_sizes() {
        let dir = TempDir::new();
        let gpx = grid_gpx(dir.path(), "2026-07-27_Petropavlovka_500m.gpx");
        std::fs::write(dir.path().join("2026-07-27_Petropavlovka_500m_Wiki_Topo.wpt"),
            wpt(&["Обычный"])).unwrap();
        std::fs::write(dir.path().join("2026-07-27_Petropavlovka_1km_Wiki_Topo_4ozi.wpt"),
            wpt(&["Чужая сетка"])).unwrap();
        std::fs::write(dir.path().join("2026-07-27_Petropavlovka_500m_Wiki_Satell_4ozi.WPT"),
            wpt(&["Правильный"])).unwrap();
        assert_eq!(load_for_grid(&gpx).unwrap()[0].name, "Правильный");
    }

    #[test]
    fn locations_strip_only_names_in_the_loaded_grid() {
        let grid = grid::Grid {
            nodes: vec![
                grid::Node { name: "A10".into(), lat: 55.0, lon: 83.0 },
                grid::Node { name: "AB12".into(), lat: 55.0, lon: 83.1 },
                grid::Node { name: "C3".into(), lat: 55.1, lon: 83.0 },
            ],
        };
        let mut names = vec!["a10".to_string(), " AB12 ".into(), "C3".into(),
            "A11".into(), "0001".into(), "Лагерь".into()];
        let removed = strip_grid_nodes(&mut names, &grid, |name| name.as_str());
        assert_eq!(removed, 3);
        assert_eq!(names, ["A11", "0001", "Лагерь"]);
    }

    #[test]
    fn non_grid_shaped_names_are_not_removed_even_if_in_grid() {
        let grid = grid::Grid { nodes: vec![
            grid::Node { name: "0001".into(), lat: 55.0, lon: 83.0 },
        ] };
        let mut names = vec!["0001".to_string(), "A2".into()];
        assert_eq!(strip_grid_nodes(&mut names, &grid, |n| n.as_str()), 0);
        assert_eq!(names.len(), 2);
    }

    #[test]
    fn node_shape_supports_double_letter_and_future_longer_prefixes() {
        for name in ["A3", "AB12", "ae30", "AAA7"] {
            assert!(looks_like_grid_node(name), "{name}");
        }
        for name in ["Дерево", "A", "123", "A-3", "A3test"] {
            assert!(!looks_like_grid_node(name), "{name}");
        }
    }
}
