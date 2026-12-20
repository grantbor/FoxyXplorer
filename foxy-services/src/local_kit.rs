//! Read local OziExplorer map kits without writing to the kit directory.
//!
//! Keep the production directory search, layer ordering, OZF level selection
//! and GPX grid preparation. GUI adapters choose how to present diagnostics
//! and whether to perform optional actions such as copying the grid.

use foxy_core::{map::merc_of, session::GridData};
use std::{cell::RefCell, path::{Path, PathBuf}};

pub struct Layer {
    pub name: String,
    pub kit_name: String,
    pub ozf: RefCell<ozf::Ozf>,
    pub georef: ozmap::Georef,
    pub levels: Vec<(usize, f64, f64)>,
}

/// Diagnostics use data instead of translated UI strings.
#[derive(Debug)]
pub enum KitNote {
    Detail(String),
    UnsupportedProjection { stem: String, projection: String },
    EmptyRaster { stem: String, file: String },
    NoGrid { directories: Vec<PathBuf> },
}

#[derive(Debug)]
pub struct KitLoadError {
    pub map_dirs: Vec<PathBuf>,
    pub notes: Vec<KitNote>,
}

pub struct LocalKit {
    pub layers: Vec<Layer>,
    pub grid: Option<GridData>,
    pub grid_source: Option<PathBuf>,
    /// Relative GPX name inside 3-Points.zip, even without an extracted file.
    pub grid_member: Option<PathBuf>,
    pub notes: Vec<KitNote>,
}

/// Recognize ordinary map kits and mapless work kits with a 10-Tracks folder.
/// Do not treat an arbitrary geodata directory as a kit.
pub fn looks_like_map_kit(root: &Path) -> bool {
    if !root.is_dir() { return false; }
    let has_map = |dir: &Path| -> bool {
        std::fs::read_dir(dir).ok().is_some_and(|items| {
            items.flatten().any(|entry| entry.path().is_file()
                && entry.path().extension().and_then(|e| e.to_str())
                    .is_some_and(|e| e.eq_ignore_ascii_case("map")))
        })
    };
    // An empty field kit is a working directory with 10-Tracks but no maps.
    if root.join("10-Tracks").is_dir() { return true; }
    if has_map(root) || has_map(&root.join("Maps")) { return true; }
    std::fs::read_dir(root).ok().is_some_and(|items| {
        items.flatten().any(|entry| entry.path().is_dir()
            && has_map(&entry.path().join("Maps")))
    })
}

/// Open raster headers, georeferencing and the best named-waypoint GPX.
/// Does not copy the grid, load Wiki WPT, or modify any source file.
pub fn read_kit(root: &Path) -> Result<LocalKit, KitLoadError> {
    read_kit_impl(root, None, false)
}

/// Explicit opening of a freshly downloaded HTTPS kit. Its reference grid
/// comes from 3-Points.zip even in a minimal, raster-free download. Never
/// substitute an unrelated GPX from 10-Tracks or another archive.
#[cfg(feature = "kit-points")]
pub fn read_downloaded_kit(root: &Path) -> Result<LocalKit, KitLoadError> {
    read_points_kit(root, false)
}

/// Desktop manual reopening of a downloaded directory prefers the same
/// archive. Keep the legacy raster-kit fallback for older full kits, and
/// the entire legacy search for kits without the points archive. Never use
/// arbitrary work GPX as a fallback for a mapless kit with the archive.
#[cfg(feature = "kit-points")]
pub fn read_kit_prefer_points(root: &Path) -> Result<LocalKit, KitLoadError> {
    match std::fs::symlink_metadata(root.join("3-Points.zip")) {
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => read_kit(root),
        _ => read_points_kit(root, true),
    }
}

#[cfg(feature = "kit-points")]
fn read_points_kit(root: &Path, legacy_raster_fallback: bool) -> Result<LocalKit, KitLoadError> {
    match crate::kit_points::points_grid_members(root) {
        Ok(members) => read_kit_impl(root, Some(members), legacy_raster_fallback),
        Err(error) => {
            let mut kit = read_kit_impl(root, Some(Vec::new()), legacy_raster_fallback)?;
            kit.notes.push(KitNote::Detail(format!("3-Points.zip: {error}")));
            Ok(kit)
        }
    }
}

fn read_kit_impl(root: &Path, grid_members: Option<Vec<(PathBuf, Option<PathBuf>, Vec<u8>)>>,
    legacy_raster_fallback: bool) -> Result<LocalKit, KitLoadError> {
    let mut notes = Vec::new();

    let mut map_dirs: Vec<PathBuf> = Vec::new();
    let mut data_dirs: Vec<PathBuf> = Vec::new();

    if root.join("Maps").is_dir() {
        map_dirs.push(root.join("Maps"));
    }
    if root.join("Data").is_dir() {
        data_dirs.push(root.join("Data"));
    }

    if let Ok(entries) = std::fs::read_dir(root) {
        for e in entries.flatten() {
            let p = e.path();
            if !p.is_dir() { continue; }
            if p.join("Maps").is_dir() { map_dirs.push(p.join("Maps")); }
            if p.join("Data").is_dir() { data_dirs.push(p.join("Data")); }
        }
    }

    if map_dirs.is_empty() { map_dirs.push(root.to_path_buf()); }
    if data_dirs.is_empty() { data_dirs.push(root.to_path_buf()); }

    let mut maps: Vec<PathBuf> = Vec::new();
    for d in &map_dirs {
        if let Ok(entries) = std::fs::read_dir(d) {
            for e in entries.flatten() {
                let p = e.path();
                let ext = p.extension().and_then(|s| s.to_str()).map(|s| s.to_lowercase());
                if ext.as_deref() == Some("map") { maps.push(p); }
            }
        }
    }
    maps.sort();

    // A mapless kit is valid only when its 10-Tracks directory exists.
    // Do not silently accept a kit whose existing map files failed to load.
    let empty_kit = maps.is_empty() && root.join("10-Tracks").is_dir();
    if empty_kit { data_dirs.push(root.join("10-Tracks")); }

    let mut layers = Vec::new();
    let kit_name = root.file_name().map(|s| s.to_string_lossy().to_string()).unwrap_or_default();

    for p in &maps {
        let stem = p.file_stem().map(|s| s.to_string_lossy().to_string()).unwrap_or_default();

        let map = match ozmap::MapFile::open(p) {
            Ok(m) => m,
            Err(e) => { notes.push(KitNote::Detail(format!("{stem}: {e}"))); continue; }
        };
        if !map.projection.to_lowercase().contains("mercator") {
            notes.push(KitNote::UnsupportedProjection { stem, projection: map.projection });
            continue;
        }
        let georef = match map.georef() {
            Ok(g) => g,
            Err(e) => { notes.push(KitNote::Detail(format!("{stem}: {e}"))); continue; }
        };

        let parent = p.parent().unwrap_or(root);
        let raster = parent.join(&map.image_file);
        let ozf = match ozf::Ozf::open(&raster) {
            Ok(o) => o,
            Err(e) => { notes.push(KitNote::Detail(format!("{stem}: {} — {e}", map.image_file))); continue; }
        };
        if ozf.levels.is_empty() {
            notes.push(KitNote::EmptyRaster { stem, file: map.image_file });
            continue;
        }
        let bw = ozf.levels.iter().map(|l| l.width).max().unwrap_or(1) as f64;
        let bh = ozf.levels.iter().map(|l| l.height).max().unwrap_or(1) as f64;
        let mut levels: Vec<(usize, f64, f64)> = ozf
            .levels.iter().enumerate()
            .map(|(i, l)| (i, l.width as f64 / bw, l.height as f64 / bh))
            .collect();
        levels.sort_by(|a, b| b.1.total_cmp(&a.1));

        let mut short = stem.strip_suffix("_ozf").unwrap_or(&stem).to_string();

        if !kit_name.is_empty() && short.starts_with(&kit_name) {
            short = short[kit_name.len()..].trim_start_matches('_').to_string();
        } else if short.len() > 11 && short.chars().nth(4) == Some('-') && short.chars().nth(7) == Some('-') {
            short = short.chars().skip(11).collect::<String>();
            if let Some(idx) = short.find('_') { short = short[idx + 1..].to_string(); }
        }

        layers.push(Layer {
            name: short,
            kit_name: kit_name.clone(),
            ozf: RefCell::new(ozf),
            georef,
            levels,
        });
    }

    if layers.is_empty() && !empty_kit {
        return Err(KitLoadError { map_dirs, notes });
    }

    let read_legacy = || {
        let mut paths = Vec::new();
        for d in &data_dirs {
            if let Ok(entries) = std::fs::read_dir(d) {
                for e in entries.flatten() {
                    let p = e.path();
                    let ext = p.extension().and_then(|s| s.to_str()).map(|s| s.to_lowercase());
                    if ext.as_deref() == Some("gpx") { paths.push(p); }
                }
            }
        }
        paths.sort();
        select_grid(paths.into_iter().filter_map(|path| {
            std::fs::read(&path).ok().map(|bytes| (path, bytes))
        }))
    };
    let mut grid_member = None;
    let (best, best_source) = if let Some(members) = grid_members {
        let count = members.len();
        let (grid, source) = select_grid(members.into_iter()
            .map(|(member, path, bytes)| ((member, path), bytes)));
        notes.push(KitNote::Detail(format!("3-Points.zip: {count} GPX member(s); {} usable grid nodes",
            grid.as_ref().map_or(0, |(g, _)| g.nodes.len()))));
        if grid.is_none() && legacy_raster_fallback && !layers.is_empty() {
            notes.push(KitNote::Detail("No usable reference grid in 3-Points.zip; trying legacy raster-kit data".into()));
            read_legacy()
        } else {
            let (member, extracted) = source.unzip();
            grid_member = member;
            (grid, extracted.flatten())
        }
    } else {
        let result = read_legacy();
        if result.0.is_none() && !empty_kit { notes.push(KitNote::NoGrid { directories: data_dirs }); }
        result
    };

    Ok(LocalKit { layers, grid: best, grid_source: best_source, grid_member, notes })
}

fn select_grid<S>(candidates: impl Iterator<Item = (S, Vec<u8>)>) -> (Option<GridData>, Option<S>) {
    let mut best: Option<GridData> = None;
    let mut best_source = None;
    for (source, bytes) in candidates {
        let Ok(g) = grid::Grid::from_gpx(&geoio::text::decode(&bytes)) else { continue; };
        if best.as_ref().map_or(true, |(b, _)| g.nodes.len() > b.nodes.len()) {
            let mut lines: Vec<Vec<(f64, f64)>> = Vec::new();
            if let Ok(data) = geoio::gpx::read(&bytes) {
                for t in &data.tracks {
                    for seg in &t.segments {
                        lines.push(seg.iter().map(|pt| merc_of(pt.lon, pt.lat)).collect());
                    }
                }
            }
            // GPX grid-line segments are often straight in UTM, not Web
            // Mercator. Their named waypoint nodes specify the actual
            // crossings; make both drawn lines pass through these nodes.
            // This changes only cached drawing geometry, never the GPX.
            let grid_nodes: Vec<(f64, f64)> = g.nodes.iter()
                .map(|node| merc_of(node.lon, node.lat))
                .collect();
            crate::grid_geometry::align_grid_lines_to_nodes(&mut lines, &grid_nodes);
            best = Some((g, lines));
            best_source = Some(source);
        }
    }
    (best, best_source)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mapless_work_kit_is_read_only_and_selects_largest_grid() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path();
        let data = root.join("Data");
        let nested = root.join("Topo").join("Data");
        let tracks = root.join("10-Tracks");
        for dir in [&data, &nested, &tracks] {
            std::fs::create_dir_all(dir).unwrap();
        }
        let small = "<gpx><wpt lat=\"55\" lon=\"83\"><name>A1</name></wpt></gpx>";
        let large = "<gpx><wpt lat=\"55\" lon=\"83\"><name>A1</name></wpt>\
            <wpt lat=\"55\" lon=\"83.01\"><name>A2</name></wpt></gpx>";
        std::fs::write(data.join("small.gpx"), small).unwrap();
        let source = nested.join("large.GPX");
        std::fs::write(&source, large).unwrap();
        assert!(looks_like_map_kit(root));
        let kit = read_kit(root).unwrap();
        assert!(kit.layers.is_empty());
        assert_eq!(kit.grid.as_ref().unwrap().0.nodes.len(), 2);
        assert_eq!(kit.grid_source.as_ref(), Some(&source));
        assert!(kit.notes.is_empty());
        assert_eq!(std::fs::read_to_string(source).unwrap(), large);
        assert!(std::fs::read_dir(tracks).unwrap().next().is_none());
    }

    #[test]
    fn broken_map_does_not_turn_into_an_empty_work_kit() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path();
        std::fs::create_dir(root.join("10-Tracks")).unwrap();
        let maps = root.join("Satell").join("Maps");
        std::fs::create_dir_all(&maps).unwrap();
        std::fs::write(maps.join("broken.MAP"), "not a valid map").unwrap();
        let error = read_kit(root).err().expect("broken maps must fail");
        assert_eq!(error.map_dirs, vec![maps]);
        assert!(matches!(&error.notes[..], [KitNote::UnsupportedProjection { stem, .. }] if stem == "broken"));
    }

    // Small synthetic OZF2: two 1-tile levels, each using palette entry 1.
    // The compressed bytes below decode to 4096 bytes of value 1 (zlib).
    fn raster_fixture() -> Vec<u8> {
        const TILE_ZLIB: &[u8] = &[120,156,237,193,1,13,0,0,0,194,160,189,127,105,123,56,160,0,0,0,128,119,3,31,128,16,1];
        let mut bytes = vec![0u8; 0x40];
        bytes[..2].copy_from_slice(&0x7778u16.to_le_bytes());
        // Header nlev=0, plus the two mandatory levels.
        let mut levels = Vec::new();
        for size in [32u32, 64] {
            levels.push(bytes.len() as u32);
            bytes.extend_from_slice(&size.to_le_bytes());
            bytes.extend_from_slice(&size.to_le_bytes());
            bytes.extend_from_slice(&1u16.to_le_bytes());
            bytes.extend_from_slice(&1u16.to_le_bytes());
            let mut palette = [0u8; 1024];
            palette[4..8].copy_from_slice(&[30, 20, 10, 0]);
            bytes.extend_from_slice(&palette);
            let start = bytes.len() as u32 + 8;
            bytes.extend_from_slice(&start.to_le_bytes());
            bytes.extend_from_slice(&(start + TILE_ZLIB.len() as u32).to_le_bytes());
            bytes.extend_from_slice(TILE_ZLIB);
        }
        let table = bytes.len() as u32;
        for level in levels { bytes.extend_from_slice(&level.to_le_bytes()); }
        bytes.extend_from_slice(&table.to_le_bytes());
        bytes
    }

    #[test]
    fn calibrated_raster_opens_with_original_level_order_and_pixels() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().join("Sample");
        let maps = root.join("Topo").join("Maps");
        std::fs::create_dir_all(&maps).unwrap();
        let source = maps.join("test.ozf2");
        let raster = raster_fixture();
        std::fs::write(&source, &raster).unwrap();
        let calibration = "OziExplorer Map Data File Version 2.2\nSample\ntest.ozf2\n\
            Map Projection,Mercator\n\
            Point01,xy,0,0,in,deg,55,0,N,83,0,E\n\
            Point02,xy,64,0,in,deg,55,0,N,83,1,E\n\
            Point03,xy,0,64,in,deg,54,59,N,83,0,E\n";
        std::fs::write(maps.join("Sample_Topo_ozf.map"), calibration).unwrap();
        assert!(looks_like_map_kit(&root));
        let kit = read_kit(&root).unwrap();
        assert_eq!(kit.layers.len(), 1);
        let layer = &kit.layers[0];
        assert_eq!(layer.name, "Topo");
        assert_eq!(layer.kit_name, "Sample");
        assert_eq!(layer.levels, vec![(1, 1.0, 1.0), (0, 0.5, 0.5)]);
        let (x, y) = layer.georef.lonlat_to_pixel(83.0, 55.0);
        assert!(x.abs() < 1e-6 && y.abs() < 1e-6);
        let pixels = layer.ozf.borrow_mut().tile_rgba(1, 0, 0).unwrap();
        assert_eq!(pixels.len(), 64 * 64 * 4);
        assert!(pixels.chunks_exact(4).all(|p| p == [10, 20, 30, 255]));
        // Exercise the new GUI-independent OZF viewport and block decoder
        // against the same calibrated on-disk fixture, not just mock pixels.
        use crate::local_raster::{RasterInfo, decode_block};
        use foxy_core::map::xyz::Viewport;
        let info = RasterInfo::from_layer(layer).unwrap();
        let v = Viewport::new(640.0,480.0,1.25).unwrap();
        let camera = info.fit_camera(v).unwrap();
        let plan = info.plan(0,v,camera);
        assert_eq!(plan.level,Some(1));
        assert!(!plan.limited);
        assert_eq!(plan.placements.len(),1);
        let block = decode_block(layer,plan.placements[0].id).unwrap();
        assert_eq!((block.width,block.height,block.failed_tiles),(64,64,0));
        assert_eq!(block.rgba,pixels);
        assert!(matches!(&kit.notes[..], [KitNote::NoGrid { .. }]));
        assert!(!root.join("10-Tracks").exists());
        assert_eq!(std::fs::read(&source).unwrap(), raster);

        // Older manually opened raster kits may have no GPX in 3-Points.
        // Their legacy grid is still usable, but not for a fresh download's
        // strict FTP preflight (which never substitutes raster data).
        #[cfg(feature = "kit-points")]
        {
            use std::io::Write;
            let data = root.join("Topo/Data");
            std::fs::create_dir(&data).unwrap();
            std::fs::write(data.join("legacy.gpx"), br#"<gpx><wpt lat="55" lon="83"><name>A1</name></wpt></gpx>"#).unwrap();
            let archive = std::fs::File::create(root.join("3-Points.zip")).unwrap();
            let mut writer = zip::ZipWriter::new(archive);
            writer.start_file("points.wpt", zip::write::SimpleFileOptions::default()).unwrap();
            writer.write_all(b"not GPX").unwrap();
            writer.finish().unwrap();
            let manual = read_kit_prefer_points(&root).unwrap();
            assert_eq!(manual.grid.unwrap().0.nodes[0].name, "A1");
            assert!(read_downloaded_kit(&root).unwrap().grid.is_none());
        }
    }
}
