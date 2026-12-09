#![cfg_attr(target_os = "windows", windows_subsystem = "windows")]
mod app; 
mod foxydrop;
mod foxysync;
mod foxyupload;
mod canvas;
mod dem;
mod garmin_map;
mod garmin_search;
mod global_search;
mod garmin_hover;
mod garmin_raster;
mod garmin_text;
mod garmin_tiles;
mod circle;
mod area;
mod fullscreen_lists;
mod track_display;
mod kit_download;
mod domain;
mod io;
mod wpt_import;
mod geodata_import;
mod osm;
mod ozf_cache;
mod perf;
mod wiki;
mod wikimapia;
mod update_check;
mod session;
mod undo;
mod ui;
mod util;
mod widgets;
pub mod i18n;
pub mod config;

use std::cell::{Cell, RefCell};
use std::path::{Path, PathBuf};
use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use coord::{format_pair, CoordFormat};
use iced::mouse::ScrollDelta;
use iced::widget::canvas::{Cache, Canvas};
use iced::widget::image::Handle as ImageHandle;
use iced::widget::{column, container, mouse_area, row, stack, text, Space};
use iced::{Alignment, Color, Element, Length, Point, Size, Task};
use iced::keyboard::Modifiers;
use iced::Subscription;
use iced::window::settings::PlatformSpecific;
 

use util::geo::{merc_of, lonlat_of, affine};
use util::coords::today;
use widgets::palette::load_palette;
use util::icon::load_icon_from_svg;

pub(crate) const ICON_SVG: &[u8] = include_bytes!("../assets/icon.svg");

// Two-color SVG for the cursor: 4-unit white stroke under a 2-unit black
// stroke. The glyph geometry and its 24x24 viewBox do not change.
// Lucide-generated SVG icons contain path geometry inside a standard <svg> root.
fn outlined_tool_cursor_svg(source: &[u8]) -> Vec<u8> {
    let Ok(svg) = std::str::from_utf8(source) else {
        return source.to_vec();
    };
    let Some(start) = svg.find('>').map(|i| i + 1) else {
        return source.to_vec();
    };
    let Some(end) = svg.rfind("</svg>") else {
        return source.to_vec();
    };
    let shapes = &svg[start..end];
    format!(
        r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke-linecap="round" stroke-linejoin="round">
<g stroke="#FFFFFF" stroke-width="4">{shapes}</g>
<g stroke="#000000" stroke-width="2">{shapes}</g>
</svg>"##
    )
    .into_bytes()
}

const VIEW_W: f32 = 1100.0;
const VIEW_H: f32 = 720.0;
pub(crate) const DEFAULT_CENTER_LON: f64 = 82.945971;
pub(crate) const DEFAULT_CENTER_LAT: f64 = 55.016359;
pub(crate) const DEFAULT_SCALE: f64 = 20.0;

#[derive(Default)]
pub(crate) struct Selection {
    pub(crate) tracks: HashSet<u64>,
    pub(crate) waypoints: HashSet<u64>,
    pub(crate) points: HashSet<(u64, usize, usize)>,
}

#[derive(Debug, Clone)]
pub(crate) enum ContextMenuItem {
    Action(String, Message),
    Label(String),
    Separator,
}

#[derive(Debug, Clone)]
pub(crate) struct ContextMenuState {
    pub x: f32,
    pub y: f32,
    pub items: Vec<ContextMenuItem>,
}

impl ContextMenuState {
    fn is_coordinate_menu(&self) -> bool {
        self.items.iter().any(|item| matches!(item,
            ContextMenuItem::Action(_, Message::CopyFormattedCoordinates(_))))
    }

    fn width(&self) -> f32 {
        if self.is_coordinate_menu() { 320.0 } else { 220.0 }
    }
}

pub(crate) struct Layer {
    pub(crate) name: String,
    pub(crate) kit_name: String,
    pub(crate) ozf: RefCell<ozf::Ozf>,
    pub(crate) georef: ozmap::Georef,
    pub(crate) levels: Vec<(usize, f64, f64)>,
}

pub(crate) type GridData = (grid::Grid, Vec<Vec<(f64, f64)>>);

#[derive(Clone)]
pub(crate) struct UndoState {
    pub tracks: Vec<Arc<domain::Track>>,
    pub waypoints: Vec<Arc<domain::Waypoint>>,
    pub next_id: u64,
    pub label: String,
}

pub(crate) struct TrackRowData {
    pub pid: usize,
    pub sect: usize,
    pub pt_idx: usize,
    pub lat: f64,
    pub lon: f64,
    pub ele: Option<f64>,
    pub time: Option<f64>,
    pub dist_m: f64,
    pub kph: f64,
    pub speed_m_s: Option<f64>,
    pub hdop: Option<f64>,
}

// Fixed row geometry allows scroll_to to center a selected table row reliably.
pub(crate) const TRACK_LIST_ROW_HEIGHT: f32 = 28.0;
pub(crate) const TRACK_LIST_ROW_SPACING: f32 = 1.0;
pub(crate) const TRACK_LIST_VIEW_HEIGHT: f32 = 400.0;
pub(crate) const TRACK_LIST_SCROLL_ID: &str = "track-list-points";
const TRACK_LIST_OVERSCAN: usize = 8;

fn track_list_step() -> f32 {
    TRACK_LIST_ROW_HEIGHT + TRACK_LIST_ROW_SPACING
}

fn track_list_height(len: usize) -> f32 {
    if len == 0 { 0.0 } else { len as f32 * track_list_step() - TRACK_LIST_ROW_SPACING }
}

fn track_list_clamp_offset(len: usize, y: f32, viewport_height: f32) -> f32 {
    let max = (track_list_height(len) - viewport_height).max(0.0);
    if y.is_finite() { y.clamp(0.0, max) } else { 0.0 }
}

// Only the viewport and a small overscan buffer need real widgets.
// The two spacers replace the exact height of the omitted rows, including gaps.
fn track_list_visible_rows(len: usize, y: f32, viewport_height: f32) -> std::ops::Range<usize> {
    let y = track_list_clamp_offset(len, y, viewport_height);
    let step = track_list_step();
    let first = (y / step).floor() as usize;
    let end = ((y + viewport_height) / step).ceil() as usize;
    first.saturating_sub(TRACK_LIST_OVERSCAN).min(len)
        ..end.saturating_add(TRACK_LIST_OVERSCAN).min(len)
}

fn track_list_center_offset(len: usize, row: usize, viewport_height: f32) -> f32 {
    track_list_clamp_offset(len, row as f32 * track_list_step()
        + TRACK_LIST_ROW_HEIGHT / 2.0 - viewport_height / 2.0, viewport_height)
}

fn track_list_reveal_offset(len: usize, row: usize, y: f32, viewport_height: f32) -> f32 {
    let top = row as f32 * track_list_step();
    let bottom = top + TRACK_LIST_ROW_HEIGHT;
    let y = if top < y { top } else if bottom > y + viewport_height {
        bottom - viewport_height
    } else { y };
    track_list_clamp_offset(len, y, viewport_height)
}

// One prefix offset per segment plus a final sentinel. Empty segments are
// represented too, so one-based section numbers never shift.
fn track_list_row_index(offsets: &[usize], sect: usize, point: usize) -> Option<usize> {
    let seg = sect.checked_sub(1)?;
    let start = *offsets.get(seg)?;
    let end = *offsets.get(seg.checked_add(1)?)?;
    (point < end.saturating_sub(start)).then(|| start + point)
}

#[cfg(test)]
mod tracklist_virtual_tests {
    use super::*;

    #[test]
    fn virtual_rows_cover_viewport_without_changing_content_height() {
        for len in [0, 1, 13, 14, 15, 30_000, 100_000] {
            for height in [140.0, 400.0] {
                for fraction in [0.0, 0.0001, 0.25, 0.5, 0.9999, 1.0] {
                    let y = (track_list_height(len) - height).max(0.0) * fraction;
                    let range = track_list_visible_rows(len, y, height);
                    assert!(range.start <= range.end && range.end <= len);
                    assert!(range.len() <= 31);
                    let top = range.start as f32 * track_list_step();
                    let bottom = (len - range.end) as f32 * track_list_step();
                    assert_eq!(top + track_list_height(range.len()) + bottom, track_list_height(len));
                    if len > 0 {
                        assert!(top <= y);
                        assert!(top + track_list_height(range.len()) >= (y + height).min(track_list_height(len)));
                    }
                }
            }
        }
    }

    #[test]
    fn opening_and_keyboard_navigation_reveal_distant_rows() {
        let len = 30_000;
        let height = TRACK_LIST_VIEW_HEIGHT;
        for row in [0, 13, 14, 15_000, len - 1] {
            let y = track_list_center_offset(len, row, height);
            assert!(track_list_visible_rows(len, y, height).contains(&row));
            assert_eq!(track_list_reveal_offset(len, row, y, height), y);
            for previous in [0.0, track_list_height(len) - height] {
                let reveal = track_list_reveal_offset(len, row, previous, height);
                let top = row as f32 * track_list_step();
                assert!(top >= reveal && top + TRACK_LIST_ROW_HEIGHT <= reveal + height);
            }
        }
        assert_eq!(track_list_center_offset(len, 0, height), 0.0);
        assert_eq!(track_list_center_offset(len, len - 1, height), track_list_height(len) - height);
        assert_eq!(track_list_clamp_offset(1, 900_000.0, height), 0.0);
    }

    #[test]
    fn selected_link_count_matches_full_scan_after_toggles_and_bulk_selection() {
        let source = Arc::new(domain::Track {
            id: 1, name: "virtual-test".into(), color: [0, 0, 0], visible: true,
            segments: vec![domain::TrackSegment { points: (0..3).map(|i| domain::TrackPoint {
                lat: 55.0, lon: 37.0 + i as f64 * 0.0001, ele: None, time: None,
                hdop: None, speed_m_s: None,
            }).collect() }, domain::TrackSegment { points: Vec::new() },
                domain::TrackSegment { points: (0..2).map(|i| domain::TrackPoint {
                    lat: 55.0, lon: 38.0 + i as f64 * 0.0001, ele: None, time: None,
                    hdop: None, speed_m_s: None,
                }).collect() }].into(),
            source: domain::FileSource::New, props: domain::TrackProps::default(),
            area: None, needs_simplification: false, cached_points: 5, cached_distance_m: 0.0,
        });
        let rows = source.segments.iter().enumerate().flat_map(|(seg, segment)|
            segment.points.iter().enumerate().map(move |(point, p)| TrackRowData {
                pid: if seg == 0 { point + 1 } else { point + 4 },
                sect: seg + 1, pt_idx: point, lat: p.lat, lon: p.lon,
                ele: None, time: None, dist_m: 0.0, kph: 0.0, speed_m_s: None, hdop: None,
            })).collect();
        let mut state = TrackListState {
            track_id: 1, source_track: source, rows, segment_offsets: vec![0, 3, 3, 5],
            scroll_y: 0.0, viewport_height: TRACK_LIST_VIEW_HEIGHT,
            selected_points: HashSet::new(), selected_links: 0, selected_joins: 0, last_clicked: None,
        };
        for (point, selected, expected) in [
            ((1, 0), true, 0), ((1, 2), true, 0), ((3, 0), true, 0),
            ((1, 1), true, 2), ((3, 1), true, 3), ((3, 1), true, 3),
            ((1, 1), false, 1), ((1, 1), false, 1), ((2, 0), true, 1),
        ] {
            state.set_point_selected(point, selected);
            assert_eq!(state.selected_links, expected);
            state.refresh_selected_links();
            assert_eq!(state.selected_links, expected);
        }
        state.selected_points = state.rows.iter().map(|r| (r.sect, r.pt_idx)).collect();
        state.refresh_selected_links();
        assert_eq!(state.selected_links, 3);
        state.clear_selected_points();
        assert_eq!(state.selected_links, 0);
        assert!(state.selected_points.is_empty());
    }

    #[test]
    fn tracklist_join_count_matches_domain_after_toggles() {
        let source = Arc::new(domain::Track {
            id: 1, name: "join-test".into(), color: [0; 3], visible: true,
            segments: [2, 1, 2, 0, 1].into_iter().map(|n| domain::TrackSegment {
                points: (0..n).map(|i| domain::TrackPoint {
                    lat: 55.0, lon: 37.0 + i as f64 * 0.0001, ele: None,
                    time: None, hdop: None, speed_m_s: None,
                }).collect(),
            }).collect(), source: domain::FileSource::New,
            props: domain::TrackProps::default(), area: None,
            needs_simplification: false, cached_points: 6, cached_distance_m: 0.0,
        });
        let rows = source.segments.iter().enumerate().flat_map(|(seg, segment)|
            segment.points.iter().enumerate().map(move |(point, p)| TrackRowData {
                pid: 0, sect: seg + 1, pt_idx: point, lat: p.lat, lon: p.lon,
                ele: None, time: None, dist_m: 0.0, kph: 0.0, speed_m_s: None, hdop: None,
            })).collect();
        let mut state = TrackListState {
            track_id: 1, source_track: source, rows, segment_offsets: vec![0, 2, 3, 5, 5, 6],
            scroll_y: 0.0, viewport_height: TRACK_LIST_VIEW_HEIGHT,
            selected_points: HashSet::new(), selected_links: 0, selected_joins: 0, last_clicked: None,
        };
        for (point, selected, expected) in [
            ((1, 1), true, 0), ((2, 0), true, 1), ((3, 0), true, 2),
            ((3, 1), true, 2), ((5, 0), true, 2), ((2, 0), false, 0),
            ((2, 0), false, 0), ((2, 0), true, 2), ((2, 0), true, 2),
        ] {
            state.set_point_selected(point, selected);
            let domain_selection = state.selected_points.iter().map(|&(s, p)| (s - 1, p)).collect();
            assert_eq!(state.selected_joins, expected);
            assert_eq!(domain::selected_segment_joins(&state.source_track.segments, &domain_selection).len(), expected);
            state.refresh_selected_links();
            assert_eq!(state.selected_joins, expected);
        }
        state.clear_selected_points();
        assert_eq!(state.selected_joins, 0);
    }

    #[test]
    fn row_lookup_preserves_empty_segments_and_rejects_invalid_points() {
        let offsets = [0, 3, 3, 5];
        assert_eq!(track_list_row_index(&offsets, 1, 2), Some(2));
        assert_eq!(track_list_row_index(&offsets, 2, 0), None);
        assert_eq!(track_list_row_index(&offsets, 3, 0), Some(3));
        assert_eq!(track_list_row_index(&offsets, 3, 1), Some(4));
        for (sect, pt) in [(0, 0), (1, 3), (3, 2), (4, 0), (usize::MAX, usize::MAX)] {
            assert_eq!(track_list_row_index(&offsets, sect, pt), None);
        }
    }
}

// Fixed row sizes allow deterministic scrolling in both sidebar lists.
pub(crate) const SIDEBAR_ROW_HEIGHT: f32 = 32.0;
pub(crate) const SIDEBAR_ROW_SPACING: f32 = 2.0;
pub(crate) const TRACKS_SIDEBAR_SCROLL_ID: &str = "sidebar-tracks";
pub(crate) const WAYPOINTS_SIDEBAR_SCROLL_ID: &str = "sidebar-waypoints";

pub(crate) struct TrackListState {
    pub track_id: u64,
    // Keep the exact source revision alive while the row indices are in use.
    pub source_track: Arc<domain::Track>,
    pub rows: Vec<TrackRowData>,
    pub segment_offsets: Vec<usize>,
    pub scroll_y: f32,
    pub viewport_height: f32,
    pub selected_points: HashSet<(usize, usize)>, // (sect, pt_idx)
    pub selected_links: usize,
    pub selected_joins: usize,
    pub last_clicked: Option<(usize, usize)>,
}

impl TrackListState {
    fn row_index(&self, sect: usize, point: usize) -> Option<usize> {
        track_list_row_index(&self.segment_offsets, sect, point)
    }

    fn visible_rows(&self) -> std::ops::Range<usize> {
        track_list_visible_rows(self.rows.len(), self.scroll_y, self.viewport_height)
    }

    fn clear_selected_points(&mut self) {
        self.selected_points.clear();
        self.selected_links = 0;
        self.selected_joins = 0;
    }

    fn refresh_selected_links(&mut self) {
        self.selected_links = self.selected_points.iter().filter(|&&(sect, point)| {
            point.checked_add(1).is_some_and(|next| self.row_index(sect, next).is_some()
                && self.selected_points.contains(&(sect, next)))
        }).count();
        self.selected_joins = self.selected_points.iter().filter(|&&(sect, point)| {
            self.join_neighbors((sect, point)).1.is_some_and(|p| self.selected_points.contains(&p))
        }).count();
    }

    fn join_neighbors(&self, (sect, point): (usize, usize)) -> (Option<(usize, usize)>, Option<(usize, usize)>) {
        if self.row_index(sect, point).is_none() { return (None, None); }
        let left = if point == 0 && sect > 1 {
            let len = self.segment_offsets[sect - 1] - self.segment_offsets[sect - 2];
            len.checked_sub(1).map(|last| (sect - 1, last))
        } else { None };
        let right = if self.row_index(sect, point + 1).is_none()
            && self.row_index(sect + 1, 0).is_some() { Some((sect + 1, 0)) } else { None };
        (left, right)
    }

    // Count adjacent selected pairs incrementally so the Break button does
    // not have to scan the entire selection on every scroll or Ctrl-click.
    fn set_point_selected(&mut self, point: (usize, usize), selected: bool) {
        if self.row_index(point.0, point.1).is_none() { return; }
        let (sect, index) = point;
        let neighbors = [index.checked_sub(1), index.checked_add(1)].into_iter().flatten()
            .filter(|&next| self.row_index(sect, next).is_some()
                && self.selected_points.contains(&(sect, next))).count();
        let (left, right) = self.join_neighbors(point);
        let joins = [left, right].into_iter().flatten().filter(|p| self.selected_points.contains(p)).count();
        if selected {
            if self.selected_points.insert(point) { self.selected_links += neighbors; self.selected_joins += joins; }
        } else if self.selected_points.remove(&point) {
            self.selected_links -= neighbors;
            self.selected_joins -= joins;
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum SettingsTab {
    General,
    Maps,
    Transfer,
}

pub(crate) struct SettingsDraft {
    pub tab: SettingsTab,
    pub garmin_path: String,
    pub coord_input: String,      // единое поле ввода координат
    pub parsed_lat: Option<f64>,  // результат разбора текущего ввода
    pub parsed_lon: Option<f64>,
    pub lang: String,
    pub simplify_tolerance: f64,
    pub grid_color: [u8; 3],
    pub grid_color_manual: bool,
    pub drop_folder: String,
    pub ftp_enabled: bool,
    pub ui_theme: iced::Theme,
    pub original_grid_color: [u8; 3],
    pub original_grid_color_manual: bool,
    pub original_ui_theme: iced::Theme,
    pub ftp_host: String,
    pub ftp_port: String,
    pub ftp_username: String,
    pub ftp_password: String,
    pub wikimapia_key: String,
    pub wikimapia_use_app_key: bool,
}

/// Recognize ordinary map kits and mapless work kits with a 10-Tracks folder.
/// Do not treat an arbitrary geodata directory as a kit.
pub(crate) fn looks_like_map_kit(root: &Path) -> bool {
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

/// Initial directory for the FoxyDrop folder picker when no folder is set.
/// Do not write this suggestion into settings until the user picks a folder.
pub(crate) fn suggested_foxydrop_dir(kit: Option<&Path>) -> Option<PathBuf> {
    let tracks = kit?.join("10-Tracks");
    tracks.is_dir().then_some(tracks)
}

pub(crate) fn load_kit(root: &Path) -> Result<(Vec<Layer>, Option<GridData>, Vec<wiki::WikiPoint>, Vec<String>), String> {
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
            Err(e) => { notes.push(format!("{stem}: {e}")); continue; }
        };
        if !map.projection.to_lowercase().contains("mercator") {
            notes.push(crate::tf!("msg_0397", stem = stem, projection = map.projection));
            continue;
        }
        let georef = match map.georef() {
            Ok(g) => g,
            Err(e) => { notes.push(format!("{stem}: {e}")); continue; }
        };

        let parent = p.parent().unwrap_or(root);
        let raster = parent.join(&map.image_file);
        let ozf = match ozf::Ozf::open(&raster) {
            Ok(o) => o,
            Err(e) => { notes.push(format!("{stem}: {} — {e}", map.image_file)); continue; }
        };
        if ozf.levels.is_empty() {
            notes.push(crate::tf!("msg_0398", stem = stem, file = map.image_file));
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
        return Err(format!(
            "{} (.map + .ozf2).\n{} {}.\n{}",
            t!("msg_0222"), t!("msg_0223"), map_dirs.iter().map(|p| p.display().to_string()).collect::<Vec<_>>().join(", "),
            notes.join("; ")
        ));
    }

    let mut gpxs: Vec<PathBuf> = Vec::new();
    for d in &data_dirs {
        if let Ok(entries) = std::fs::read_dir(d) {
            for e in entries.flatten() {
                let p = e.path();
                let ext = p.extension().and_then(|s| s.to_str()).map(|s| s.to_lowercase());
                if ext.as_deref() == Some("gpx") { gpxs.push(p); }
            }
        }
    }

    let mut best: Option<GridData> = None;
    let mut best_source: Option<PathBuf> = None;
    for p in &gpxs {
        let Ok(bytes) = std::fs::read(p) else { continue };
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
            util::grid_geometry::align_grid_lines_to_nodes(&mut lines, &grid_nodes);
            best = Some((g, lines));
            best_source = Some(p.clone());
        }
    }
    if best.is_none() && !empty_kit {
        notes.push(crate::tf!("msg_0399", directories = data_dirs.iter().map(|p| p.display().to_string()).collect::<Vec<_>>().join(", ")));
    }

    let mut wiki_points = Vec::new();
    if let Some(source) = best_source {
        match wiki::load_for_grid(&source) {
            Ok(points) => wiki_points = points,
            Err(e) => notes.push(format!("Wiki-WPT: {e}")),
        }
        if let Err(e) = copy_kit_grid_if_missing(root, &source) {
            // Copying is secondary: failure must not prevent the kit from opening.
            notes.push(format!("{}: {e}", t!("msg_0251")));
        }
    }
    Ok((layers, best, wiki_points, notes))
}

// Keep the original grid GPX alongside the kit tracks, without overwriting
// a grid (possibly with a different filename) already stored there.
fn copy_kit_grid_if_missing(root: &Path, source: &Path) -> Result<(), String> {
    let tracks_dir = root.join("10-Tracks");

    if tracks_dir.is_dir() {
        let entries = std::fs::read_dir(&tracks_dir)
            .map_err(|e| format!("{}: {e}", tracks_dir.display()))?;
        for entry in entries {
            let path = entry.map_err(|e| e.to_string())?.path();
            if !path.is_file()
                || !path.extension().and_then(|ext| ext.to_str())
                    .is_some_and(|ext| ext.eq_ignore_ascii_case("gpx"))
            {
                continue;
            }
            let bytes = std::fs::read(&path)
                .map_err(|e| format!("{}: {e}", path.display()))?;
            if grid::Grid::from_gpx(&geoio::text::decode(&bytes)).is_ok() {
                return Ok(());
            }
        }
    }

    std::fs::create_dir_all(&tracks_dir)
        .map_err(|e| format!("{}: {e}", tracks_dir.display()))?;
    let name = source.file_name().ok_or_else(|| t!("msg_0252").to_string())?;
    let destination = tracks_dir.join(name);
    let mut input = std::fs::File::open(source)
        .map_err(|e| format!("{}: {e}", source.display()))?;
    // create_new ensures an existing file is never replaced, even if it
    // appears between our directory scan and the copy.
    let mut output = match std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&destination)
    {
        Ok(file) => file,
        Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => return Ok(()),
        Err(e) => return Err(format!("{}: {e}", destination.display())),
    };
    if let Err(e) = std::io::copy(&mut input, &mut output) {
        drop(output);
        let _ = std::fs::remove_file(&destination);
        return Err(format!("{}: {e}", destination.display()));
    }
    Ok(())
}

#[derive(Debug, Clone)]
pub(crate) enum Message {
    PerfTick, PerfCopy, PerfReset,
    // OS file / directory drop and sidebar reordering.
    ExternalPathDropped(PathBuf),
    SidebarDragStart(SidebarKind, u64),
    SidebarDragHover(SidebarKind, u64),
    SidebarDragLeave(SidebarKind, u64),
    SidebarDragFinish,
    SidebarDragCancel,
    SidebarScrolled { kind: SidebarKind, floating: bool, y: f32 },
    Layer(usize), ToggleGrid, ToggleUtmGrid, ToggleLabels, ToggleWiki, ToggleAreaLabels, ToggleDem, CycleTrackDisplay,
    DemTick, DemRendered(u64, Result<Option<Arc<dem::Rendered>>, String>),
    ToggleWikimapia, WikimapiaTick, WikimapiaPage(u64, Result<wikimapia::Page, &'static str>),
    SettingsWikimapiaKeyChanged(String), SettingsWikimapiaUseAppKeyChanged(bool),
    OpenWikimapiaInfo(u64, String), CloseWikimapiaInfo,
    WikimapiaDetails(u64, Result<wikimapia::Details, &'static str>),
    Moved(Point), MapCursorExited, MapGestureReleased, Scrolled(ScrollDelta), Fit,
    UndoEdit, RedoEdit, SelectAllMapObjects, ClearMapSelection, DeleteSelectedMapObjects,
    PickKit, KitPicked(Option<PathBuf>),
    GarminSelect, GarminTick,
    GarminOpened(u64, Result<garmin_map::Map, String>),
    GarminIndexFinished(u64, Result<std::sync::Arc<garmin_search::Ready>, String>),
    GlobalSearchFocus(bool), GlobalSearchChanged(String), GlobalSearchDismiss, GlobalSearchTick,
    GlobalSearchFinished(u64, Result<Arc<global_search::Results>, String>),
    GlobalSearchExpand(u64, usize), GlobalSearchSelect(u64, usize, Option<usize>), GlobalSearchFit(u64, usize),
    GlobalSearchMarkerExpired(std::time::Instant),
    GarminRendered(u64, Result<Option<garmin_map::Rendered>, String>),
    GarminAllocated(u64, Result<iced::widget::image::Allocation, String>),
    OpenKitDownload, CloseKitDownload, KitDownloadInput(String), KitDownloadStart,
    KitDownloadChecked(Result<kit_download::Plan, kit_download::Error>),
    KitDownloadFolderPicked(kit_download::Plan, Option<PathBuf>),
    KitDownloadFinished(Result<kit_download::Outcome, kit_download::Error>),
    KitDownloadCheckFtp(bool), KitDownloadAcceptFtp, KitDownloadCopyFtpLog,
    KitDownloadFtpFinished(Result<Vec<PathBuf>, String>),
    KitDownloadProgressTick,
    OsmTileLoaded(BasemapSource, osm::TileId, u64, Result<osm::DecodedTile, String>),
    OsmRetryTick,
    PickTrack, TracksPicked(Option<Vec<PathBuf>>),
    ImportProgressTick, CancelGeodataImport,
    GeodataImportShowProgress(geodata_import::Job),
    GeodataImportFinished(geodata_import::Job, Result<Option<Arc<geodata_import::Parsed>>, String>, std::time::Duration),
    ResolveWptImport(wpt_import::Resolution), CancelWptImport,
    ToggleTrackVisible(u64, bool), SelectTrack(u64), ToggleAllTracksVisible, DeleteSelectedTracks,
    SaveTracksPlt, SaveTracksPltPicked(Option<PathBuf>),
    SaveTracksGpx, SaveTracksGpxPicked(Option<PathBuf>),
    SaveTracksMs, SaveTracksMsPicked(Option<PathBuf>),
    SaveTracksKml, SaveTracksKmlPicked(Option<PathBuf>),
    SaveTracksFit, SaveTracksFitPicked(Option<PathBuf>),
    ToggleWaypointVisible(u64, bool), SelectWaypoint(u64),
    SaveWaypointsWptNew, SaveWaypointsWptNewPicked(Option<PathBuf>),
    SaveWaypointsWptAppend, SaveWaypointsWptAppendPicked(Option<PathBuf>),
    ToggleAllWaypointsVisible, DeleteSelectedWaypoints,
    ModifiersChanged(Modifiers), SearchTracksChanged(String), SearchWaypointsChanged(String),
    WindowCloseRequested, DismissSessionAlert, ExitWithoutAutosave,
    OpenTrackProps(u64), CloseTrackProps, SaveTrackProps, SaveTrackPropsPicked(Option<PathBuf>),
    DraftDescChanged(String), DraftColorChanged([u8; 3]), DraftWidthChanged(String),
    DraftStyleChanged(domain::LineStyle), DraftTypeChanged(domain::PolyType),
    DraftFillColorChanged([u8; 3]), DraftFillTypeChanged(domain::FillType),
    DraftCallsignChanged(String), DraftNum1Changed(String), DraftNum2Changed(String), DraftSuffixChanged(String),
    DraftDateYesterday, DraftDateToday, DraftDateChanged(String),
    ApplyTrackProps, ToggleColorPicker(ColorPickerKind),
    WindowResized(Size), WindowMoved(Point), DividerPressed, DividerReleased, CursorMoved(Point),
    FullscreenHeaderPressed(SidebarKind), FullscreenPointerReleased, FullscreenGestureCancel,
    OpenWaypointProps(u64), CloseWaypointProps, ApplyWaypointProps,
    DraftWpNameChanged(String), DraftWpDescChanged(String), DraftWpEleChanged(String),
    DraftWpTextColorChanged([u8; 3]), DraftWpBgColorChanged([u8; 3]), DraftWpCoordsChanged(String),
    DraftWpCategoryChanged(String), DraftWpAzimuthChanged(String),
    ToggleTrackSaveMenu, ToggleWpSaveMenu, RefreshSystemTheme, SimplifyTracks, SplitTrackBySegments, MergeTracks,
    EditTrack(u64), EditArea(u64), ConvertAreaToTrack(u64),
    OpenTrackList(u64),
    CloseTrackList,
    TrackListScrolled { track_id: u64, y: f32, height: f32 },
    TrackListScrollTo { track_id: u64, y: f32 },
    SelectTrackPoint(usize, usize), // (sect, pt_idx)
    DeleteSelectedTrackPoints { leave_gap: bool }, // false: stitch, true: split around deleted points
    BreakSelectedTrackPointLinks,
    JoinSelectedTrackPointLinks,
    CenterOnTrackPoint(usize, usize),
    CenterOnSelectedTrackPoints,
    SplitTrackAtPoint(usize, usize),
    StitchSegments,
    SelectPointsOutsideGrid,
    ModalDragStart, TrackListUp, TrackListDown, FitTrackToScreen,CenterOnWaypoint(u64),
    ClearWaypointCrosshair,
    SelectTool(Tool),
    MapPressed(Point), MapReleased(Point),
    MapMiddlePressed(Point), MapMiddleReleased,
    DeleteSelectedPoints { leave_gap: bool }, // Shift+Delete leaves gaps
    JoinSelectedPointLinks, // Alt+Backspace
    BreakSelectedPointLinks, // Alt+Delete: retain both ends
    InspectTrack(u64),
    InspectionClose,
    InspectionFocus(usize),
    InspectionFocusJump(usize),
    InspectionFocusQuality(usize),
    InspectionMovementChanged(domain::recovery::MovementMode),
    InspectionToggle(usize, bool),
    InspectionToggleReview(usize, bool),
    InspectionSelectAll(bool),
    InspectionSelectAllReviews(bool),
    InspectionToggleSecond(usize, bool),
    InspectionToggleSecondReview(usize, bool),
    InspectionFocusSecond(usize, bool), // false: proposal, true: manual review
    InspectionScanAgain,
    InspectionToggleExtra(usize, usize, bool, bool), // pass, item, is_review, checked
    InspectionFocusExtra(usize, usize, bool), // pass, item, is_review
    InspectionPreview,
    InspectionCreateCopy,
    StatusNoticeTick,
    KeyPressed(iced::keyboard::Key, Modifiers),
    KeyReleased(iced::keyboard::Key),
    FreehandReleased, CircleDragReleased,
    MeasureWaypoints,
    CloseWaypointMeasure,
    SaveSessionAs,
    SaveSessionAsPicked(Option<PathBuf>),
    LoadSessionPrompt,
    LoadSessionNoPrompt,
    LoadSessionPicked(Option<PathBuf>),
    SaveAndLoadSession, 
    SaveAndLoadSessionSaved(Option<PathBuf>),
    ConfirmClearAll,
    ExecuteClearAll,
    CancelClearAll,
    // Контекстное меню
    GlobalCursorMoved(Point),
    ShowContextMenu(Point, Vec<ContextMenuItem>),
    ContextMenuClose,
    ContextMenuSelect(usize),

    // Действия из контекстного меню
    DeleteWaypointById(u64),
    DeleteTrackById(u64),
    CopyTrackById(u64),
    FitTrackById(u64),
    AddWaypointAt(f64, f64),  // lon, lat
    AddNamedWaypoint(String, f64, f64), // name, lon, lat: copy of grid/Wiki point
    CopyCoordinates(f64, f64),  // lat, lon
    CopyFormattedCoordinates(String),
    SplitTrackAt(u64, usize, usize), // track_id, seg_idx, pt_idx
    OpenWaypointProjection(u64),
    CloseWaypointProjection,
    ProjectAzimuthChanged(String),
    ProjectDistanceChanged(String),
    ExecuteProjection,
    ToggleTheme,
    AutoSaveTick,
    AutoSaveFinished(u64, Option<(std::time::Duration, Result<(), String>)>),
    OpenAbout,
    CloseAbout,
    OpenDataLicenses,
    CloseDataLicenses,
    CheckForUpdates,
    UpdateCheckFinished(Result<Option<String>, ()>),
    OpenUrl(String),
    OpenSettings,
    SettingsTabChanged(SettingsTab),
    CloseSettings,
    ApplySettings,
    SettingsCoordChanged(String),
    SettingsLangChanged(String),
    SettingsToleranceChanged(f64),
    SettingsGridColorChanged([u8; 3]),
    SettingsGridColorManualChanged(bool),
    SettingsThemeChanged(iced::Theme),
    SettingsGarminPathChanged(String),
    SettingsChooseGarmin,
    SettingsGarminPicked(Option<PathBuf>),
    SettingsChooseDropFolder,
    SettingsDropFolderPicked(Option<PathBuf>),
    OpenFoxyDrop,
    CloseFoxyDrop,
    FoxyDropStart,
    FoxyDropStop,
    FoxyDropIpSelected(std::net::Ipv4Addr),
    FoxyDropStarted(Result<std::net::SocketAddr, String>),
    FoxyDropStopped,
    FoxyDropHeartbeat,
    FoxyDropCopyUrl,
    OpenFoxySync,
    CloseFoxySync,
    FoxySyncRoleSelected(foxysync::Role),
    FoxySyncPeerIpChanged(String),
    FoxySyncLocalIpSelected(std::net::Ipv4Addr),
    FoxySyncCopyIp(std::net::Ipv4Addr),
    FoxySyncStart,
    FoxySyncStop,
    FoxySyncConfirmPair,
    FoxySyncResetArm,
    FoxySyncResetConfirm,
    FoxySyncWorkerEnded(u64),
    FoxySyncScanTick,
    FoxySyncScanned(u64, Result<foxysync::auto_import::Inventory, String>),
    FoxySyncFileParsed(u64, foxysync::FileStamp, Option<PathBuf>, Result<Option<io::LoadedContent>, String>),
    FtpTracks, FtpWaypointNew, FtpNewDialog, FtpAppendDialog,
    FtpNewPicked(Option<PathBuf>), FtpAppendPicked(Option<PathBuf>),
    FtpFolderChanged(String), FtpStart, FtpProgressTick, FtpCancel, FtpCopyLog, FtpClose,
    SettingsFtpHostChanged(String), SettingsFtpPortChanged(String),
    SettingsFtpUserChanged(String), SettingsFtpPasswordChanged(String),
    SettingsFtpEnabledChanged(bool),
    None,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum SidebarKind { Tracks, Waypoints }

#[derive(Debug, Clone, Copy)]
pub(crate) struct SidebarDrag {
    pub(crate) kind: SidebarKind,
    pub(crate) source_id: u64,
    pub(crate) hovered_id: Option<u64>,
    pub(crate) start: Point,
    pub(crate) moved: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Tool {
    Pan,
    SelectObjects,
    SelectPoints,
    DrawTrack,
    Circle,
    Freehand,
    AddWaypoint,
    Polygon,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum BasemapSource {
    Osm,
    Sentinel2,
    Esri,
    OpenTopoMap,
}

impl BasemapSource {
    // Preserve existing numeric layer IDs; menu ordering is independent.
    pub(crate) const MENU: [Self; 4] = [Self::Osm, Self::OpenTopoMap, Self::Sentinel2, Self::Esri];

    pub(crate) const fn index(self) -> usize {
        match self { Self::Osm => 0, Self::Sentinel2 => 1, Self::Esri => 2, Self::OpenTopoMap => 3 }
    }

    pub(crate) fn from_index(index: usize) -> Option<Self> {
        Self::MENU.into_iter().find(|source| source.index() == index)
    }

    pub(crate) const fn menu_name(self) -> &'static str {
        match self {
            Self::Osm => "Openstreetmap (HOT)",
            Self::OpenTopoMap => "OpenTopoMap.cz",
            Self::Sentinel2 => "Sentinel-2 cloudless",
            Self::Esri => "ESRI World Imagery",
        }
    }

    pub(crate) const fn zoom_bounds(self) -> (u8, u8) {
        match self {
            Self::Osm | Self::Esri => (0, 19),
            Self::Sentinel2 => (0, 14),
            Self::OpenTopoMap => (1, 18),
        }
    }

    pub(crate) const fn request_limit(self) -> usize {
        match self { Self::OpenTopoMap => 2, _ => osm::MAX_IN_FLIGHT }
    }

    fn tile_url(self, id: osm::TileId) -> String {
        let (z, x, y) = id;
        match self {
            Self::Osm => format!("https://tile-a.openstreetmap.fr/hot/{z}/{x}/{y}.png"),
            Self::OpenTopoMap => {
                // Leaflet's default a/b/c sharding; a single shared request budget.
                let subdomain = ['a', 'b', 'c'][((u64::from(x) + u64::from(y)) % 3) as usize];
                format!("https://tile-{subdomain}.opentopomap.cz/{z}/{x}/{y}.png")
            }
            Self::Sentinel2 => format!("https://tiles.maps.eox.at/wmts/1.0.0/s2cloudless-2024_3857/default/g/{z}/{y}/{x}.jpg"),
            Self::Esri => format!("https://server.arcgisonline.com/ArcGIS/rest/services/World_Imagery/MapServer/tile/{z}/{y}/{x}.jpg"),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum AppTheme {
    Light,
    Dark,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ColorPickerKind {
    LineColor,
    FillColor,
    WpBgColor,
    GridColor,
}

#[derive(Debug, Clone)]
pub(crate) enum FtpKind {
    Tracks,
    WaypointsNew(PathBuf),
    WaypointsAppend(PathBuf),
}

pub(crate) struct DrawingTrack {
    pub points: Vec<(f64, f64)>, // (lon, lat)
    pub target_track_id: Option<u64>,
    pub color: [u8; 3],
}

// A newly created waypoint is only committed when its properties are accepted.
pub(crate) fn waypoints_before_creation(waypoints: &[Arc<domain::Waypoint>], id: u64)
    -> Option<Vec<Arc<domain::Waypoint>>>
{
    let index = waypoints.iter().position(|w| w.id == id
        && matches!(&w.source, domain::FileSource::New))?;
    let mut before = waypoints.to_vec();
    before.remove(index);
    Some(before)
}

// Property previews are displayed on the map, but are not committed edits.
// Save the original object without rolling back other concurrent changes.
fn committed_tracks(tracks: &[Arc<domain::Track>], modal: Option<&Modal>,
    backup: Option<&domain::Track>) -> Vec<Arc<domain::Track>>
{
    let mut saved = tracks.to_vec();
    if let (Some(Modal::TrackProps { track_id, .. }), Some(backup)) = (modal, backup) {
        if *track_id == backup.id {
            if let Some(track) = saved.iter_mut().find(|t| t.id == *track_id
                && !matches!(&t.source, domain::FileSource::Synced { .. })) {
                *track = Arc::new(backup.clone());
            }
        }
    }
    saved
}

fn committed_waypoints(waypoints: &[Arc<domain::Waypoint>], modal: Option<&Modal>,
    backup: Option<&domain::Waypoint>) -> Vec<Arc<domain::Waypoint>>
{
    if let Some(Modal::WaypointProps { waypoint_id, is_new, .. }) = modal {
        if *is_new {
            if let Some(before) = waypoints_before_creation(waypoints, *waypoint_id) {
                return before;
            }
        } else if let Some(backup) = backup.filter(|b| b.id == *waypoint_id) {
            let mut saved = waypoints.to_vec();
            if let Some(wp) = saved.iter_mut().find(|w| w.id == *waypoint_id
                && !matches!(&w.source, domain::FileSource::Synced { .. })) {
                *wp = Arc::new(backup.clone());
            }
            return saved;
        }
    }
    waypoints.to_vec()
}

pub(crate) fn build_session(app: &App) -> session::Session {
    // The display format is always decimal, including for saved sessions.
    let format_str = "Decimal".to_string();


    
    session::Session {
        version: session::SESSION_VERSION,
        last_kit: app.last_kit.clone(),
        last_session_file: app.last_session_file.clone(),
        last_open_dir: app.last_open_dir.clone(),
        last_save_dir: app.last_save_dir.clone(),
        ftp_remote_folder: app.ftp_remote_folder.clone(),
        foxydrop_folder: app.drop_service.directory().to_string_lossy().into_owned(),
        view: session::SessionView {
            cx: app.cx,
            cy: app.cy,
            scale: app.scale,
            // Garmin is a global basemap; use the existing online fallback slot.
            active: if app.garmin.active { app.layers.len() } else { app.active },
            show_grid: app.show_grid,
            show_utm_grid: app.show_utm_grid,
            show_labels: app.show_labels,
            show_wiki: app.show_wiki,
            show_area_labels: app.show_area_labels,
            show_dem: app.dem.enabled,
            format_str,
            window_size: Some((app.window_size.width, app.window_size.height)),
            window_pos: Some((app.window_pos.x, app.window_pos.y)),
        },
       theme: Some(match app.current_theme {
            AppTheme::Light => "light".to_string(),
            AppTheme::Dark  => "dark".to_string(),
        }),
        tracks: committed_tracks(&app.tracks, app.modal.as_ref(), app.track_backup.as_ref()),
        waypoints: committed_waypoints(&app.waypoints, app.modal.as_ref(), app.waypoint_backup.as_ref()),
        next_id: app.next_id,
        sync_dismissed: app.sync_dismissed.clone(),
        sync_track_slots: app.sync_track_slots.clone(),
        sync_waypoint_slots: app.sync_waypoint_slots.clone(),
        kit_overlays: Some(session::KitOverlays::capture(app.grid.as_ref(), &app.lines, &app.wiki_points)),
    }
}

pub(crate) fn try_save_session(app: &mut App) -> Result<(), String> {
    let started = app.perf.as_ref().map(|_| std::time::Instant::now());
    let sess = build_session(app);
    let result = app.autosave.run(app.autosave.begin(), sess, true)
        .map(|(_, result)| result)
        .unwrap_or_else(|| Err("autosave superseded".into()));
    if let (Some(perf), Some(started)) = (&app.perf, started) {
        perf.session_save.record(started.elapsed());
    }
    app.autosave_error = result.as_ref().err().map(|error| crate::tf!("autosave_write_error", error = error));
    result
}

pub(crate) fn save_session(app: &mut App) {
    let _ = try_save_session(app);
}

pub(crate) enum SessionAlert {
    Startup(String),
    Exit(String),
}

/// Transient review state: never serialized. All selections are suggestions,
/// not proof of valid or invalid GPS fixes.
/// Later approved passes are indexed within their own snapshot of the preview.
/// No iteration removes points without an explicit operator checkbox.
pub(crate) struct InspectionExtraPass {
    pub(crate) source_segments: Vec<domain::TrackSegment>,
    pub(crate) report: domain::recovery::Report,
    pub(crate) selected: HashSet<usize>,
    pub(crate) selected_reviews: HashSet<usize>,
    pub(crate) focused: Option<(bool, usize)>,
}

pub(crate) struct TrackInspection {
    pub(crate) track_id: u64,
    pub(crate) report: domain::recovery::Report,
    pub(crate) movement_mode: domain::recovery::MovementMode,
    pub(crate) focused_jump: Option<usize>,
    pub(crate) focused_quality: Option<usize>,
    pub(crate) selected: HashSet<usize>,
    pub(crate) selected_reviews: HashSet<usize>,
    pub(crate) focused: Option<usize>,
    /// Preview after the explicitly approved first-pass cuts. Indexes in
    /// `second_report` always refer to THESE segments, never the source track.
    pub(crate) first_pass_segments: Option<Vec<domain::TrackSegment>>,
    pub(crate) second_report: Option<domain::recovery::Report>,
    pub(crate) second_selected: HashSet<usize>,
    pub(crate) second_selected_reviews: HashSet<usize>,
    pub(crate) second_focused: Option<(bool, usize)>,
    pub(crate) extra_passes: Vec<InspectionExtraPass>,
    /// Final preview after all operator-approved passes; no source mutation.
    pub(crate) preview_segments: Option<Vec<domain::TrackSegment>>,
    /// Residual counts AFTER all approved cuts (suggestions, reviews).
    pub(crate) preview_residual: Option<(usize, usize)>,
}

pub(crate) struct App {
    pub(crate) layers: Vec<Layer>,
    pub(crate) garmin: garmin_map::State,
    pub(crate) global_search: global_search::State,
    pub(crate) active: usize,
    pub(crate) grid: Option<grid::Grid>,
    pub(crate) lines: Vec<Vec<(f64, f64)>>,
    pub(crate) show_grid: bool,
    pub(crate) show_utm_grid: bool,
    pub(crate) wiki_points: Vec<wiki::WikiPoint>,
    // Portable overlays are retained on kit changes unless replaced by compatible data.
    pub(crate) retain_session_overlays: bool,
    pub(crate) show_wiki: bool,
    pub(crate) show_area_labels: bool,
    pub(crate) dem: dem::State,
    pub(crate) wikimapia: wikimapia::State,
    pub(crate) grid_color: [u8; 3],
    pub(crate) grid_color_manual: bool,
    pub(crate) drop_service: Arc<foxydrop::DropService>,
    pub(crate) drop_phase: foxydrop::Phase,
    pub(crate) drop_address: Option<std::net::SocketAddr>,
    pub(crate) drop_ips: Vec<std::net::Ipv4Addr>,
    pub(crate) drop_selected_ip: Option<std::net::Ipv4Addr>,
    pub(crate) drop_error: Option<String>,
    pub(crate) drop_restart_after_stop: bool,
    pub(crate) sync_role: foxysync::Role,
    // Sticky for this process only, once the coordinator server has started.
    pub(crate) sync_coordinator_lock: bool,
    pub(crate) sync_selected_ip: Option<std::net::Ipv4Addr>,
    pub(crate) sync_local_ips: Vec<std::net::Ipv4Addr>,
    pub(crate) sync_phase: foxysync::Phase,
    pub(crate) sync_service: Option<Arc<foxysync::network::Service>>,
    pub(crate) sync_reset_armed: bool,
    pub(crate) sync_peer_ip: String,
    pub(crate) sync_kit: Option<PathBuf>,
    pub(crate) sync_error: Option<String>,
    pub(crate) sync_generation: u64,
    pub(crate) sync_import_jobs: foxysync::auto_import::ImportJobs,
    pub(crate) sync_track_count: usize,
    pub(crate) sync_exchange_count: Option<usize>,
    pub(crate) sync_received_seq: u64,
    /// Metadata revisions already imported into the live map.
    pub(crate) sync_imported: HashMap<PathBuf, foxysync::FileStamp>,
    /// A receipt may become visible after the file's metadata was scanned.
    pub(crate) sync_owners: HashMap<PathBuf, Option<PathBuf>>,
    pub(crate) sync_dismissed: foxysync::dismissed::Dismissed,
    pub(crate) sync_track_slots: HashMap<u64, usize>,
    pub(crate) sync_waypoint_slots: HashMap<u64, usize>,
    pub(crate) show_labels: bool,
    pub(crate) compact_view: bool,
    pub(crate) fullscreen_lists: fullscreen_lists::FullscreenLists,
    pub(crate) declination: f64,
    pub(crate) last_declination_calc: Option<std::time::Instant>,
    pub(crate) format: CoordFormat,
    pub(crate) cx: f64,
    pub(crate) cy: f64,
    pub(crate) scale: f64,
    pub(crate) canvas_cache: Cache,
    pub(crate) grid_cache: Cache,
    pub(crate) wiki_cache: Cache,
    pub(crate) osm_canvas_cache: Cache,
    pub(crate) tracks_cache: canvas::tracks::TrackRenderCache,
    pub(crate) track_display_mode: track_display::Mode,
    pub(crate) tile_handles: RefCell<ozf_cache::TileCache<ImageHandle>>,
    pub(crate) dragging: bool,
    pub(crate) middle_panning: bool,
    pub(crate) cursor: Option<Point>,
    pub(crate) map_cursor_inside: bool,
    pub(crate) status: String,
    pub(crate) cursor_status: String,
    pub(crate) status_notice: Option<(String, std::time::Instant)>,
    pub(crate) last_geom_ms: Cell<f64>,
    pub(crate) perf: Option<perf::Perf>,
    pub(crate) autosave: session::Autosave,
    pub(crate) autosave_error: Option<String>,
    pub(crate) session_alert: Option<SessionAlert>,
    pub(crate) last_bounds: Cell<Size>,
    pub(crate) osm_cache: osm::OsmCache,
    pub(crate) osm_client: reqwest::Client,
    pub(crate) osm_z: u8,
    pub(crate) next_id: u64,
    pub(crate) selection: Selection,
    pub(crate) modifiers: Modifiers,
    pub(crate) last_track_clicked: Option<u64>,
    pub(crate) last_waypoint_clicked: Option<u64>,
    pub(crate) sidebar_drag: Option<SidebarDrag>,
    pub(crate) sidebar_tracks_y: f32,
    pub(crate) sidebar_waypoints_y: f32,
    pub(crate) search_tracks: String,
    pub(crate) search_waypoints: String,
    pub(crate) ftp_enabled: bool,
    pub(crate) ftp_remote_folder: String,
    pub(crate) ftp_job: Option<foxyupload::Job>,
    pub(crate) last_kit: Option<PathBuf>, 
    pub(crate) last_session_file: Option<PathBuf>,
    pub(crate) last_open_dir: Option<PathBuf>,
    pub(crate) last_save_dir: Option<PathBuf>,
    pub(crate) palette: Vec<[u8; 3]>,
    pub(crate) modal: Option<Modal>,
    pub(crate) update_check: update_check::Status,
    pub(crate) track_inspection: Option<TrackInspection>,
    /// Expert recovery panel is enabled only for the current --cleanup launch.
    pub(crate) cleanup_diagnostics: bool,
    pub(crate) track_backup: Option<domain::Track>, 
    pub(crate) last_track_click: Option<(u64, std::time::Instant)>,
    pub(crate) show_color_picker: Option<ColorPickerKind>,
    pub(crate) window_size: Size,
    pub(crate) window_pos: Point,
    pub(crate) right_panel_width: f32,
    pub(crate) resizing_panel: bool,
    pub(crate) waypoint_backup: Option<domain::Waypoint>,
    pub(crate) last_waypoint_click: Option<(u64, std::time::Instant)>,
    // Transient scroll targets from Select Objects on the map; not saved to the session.
    pub(crate) pending_track_scroll: Option<u64>,
    pub(crate) pending_waypoint_scroll: Option<u64>,
    pub(crate) show_track_save_menu: bool,
    pub(crate) show_wp_save_menu: bool,
    pub(crate) show_wp_ftp_menu: bool,
    pub(crate) theme: iced::Theme,
    pub(crate) current_theme: AppTheme,
    pub(crate) ui_theme: iced::Theme,

    pub(crate) simplify_tolerance: f64,     // Значение по умолчанию 2.0. В будущем будет меняться через настройки.
    pub(crate) tracks: Vec<Arc<domain::Track>>,
    pub(crate) waypoints: Vec<Arc<domain::Waypoint>>,
    pub(crate) undo_stack: Vec<undo::HistoryEntry>,
    pub(crate) redo_stack: Vec<undo::HistoryEntry>,
    pub(crate) undo_storage: undo::UndoStorage,
    pub(crate) undo_dirty: bool,
    pub(crate) modal_drag_offset: Point,
    pub(crate) modal_dragging: bool,
    pub(crate) modal_drag_start_cursor: Option<Point>,
    pub(crate) modal_drag_start_offset: Point,
    pub(crate) waypoint_crosshair: Option<(f64, f64)>,
    pub(crate) active_tool: Tool,
    pub(crate) space_pan_active: bool,
    pub(crate) moving_points: bool, 
    pub(crate) move_start_cursor: Option<Point>,
    pub(crate) point_press_start: Option<Point>,
    pub(crate) point_pressed_key: Option<(u64, usize, usize)>,
    pub(crate) point_is_dragging: bool,
    pub(crate) rubber_band_start: Option<Point>,
    pub(crate) rubber_band_end: Option<Point>,
    pub(crate) rubber_band_subtract: bool,
    pub(crate) last_point_clicked: Option<(u64, usize, usize)>,
    pub(crate) drawing_track: Option<DrawingTrack>,
    pub(crate) circle_draft: Option<circle::CircleDraft>,
    pub(crate) area_edit: Option<area::AreaEdit>,
    pub(crate) freehand_is_drawing: bool,
    pub(crate) ruler_points: Vec<(f64, f64)>, // (lon, lat)
    pub(crate) context_menu: Option<ContextMenuState>,
    pub(crate) global_cursor: Point,
    pub(crate) search_focused: bool,
    pub(crate) tile_fail_count: std::collections::HashMap<osm::TileId, osm::TileRetry>,
}

pub(crate) enum Modal {
    TrackProps { track_id: u64, draft: domain::TrackProps },
    WaypointProps { waypoint_id: u64, draft: domain::Waypoint, coord_input: String, is_new: bool },
    WaypointMeasure {
        from_name: String,
        from_lat: f64,
        from_lon: f64,
        to_name: String,
        to_lat: f64,
        to_lon: f64,
        dist_m: f64,
        mag_az: f64,
    },
    TrackList(TrackListState),
    ConfirmClearAll,
    ConfirmLoadSession,
    GeodataImport { job: geodata_import::Job, ftp_result: Option<Box<Modal>> },
    WptImportConflicts { batch: wpt_import::Batch, conflicts: wpt_import::Conflicts,
        ftp_result: Option<Box<Modal>> },
    WaypointProjection {
        from_id: u64,
        azimuth_input: String,
        distance_input: String,
    },
    About,
    DataLicenses,
    WikimapiaInfo { id: u64, name: String, ticket: u64, status: wikimapia::DetailStatus },
    //Settings,
    Settings { draft: SettingsDraft },
    FoxyDrop,
    FoxySync,
    KitDownload { input: String, stage: kit_download::Stage, error: Option<String>,
        progress: kit_download::Progress, ftp_progress: kit_download::Progress,
        ftp_profile: Option<foxyupload::Profile>, check_ftp: bool, ftp_offer: Option<kit_download::FtpOffer>,
        ftp_read_job: Option<foxyupload::Job> },
    FtpConfirm { kind: FtpKind, folder: String, has_grid: bool },
    FtpProgress,
    FtpResult(foxyupload::Report, foxyupload::Snapshot),
}

// A tinted modal backdrop must also capture pointer events: a plain
// container is transparent to hit-testing and lets map tools click through.
fn modal_backdrop<'a>() -> Element<'a, Message> {
    modal_backdrop_with_alpha(0.15)
}

// A fast import stays modal for input safety without tinting the window.
fn modal_backdrop_with_alpha<'a>(alpha: f32) -> Element<'a, Message> {
    mouse_area(
        container(Space::new())
            .width(Length::Fill)
            .height(Length::Fill)
            .style(move |_| container::Style {
                background: Some(Color::from_rgba(0.0, 0.0, 0.0, alpha).into()),
                ..Default::default()
            }),
    )
    .on_press(Message::None)
    .on_right_press(Message::None)
    .on_middle_press(Message::None)
    .on_scroll(|_| Message::None)
    .into()
}

fn modal_drag_padding(offset: Point) -> iced::Padding {
    let mut pad = iced::Padding::new(0.0);
    if offset.y > 0.0 { pad = pad.top(offset.y * 2.0); } else { pad = pad.bottom(-offset.y * 2.0); }
    if offset.x > 0.0 { pad = pad.left(offset.x * 2.0); } else { pad = pad.right(-offset.x * 2.0); }
    pad
}




/// One entry per theme family in Settings.
pub(crate) const THEME_FAMILY_LABELS: &[&str] = &[
    "Default", "Solarized", "Gruvbox",
    "Catppuccin Frappé", "Catppuccin Macchiato", "Catppuccin Mocha",
    "Tokyo Night", "Tokyo Night Storm", "Kanagawa", "Kanagawa Dragon",
    "Dracula", "Nord", "Moonfly", "Nightfly", "Oxocarbon", "Ferra",
];

/// Map old saved theme variants to their single dropdown family.
pub(crate) fn theme_family_name(theme: &iced::Theme) -> &'static str {
    use iced::Theme;
    match theme {
        Theme::Light | Theme::Dark => "Default",
        Theme::SolarizedLight | Theme::SolarizedDark => "Solarized",
        Theme::GruvboxLight | Theme::GruvboxDark => "Gruvbox",
        Theme::CatppuccinLatte | Theme::CatppuccinMocha => "Catppuccin Mocha",
        Theme::CatppuccinFrappe => "Catppuccin Frappé",
        Theme::CatppuccinMacchiato => "Catppuccin Macchiato",
        Theme::TokyoNightLight | Theme::TokyoNight => "Tokyo Night",
        Theme::TokyoNightStorm => "Tokyo Night Storm",
        Theme::KanagawaLotus | Theme::KanagawaWave => "Kanagawa",
        Theme::KanagawaDragon => "Kanagawa Dragon",
        Theme::Dracula => "Dracula",
        Theme::Nord => "Nord",
        Theme::Moonfly => "Moonfly",
        Theme::Nightfly => "Nightfly",
        Theme::Oxocarbon => "Oxocarbon",
        Theme::Ferra => "Ferra",
        Theme::Custom(_) => "Default",
    }
}

/// Dark representatives are converted to Light by the existing theme_for().
pub(crate) fn theme_from_family(family: &str) -> iced::Theme {
    use iced::Theme;
    match family {
        "Default" => Theme::Dark,
        "Solarized" => Theme::SolarizedDark,
        "Gruvbox" => Theme::GruvboxDark,
        "Catppuccin Frappé" => Theme::CatppuccinFrappe,
        "Catppuccin Macchiato" => Theme::CatppuccinMacchiato,
        "Catppuccin Mocha" => Theme::CatppuccinMocha,
        "Tokyo Night" => Theme::TokyoNight,
        "Tokyo Night Storm" => Theme::TokyoNightStorm,
        "Kanagawa" => Theme::KanagawaWave,
        "Kanagawa Dragon" => Theme::KanagawaDragon,
        "Dracula" => Theme::Dracula,
        "Nord" => Theme::Nord,
        "Moonfly" => Theme::Moonfly,
        "Nightfly" => Theme::Nightfly,
        "Oxocarbon" => Theme::Oxocarbon,
        "Ferra" => Theme::Ferra,
        _ => Theme::CatppuccinFrappe,
    }
}

/// Iced's built-in themes (excluding Custom). Stored in config.json by display name.
pub(crate) fn ui_theme_from_name(name: &str) -> iced::Theme {
    iced::Theme::ALL.iter()
        .find(|theme| theme.to_string() == name)
        .cloned()
        .unwrap_or(iced::Theme::CatppuccinFrappe)
}

/// Returns a single iced theme for the chosen family and Light/Dark mode.
/// Families without a second variant fall back to iced::Theme::Light in light mode.
pub(crate) fn theme_for(selected: &iced::Theme, mode: AppTheme) -> iced::Theme {
    use iced::Theme;
    match (selected, mode) {
        (Theme::Light | Theme::Dark, AppTheme::Light) => Theme::Light,
        (Theme::Light | Theme::Dark, AppTheme::Dark) => Theme::Dark,
        (Theme::SolarizedLight | Theme::SolarizedDark, AppTheme::Light) => Theme::SolarizedLight,
        (Theme::SolarizedLight | Theme::SolarizedDark, AppTheme::Dark) => Theme::SolarizedDark,
        (Theme::GruvboxLight | Theme::GruvboxDark, AppTheme::Light) => Theme::GruvboxLight,
        (Theme::GruvboxLight | Theme::GruvboxDark, AppTheme::Dark) => Theme::GruvboxDark,
        (Theme::CatppuccinLatte, AppTheme::Light) => Theme::CatppuccinLatte,
        (Theme::CatppuccinLatte, AppTheme::Dark) => Theme::CatppuccinMocha,
        (Theme::CatppuccinFrappe, AppTheme::Light) => Theme::CatppuccinLatte,
        (Theme::CatppuccinFrappe, AppTheme::Dark) => Theme::CatppuccinFrappe,
        (Theme::CatppuccinMacchiato, AppTheme::Light) => Theme::CatppuccinLatte,
        (Theme::CatppuccinMacchiato, AppTheme::Dark) => Theme::CatppuccinMacchiato,
        (Theme::CatppuccinMocha, AppTheme::Light) => Theme::CatppuccinLatte,
        (Theme::CatppuccinMocha, AppTheme::Dark) => Theme::CatppuccinMocha,
        (Theme::TokyoNightLight | Theme::TokyoNight, AppTheme::Light) => Theme::TokyoNightLight,
        (Theme::TokyoNightLight | Theme::TokyoNight, AppTheme::Dark) => Theme::TokyoNight,
        (Theme::TokyoNightStorm, AppTheme::Light) => Theme::TokyoNightLight,
        (Theme::TokyoNightStorm, AppTheme::Dark) => Theme::TokyoNightStorm,
        (Theme::KanagawaWave | Theme::KanagawaLotus, AppTheme::Light) => Theme::KanagawaLotus,
        (Theme::KanagawaWave | Theme::KanagawaLotus, AppTheme::Dark) => Theme::KanagawaWave,
        (Theme::KanagawaDragon, AppTheme::Light) => Theme::KanagawaLotus,
        (Theme::KanagawaDragon, AppTheme::Dark) => Theme::KanagawaDragon,
        (Theme::Custom(_), AppTheme::Light) => Theme::Light,
        (Theme::Custom(_), AppTheme::Dark) => Theme::Dark,
        (_, AppTheme::Light) => Theme::Light,
        (theme, AppTheme::Dark) => theme.clone(),
    }
}


impl App {
    pub(crate) fn online_basemap(&self) -> Option<BasemapSource> {
        if self.garmin.active { return None; }
        self.active.checked_sub(self.layers.len()).and_then(BasemapSource::from_index)
    }

    pub(crate) fn effective_grid_color(&self) -> [u8; 3] {
        canvas::grid::effective_grid_color(
            self.grid_color_manual, self.grid_color, self.online_basemap(),
            if self.garmin.active { None } else { self.layers.get(self.active).map(|layer| layer.name.as_str()) },
        )
    }

    pub(crate) fn osm_active(&self) -> bool {
        self.online_basemap().is_some()
    }
    
    fn new(initial_theme_kind: AppTheme, first_session_read: Option<std::time::Duration>, restored: Option<session::Session>) -> (App, Task<Message>) {
        let args: Vec<String> = std::env::args().collect();
        // --- Читаем пользовательский конфиг ---
        let cfg = crate::config::load();
        let ui_theme = ui_theme_from_name(&cfg.ui_theme);
        let theme = theme_for(&ui_theme, initial_theme_kind);
        // Применяем язык сразу, до создания App
        crate::i18n::set_lang(&cfg.lang);
        let force_osm = args.iter().any(|a| a == "--osm");
        // One-click cleanup is the default; --cleanup restores the complete
        // diagnostic panel for field tests without persisting any preference.
        let cleanup_diagnostics = cleanup_diagnostics_requested(&args);
        let perf = perf::requested(&args).then(perf::Perf::default);
        if let (Some(perf), Some(elapsed)) = (&perf, first_session_read) {
            perf.session_read.record(elapsed);
        }
        let dir_arg = args.iter().skip(1).find(|a| !a.starts_with("--")).cloned();

        let cache_cfg = osm::OsmCacheConfig {
            max_age_days: std::env::var("FOXY_CACHE_MAX_AGE_DAYS").ok().and_then(|s| s.parse().ok()).unwrap_or(90),
            max_total_size: std::env::var("FOXY_CACHE_MAX_SIZE_MB").ok().and_then(|s| s.parse::<u64>().ok()).map(|mb| mb * 1024 * 1024).unwrap_or(2 * 1024 * 1024 * 1024),
            cleanup_interval_secs: std::env::var("FOXY_CACHE_CLEANUP_HOURS").ok().and_then(|s| s.parse::<u64>().ok()).map(|h| h * 3600).unwrap_or(24 * 3600),
        };

        if !force_osm {
            if let Some(session) = restored {
                let mut app = App {
                    layers: Vec::new(), garmin: garmin_map::State::default(), global_search: global_search::State::default(), active: 0, grid: None, lines: Vec::new(), wiki_points: Vec::new(), retain_session_overlays: false, show_wiki: true, show_area_labels: true, dem: dem::State::default(), wikimapia: wikimapia::State::default(),
                    show_grid: true, show_utm_grid: false, grid_color: cfg.grid_color, grid_color_manual: cfg.grid_color_manual, show_labels: true, declination: 0.0, format: CoordFormat::Decimal,
                    drop_service: Arc::new(foxydrop::DropService::new(PathBuf::from(if session.foxydrop_folder.is_empty() { &cfg.drop_folder } else { &session.foxydrop_folder }))),
                    drop_phase: foxydrop::Phase::Stopped,
                    drop_address: None,
                    drop_ips: foxydrop::local_ipv4_addresses(),
                    drop_selected_ip: None,
                    drop_error: None,
                    drop_restart_after_stop: false,
                    sync_role: foxysync::Role::from_config(&cfg.foxysync_role),
                    sync_coordinator_lock: false,
                    sync_selected_ip: None,
                    sync_local_ips: Vec::new(),
                    sync_phase: foxysync::Phase::Off,
                    sync_service: None,
                    sync_reset_armed: false,
                    sync_peer_ip: cfg.foxysync_peer_ip.clone(),
                    sync_kit: None,
                    sync_error: None,
                    sync_generation: 0,
                    sync_import_jobs: foxysync::auto_import::ImportJobs::default(),
                    sync_track_count: 0,
                    sync_exchange_count: Some(0),
                    sync_received_seq: 0,
                    sync_imported: HashMap::new(),
                    sync_owners: HashMap::new(),
                    sync_dismissed: session.sync_dismissed.clone(),
                    sync_track_slots: session.sync_track_slots.clone(),
                    sync_waypoint_slots: session.sync_waypoint_slots.clone(),
                    cx: 0.0, cy: 0.0, scale: 1.0,
                    canvas_cache: Cache::default(), grid_cache: Cache::default(), wiki_cache: Cache::default(), osm_canvas_cache: Cache::default(),
                    tracks_cache: canvas::tracks::TrackRenderCache::default(), track_display_mode: track_display::Mode::default(),
                    tile_handles: RefCell::new(ozf_cache::TileCache::new()), dragging: false, middle_panning: false, cursor: None, map_cursor_inside: false,
                    status: String::new(), cursor_status: String::new(), status_notice: None, last_geom_ms: Cell::new(0.0), perf, autosave: session::Autosave::default(), autosave_error: None, session_alert: None, last_bounds: Cell::new(Size::new(VIEW_W, VIEW_H)),
                    osm_cache: osm::OsmCache::new(&cache_cfg), osm_client: osm::client(), osm_z: 0,
                    tracks: session.tracks,
                    waypoints: session.waypoints,
                    next_id: session.next_id, selection: Selection::default(),
                    ftp_enabled: cfg.ftp_enabled, ftp_job: None, ftp_remote_folder: session.ftp_remote_folder.clone(), last_kit: session.last_kit.clone(), last_session_file: session.last_session_file.clone(), modifiers: iced::keyboard::Modifiers::default(),
                    last_track_clicked: None, last_waypoint_clicked: None,
                    sidebar_drag: None, sidebar_tracks_y: 0.0, sidebar_waypoints_y: 0.0, search_tracks: String::new(), search_waypoints: String::new(), search_focused: false,
                    palette: load_palette(), modal: None, update_check: update_check::Status::NotChecked, track_inspection: None, cleanup_diagnostics, track_backup: None, last_track_click: None,
                    show_color_picker: None,
                    window_size: session.view.window_size.map(|(w, h)| Size::new(w, h)).unwrap_or(Size::new(1130.0, 880.0)),
                    window_pos: session.view.window_pos.map(|(x, y)| Point::new(x, y)).unwrap_or(Point::new(100.0, 100.0)),
                    right_panel_width: 400.0, resizing_panel: false, waypoint_backup: None, last_waypoint_click: None,
                    pending_track_scroll: None, pending_waypoint_scroll: None,
                    show_track_save_menu: false, show_wp_save_menu: false, show_wp_ftp_menu: false,
                    theme, simplify_tolerance: cfg.simplify_tolerance, undo_stack: Vec::new(), redo_stack: Vec::new(), undo_storage: undo::UndoStorage::default(), undo_dirty: false,
                    modal_drag_offset: Point::new(0.0, 0.0), modal_dragging: false, modal_drag_start_cursor: None,
                    modal_drag_start_offset: Point::new(0.0, 0.0), waypoint_crosshair: None, active_tool: Tool::Pan, space_pan_active: false, 
                    moving_points: false, move_start_cursor: None,  point_press_start: None, 
                    point_pressed_key: None, point_is_dragging: false, rubber_band_start: None, 
                    rubber_band_end: None, rubber_band_subtract: false, last_point_clicked: None, drawing_track: None, circle_draft: None, area_edit: None, freehand_is_drawing: false, ruler_points: Vec::new(), context_menu: None, global_cursor: Point::ORIGIN, tile_fail_count: HashMap::new(), last_declination_calc: None,
                    current_theme: initial_theme_kind, ui_theme: ui_theme.clone(), compact_view: false, fullscreen_lists: fullscreen_lists::FullscreenLists::default(), last_open_dir: None, last_save_dir: None,
                
                };

                for t in &mut app.tracks { 
                    domain::recompute_track_stats(Arc::make_mut(t)); 
                }

                if let Some(kit_path) = &app.last_kit { app.apply_kit(load_kit(kit_path)); }
                app.restore_kit_overlays(session.kit_overlays);

                app.cx = session.view.cx; app.cy = session.view.cy; app.scale = session.view.scale;
                // При восстановлении сессии любой онлайн-источник сводится к OSM.
                // Локальные карты (active < layers.len()) сохраняются как были.
                app.active = session.view.active.min(app.layers.len());
                app.osm_cache.set_source(crate::BasemapSource::Osm);
                app.show_grid = session.view.show_grid; app.show_utm_grid = session.view.show_utm_grid; app.show_labels = session.view.show_labels; app.show_wiki = session.view.show_wiki; app.show_area_labels = session.view.show_area_labels;
                app.dem.set_enabled(session.view.show_dem);
                let initial_dem_view = app.current_dem_view();
                app.dem.sync(initial_dem_view);
                // Accept old sessions, but do not restore their former display format.
                app.format = CoordFormat::Decimal;
                if let Some(t) = &session.theme {
                    app.current_theme = match t.as_str() {
                        "light" => AppTheme::Light,
                        _       => AppTheme::Dark,
                    };
                    app.theme = theme_for(&app.ui_theme, app.current_theme);
                }
                app.status = format!("{} ({} {} {} {})", t!("msg_0224"), t!("msg_0225"), app.tracks.len(), t!("msg_0226"), app.waypoints.len());
                if !cfg.garmin_path.is_empty() {
                    let select = app.osm_active();
                    app.garmin.request_open(PathBuf::from(&cfg.garmin_path), select);
                }
                let task = app.request_osm_tiles();
                app.maybe_update_declination(true);
                return (app, task);
            }
        }

        let mut app = App {
            layers: Vec::new(), garmin: garmin_map::State::default(), global_search: global_search::State::default(), active: 0, grid: None, lines: Vec::new(), wiki_points: Vec::new(), retain_session_overlays: false, show_wiki: true, show_area_labels: true, dem: dem::State::default(), wikimapia: wikimapia::State::default(),
            show_grid: true, show_utm_grid: false, grid_color: cfg.grid_color, grid_color_manual: cfg.grid_color_manual, show_labels: true, declination: 0.0, format: CoordFormat::Decimal,
            drop_service: Arc::new(foxydrop::DropService::new(PathBuf::from(&cfg.drop_folder))),
            drop_phase: foxydrop::Phase::Stopped,
            drop_address: None,
            drop_ips: foxydrop::local_ipv4_addresses(),
            drop_selected_ip: None,
            drop_error: None,
            drop_restart_after_stop: false,
            sync_role: foxysync::Role::from_config(&cfg.foxysync_role),
            sync_coordinator_lock: false,
            sync_selected_ip: None,
                    sync_local_ips: Vec::new(),
            sync_phase: foxysync::Phase::Off,
            sync_service: None,
            sync_reset_armed: false,
            sync_peer_ip: cfg.foxysync_peer_ip.clone(),
            sync_kit: None,
            sync_error: None,
            sync_generation: 0,
            sync_import_jobs: foxysync::auto_import::ImportJobs::default(),
            sync_track_count: 0,
            sync_exchange_count: Some(0),
                    sync_received_seq: 0,
                    sync_imported: HashMap::new(),
                    sync_owners: HashMap::new(),
                    sync_dismissed: foxysync::dismissed::Dismissed::default(),
                    sync_track_slots: HashMap::new(),
                    sync_waypoint_slots: HashMap::new(),
            cx: 0.0, cy: 0.0, scale: 1.0,
            canvas_cache: Cache::default(), grid_cache: Cache::default(), wiki_cache: Cache::default(), osm_canvas_cache: Cache::default(), tracks_cache: canvas::tracks::TrackRenderCache::default(), track_display_mode: track_display::Mode::default(),
            tile_handles: RefCell::new(ozf_cache::TileCache::new()), dragging: false, middle_panning: false, cursor: None, map_cursor_inside: false,
            status: String::new(), cursor_status: String::new(), status_notice: None, last_geom_ms: Cell::new(0.0), perf, autosave: session::Autosave::default(), autosave_error: None, session_alert: None, last_bounds: Cell::new(Size::new(VIEW_W, VIEW_H)),
            osm_cache: osm::OsmCache::new(&cache_cfg), osm_client: osm::client(), osm_z: 0,
            tracks: Vec::new(), waypoints: Vec::new(), next_id: 0,
            selection: Selection::default(),
            ftp_enabled: cfg.ftp_enabled, ftp_job: None, ftp_remote_folder: String::new(), last_kit: None, last_session_file: None, modifiers: iced::keyboard::Modifiers::default(),
            last_track_clicked: None, last_waypoint_clicked: None,
            sidebar_drag: None, sidebar_tracks_y: 0.0, sidebar_waypoints_y: 0.0, search_tracks: String::new(), search_waypoints: String::new(), search_focused: false,
            palette: load_palette(), modal: None, update_check: update_check::Status::NotChecked, track_inspection: None, cleanup_diagnostics, track_backup: None, last_track_click: None, show_color_picker: None,
            window_size: Size::new(1130.0, 880.0), window_pos: Point::new(100.0, 100.0),
            right_panel_width: 400.0, resizing_panel: false, waypoint_backup: None, last_waypoint_click: None,
                    pending_track_scroll: None, pending_waypoint_scroll: None,
            show_track_save_menu: false, show_wp_save_menu: false, show_wp_ftp_menu: false,
            theme, simplify_tolerance: cfg.simplify_tolerance, undo_stack: Vec::new(), redo_stack: Vec::new(), undo_storage: undo::UndoStorage::default(), undo_dirty: false,
            modal_drag_offset: Point::new(0.0, 0.0), modal_dragging: false, modal_drag_start_cursor: None,
            modal_drag_start_offset: Point::new(0.0, 0.0), waypoint_crosshair: None, active_tool: Tool::Pan, space_pan_active: false,
            moving_points: false, move_start_cursor: None,  point_press_start: None, 
            point_pressed_key: None, point_is_dragging: false, rubber_band_start: None, 
            rubber_band_end: None, rubber_band_subtract: false, last_point_clicked: None, drawing_track: None, circle_draft: None, area_edit: None, freehand_is_drawing: false, ruler_points: Vec::new(), context_menu: None, global_cursor: Point::ORIGIN, tile_fail_count: HashMap::new(), last_declination_calc: None,
            current_theme: initial_theme_kind, ui_theme: ui_theme.clone(), compact_view: false, fullscreen_lists: fullscreen_lists::FullscreenLists::default(), last_open_dir: None, last_save_dir: None,
        };

        let kit_path: Option<PathBuf> = if force_osm {
            None
        } else if let Some(d) = dir_arg {
            Some(PathBuf::from(d))
        } else {
            session::load_last_kit()
        };

        if let Some(p) = kit_path {
            if app.apply_kit(load_kit(&p)) {
                app.last_kit = Some(p.to_path_buf());
                session::save_last_kit(&p);
            }
        }
        
        let task = if app.osm_active() && app.layers.is_empty() {
            let (lon, lat) = (cfg.default_lon, cfg.default_lat);
            let (cx, cy) = merc_of(lon, lat);
            app.cx = cx; app.cy = cy; app.scale = DEFAULT_SCALE;
            if app.status.is_empty() { app.status = t!("msg_0012").into(); } else { app.status = format!("OSM. {}", app.status); }
            app.request_osm_tiles()
        } else {
            Task::none()
        };
        if !cfg.garmin_path.is_empty() {
            let select = !force_osm && app.osm_active();
            app.garmin.request_open(PathBuf::from(&cfg.garmin_path), select);
        }
        app.maybe_update_declination(true); 

        (app, task)
    }

    pub(crate) fn fit_to_layer(&mut self, idx: usize) {
        let Some(l) = self.layers.get(idx) else { return };
        let base_idx = l.levels.first().map(|t| t.0).unwrap_or(0);
        let (w0, h0) = {
            let ozf_r = l.ozf.borrow();
            let b = &ozf_r.levels[base_idx];
            (b.width as f64, b.height as f64)
        };
        let (lon, lat) = l.georef.pixel_to_lonlat(w0 / 2.0, h0 / 2.0);
        let (cx, cy) = merc_of(lon, lat);
        let a = affine(&l.georef, cx, cy);
        let ppm = (a.ax * a.ax + a.ay * a.ay).sqrt();
        let sz = self.last_bounds.get();
        self.cx = cx; self.cy = cy;
        self.scale = 1.05 * ((w0 / ppm) / sz.width as f64).max((h0 / ppm) / sz.height as f64);
    }

    fn screen_to_lonlat(&self, p: Point) -> (f64, f64) {
        let sz = self.last_bounds.get();
        let mx = self.cx + (p.x as f64 - sz.width as f64 / 2.0) * self.scale;
        let my = self.cy - (p.y as f64 - sz.height as f64 / 2.0) * self.scale;
        lonlat_of(mx, my)
    }
    
    pub(crate) fn refresh_status(&mut self) {
        let Some(p) = self.cursor else { return };
        let (lon, lat) = self.screen_to_lonlat(p);
        let mut s = format!("{} {}", t!("msg_0208"), format_pair(lat, lon, self.format));

        if self.dem.enabled {
            let elevation = self.dem.elevation_at(self.current_dem_view(), p);
            let readout = match elevation {
                Some(height) => crate::tf!("msg_0621", height = format!("{height:.0}")),
                None => t!("msg_0622").to_owned(),
            };
            s.push_str(&format!("   |   {readout}"));
        }

        if let Some(g) = &self.grid {
            if let Some(n) = g.nearest(lat, lon, self.declination) {
                s += &format!("   |   {} {}: {:.0} {}, {}  {:.0}°", t!("msg_0209"), n.node.name, n.distance_m, t!("msg_0258"), t!("msg_0210"), n.magnetic_azimuth);
            }
        }
        
        self.cursor_status = s.clone();
        self.status = s;
    }

    pub(crate) fn restore_kit_overlays(&mut self, overlays: Option<session::KitOverlays>) {
        self.retain_session_overlays = overlays.is_some();
        if let Some(overlays) = overlays {
            overlays.install(&mut self.grid, &mut self.lines, &mut self.wiki_points);
            self.grid_cache.clear();
            self.wiki_cache.clear();
        }
    }

    pub(crate) fn apply_kit(&mut self, result: Result<(Vec<Layer>, Option<GridData>, Vec<wiki::WikiPoint>, Vec<String>), String>) -> bool {
        match result {
            Ok((layers, gd, wiki_points, notes)) => {
                // A rejected dropped folder must not destroy the edit history.
                self.undo_stack.clear();
                self.redo_stack.clear();
                let n_layers = layers.len();
                self.garmin.deactivate();
                self.layers = layers;
                session::replace_kit_overlays(&mut self.grid, &mut self.lines, &mut self.wiki_points,
                    self.retain_session_overlays, gd, wiki_points);
                let n_gpx = self.grid.as_ref().map_or(0, |g| g.nodes.len());
                self.active = 0;
                if self.layers.is_empty() { self.garmin.select_default(); }
                self.status = if notes.is_empty() {
                    //format!({} "слоёв: {n_layers}, точек GPX: {n_gpx}")
                    format!("{} {}, {} {}", t!("msg_0211"), {n_layers}, t!("msg_0212"), {n_gpx})
                } else {
                    format!("{} {}, {} {}, {}", t!("msg_0211"), {n_layers}, t!("msg_0212"), {n_gpx}, notes.join("; "))
                };
                self.fit_to_layer(0);
                self.fit_to_layer(0);
                if let Some(g) = &self.grid {
                    let (lat, lon) = g.center();
                    let (y, ord) = today();
                    if let Ok(d) = declination::declination_deg(lat, lon, y, ord) {
                        self.declination = d;
                    }
                }
                self.tile_handles.borrow_mut().clear();
                self.canvas_cache.clear(); self.grid_cache.clear(); self.wiki_cache.clear(); self.osm_canvas_cache.clear(); self.tracks_cache.clear();
                true
            }
            Err(e) => {
                //self.status = format!("Ошибка загрузки: {e}");
                self.status = format!("{} {}", t!("msg_0211"), {e});
                false
            }
        }
    }
    
    fn subscription(&self) -> Subscription<Message> {
        let mut subs: Vec<Subscription<Message>> = vec![
            // 1. Отслеживаем нажатия клавиш
            // 1. Транслируем все нажатия клавиш в update
            iced::event::listen_with(|event, status, _id| {
                if let iced::Event::Keyboard(kb_event) = event {
                    match kb_event {
                        iced::keyboard::Event::KeyPressed { key, modifiers, .. } => {
                            // A focused text field owns its editing shortcuts, even
                            // before SearchTracksChanged/SearchWaypointsChanged fires.
                            if status == iced::event::Status::Captured
                                && (modifiers.control() || modifiers.command())
                                && crate::app::update::is_map_object_shortcut(&key)
                            {
                                None
                            } else {
                                Some(Message::KeyPressed(key, modifiers))
                            }
                        }
                        iced::keyboard::Event::KeyReleased { key, .. } => {
                            Some(Message::KeyReleased(key))
                        }
                       iced::keyboard::Event::ModifiersChanged(modifiers) => {
                            Some(Message::ModifiersChanged(modifiers))
                       }
                    }
                } else {
                    None
                }
            }),
            
            // Отслеживаем глобальное движение курсора для контекстного меню
            iced::event::listen_with(|event, _status, _id| {
                match event {
                    iced::Event::Mouse(iced::mouse::Event::CursorMoved { position }) => {
                        Some(Message::GlobalCursorMoved(position))
                    }
                    iced::Event::Mouse(
                        iced::mouse::Event::ButtonReleased(iced::mouse::Button::Middle)
                    ) => Some(Message::MapMiddleReleased),
                    iced::Event::Mouse(iced::mouse::Event::ButtonReleased(iced::mouse::Button::Left)) =>
                        Some(Message::MapGestureReleased),
                    iced::Event::Mouse(iced::mouse::Event::CursorLeft)
                    | iced::Event::Window(iced::window::Event::Unfocused) => Some(Message::MapCursorExited),
                    _ => None,
                }
            }),

            // 2. Отслеживаем запрос на закрытие окна
            iced::window::close_requests().map(|_| Message::WindowCloseRequested),

            // 3. Отслеживаем изменение размера и позиции окна
            iced::window::events().map(|(_id, event)| {
                match event {
                    iced::window::Event::Resized(size) => Message::WindowResized(size),
                    iced::window::Event::Moved(pos) => Message::WindowMoved(pos),
                    iced::window::Event::FileDropped(path) => Message::ExternalPathDropped(path),
                    iced::window::Event::Unfocused => Message::SidebarDragCancel,
                    _ => Message::None,
                }
            }),
            
            // 5. Автосохранение раз в 5 минут
            iced::time::every(std::time::Duration::from_secs(300)).map(|_| Message::AutoSaveTick),

            // 4. Отслеживаем смену системной темы
            iced::system::theme_changes().map(|_| Message::RefreshSystemTheme),
        ];

        if self.global_search.wants_tick() {
            subs.push(iced::time::every(std::time::Duration::from_millis(50)).map(|_| Message::GlobalSearchTick));
        }
        if self.garmin.wants_tick() {
            subs.push(iced::time::every(std::time::Duration::from_millis(40)).map(|_| Message::GarminTick));
        }
        if self.perf.is_some() {
            subs.push(iced::time::every(std::time::Duration::from_secs(1))
                .map(|_| Message::PerfTick));
        }

        // The FTP worker never blocks the GUI executor. Poll its bounded log
        // and completion state only while a transfer is active.
        if self.ftp_job.is_some() {
            subs.push(iced::time::every(std::time::Duration::from_millis(150))
                .map(|_| Message::FtpProgressTick));
        }

        // Refresh the download dialog only during an active transfer.
        if matches!(&self.modal, Some(Modal::KitDownload {
            stage: kit_download::Stage::Downloading | kit_download::Stage::FtpFetching, .. })) {
            subs.push(iced::time::every(std::time::Duration::from_millis(150))
                .map(|_| Message::KitDownloadProgressTick));
        }

        if matches!(&self.modal, Some(Modal::GeodataImport { job, .. }) if job.progress_visible()) {
            subs.push(iced::time::every(std::time::Duration::from_millis(150))
                .map(|_| Message::ImportProgressTick));
        }

        // Keep transient messages visible for five seconds even if the cursor
        // moves. Subscribe only while a notice is active.
        if self.status_notice.is_some() {
            subs.push(iced::time::every(std::time::Duration::from_millis(100))
                .map(|_| Message::StatusNoticeTick));
        }
        // A 100 ms timer runs only during the cache/online debounce windows.
        // Once DEM has rendered (or failed), it consumes no periodic UI ticks.
        if self.dem.wants_tick() {
            subs.push(iced::time::every(std::time::Duration::from_millis(100))
                .map(|_| Message::DemTick));
        }

        if self.wikimapia.enabled || matches!(&self.modal, Some(Modal::WikimapiaInfo { .. })) {
            subs.push(iced::time::every(std::time::Duration::from_millis(200))
                .map(|_| Message::WikimapiaTick));
        }

        // Retry transient tile errors even if the user stops moving the map.
        // Do not run a timer for cached tiles or for failures off screen.
        if self.has_visible_osm_retries() {
            subs.push(iced::time::every(std::time::Duration::from_secs(1))
                .map(|_| Message::OsmRetryTick));
        }

        if self.sync_phase != foxysync::Phase::Off {
            subs.push(iced::time::every(std::time::Duration::from_secs(1))
                .map(|_| Message::FoxySyncScanTick));
        }

        if self.drop_phase == foxydrop::Phase::Running {
            subs.push(iced::time::every(std::time::Duration::from_secs(2))
                .map(|_| Message::FoxyDropHeartbeat));
        }

        // 5. Ловим мышь только пока тянем разделитель или перетаскиваем модальное окно
        if self.resizing_panel || self.modal_dragging {
            subs.push(iced::event::listen_with(|event, _status, _id| {
                match event {
                    iced::Event::Mouse(iced::mouse::Event::CursorMoved { position }) => {
                        Some(Message::CursorMoved(position))
                    }
                    iced::Event::Mouse(iced::mouse::Event::ButtonReleased(iced::mouse::Button::Left)) => {
                        Some(Message::DividerReleased)
                    }
                    _ => None,
                }
            }));
        }
        // Subscribe throughout compact mode, not only after mouse-down:
        // even a very fast header click must see its button release.
        if self.compact_view {
            subs.push(iced::event::listen_with(|event, _status, _id| {
                match event {
                    iced::Event::Mouse(iced::mouse::Event::ButtonReleased(iced::mouse::Button::Left)) =>
                        Some(Message::FullscreenPointerReleased),
                    iced::Event::Mouse(iced::mouse::Event::CursorLeft) =>
                        Some(Message::FullscreenGestureCancel),
                    _ => None,
                }
            }));
        }
        // Release is observed even when the cursor has left the original row.
        if self.sidebar_drag.is_some() {
            subs.push(iced::event::listen_with(|event, _status, _id| {
                match event {
                    iced::Event::Mouse(iced::mouse::Event::ButtonReleased(iced::mouse::Button::Left)) =>
                        Some(Message::SidebarDragFinish),
                    iced::Event::Mouse(iced::mouse::Event::CursorLeft) =>
                        Some(Message::SidebarDragCancel),
                    _ => None,
                }
            }));
        }
        if self.circle_draft.as_ref().is_some_and(|draft| draft.dragging_edge)
            || self.area_edit.as_ref().is_some_and(|edit| edit.drag.is_some()) {
            subs.push(iced::event::listen_with(|event, _status, _id| {
                if let iced::Event::Mouse(iced::mouse::Event::ButtonReleased(iced::mouse::Button::Left)) = event {
                    return Some(Message::CircleDragReleased);
                }
                None
            }));
        }
        if self.freehand_is_drawing {
            subs.push(iced::event::listen_with(|event, _status, _id| {
                if let iced::Event::Mouse(iced::mouse::Event::ButtonReleased(iced::mouse::Button::Left)) = event {
                    return Some(Message::FreehandReleased);
                }
                None
            }));
        }
        

        Subscription::batch(subs)
    }
    

    fn has_visible_osm_retries(&self) -> bool {
        if self.tile_fail_count.is_empty() { return false; }
        let Some(source) = self.online_basemap() else { return false; };
        let sz = self.last_bounds.get();
        let (_, tiles) = osm::visible_tiles(self.cx, self.cy, self.scale,
            sz.width as f64, sz.height as f64, source.zoom_bounds());
        tiles.iter().any(|id| self.tile_fail_count.contains_key(id))
    }

    pub(crate) fn request_osm_tiles(&mut self) -> Task<Message> {
        let Some(source) = self.online_basemap() else {
            self.osm_cache.abort_all_requests();
            self.osm_cache.prune_for_view(&[]);
            self.tile_fail_count.clear();
            return Task::none();
        };

        let sz = self.last_bounds.get();
        let (z, mut tiles) = osm::visible_tiles(
            self.cx, self.cy, self.scale,
            sz.width as f64, sz.height as f64,
            source.zoom_bounds(),
        );
        self.osm_z = z;
        osm::prioritize_visible_tiles(&mut tiles);
        self.osm_cache.abort_offscreen_requests(&tiles);
        let now = std::time::Instant::now();
        osm::prune_tile_retries(&mut self.tile_fail_count, &tiles, now);
        // Retain the visible set and recently used neighbours, but release
        // old online tile handles before scheduling the next requests.
        if self.osm_cache.prune_for_view(&tiles) {
            self.osm_canvas_cache.clear();
        }

        // One shared in-flight budget per source, not per host or batch.
        // Failed tiles become eligible again only after their retry deadline.
        let ids = osm::plan_tile_requests(
            &tiles,
            &self.osm_cache.mem.borrow(),
            &self.osm_cache.pending.borrow(),
            &self.tile_fail_count,
            now,
            source.request_limit(),
        );
        let mut tasks: Vec<Task<Message>> = Vec::new();
        for id in ids {
            let token = self.osm_cache.next_request_token();
            let client = self.osm_client.clone();
            let disk = self.osm_cache.disk_path(id);
            let url = source.tile_url(id);
            let otm_pause = self.osm_cache.otm_pause.clone();

            let (task, handle) = Task::perform(
                async move {
                    let pause = (source == BasemapSource::OpenTopoMap).then_some(&otm_pause);
                    osm::load_http_tile(&disk, &client, &url, source, pause).await
                },
                move |result| Message::OsmTileLoaded(source, id, token, result),
            ).abortable();
            self.osm_cache.register_request(id, token, handle);
            tasks.push(task);
        }
        Task::batch(tasks)
    }

    pub(crate) fn current_dem_view(&self) -> dem::View {
        let sz = self.last_bounds.get();
        dem::View::new(self.cx, self.cy, self.scale, sz.width, sz.height)
    }

    fn view(&self) -> Element<'_, Message> {
        let started = self.perf.as_ref().map(|_| std::time::Instant::now());
        let base = self.view_inner();
        let element: Element<'_, Message> = if let Some(alert) = &self.session_alert {
            stack![base, modal_backdrop(), container(self.view_session_alert(alert))
                .center_x(Length::Fill).center_y(Length::Fill)].into()
        } else {
            stack![base].into()
        };
        if let (Some(perf), Some(started)) = (&self.perf, started) {
            perf.view.record(started.elapsed());
        }
        element
    }

    fn view_inner(&self) -> Element<'_, Message> {
        let name = if self.garmin.active {
            let name=self.garmin.map.as_ref().map(|m|m.name()).unwrap_or_default();
            if let Some(error)=&self.garmin.error { format!("IMG: {name} | {error}") }
            else if self.garmin.busy { format!("IMG: {name} | {}",t!("garmin_rendering")) }
            else {format!("IMG: {name}")}
        } else { match self.online_basemap() {
            Some(src) => {
                let pending = self.osm_cache.pending.borrow().len();
                let cached = self.osm_cache.mem.borrow().len();
                let label = match src {
                    BasemapSource::Osm => "OSM",
                    BasemapSource::OpenTopoMap => "OpenTopoMap.cz",
                    BasemapSource::Sentinel2 => "Sentinel-2",
                    BasemapSource::Esri => "ESRI",
                };
                format!("{} z{} ({} {}, {} {})", label, self.osm_z, t!("msg_0218"), cached, t!("msg_0219"), pending)
            }
            None => self.layers
                .get(self.active)
                .map(|l| l.name.clone())
                .unwrap_or_else(|| "-".into()),
        }};
        
        let name = match self.garmin.search.status_key() {
            Some(key) => format!("{name} | {}", crate::i18n::translate(key)),
            None => name,
        };

        // Count only objects that still exist in the current session. This avoids
        // reporting stale selection IDs after an object has been removed.
        let (selected_tracks, selected_track_distance_m) = self.tracks.iter()
            .filter(|track| self.selection.tracks.contains(&track.id))
            .fold((0usize, 0.0_f64), |(count, distance), track| {
                (count + 1, distance + track.cached_distance_m)
            });
        let selected_waypoints = self.waypoints.iter()
            .filter(|waypoint| self.selection.waypoints.contains(&waypoint.id))
            .count();

        // The cached lengths already exclude jumps across segment boundaries.
        // Include every loaded track, not just the visible or selected ones.
        let total_track_distance_m: f64 = self.tracks.iter()
            .map(|track| track.cached_distance_m)
            .sum();
        let format_length = |distance_m: f64| {
            if distance_m >= 1000.0 {
                let rounded_km = format!("{:.1}", distance_m / 1000.0);
                format!("{} {}", rounded_km.trim_end_matches(".0"), t!("msg_0259"))
            } else {
                format!("{:.0} {}", distance_m, t!("msg_0258"))
            }
        };
        let total_track_length = format_length(total_track_distance_m);
        let selected_track_length = format_length(selected_track_distance_m);

        let info = format!(
            "{} {:.2}° (WMM2025)  |  {} {:.2} {}  |  {} {}  |  {} {} ({} {}) {} ({})  |  {} {} ({} {})",
            t!("msg_0214"), self.declination,
            t!("msg_0215"), self.scale, t!("msg_0216"),
            t!("msg_0217"), name,
            t!("msg_0253"), self.tracks.len(), t!("msg_0255"), selected_tracks, total_track_length, selected_track_length,
            t!("msg_0254"), self.waypoints.len(), t!("msg_0255"), selected_waypoints,
        );

        // ---- Базовый интерфейс ----
        let base_ui: Element<'_, Message> = {
            let map_stack: Element<Message> = stack![
                container(self.view_map()).width(Length::Fill).height(Length::Fill),
                container(self.view_tool_palette())
                    .width(Length::Fixed(56.0))
                    .height(Length::Fill)
                    .style(|_| container::Style::default()),
            ].width(Length::Fill).height(Length::Fill).into();

            let map_row: Element<Message> = if self.compact_view {
                row![map_stack].spacing(4).height(Length::Fill).into()
            } else {
                row![
                    map_stack,
                    // Resize handle: themed background, visible grip and horizontal-resize cursor.
                    mouse_area(
                        container(
                            container(Space::new())
                                .width(Length::Fixed(3.0))
                                .height(Length::Fixed(56.0))
                                .style(|theme: &iced::Theme| container::Style {
                                    background: Some(theme.palette().primary.into()),
                                    border: iced::Border {
                                        radius: 2.0.into(),
                                        ..Default::default()
                                    },
                                    ..Default::default()
                                })
                        )
                        .width(Length::Fixed(8.0))
                        .height(Length::Fill)
                        .align_x(iced::alignment::Horizontal::Center)
                        .align_y(iced::alignment::Vertical::Center)
                        .style(|theme: &iced::Theme| container::Style {
                            background: Some(
                                theme.extended_palette().background.weak.color.into()
                            ),
                            ..Default::default()
                        })
                    )
                    .interaction(iced::mouse::Interaction::ResizingHorizontally)
                    .on_press(Message::DividerPressed)
                    .on_release(Message::DividerReleased),
                    container(self.view_right_panel())
                        .width(Length::Fixed(self.right_panel_width))
                        .height(Length::Fill),
                ].spacing(4).height(Length::Fill).into()
            };

            // В компактном режиме показываем подсказку "[Tab]" перед версией,
            // чтобы пользователь не забыл, как выйти.
            let right_info: Element<Message> = if self.compact_view {
                row![
                    text(t!("msg_0013")),
                    Space::new().width(Length::Fixed(16.0)),
                    text(format!("FoxyXplorer v{}", env!("CARGO_PKG_VERSION"))).size(11),
                ].align_y(Alignment::Center).into()
            } else {
                text(format!("FoxyXplorer v{}", env!("CARGO_PKG_VERSION"))).size(11).into()
            };

            let mut layout = column![]
                .spacing(4).padding(4)
                .width(Length::Fill).height(Length::Fill);
            if !self.compact_view {
                layout = layout.push(self.view_top_toolbar());
            }
            layout = layout.push(map_row);
            let displayed_status = if let Some(error) = &self.autosave_error {
                error.as_str()
            } else if self.dem.is_loading() {
                t!("msg_0620")
            } else {
                self.status_notice.as_ref()
                    .map_or(self.status.as_str(), |(message, _)| message.as_str())
            };
            if self.wikimapia.enabled {
                layout = layout.push(row![
                    text(displayed_status).width(Length::Fill),
                    iced::widget::button(text("Wikimapia.org").size(11))
                        .padding([0, 4]).style(crate::ui::styles::button)
                        .on_press(Message::OpenUrl("https://wikimapia.org/".into())),
                    iced::widget::button(text("CC BY-SA 3.0").size(11))
                        .padding([0, 4]).style(crate::ui::styles::button)
                        .on_press(Message::OpenUrl("https://creativecommons.org/licenses/by-sa/3.0/".into())),
                ].align_y(Alignment::Center).spacing(4));
            } else {
                layout = layout.push(text(displayed_status));
            }
            layout = layout.push(
                row![
                    text(info),
                    Space::new().width(Length::Fill),
                    right_info,
                ].align_y(Alignment::Center)
            );
            if let Some(perf) = &self.perf {
                layout = layout.push(perf.panel());
            }
            let base: Element<'_, Message> = layout.into();
            if self.compact_view {
                stack![base, self.view_fullscreen_lists_overlay()].into()
            } else {
                base
            }
        };

        // ---- Модальные окна (промежуточный слой) ----
        let composed_ui: Element<'_, Message> = if let Some(Modal::TrackProps { track_id, draft }) = &self.modal {
            let modal_ui = self.view_track_props_modal(*track_id, draft);
            stack![
                base_ui,
                modal_backdrop(),
                container(modal_ui).center_x(Length::Fill).center_y(Length::Fill)
                    .padding(modal_drag_padding(self.modal_drag_offset))
            ].into()
        } else if let Some(Modal::WaypointProps { waypoint_id, draft, coord_input, .. }) = &self.modal {
            let modal_ui = self.view_waypoint_props_modal(*waypoint_id, draft, coord_input);
            stack![
                base_ui,
                modal_backdrop(),
                container(modal_ui).center_x(Length::Fill).center_y(Length::Fill)
                    .padding(modal_drag_padding(self.modal_drag_offset))
            ].into()
        } else if let Some(Modal::TrackList(state)) = &self.modal {
            let modal_ui = self.view_track_list_modal(state);
            stack![
                base_ui,
                modal_backdrop(),
                container(modal_ui).center_x(Length::Fill).center_y(Length::Fill)
                    .padding(modal_drag_padding(self.modal_drag_offset))
            ].into()
        } else if let Some(Modal::WaypointMeasure { from_name, from_lat, from_lon, to_name, to_lat, to_lon, dist_m, mag_az }) = &self.modal {
            let modal_ui = self.view_waypoint_measure_modal(
                from_name, *from_lat, *from_lon,
                to_name, *to_lat, *to_lon,
                *dist_m, *mag_az
            );
            stack![
                base_ui,
                modal_backdrop(),
                container(modal_ui).center_x(Length::Fill).center_y(Length::Fill)
                    .padding(modal_drag_padding(self.modal_drag_offset))
            ].into()
        } else if let Some(Modal::ConfirmClearAll) = &self.modal {
            let modal_ui = self.view_confirm_clear_all_modal();
            stack![
                base_ui,
                modal_backdrop(),
                container(modal_ui).center_x(Length::Fill).center_y(Length::Fill)
                    .padding(modal_drag_padding(self.modal_drag_offset))
            ].into()
        } else if let Some(Modal::ConfirmLoadSession) = &self.modal {
            let modal_ui = self.view_confirm_load_session_modal();
            stack![
                base_ui,
                modal_backdrop(),
                container(modal_ui).center_x(Length::Fill).center_y(Length::Fill)
                    .padding(modal_drag_padding(self.modal_drag_offset))
            ].into()
        } else if let Some(Modal::GeodataImport { job, .. }) = &self.modal {
            if job.progress_visible() {
                stack![
                    base_ui,
                    modal_backdrop(),
                    container(self.view_geodata_import_modal(job)).center_x(Length::Fill).center_y(Length::Fill)
                ].into()
            } else {
                // Keep the underlying session protected while the short import
                // runs, but do not flash either the dialog or the dark backdrop.
                stack![base_ui, modal_backdrop_with_alpha(0.0)].into()
            }
        } else if let Some(Modal::WptImportConflicts { conflicts, .. }) = &self.modal {
            let modal_ui = self.view_wpt_import_conflicts_modal(conflicts);
            stack![
                base_ui,
                modal_backdrop(),
                container(modal_ui).center_x(Length::Fill).center_y(Length::Fill)
            ].into()
        } else if let Some(Modal::WaypointProjection { from_id, azimuth_input, distance_input }) = &self.modal {
            let modal_ui = self.view_waypoint_projection_modal(*from_id, azimuth_input, distance_input);
            stack![
                base_ui,
                modal_backdrop(),
                container(modal_ui).center_x(Length::Fill).center_y(Length::Fill)
                    .padding(modal_drag_padding(self.modal_drag_offset))
            ].into()
        } else if let Some(Modal::About) = &self.modal {
            let modal_ui = self.view_about_modal();
            stack![
                base_ui,
                modal_backdrop(),
                container(modal_ui).center_x(Length::Fill).center_y(Length::Fill)
            ].into()
        } else if let Some(Modal::DataLicenses) = &self.modal {
            let modal_ui = self.view_data_licenses_modal();
            stack![
                base_ui,
                modal_backdrop(),
                container(modal_ui).center_x(Length::Fill).center_y(Length::Fill)
            ].into()
        } else if let Some(Modal::WikimapiaInfo { id, name, status, .. }) = &self.modal {
            let modal_ui = self.view_wikimapia_info(*id, name, status);
            stack![
                base_ui,
                modal_backdrop(),
                container(modal_ui).center_x(Length::Fill).center_y(Length::Fill)
            ].into()
        } else if let Some(Modal::KitDownload { input, stage, error, progress, ftp_profile, check_ftp, ftp_offer, ftp_progress, ftp_read_job }) = &self.modal {
            let snapshot = if *stage == kit_download::Stage::FtpFetching { ftp_progress.snapshot() } else { progress.snapshot() };
            let modal_ui = self.view_kit_download_modal(input, *stage, error.as_deref(), snapshot,
                self.ftp_enabled && ftp_profile.is_some(), *check_ftp, ftp_offer.as_ref(),
                ftp_read_job.as_ref().map(foxyupload::Job::snapshot));
            stack![
                base_ui,
                modal_backdrop(),
                container(modal_ui).center_x(Length::Fill).center_y(Length::Fill)
            ].into()
        } else if let Some(Modal::FoxySync) = &self.modal {
            let modal_ui = self.view_foxysync_modal();
            stack![
                base_ui,
                modal_backdrop(),
                container(modal_ui).center_x(Length::Fill).center_y(Length::Fill)
                    .padding(modal_drag_padding(self.modal_drag_offset))
            ].into()
        } else if let Some(Modal::FoxyDrop) = &self.modal {
            let modal_ui = self.view_foxydrop_modal();
            stack![
                base_ui,
                modal_backdrop(),
                container(modal_ui).center_x(Length::Fill).center_y(Length::Fill)
                    .padding(modal_drag_padding(self.modal_drag_offset))
            ].into()
        } else if matches!(self.modal.as_ref(), Some(Modal::FtpConfirm { .. } | Modal::FtpProgress | Modal::FtpResult(..))) {
            let modal_ui = self.view_ftp_modal();
            stack![
                base_ui,
                mouse_area(container(text("")).width(Length::Fill).height(Length::Fill)
                    .style(|_| container::Style { background: Some(Color::from_rgba(0.0, 0.0, 0.0, 0.15).into()), ..Default::default() }))
                    .on_press(Message::None).on_right_press(Message::None).on_middle_press(Message::None),
                container(modal_ui).center_x(Length::Fill).center_y(Length::Fill)
            ].into()
        } else if let Some(Modal::Settings { draft }) = &self.modal {
            let modal_ui = self.view_settings_modal(draft);
            stack![
                base_ui,
                modal_backdrop(),
                container(modal_ui).center_x(Length::Fill).center_y(Length::Fill)
                    .padding(modal_drag_padding(self.modal_drag_offset))
            ].into()
        } else {
            // Keep the root widget type stable when opening a modal.
            // Otherwise iced recreates the sidebar scrollables and resets their offsets.
            stack![base_ui].into()
        };

        // ---- Контекстное меню (верхний слой) ----
        if let Some(ctx) = &self.context_menu {
            let menu_ui = self.view_context_menu(ctx);

            // Coordinate menus originate near the right edge of the sidebar.
            // Keep the entire three-format menu inside the window.
            let (menu_x, menu_y) = if ctx.is_coordinate_menu() {
                (ctx.x.clamp(0.0, (self.window_size.width - ctx.width()).max(0.0)),
                 ctx.y.clamp(0.0, (self.window_size.height - 160.0).max(0.0)))
            } else { (ctx.x, ctx.y) };

            // Отступы через Space вместо padding
            let positioned_menu = container(
                column![
                    Space::new().height(Length::Fixed(menu_y)),
                    row![
                        Space::new().width(Length::Fixed(menu_x)),
                        menu_ui,
                    ]
                ]
            )
            .width(Length::Fill)
            .height(Length::Fill)
            .align_x(Alignment::Start)
            .align_y(Alignment::Start);

            stack![
                composed_ui,
                mouse_area(
                    container(text(""))
                        .width(Length::Fill)
                        .height(Length::Fill)
                        .style(|_| container::Style {
                            background: Some(Color::from_rgba(0.0, 0.0, 0.0, 0.001).into()),
                            ..Default::default()
                        })
                ).on_press(Message::ContextMenuClose).on_right_press(Message::ContextMenuClose),
                positioned_menu,
            ]
            .into()
        } else {
            // Keep the outer root stable when the context menu appears/disappears.
            stack![composed_ui].into()
        }
    }  

    fn view_map(&self) -> Element<'_, Message> {
        let map_canvas = Canvas::new(canvas::MapProgram { app: self }).width(Length::Fill).height(Length::Fill);
        let tracks_canvas = Canvas::new(canvas::TrackProgram { app: self }).width(Length::Fill).height(Length::Fill);
        let grid_canvas = Canvas::new(canvas::GridProgram { app: self }).width(Length::Fill).height(Length::Fill);
        let wikimapia_canvas = Canvas::new(canvas::WikimapiaProgram { app: self }).width(Length::Fill).height(Length::Fill);
        let wikimapia_hover_canvas = Canvas::new(canvas::WikimapiaHoverProgram { app: self }).width(Length::Fill).height(Length::Fill);
        let wiki_canvas = Canvas::new(canvas::WikiProgram { app: self }).width(Length::Fill).height(Length::Fill);
        let dem_canvas = Canvas::new(canvas::DemProgram { app: self }).width(Length::Fill).height(Length::Fill);
        let dem_legend_canvas = Canvas::new(canvas::DemLegendProgram { app: self }).width(Length::Fill).height(Length::Fill);
        let attribution_canvas = Canvas::new(canvas::AttributionProgram { app: self }).width(Length::Fill).height(Length::Fill);

        // Custom tool cursors are rendered as 24x24 SVGs. iced::mouse::Interaction
        // does not support custom SVG cursors. Each icon has its own hotspot,
        // whose position corresponds to the actual mouse event coordinates.
        // Generated outlines are cached once; only SVG handles are made in view().
        static OUTLINED_CURSORS: std::sync::OnceLock<[Vec<u8>; 6]> =
            std::sync::OnceLock::new();
        let cursor_images = OUTLINED_CURSORS.get_or_init(|| [
            outlined_tool_cursor_svg(lucide_iced::bytes::MOUSE_POINTER),
            outlined_tool_cursor_svg(lucide_iced::bytes::MOUSE_POINTER_2),
            outlined_tool_cursor_svg(lucide_iced::bytes::PEN_TOOL),
            outlined_tool_cursor_svg(lucide_iced::bytes::PENCIL),
            outlined_tool_cursor_svg(lucide_iced::bytes::CIRCLE_PLUS),
            outlined_tool_cursor_svg(lucide_iced::bytes::RADIUS),
        ]);
        let cursor_icon: Option<(usize, f32, f32)> = match self.active_tool {
            Tool::SelectObjects => Some((0, 4.0, 3.0)),
            Tool::SelectPoints  => Some((1, 3.0, 3.0)),
            Tool::DrawTrack     => Some((2, 2.3, 2.3)),
            Tool::Freehand      => Some((3, 4.0, 20.0)),
            Tool::AddWaypoint   => Some((4, 12.0, 12.0)),
            Tool::Circle        => Some((5, 12.0, 12.0)),
            _ => None,
        };

        // Do not replace the pointer inside modals or on the floating tool
        // palette on the left (56 px). Keep normal mouse events on the map.
        let show_tool_cursor = !self.middle_panning
            && self.modal.is_none()
            && self.context_menu.is_none()
            && self.map_cursor_inside
            && !self.fullscreen_lists_contains(self.global_cursor)
            && !self.fullscreen_lists.has_gesture()
            && self.cursor.is_some_and(|p| p.x >= 56.0)
            && cursor_icon.is_some();

        let canvases = stack![map_canvas, dem_canvas, wikimapia_canvas, wiki_canvas, tracks_canvas, grid_canvas, wikimapia_hover_canvas, dem_legend_canvas, attribution_canvas];
        let contents: Element<'_, Message> = if show_tool_cursor {
            let (index, hotspot_x, hotspot_y) = cursor_icon.unwrap();
            let p = self.cursor.unwrap();
            let position = Point::new(p.x - hotspot_x, p.y - hotspot_y);
            // Use a plain SVG, not lucide_iced::themed_icon: the latter
            // recolors the entire image and would erase the white outline.
            let cursor_svg = iced::widget::svg(
                iced::widget::svg::Handle::from_memory(cursor_images[index].as_slice())
            )
            .width(Length::Fixed(24.0))
            .height(Length::Fixed(24.0))
            .style(|_, _| iced::widget::svg::Style { color: None });
            stack![
                canvases,
                iced::widget::pin(cursor_svg).position(position),
            ].into()
        } else {
            canvases.into()
        };

        let mut area = mouse_area(contents)
            .on_move(Message::Moved)
            .on_exit(Message::MapCursorExited)
            .on_scroll(Message::Scrolled);
        if self.middle_panning || self.dragging {
            area = area.interaction(iced::mouse::Interaction::Grabbing);
        } else if show_tool_cursor {
            area = area.interaction(iced::mouse::Interaction::Hidden);
        }
        area.into()
    }
}

/// Developer-only switch: recognized as a complete argument, not as a
/// substring of a path, option value, or the executable's own name.
fn cleanup_diagnostics_requested(args: &[String]) -> bool {
    args.iter().skip(1).any(|argument| argument == "--cleanup")
}

#[cfg(test)]
mod cleanup_flag_tests {
    use super::cleanup_diagnostics_requested;

    #[test]
    fn exact_cleanup_flag_enables_expert_interface() {
        let args = ["foxy", "--osm", "--cleanup"]
            .map(str::to_string);
        assert!(cleanup_diagnostics_requested(&args));
    }

    #[test]
    fn normal_launch_and_similar_arguments_do_not_enable_it() {
        for values in [
            vec!["foxy"],
            vec!["foxy", "--osm"],
            vec!["foxy", "--cleanup=false"],
            vec!["--cleanup", "some-gpx-file.gpx"],
        ] {
            let args: Vec<String> = values.into_iter().map(str::to_string).collect();
            assert!(!cleanup_diagnostics_requested(&args));
        }
    }
}

fn main() -> iced::Result {

    // 1. Загружаем иконку (без паники, если что-то не так)
    let icon = match load_icon_from_svg(ICON_SVG, 256) {
        Ok(icon) => Some(icon),
        Err(e) => {
            eprintln!("{}: {e}", crate::t!("msg_0400"));
            None
        }
    };

    // Read the autosave once, then reuse it for both window settings and App.
    let perf_enabled = std::env::args().skip(1).any(|arg| arg == "--perf");
    let started = perf_enabled.then(std::time::Instant::now);
    let (session, startup_issue) = session::load_session();
    let first_session_read = started.map(|instant| instant.elapsed());
    
    #[cfg(target_os = "linux")]
    let platform_specific = PlatformSpecific {
        application_id: "foxyxplorer".to_string(),
        ..Default::default()
    };
    #[cfg(not(target_os = "linux"))]
    let platform_specific = PlatformSpecific::default();

    let mut window_settings = iced::window::Settings {
        size: Size::new(1130.0, 880.0),
        min_size: Some(Size::new(640.0, 480.0)),
        exit_on_close_request: false,
        icon,
        platform_specific,
        ..Default::default()
    };
    
    // Respect the last saved mode; the theme family itself comes from config.json.
    let initial_mode = match session.as_ref().and_then(|s| s.theme.as_deref()) {
        Some("light") => AppTheme::Light,
        _ => AppTheme::Dark,
    };

    if let Some(s) = &session {
        if let Some((w, h)) = s.view.window_size { window_settings.size = Size::new(w, h); }
        if let Some((x, y)) = s.view.window_pos { window_settings.position = iced::window::Position::Specific(Point::new(x, y)); }
    }
    i18n::set_lang("ru");   // default
    // Iced's boot callback implements Fn, not FnOnce. Move the session out
    // through interior mutability so the callback retains no duplicate data.
    let startup_session = RefCell::new((session, startup_issue));
    iced::application(
        move || {
            let (session, issue) = std::mem::take(&mut *startup_session.borrow_mut());
            let (mut app, task) = App::new(initial_mode, first_session_read, session);
            if let Some(issue) = issue {
                let detail = crate::tf!("autosave_read_error", path = issue.path.display(), error = issue.error);
                let message = match issue.backup {
                    Ok(path) => format!("{detail}\n\n{}", crate::tf!("autosave_recovery_copy", path = path.display())),
                    Err(error) => {
                        let reason = crate::tf!("autosave_recovery_blocked", error = error);
                        app.autosave = session::Autosave::blocked(reason.clone());
                        app.autosave_error = Some(reason.clone());
                        format!("{detail}\n\n{reason}")
                    }
                };
                app.session_alert = Some(SessionAlert::Startup(message));
            }
            (app, task)
        },
        App::update,
        App::view,
    )
    .title("FoxyXplorer")
    .window(window_settings)
    .subscription(App::subscription)
    .theme(|app: &App| app.theme.clone())
    .run()
}

#[cfg(test)]
mod map_kit_drop_tests {
    use super::looks_like_map_kit;

    #[test]
    fn dropped_folder_must_contain_map_definition_in_supported_layout() {
        let name = format!("foxy-dnd-kit-{}-{}", std::process::id(),
            std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH)
                .unwrap().as_nanos());
        let root = std::env::temp_dir().join(name);
        let maps = root.join("Child").join("Maps");
        std::fs::create_dir_all(&maps).unwrap();
        std::fs::write(root.join("route.gpx"), b"GPX").unwrap();
        assert!(!looks_like_map_kit(&root));
        std::fs::write(maps.join("test.MAP"), b"map header").unwrap();
        assert!(looks_like_map_kit(&root));
        std::fs::remove_dir_all(&root).unwrap();
    }
}

#[cfg(test)]
mod foxydrop_folder_suggestion_tests {
    use super::suggested_foxydrop_dir;

    #[test]
    fn mapless_work_kit_offers_its_ten_tracks() {
        let root = std::env::temp_dir().join(format!("foxy-drop-suggest-{}-{}",
            std::process::id(),
            std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH)
                .unwrap().as_nanos()));
        let tracks = root.join("10-Tracks");
        std::fs::create_dir_all(&tracks).unwrap();
        assert_eq!(suggested_foxydrop_dir(Some(&root)), Some(tracks));
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn missing_work_kit_or_tracks_folder_has_no_suggestion() {
        assert_eq!(suggested_foxydrop_dir(None), None);
        let root = std::env::temp_dir().join(format!("foxy-drop-no-tracks-{}-{}",
            std::process::id(),
            std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH)
                .unwrap().as_nanos()));
        std::fs::create_dir_all(&root).unwrap();
        assert_eq!(suggested_foxydrop_dir(Some(&root)), None);
        std::fs::remove_dir_all(root).unwrap();
    }
}

#[cfg(test)]
mod empty_kit_tests {
    use super::{load_kit, looks_like_map_kit};

    #[test]
    fn ten_tracks_only_opens_as_empty_kit() {
        let root = std::env::temp_dir().join(format!("foxy-empty-kit-{}-{}",
            std::process::id(),
            std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH)
                .unwrap().as_nanos()));
        std::fs::create_dir_all(root.join("10-Tracks")).unwrap();
        assert!(looks_like_map_kit(&root));
        let (layers, grid, wiki, notes) = load_kit(&root).unwrap();
        assert!(layers.is_empty());
        assert!(grid.is_none());
        assert!(wiki.is_empty());
        assert!(notes.is_empty());
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn ordinary_empty_folder_is_not_a_kit() {
        let root = std::env::temp_dir().join(format!("foxy-not-kit-{}-{}",
            std::process::id(),
            std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH)
                .unwrap().as_nanos()));
        std::fs::create_dir_all(&root).unwrap();
        assert!(!looks_like_map_kit(&root));
        assert!(load_kit(&root).is_err());
        std::fs::remove_dir_all(root).unwrap();
    }
}
