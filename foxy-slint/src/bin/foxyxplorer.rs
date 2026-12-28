//! FoxyXplorer Desktop.
#![cfg_attr(all(windows, not(debug_assertions)), windows_subsystem = "windows")]
#[path = "../desktop_profile.rs"]
mod desktop_profile;
#[path = "../desktop_file_drop.rs"]
mod desktop_file_drop;

// Keep the read-only supplemental cache fallback from the experiment.
#[allow(dead_code)]
#[path = "../tile_cache.rs"]
mod tile_cache;
#[path = "../desktop_tiles.rs"]
mod desktop_tiles;
#[path = "../desktop_track_groups.rs"]
mod desktop_track_groups;
#[path = "../desktop_waypoint_groups.rs"]
mod desktop_waypoint_groups;
#[path = "../desktop_ozf.rs"]
mod desktop_ozf;
#[path = "../desktop_garmin.rs"]
mod desktop_garmin;
#[path = "../desktop_img_perf.rs"]
mod desktop_img_perf;
#[path = "../desktop_view.rs"]
mod desktop_view;
#[allow(dead_code, unused_imports)]
#[path = "../map.rs"]
mod map;
#[allow(dead_code)]
#[path = "../geometry.rs"]
mod geometry;
#[allow(dead_code)]
#[path = "../geometry_tiles.rs"]
mod geometry_tiles;
#[path = "../desktop_overlay.rs"]
mod desktop_overlay;
#[path = "../map_grid.rs"]
mod map_grid;
#[path = "../desktop_grid.rs"]
mod desktop_grid;
#[path = "../desktop_utm.rs"]
mod desktop_utm;
#[path = "../desktop_dem.rs"]
mod desktop_dem;
#[path = "../desktop_wiki.rs"]
mod desktop_wiki;
#[path = "../desktop_wikimapia.rs"]
mod desktop_wikimapia;
#[path = "../desktop_import.rs"]
mod desktop_import;
#[path = "../desktop_export.rs"]
mod desktop_export;
#[path = "../desktop_upload.rs"]
mod desktop_upload;
#[path = "../desktop_session.rs"]
mod desktop_session;
#[path = "../desktop_autosave.rs"]
mod desktop_autosave;
#[path = "../desktop_maps.rs"]
mod desktop_maps;
#[path = "../desktop_kit_download.rs"]
mod desktop_kit_download;
#[path = "../desktop_ftp.rs"]
mod desktop_ftp;
#[path = "../desktop_foxysync.rs"]
mod desktop_foxysync;
#[path = "../desktop_foxydrop.rs"]
mod desktop_foxydrop;
#[path = "../desktop_properties.rs"]
mod desktop_properties;
#[path = "../desktop_settings.rs"]
mod desktop_settings;
#[path = "../desktop_about.rs"]
mod desktop_about;
#[path = "../desktop_i18n.rs"]
mod desktop_i18n;
#[path = "../desktop_status.rs"]
mod desktop_status;
#[path = "../map_scale.rs"]
mod map_scale;
#[path = "../desktop_track_window.rs"]
mod desktop_track_window;
#[path = "../desktop_drawing.rs"]
mod desktop_drawing;
#[path = "../desktop_areas.rs"]
mod desktop_areas;
#[path = "../desktop_waypoint_properties.rs"]
mod desktop_waypoint_properties;
#[path = "../desktop_waypoint_window.rs"]
mod desktop_waypoint_window;
#[path = "../desktop_waypoint_labels.rs"]
mod desktop_waypoint_labels;
#[path = "../desktop_selection_layer.rs"]
mod desktop_selection_layer;
#[path = "../desktop_vertex_layer.rs"]
mod desktop_vertex_layer;
#[path = "../desktop_map_vertices.rs"]
mod desktop_map_vertices;
#[path = "../desktop_vertex_preview.rs"]
mod desktop_vertex_preview;
#[path = "../desktop_search.rs"]
mod desktop_search;
#[path = "../search_presentation.rs"]
mod search_presentation;
#[path = "../desktop_context.rs"]
mod desktop_context;
#[path = "../desktop_tracklist.rs"]
mod desktop_tracklist;
#[path = "../desktop_inspection.rs"]
mod desktop_inspection;
#[path = "../desktop_cleanup.rs"]
mod desktop_cleanup;
#[cfg(target_os = "linux")]
#[path = "../desktop_window_owner.rs"]
mod desktop_window_owner;

use foxy_core::{
    commands::{VisibilityCommand, apply_track_visibility, apply_waypoint_visibility, move_to_index, single_selected_index, sidebar_gap_target, unique_track_copy_name, independent_track_copy, next_object_id, remove_objects_by_ids},
    domain::{FileSource, SegmentStitch, Track, Waypoint, new_user_waypoint, project_waypoint, new_drawn_track, append_drawn_points, cleanup::{self, CleanupPlan}, simplify::{self, DEFAULT_TOLERANCE_M}},
    map::{MercatorView, XyzView, hit::{TrackLineIndex, TrackHit, VertexHit, SessionObjectHit, hit_session_object, hit_context, ContextHit, MarqueeMode},
        spatial::QueryRect, xyz::{Camera, TileId, Viewport, visible}},
    search_text::NameQuery,
    selection::{Selection, select_map_object, select_map_marquee, select_sidebar_click, selection_for_visible_objects},
    session::{KitOverlays, Session, WikiPoint, load_session_from, write_session_to},
    undo::{self, HistoryEntry, UndoState, UndoStorage},
    tracklist::{TrackTable, TrackListEditCommand, TrackListEditError, prepare_tracklist_edit, prepare_track_point_edit},
};
use slint::{CloseRequestResponse, ComponentHandle, LogicalSize, Model, Timer, TimerMode, VecModel};
use std::{cell::{Cell, RefCell}, collections::HashSet, ffi::OsString, io::{self, Write}, path::{Path, PathBuf}, rc::Rc, sync::Arc, time::{Duration, Instant}};
use desktop_tiles::DesktopCache;
use foxy_services::online_tiles::BasemapSource;
use foxy_services::track_display::Mode as TrackDisplay;
use foxy_services::track_groups::{Mode as GroupMode, View as TrackGroups};
use foxy_services::waypoint_groups::{Mode as WaypointMode, View as WaypointGroups};
use desktop_maps::{MapPreferences, PreparedKit, restore_session_kit};
use foxy_services::kit_download::Scope as KitDownloadScope;
use desktop_ozf::LocalCache;
use desktop_garmin::GarminCache;
use desktop_grid::GridDisplay;
use desktop_dem::DemDisplay;
use desktop_wiki::WikimapiaDisplay;
use desktop_import::ImportDisplay;
use desktop_export::ExportDisplay;
use foxy_services::wpt_import::{Batch, Resolution, Stats};

slint::include_modules!();

#[derive(Clone, Copy, Debug, PartialEq)]
struct Preferences {
    english: bool,
    dark: bool,
    sidebar_visible: bool,
    grid_color: i32,
    grid_rgb: [u8; 3],
    start: (f64, f64),
    key_mode: i32,
    sidebar_width: f32,
    window_width: f32,
    window_height: f32,
    maximized: bool,
    simplify_tolerance_m: f64,
    kit_download_scope: KitDownloadScope,
    drop_port: u16,
    ftp_enabled: bool,
}

impl Default for Preferences {
    fn default() -> Self {
        Self { english: false, dark: false, grid_color: 0, grid_rgb: [255, 0, 0],
            start: (55.518843, 59.587983), key_mode: -1, sidebar_visible: true, sidebar_width: 400.0,
            window_width: 1200.0, window_height: 800.0, maximized: false,
            simplify_tolerance_m: DEFAULT_TOLERANCE_M, kit_download_scope: KitDownloadScope::Full,
            drop_port: desktop_foxydrop::PREFERRED_PORT, ftp_enabled: false }
    }
}

impl Preferences {
    fn parse(text: &str) -> Self {
        let mut prefs = Self::default();
        for line in text.lines() {
            let Some((key, value)) = line.split_once('=') else { continue };
            match (key.trim(), value.trim()) {
                ("language", "en") => prefs.english = true,
                ("language", "ru") => prefs.english = false,
                ("theme", "dark") => prefs.dark = true,
                ("theme", "light") => prefs.dark = false,
                ("start_location", value) => {
                    if let Some(pair) = desktop_settings::location(value) { prefs.start = pair; }
                }
                ("wikimapia_key_mode", "personal") => prefs.key_mode = 0,
                ("wikimapia_key_mode", "application") => prefs.key_mode = 1,
                ("grid_rgb", value) => {
                    if let Some(rgb) = desktop_properties::parse_rgb(value) { prefs.grid_rgb = rgb; }
                }
                ("grid_color", "custom") => prefs.grid_color = 6,
                ("grid_color", value) => {
                    if let Ok(index @ 0..=5) = value.parse::<i32>() { prefs.grid_color = index; }
                }
                ("sidebar", "hidden") => prefs.sidebar_visible = false,
                ("sidebar", "shown") => prefs.sidebar_visible = true,
                ("sidebar_width", width) => {
                    if let Some(width) = parse_dimension(width, 180.0) { prefs.sidebar_width = width; }
                }
                ("window_width", width) => {
                    if let Some(width) = parse_dimension(width, 860.0) { prefs.window_width = width; }
                }
                ("window_height", height) => {
                    if let Some(height) = parse_dimension(height, 560.0) { prefs.window_height = height; }
                }
                ("maximized", "true") => prefs.maximized = true,
                ("maximized", "false") => prefs.maximized = false,
                ("simplify_tolerance_m", value) => {
                    if let Some(value) = value.parse::<f64>().ok().and_then(normalize_simplify_tolerance) {
                        prefs.simplify_tolerance_m = value;
                    }
                }
                ("ftp_enabled", "true") => prefs.ftp_enabled = true,
                ("ftp_enabled", "false") => prefs.ftp_enabled = false,
                ("drop_port", value) => {
                    if let Ok(port) = value.parse::<u16>() { prefs.drop_port = port; }
                }
                ("kit_download_scope", value) => {
                    if let Some(scope) = value.parse::<i32>().ok().and_then(KitDownloadScope::from_index) {
                        prefs.kit_download_scope = scope;
                    }
                }
                _ => {}
            }
        }
        prefs
    }

    fn load(profile: &Path) -> Self {
        match std::fs::read_to_string(profile.join("desktop-prefs.txt")) {
            Ok(text) => Self::parse(&text),
            Err(e) if e.kind() == io::ErrorKind::NotFound => Self::default(),
            Err(e) => { eprintln!("[desktop] preferences not loaded: {e}"); Self::default() }
        }
    }

    fn save(self, profile: &Path) -> io::Result<()> {
        std::fs::create_dir_all(profile)?;
        let mut tmp = tempfile::NamedTempFile::new_in(profile)?;
        writeln!(tmp, "language={}\ntheme={}\nsidebar={}\nsidebar_width={}\nwindow_width={}\nwindow_height={}\nmaximized={}\nsimplify_tolerance_m={:.1}\nkit_download_scope={}\ndrop_port={}\nftp_enabled={}\ngrid_color={}",
            if self.english { "en" } else { "ru" },
            if self.dark { "dark" } else { "light" },
            if self.sidebar_visible { "shown" } else { "hidden" }, self.sidebar_width,
            self.window_width, self.window_height, self.maximized, self.simplify_tolerance_m, self.kit_download_scope.index(), self.drop_port, self.ftp_enabled,
            if self.grid_color == 6 { "custom".to_string() } else { self.grid_color.to_string() })?;
        let [r, g, b] = self.grid_rgb;
        writeln!(tmp, "grid_rgb=#{r:02X}{g:02X}{b:02X}\nstart_location={} {}\nwikimapia_key_mode={}",
            self.start.0, self.start.1, match self.key_mode { 0 => "personal", 1 => "application", _ => "inherit" })?;
        tmp.as_file().sync_all()?;
        tmp.persist(profile.join("desktop-prefs.txt")).map_err(|e| e.error)?;
        Ok(())
    }
}

// Match the Iced settings range and tenth-of-a-metre rounding. Keep the
// persisted value in metres; the slider uses tenths to avoid f32 drift.
fn normalize_simplify_tolerance(value: f64) -> Option<f64> {
    (0.1..=10.0).contains(&value).then(|| (value * 10.0).round() / 10.0)
}

fn slider_simplify_tolerance(tenths: f32) -> f64 {
    normalize_simplify_tolerance(f64::from(tenths.round()) / 10.0).unwrap_or(DEFAULT_TOLERANCE_M)
}

fn parse_dimension(value: &str, minimum: f32) -> Option<f32> {
    let value = value.parse::<f32>().ok()?;
    value.is_finite().then(|| value.clamp(minimum, 8192.0))
}

// Sample the normal client size in logical pixels, never the maximized or
// minimized rectangle. Keep the last normal size when closing maximized.
fn remember_normal_size(ui: &DesktopWindow, last: &Cell<(f32, f32)>) {
    let window = ui.window();
    if !window.is_visible() || window.is_maximized() || window.is_minimized() || window.is_fullscreen() { return; }
    let dpi = window.scale_factor();
    if !dpi.is_finite() || dpi <= 0.0 { return; }
    let size = window.size();
    let width = size.width as f32 / dpi;
    let height = size.height as f32 / dpi;
    if width.is_finite() && height.is_finite() && width >= 860.0 - 1.0 && height >= 560.0 - 1.0 {
        last.set((width.clamp(860.0, 8192.0), height.clamp(560.0, 8192.0)));
    }
}

fn capture_preferences(ui: &DesktopWindow, normal: (f32, f32), maximized: bool, drop_port: u16) -> Preferences {
    Preferences {
        english: ui.get_english(), dark: ui.get_dark_mode(),
        grid_color: ui.get_grid_color_index().clamp(0, 6),
        grid_rgb: desktop_settings::unpack(ui.get_custom_grid()),
        start: desktop_settings::location(ui.get_start_location().as_str()).unwrap_or(Preferences::default().start),
        key_mode: ui.get_key_mode(),
        sidebar_visible: ui.get_sidebar_visible(), sidebar_width: ui.get_sidebar_width().clamp(180.0, 8192.0),
        window_width: normal.0, window_height: normal.1, maximized,
        simplify_tolerance_m: slider_simplify_tolerance(ui.get_simplify_tenths()),
        kit_download_scope: KitDownloadScope::from_index(ui.get_kit_download_scope()).unwrap_or_default(),
        drop_port, ftp_enabled: ui.get_ftp_enabled(),
    }
}

#[derive(Default, Debug, PartialEq, Eq)]
struct Options {
    cache: Option<PathBuf>,
    session: Option<PathBuf>,
    simulated_kit: Option<PathBuf>,
    help: bool,
    version: bool,
    img_perf: bool,
    autosave_test: bool,
    cleanup_diagnostics: bool,
    tracklist_bench: Option<usize>,
    tracklist_fixture: Option<PathBuf>,
    // Event-driven IMG camera presentation is the default.
    img_timer_camera: bool,
}

fn options(args: impl IntoIterator<Item = OsString>) -> Result<Options, String> {
    let mut args = args.into_iter();
    let mut opts = Options::default();
    while let Some(arg) = args.next() {
        match arg.to_str() {
            Some("--version" | "-V") => opts.version = true,
            Some("--help" | "-h") => opts.help = true,
            Some("--img-perf") => opts.img_perf = true,
            Some("--autosave-test") => opts.autosave_test = true,
            Some("--cleanup") => opts.cleanup_diagnostics = true,
            Some("--img-event-camera") => opts.img_timer_camera = false,
            Some("--img-timer-camera") => opts.img_timer_camera = true,
            Some("--tracklist-bench") if opts.tracklist_bench.is_none() => {
                let count = args.next().and_then(|n| n.to_str()?.parse::<usize>().ok())
                    .filter(|n| (3..=1_000_000).contains(n))
                    .ok_or("--tracklist-bench requires a point count between 3 and 1000000")?;
                opts.tracklist_bench = Some(count);
            }
            Some("--tracklist-fixture") if opts.tracklist_fixture.is_none() => {
                opts.tracklist_fixture = Some(args.next().filter(|x| !x.is_empty())
                    .ok_or("--tracklist-fixture requires a new directory")?.into());
            }
            Some("--cache") if opts.cache.is_none() => {
                opts.cache = Some(args.next().filter(|x| !x.is_empty()).ok_or("--cache requires a directory")?.into());
            }
            Some("--session") if opts.session.is_none() => {
                opts.session = Some(args.next().filter(|x| !x.is_empty()).ok_or("--session requires a file")?.into());
            }
            Some("--simulate-kit") if opts.simulated_kit.is_none() => {
                opts.simulated_kit = Some(args.next().filter(|x| !x.is_empty() && !x.to_string_lossy().starts_with("--"))
                    .ok_or("--simulate-kit requires a local kit directory")?.into());
            }
            _ => return Err(format!("unknown or repeated argument: {}", arg.to_string_lossy())),
        }
    }
    if opts.tracklist_fixture.is_some() && opts.tracklist_bench.is_none() {
        return Err("--tracklist-fixture requires --tracklist-bench".into());
    }
    if opts.tracklist_bench.is_some() && (opts.cache.is_some() || opts.session.is_some() || opts.simulated_kit.is_some()
        || opts.img_perf || opts.img_timer_camera || opts.autosave_test || opts.cleanup_diagnostics) {
        return Err("--tracklist-bench cannot be combined with desktop/session options".into());
    }
    Ok(opts)
}

fn default_camera() -> Camera {
    let (lat, lon) = Preferences::default().start;
    Camera::from_lat_lon(lat, lon, 13.0).expect("valid default view")
}

fn start_camera(ui: &DesktopWindow) -> Camera {
    desktop_settings::location(ui.get_start_location().as_str())
        .and_then(|(lat, lon)| Camera::from_lat_lon(lat, lon, 13.0)).unwrap_or_else(default_camera)
}

fn viewport(ui: &DesktopWindow) -> Option<Viewport> {
    Viewport::new(f64::from(ui.get_viewport_width()), f64::from(ui.get_viewport_height()), f64::from(ui.window().scale_factor()))
}

/// Rectangle coordinates are viewport-local logical pixels. Reject an
/// invalid start, normalize either drag direction and clamp an outside end.
fn map_drag_rect(v: Viewport, start: (f64,f64), end: (f64,f64)) -> Option<QueryRect> {
    if ![start.0,start.1,end.0,end.1].iter().all(|p| p.is_finite())
        || !(start.0 >= 0.0 && start.0 < v.w && start.1 >= 0.0 && start.1 < v.h) { return None; }
    QueryRect::from_corners(start,(end.0.clamp(0.0,v.w),end.1.clamp(0.0,v.h)))
}

/// The UI owns the pointer route. Keep only the press-time transform here
/// to reject a release after an external camera/viewport/DPI change. New
/// presses replace it, and every dispatched release consumes it.
#[derive(Clone, Copy, PartialEq)]
struct VertexGesture {
    viewport: Viewport,
    camera: Camera,
    start: (f64,f64),
    revision: u64,
}

struct VertexDrag {
    press: VertexGesture,
    plan: desktop_map_vertices::VertexMoveBatch,
    preview: desktop_vertex_preview::LiveScene,
    requested: Option<(f64,f64)>,
    scene_revision: u64,
    declination: Option<f64>,
}

impl VertexDrag {
    fn publish_measurements(&self,ui:&DesktopWindow,delta:(f64,f64)) {
        if self.plan.len()==1 {
            let measured=foxy_render::drawing::vertex_move_measurements(self.plan.primary(),
                self.press.viewport,self.press.camera,delta,self.declination,ui.get_english());
            ui.set_vertex_move_measurement_line(measured.line.into());
            ui.set_vertex_move_labels(desktop_drawing::label_model(measured.labels));
        }
    }

    fn render_requested(&mut self,ui:&DesktopWindow)->io::Result<()> {
        if let Some(delta)=self.requested.take() {
            if self.preview.update(&self.plan,delta)? {
                self.preview.publish(ui);
                self.publish_measurements(ui,delta);
            }
        }
        Ok(())
    }
}

impl VertexGesture {
    fn current(self, v: Viewport, c: Camera, revision: u64) -> bool {
        self.viewport == v && self.camera == c && self.revision == revision
    }
    fn delta(self, end: (f64,f64)) -> (f64,f64) {
        (end.0-self.start.0, end.1-self.start.1)
    }
}

// Both the CLI and the native chooser use the same decoder. Decode
// completely before replacing any existing lists or the camera.
struct SessionPreview {
    metadata: Session,
    source_path: PathBuf,
    next_id: u64,
    camera: Option<Camera>,
    kit_overlays: Option<KitOverlays>,
    show_grid: bool,
    show_utm_grid: bool,
    show_grid_labels: bool,
    show_dem: bool,
    show_wiki: bool,
    show_area_labels: bool,
    name: String,
    tracks: Vec<Arc<Track>>,
    waypoints: Vec<Arc<Waypoint>>,
    track_centers: Vec<Option<(f64, f64)>>,
    waypoint_centers: Vec<Option<(f64, f64)>>,
    geometry: io::Result<geometry::Geometry>,
}

fn center_of(points: impl IntoIterator<Item = (f64,f64)>) -> Option<(f64,f64)> {
    let mut projected = points.into_iter().filter_map(|(lat,lon)|
        Camera::from_lat_lon(lat,lon,0.0).map(Camera::world_position));
    let (x,y) = projected.next()?;
    let (mut min_x,mut min_y,mut max_x,mut max_y) = (x,y,x,y);
    for (x,y) in projected {
        min_x = min_x.min(x); min_y = min_y.min(y);
        max_x = max_x.max(x); max_y = max_y.max(y);
    }
    // Do not center an antimeridian-crossing object on the opposite side
    // of the world. The preview camera intentionally does not wrap.
    let cx = if max_x-min_x > 0.5 { x } else { (min_x+max_x)*0.5 };
    Some((cx,(min_y+max_y)*0.5))
}

// Keep the full list and its centers in session order. Filtered rows carry
// the original index; a search must never change a map command's target.
// Slint int is signed 32-bit; carry the complete u64 ID as a decimal string.
#[cfg(test)]
fn filtered_rows<'a>(items: impl Iterator<Item = (u64, &'a str, bool)>, query: &str,
    selected: &HashSet<u64>) -> Vec<DesktopObject> {
    let query = NameQuery::new(query);
    items.enumerate().filter_map(|(index, (id, name, visible))| {
        if !query.matches(name) { return None; }
        Some(DesktopObject { name: name.into(), visible, source_index: i32::try_from(index).ok()?,
            object_id: id.to_string().into(), selected: selected.contains(&id), ..Default::default() })
    }).collect()
}

fn sidebar_color([r, g, b]: [u8; 3]) -> slint::Color {
    slint::Color::from_rgb_u8(r, g, b)
}

fn track_details(row: &mut DesktopObject, track: &Track, color: [u8; 3]) {
    row.marker = sidebar_color(color);
    row.area = track.area.is_some();
    row.warning = track.needs_simplification;
    row.detail = track.cached_points.to_string().into();
    row.kilometers = track.cached_distance_m >= 1000.0;
    row.metric = if row.kilometers { format!("{:.1}", track.cached_distance_m / 1000.0) }
        else { format!("{:.0}", track.cached_distance_m) }.into();
}

fn waypoint_details(row: &mut DesktopObject, point: &Waypoint,
    local: Option<foxy_services::waypoint_groups::NaiveDateTime>) {
    row.marker = sidebar_color(point.bg_color);
    row.detail = format!("{:.6}\n{:.6}", point.lat, point.lon).into();
    row.metric = local.map(|t| t.format("%Y-%m-%d\n%H:%M").to_string())
        .unwrap_or_else(|| "—".into()).into();
    row.description = point.description.as_deref().unwrap_or_default().trim().into();
}

// Visibility clicks update rows in place, keeping the virtualized list and
// its scroll position. A different filter replaces the set of row indices.
fn publish_rows(model: &VecModel<DesktopObject>, rows: Vec<DesktopObject>) {
    let same_indices = model.row_count() == rows.len() && rows.iter().enumerate().all(|(i,row)|
        model.row_data(i).is_some_and(|old| old.source_index == row.source_index && old.object_id == row.object_id
            && old.folder_key == row.folder_key));
    if same_indices {
        for (i,row) in rows.into_iter().enumerate() {
            if model.row_data(i).is_none_or(|old| old.name != row.name || old.visible != row.visible
                || old.selected != row.selected || old.marker != row.marker || old.area != row.area
                || old.warning != row.warning || old.detail != row.detail || old.metric != row.metric
                || old.expanded != row.expanded || old.partial != row.partial
                || old.kilometers != row.kilometers || old.description != row.description) {
                model.set_row_data(i,row);
            }
        }
    } else { model.set_vec(rows); }
}

// Reveal an actual hit in filtered list order, not an earlier selection
// that happened to be above the new marquee hits. IDs remain full u64.
fn first_hit_row(model: &VecModel<DesktopObject>, hits: &[u64]) -> Option<i32> {
    if hits.is_empty() { return None; }
    let hits: HashSet<_> = hits.iter().copied().collect();
    model.iter().position(|r| r.object_id.as_str().parse::<u64>().ok()
        .is_some_and(|id| hits.contains(&id))).and_then(|i| i32::try_from(i).ok())
}

// Update only changed rows, leaving filter, scroll position and camera alone.
fn publish_selected_rows(model: &VecModel<DesktopObject>, selected: &HashSet<u64>) {
    for i in 0..model.row_count() {
        let Some(mut row) = model.row_data(i) else { continue; };
        let next = row.object_id.as_str().parse::<u64>().ok().is_some_and(|id| selected.contains(&id));
        if row.selected != next {
            row.selected = next;
            model.set_row_data(i, row);
        }
    }
}

// Only completed, ordinary short clicks enter this detector. The existing
// drag gesture and modifier-click paths never count as a double click.
#[derive(Default)]
struct SidebarDoubleClick(Option<(bool, u64, Instant)>);

impl SidebarDoubleClick {
    fn reset(&mut self) { self.0 = None; }

    fn click(&mut self, track: bool, id: u64, modified: bool, now: Instant) -> bool {
        let previous = self.0.take();
        if modified { return false; }
        if previous.is_some_and(|(kind, last_id, then)| kind == track && last_id == id
            && now.saturating_duration_since(then) < Duration::from_millis(300)) {
            return true;
        }
        self.0 = Some((track, id, now));
        false
    }
}

#[derive(Debug, PartialEq, Eq)]
enum CopyTrackError {
    MissingTrack,
    CenterCacheMismatch,
    IdExhausted,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum DrawError { Invalid, TooShort, Protected, Stale, IdExhausted }
impl DrawError {
    fn text(self,english:bool)->&'static str {
        match (self,english) {
            (Self::Invalid,true)=>"Invalid track coordinates", (Self::Invalid,false)=>"Недопустимые координаты трека",
            (Self::TooShort,true)=>"Too few points for track creation", (Self::TooShort,false)=>"Слишком мало точек для трека",
            (Self::Protected,true)=>"Cannot extend a protected track or Area", (Self::Protected,false)=>"Нельзя продолжить защищённый трек или область",
            (Self::Stale,true)=>"Drawing target changed; drawing canceled", (Self::Stale,false)=>"Исходный трек изменился; рисование отменено",
            (Self::IdExhausted,true)=>"Object ID limit reached", (Self::IdExhausted,false)=>"Исчерпан диапазон ID объектов",
        }
    }
}

/// Read-only measurement of two live WPTs. No preview object, history or ID.
struct WaypointMeasurement<'a> {
    from: &'a Waypoint,
    to: &'a Waypoint,
    distance_m: f64,
    magnetic_bearing: Option<f64>,
    true_bearing: Option<f64>,
}

impl WaypointMeasurement<'_> {
    fn distance_text(&self, english: bool) -> String {
        if self.distance_m >= 1000.0 {
            format!("{:.2} {}", self.distance_m / 1000.0, if english { "km" } else { "км" })
        } else {
            format!("{:.0} {}", self.distance_m, if english { "m" } else { "м" })
        }
    }

    fn endpoint_text(w: &Waypoint) -> String {
        format!("{} ({:.6}, {:.6})", w.name, w.lat, w.lon)
    }
}

struct WaypointProjection {
    source: Arc<Waypoint>,
    declination: f64,
}

impl WaypointProjection {
    fn candidate(&self, id: u64, azimuth: &str, distance: &str) -> Option<Waypoint> {
        let azimuth = azimuth.trim().replace(',', ".").parse().ok()?;
        let distance = distance.trim().replace(',', ".").parse().ok()?;
        project_waypoint(&self.source, id, azimuth, distance, self.declination)
    }

    fn input_error(&self, azimuth: &str, distance: &str, english: bool) -> &'static str {
        // Validate the complete current pair using the same parser and core
        // calculation as Create. This temporary candidate has no live ID;
        // typing must not allocate a session ID or touch history/selection.
        if self.candidate(0, azimuth, distance).is_some() { "" }
        else if english { "Invalid value; correct it or cancel." }
        else { "Недопустимое значение; исправьте его или отмените изменения." }
    }

    fn create(&self, state: &PreviewState, azimuth: &str, distance: &str) -> Option<Arc<Waypoint>> {
        // Reject stale input even if a different session reuses the same ID.
        if !state.waypoints.iter().any(|w| Arc::ptr_eq(w, &self.source)) { return None; }
        let (id, _) = state.next_local_object_id()?;
        self.candidate(id, azimuth, distance).map(Arc::new)
    }
}

#[derive(Default)]
struct PreviewState {
    // Coalesce list, selection and geometry changes into one status update.
    status_dirty: Cell<bool>,
    // Keep metadata for fields not yet exposed by Slint, without retaining
    // stale copies of the live object vectors or embedded overlays.
    session_metadata: Option<Session>,
    // None retains the portable metadata; Some(empty) explicitly resets it.
    ftp_remote_folder_override: Option<String>,
    last_open_dir: Option<PathBuf>,
    last_save_dir: Option<PathBuf>,
    cleanup_diagnostics: bool,
    session_path: Option<PathBuf>,
    next_id: u64,
    // The alternate colors never enter the editor, history, session or export.
    track_display: TrackDisplay,
    track_groups: TrackGroups,
    waypoint_groups: WaypointGroups,
    display_colors: std::collections::HashMap<u64, [u8; 3]>,
    overlay: Option<desktop_overlay::Overlay>,
    pending_overlay: Option<desktop_overlay::Overlay>,
    tracks: Vec<Arc<Track>>,
    waypoints: Vec<Arc<Waypoint>>,
    track_centers: Vec<Option<(f64, f64)>>,
    waypoint_centers: Vec<Option<(f64, f64)>>,
    tracks_query: String,
    waypoints_query: String,
    selection: Selection,
    map_hit_index: TrackLineIndex,
    map_context: Option<desktop_context::Menu>,
    tracklist: desktop_tracklist::TrackListDisplay,
    undo_stack: Vec<HistoryEntry>,
    redo_stack: Vec<HistoryEntry>,
    undo_storage: UndoStorage,
    last_track_clicked: Option<u64>,
    last_waypoint_clicked: Option<u64>,
    // Map clicks deliberately do not set the sidebar range anchor. Keep the
    // measurement direction independent of that anchor.
    waypoint_measure_destination: Option<u64>,
    sidebar_double_click: SidebarDoubleClick,
    track_rows: Rc<VecModel<DesktopObject>>,
    waypoint_rows: Rc<VecModel<DesktopObject>>,
    rebuild_after: Option<Instant>,
    track_edit: Option<desktop_properties::TrackEdit>,
    track_save: Option<std::sync::mpsc::Receiver<desktop_export::TrackSaveResult>>,
    waypoint_edit: Option<desktop_waypoint_properties::WaypointEdit>,
    waypoint_projection: Option<WaypointProjection>,
    drawing: Option<desktop_drawing::Draft>,
    drawing_layer: desktop_drawing::Layer,
    circle_draft: Option<desktop_areas::CircleDraft>,
    area_edit: Option<Arc<Track>>,
    area_edit_invalid: bool,
    polygon_edit_draft: Option<desktop_areas::PolygonEditDraft>,
    polygon_draft: Vec<(f64,f64)>,
    area_layer: desktop_areas::Layer,
    waypoint_labels: desktop_waypoint_labels::LabelLayer,
    selection_layer: desktop_selection_layer::SelectionLayer,
    vertex_layer: desktop_vertex_layer::VertexLayer,
    map_vertices: desktop_map_vertices::MapVertices,
    vertex_live_dragging: bool,
    vertex_live_hold: Option<desktop_vertex_preview::HeldFrame>,
    vertex_scene_revision: u64,
}

impl PreviewState {
    fn upload_remote_folder(&self) -> &str {
        self.ftp_remote_folder_override.as_deref().or_else(|| self.session_metadata.as_ref().map(|s| s.ftp_remote_folder.as_str())).unwrap_or("")
    }

    fn history_snapshot(&self, label: &str) -> UndoState {
        UndoState { tracks: self.tracks.clone(), waypoints: self.waypoints.clone(),
            next_id: self.next_id, label: label.to_owned() }
    }

    fn record_history(&mut self, before: UndoState) {
        undo::push_state(&mut self.undo_stack, &mut self.redo_stack, before);
        self.rebalance_history();
    }

    fn rebalance_history(&mut self) {
        undo::rebalance(&mut self.undo_stack, &mut self.redo_stack, &mut self.undo_storage,
            &self.tracks, &self.waypoints);
    }

    fn clear_history(&mut self) {
        self.undo_stack.clear();
        self.redo_stack.clear();
        self.undo_storage = UndoStorage::default();
    }

    /// Explicit new workspace, not a kit switch and not an undoable deletion.
    /// Keep the attached Slint models and monotonic vertex/table revisions;
    /// callbacks from the old workspace must not target a reused object ID.
    fn clear_session_data(&mut self) {
        self.tracklist.close();
        self.map_vertices.clear();
        self.waypoint_labels.clear();
        self.selection_layer.clear();
        self.vertex_layer.clear();
        *self = Self {
            cleanup_diagnostics: self.cleanup_diagnostics,
            track_rows: self.track_rows.clone(),
            waypoint_rows: self.waypoint_rows.clone(),
            tracklist: std::mem::take(&mut self.tracklist),
            map_vertices: std::mem::take(&mut self.map_vertices),
            waypoint_labels: std::mem::take(&mut self.waypoint_labels),
            selection_layer: std::mem::take(&mut self.selection_layer),
            vertex_layer: std::mem::take(&mut self.vertex_layer),
            ..Default::default()
        };
        self.track_rows.set_vec(Vec::new());
        self.waypoint_rows.set_vec(Vec::new());
    }

    fn history_step(&mut self, redo: bool) -> io::Result<Option<String>> {
        let (from, to) = if redo { (&mut self.redo_stack, &mut self.undo_stack) }
            else { (&mut self.undo_stack, &mut self.redo_stack) };
        let empty = std::collections::HashMap::new();
        let slots = self.session_metadata.as_ref().map_or(
            foxy_core::sync_policy::Slots { tracks: &empty, waypoints: &empty },
            |m| foxy_core::sync_policy::Slots { tracks: &m.sync_track_slots, waypoints: &m.sync_waypoint_slots });
        let Some(label) = undo::transfer_step_with_slots(from, to, &mut self.tracks,
            &mut self.waypoints, &mut self.next_id, slots)? else { return Ok(None); };
        // A successful history restore retires any uncommitted geometry.
        self.drawing = None;
        self.circle_draft = None;
        self.area_edit = None;
        self.area_edit_invalid = false;
        self.polygon_edit_draft=None;
        self.polygon_draft.clear();
        self.track_centers = self.tracks.iter().map(|t| center_of(t.segments.iter()
            .flat_map(|seg| seg.points.iter()).map(|p| (p.lat, p.lon)))).collect();
        self.waypoint_centers = self.waypoints.iter().map(|w| center_of([(w.lat, w.lon)])).collect();
        self.selection.prune_after_history_restore(&self.tracks, &self.waypoints);
        self.tracklist.after_history_restore(&self.tracks, &mut self.selection);
        self.map_vertices.clear();
        self.last_track_clicked = None;
        self.last_waypoint_clicked = None; self.waypoint_measure_destination = None;
        self.sidebar_double_click.reset();
        self.waypoint_labels.invalidate();
        self.rebalance_history();
        Ok(Some(label))
    }

    fn publish_history(&self, ui: &DesktopWindow) {
        ui.set_can_undo(!self.undo_stack.is_empty());
        ui.set_can_redo(!self.redo_stack.is_empty());
    }

    // Session IDs must not be reused, even if an old session has a stale
    // next_id. Check capacity before handing a batch to the shared allocator.
    fn apply_batch(&mut self, mut batch: Batch, action: Resolution) -> Result<Stats, &'static str> {
        if !batch.would_change(&self.waypoints, action) {
            return Ok(Stats { skipped: batch.checked_waypoint_count(), ..Stats::default() });
        }
        let count = batch.files.iter().try_fold(0u64, |n, file| {
            n.checked_add(u64::try_from(file.content.tracks.len()).ok()?)?
                .checked_add(u64::try_from(file.content.waypoints.len()).ok()?)
        }).ok_or("Object ID limit reached")?;
        let next = self.local_id_floor();
        next.checked_add(count).ok_or("Object ID limit reached")?;
        // The shared importer replaces exact duplicates in place. Stage the
        // same operation on Arc vectors, not cloned geometry. Refuse the
        // entire batch if that policy would replace a protected live WPT.
        // No ID, provenance, history, selection or cache changes on refusal.
        let mut tracks = self.tracks.clone();
        let mut waypoints = self.waypoints.clone();
        let mut allocated_next = self.next_id;
        batch.assign_ids(next);
        let stats = batch.apply(&mut tracks, &mut waypoints, &mut allocated_next, action);
        if action == Resolution::Replace && self.waypoints.iter().zip(&waypoints)
            .any(|(old, new)| !Arc::ptr_eq(old, new) && self.waypoint_protected(old)) {
            return Err(desktop_import::PROTECTED_REPLACE_ERROR);
        }
        if stats.added == 0 && stats.replaced == 0 { return Ok(stats); }
        let before = self.history_snapshot("import");
        self.tracks = tracks;
        self.waypoints = waypoints;
        self.next_id = allocated_next;
        self.track_centers = self.tracks.iter().map(|t| center_of(t.segments.iter()
            .flat_map(|seg| seg.points.iter()).map(|p| (p.lat,p.lon)))).collect();
        self.waypoint_centers = self.waypoints.iter().map(|w| center_of([(w.lat,w.lon)])).collect();
        self.waypoint_labels.invalidate();
        if stats.added > 0 || stats.replaced > 0 { self.record_history(before); }
        Ok(stats)
    }

    fn center(&self, track: bool, index: i32, current: Camera) -> Option<Camera> {
        let rows = if track { &self.track_centers } else { &self.waypoint_centers };
        let (x,y) = rows.get(usize::try_from(index).ok()?).copied().flatten()?;
        Camera::from_xyz(XyzView { x,y,zoom:current.zoom })
    }

    fn object_index(&self, track: bool, id: u64) -> Option<i32> {
        let i = if track { self.tracks.iter().position(|t| t.id == id) }
            else { self.waypoints.iter().position(|w| w.id == id) }?;
        i32::try_from(i).ok()
    }

    fn fit_tracks<'a>(tracks: impl Iterator<Item = &'a Arc<Track>>, v: Viewport) -> Option<Camera> {
        let points = tracks.flat_map(|track| track.segments.iter()).flat_map(|seg| seg.points.iter())
            .filter(|p| Camera::from_lat_lon(p.lat, p.lon, 0.0).is_some())
            .map(|p| foxy_core::map::merc_of(p.lon, p.lat));
        let mut xyz = foxy_core::map::fit_mercator_points(points, (v.w, v.h))?.to_xyz()?;
        xyz.x = xyz.x.clamp(0.0, 1.0);
        xyz.y = xyz.y.clamp(0.0, 1.0);
        Camera::from_xyz_clamped_zoom(xyz)
    }

    fn fit_track(&mut self, id: u64, v: Viewport) -> Option<Camera> {
        let track = self.tracks.iter().find(|t| t.id == id)?;
        let camera = Self::fit_tracks(std::iter::once(track), v)?;
        // Match Iced's FitTrackById selection: replace track selection only.
        self.selection.tracks.clear();
        self.selection.tracks.insert(id);
        self.publish_selection();
        Some(camera)
    }

    fn tracklist_target(&self, id: u64) -> Option<Arc<Track>> {
        self.tracks.iter().find(|t| t.id == id && desktop_tracklist::available(t)).cloned()
    }

    fn tracklist_slot_protected(&self, id: u64) -> bool {
        self.session_metadata.as_ref().is_some_and(|s| s.sync_track_slots.contains_key(&id))
    }

    fn waypoint_slot_protected(&self, id: u64) -> bool {
        self.session_metadata.as_ref().is_some_and(|s| s.sync_waypoint_slots.contains_key(&id))
    }

    fn waypoint_protected(&self, waypoint: &Waypoint) -> bool {
        matches!(&waypoint.source, FileSource::Synced { .. }) || self.waypoint_slot_protected(waypoint.id)
    }

    fn waypoint_properties_writable(&self) -> bool {
        self.waypoint_edit.as_ref().is_some_and(|edit| !edit.readonly()
            && (edit.is_new() || !self.waypoint_slot_protected(edit.id())))
    }

    fn commit_existing_waypoint_edit(&mut self, edit: desktop_waypoint_properties::WaypointEdit) -> bool {
        // Recheck the live slot, not only the protection captured at opening.
        if edit.is_new() || self.waypoint_slot_protected(edit.id()) { return false; }
        let before = self.history_snapshot("waypoint-properties");
        if !edit.commit(&mut self.waypoints) { return false; }
        self.record_history(before);
        self.waypoint_centers = self.waypoints.iter().map(|w| center_of([(w.lat, w.lon)])).collect();
        true
    }

    // Context EditTrack is an explicit object-selection action, not an
    // expansion of D scope. Empty tracks have no editable vertices.
    fn context_track_edit_allowed(&self, id: u64) -> bool {
        !self.tracklist_slot_protected(id) && self.tracks.iter().any(|t| t.id == id
            && t.area.is_none() && !matches!(&t.source, FileSource::Synced { .. })
            && t.segments.iter().any(|s| !s.points.is_empty()))
    }

    /// The caller first completes the normal tool transition, without
    /// holding a state borrow, and then revalidates the captured ID.
    /// Return whether visibility changed; selection alone is not history.
    fn begin_context_track_edit(&mut self, id: u64) -> Option<bool> {
        if self.drawing.is_some() || !self.context_track_edit_allowed(id) { return None; }
        let track = self.tracks.iter_mut().find(|t| t.id == id)?;
        let revealed = !track.visible;
        if revealed { Arc::make_mut(track).visible = true; }
        // A table on a different track would otherwise restrict D to that
        // track. Keep the matching table, but revoke its old action token.
        if self.tracklist.active_track_id().is_some_and(|open| open != id) {
            self.tracklist.close();
        }
        self.selection = Selection::default();
        self.selection.tracks.insert(id);
        self.last_track_clicked = None;
        self.last_waypoint_clicked = None; self.waypoint_measure_destination = None;
        self.sidebar_double_click.reset();
        self.map_vertices.clear();
        self.tracklist.after_history_restore(&self.tracks, &mut self.selection);
        self.publish_selection();
        Some(revealed)
    }

    fn area_edit_allowed(&self,id:u64)->bool {
        !self.tracklist_slot_protected(id) && self.tracks.iter().any(|t|t.id==id
            && !matches!(&t.source,FileSource::Synced{..}) && desktop_areas::editable_area(t))
    }

    // Conversion is a whole-object, explicitly targeted command. It is
    // independent of the selected vertices and never rebuilds the contour.
    fn area_conversion_allowed(&self, id: u64) -> bool {
        self.drawing.is_none() && self.circle_draft.is_none() && self.polygon_draft.is_empty()
            && self.area_edit.is_none() && self.polygon_edit_draft.is_none()
            && self.track_edit.is_none() && self.waypoint_edit.is_none() && self.waypoint_projection.is_none()
            && !self.tracklist_slot_protected(id)
            && self.tracks.iter().any(|t| t.id == id && t.area.is_some()
                && !matches!(&t.source, FileSource::Synced { .. }))
    }

    fn convert_area_to_track(&mut self, id: u64) -> bool {
        if !self.area_conversion_allowed(id) { return false; }
        let Some(index) = self.tracks.iter().position(|t| t.id == id) else { return false; };
        let before = self.history_snapshot("area-to-track");
        // Match Iced: clear only AreaKind. Preserve the exact shared ring,
        // all metadata and style (including Polygon and fill), source and ID.
        Arc::make_mut(&mut self.tracks[index]).area = None;
        // Do not resurrect old vertex selections when an Area becomes editable.
        self.selection.points.retain(|&(track, _, _)| track != id);
        self.last_track_clicked = None;
        self.sidebar_double_click.reset();
        self.record_history(before);
        true
    }

    fn selected_area_edit_id(&self)->Option<u64> {
        if !self.selection.waypoints.is_empty() || self.selection.tracks.len()!=1 {return None;}
        let id=*self.selection.tracks.iter().next()?;
        (self.area_edit_allowed(id) && self.tracks.iter().any(|t|t.id==id&&t.visible)).then_some(id)
    }

    fn area_edit_current(&self)->bool {
        !self.area_edit_invalid && self.area_edit.as_ref().is_some_and(|source| {
            source.visible && self.selection.waypoints.is_empty() && self.selection.tracks.len()==1
                && self.selection.tracks.contains(&source.id) && !self.tracklist_slot_protected(source.id)
                && !matches!(&source.source,FileSource::Synced{..})
                && self.tracks.iter().any(|t|Arc::ptr_eq(t,source))
        })
    }

    fn begin_area_edit(&mut self,id:u64,explicit:bool)->Option<bool> {
        if self.area_edit.is_some() || self.circle_draft.is_some() || self.drawing.is_some()
            || !self.polygon_draft.is_empty() || !self.area_edit_allowed(id)
            || (!explicit && self.selected_area_edit_id()!=Some(id)) {return None;}
        let track=self.tracks.iter_mut().find(|t|t.id==id)?;
        let circle=desktop_areas::CircleDraft::from_track(track);
        let polygon=desktop_areas::PolygonEditDraft::from_track(track);
        if circle.is_none() && polygon.is_none() {return None;}
        let revealed=!track.visible;
        if revealed {Arc::make_mut(track).visible=true;}
        self.area_edit=Some(track.clone());self.area_edit_invalid=false;self.circle_draft=circle;self.polygon_edit_draft=polygon;
        self.tracklist.close();
        self.selection=Selection::default();self.selection.tracks.insert(id);
        self.last_track_clicked=None;self.last_waypoint_clicked=None;self.waypoint_measure_destination=None;self.sidebar_double_click.reset();
        self.map_vertices.clear();self.publish_selection();
        Some(revealed)
    }

    fn finish_area_edit(&mut self)->Result<bool,DrawError> {
        if !self.area_edit_current() || self.tracks.len()!=self.track_centers.len() {return Err(DrawError::Stale);}
        let source=self.area_edit.as_ref().ok_or(DrawError::Stale)?;
        let (kind,ring,changed)=if let Some(draft)=self.polygon_edit_draft.as_ref() {
            let ring=draft.prepared().ok_or(DrawError::TooShort)?;
            let changed=draft.points!=foxy_core::map::hit::area_vertices(source);
            (foxy_core::domain::AreaKind::Polygon,ring,changed)
        } else {
            let (kind,ring)=self.circle_draft.as_ref().and_then(|d|d.prepared()).ok_or(DrawError::Invalid)?;
            let changed=source.area.as_ref()!=Some(&kind);
            (kind,ring,changed)
        };
        let id=source.id;
        // An unchanged Area keeps its exact stored contour and any imported
        // metadata; merely entering the editor is not an edit.
        if changed {
            let index=self.tracks.iter().position(|t|Arc::ptr_eq(t,source)).ok_or(DrawError::Stale)?;
            let mut candidate=source.as_ref().clone();
            foxy_core::domain::install_area_geometry(&mut candidate,kind,ring);
            let center=center_of(candidate.segments.iter().flat_map(|seg|seg.points.iter()).map(|p|(p.lat,p.lon)));
            let before=self.history_snapshot("area-edit");
            self.tracks[index]=Arc::new(candidate);self.track_centers[index]=center;
            self.selection.points.retain(|&(t,_,_)|t!=id);
            self.record_history(before);
        }
        self.cancel_area_edit();
        Ok(changed)
    }

    fn cancel_area_edit(&mut self) {
        self.area_edit=None;self.area_edit_invalid=false;self.circle_draft=None;self.polygon_edit_draft=None;
    }

    fn discard_area_edit(&mut self,ui:&DesktopWindow) {
        self.cancel_area_edit();
        self.area_layer.clear_circle(ui);
        self.sync_map_vertices();self.publish_tracklist_edit_controls(ui);
        self.invalidate_geometry(ui);
    }

    fn cleanup_allowed(&self, id: u64) -> bool {
        self.tracks.iter().any(|t| t.id == id && t.area.is_none() &&
            (self.cleanup_diagnostics || (!self.tracklist_slot_protected(id)
                && !matches!(&t.source, FileSource::Synced { .. }))))
    }

    /// Keyboard Clean/Inspect must use the live single-object selection,
    /// not a stale UI row or the currently open TrackList.
    fn selected_cleanup_target(&self) -> Option<u64> {
        let id = self.tracks.get(self.single_selected_index(true)?)?.id;
        self.cleanup_allowed(id).then_some(id)
    }

    /// Run the existing ordinary pipeline synchronously, as in Iced. Prepare
    /// all geometry before committing history; review indices are applied
    /// separately AFTER the live table has discarded its old geometry.
    fn apply_cleanup(&mut self, id: u64) -> Result<CleanupPlan, TrackListEditError> {
        let index = self.tracks.iter().position(|t| t.id == id).ok_or(TrackListEditError::StaleGeometry)?;
        let source = &self.tracks[index];
        if source.area.is_some() { return Err(TrackListEditError::RequiresLine); }
        if self.tracklist_slot_protected(id) || matches!(&source.source, FileSource::Synced { .. }) {
            return Err(TrackListEditError::ProtectedTrack);
        }
        if self.track_centers.len() != self.tracks.len() { return Err(TrackListEditError::StaleGeometry); }
        let mut plan = cleanup::prepare_cleanup(source);
        if let (Some(history), Some(track)) = (plan.history, plan.replacement.take()) {
            let center = center_of(track.segments.iter().flat_map(|seg| seg.points.iter()).map(|p| (p.lat,p.lon)));
            let before = self.history_snapshot(desktop_cleanup::history_key(history));
            self.tracks[index] = Arc::new(track);
            self.track_centers[index] = center;
            self.selection.points.clear();
            self.selection.tracks.clear();
            self.selection.tracks.insert(id);
            self.tracklist.reset_anchor();
            self.last_track_clicked = None;
            self.last_waypoint_clicked = None; self.waypoint_measure_destination = None;
            self.sidebar_double_click.reset();
            self.record_history(before);
        }
        Ok(plan)
    }

    /// Review suggestions must never be mixed with each other or with old
    /// point selections. Match Iced's ordinary Clean selection semantics.
    fn apply_cleanup_review(&mut self, id: u64, plan: &mut CleanupPlan) {
        if plan.review.is_none() { return; }
        self.selection.points = std::mem::take(&mut plan.review_points);
        self.selection.tracks.clear();
        self.selection.tracks.insert(id);
        self.tracklist.reset_anchor();
        self.last_track_clicked = None;
        self.last_waypoint_clicked = None; self.waypoint_measure_destination = None;
        self.sidebar_double_click.reset();
    }

    fn publish_tracklist_edit_controls(&self, ui: &DesktopWindow) {
        let locked = self.tracklist.active_track_id().is_some_and(|id| self.tracklist_slot_protected(id));
        let busy = tracklist_busy(ui);
        self.tracklist.edit_controls(&self.tracks, locked, busy);
        ui.set_selected_area_edit_available(!busy && self.selected_area_edit_id().is_some());
        let token = if busy || self.area_edit.is_some() { None } else { self.map_vertex_token() };
        let token: slint::SharedString = token.map(|r| r.to_string()).unwrap_or_default().into();
        if ui.get_tracklist_vertex_token() != token { ui.set_tracklist_vertex_token(token); }
    }

    fn sync_tracklist(&mut self, ui: &DesktopWindow) {
        self.tracklist.sync(&self.tracks, &mut self.selection, ui.get_english(), ui.get_dark_mode());
        self.sync_map_vertices();
        self.publish_tracklist_edit_controls(ui);
    }

    /// The caller validates the live window/revision and parent operation
    /// guard. The transaction is synchronous; no prepared geometry is kept.
    fn apply_tracklist_edit(&mut self, table: &TrackTable, command: TrackListEditCommand)
        -> Result<(usize, Option<SegmentStitch>), TrackListEditError> {
        let id = table.source_track().id;
        let index = self.tracks.iter().position(|t| t.id == id).ok_or(TrackListEditError::StaleGeometry)?;
        if self.tracklist_slot_protected(id) { return Err(TrackListEditError::ProtectedTrack); }
        if self.track_centers.len() != self.tracks.len() { return Err(TrackListEditError::StaleGeometry); }
        let prepared = prepare_tracklist_edit(table, &self.tracks[index], &self.selection, command)?;
        let center = center_of(prepared.track.segments.iter()
            .flat_map(|seg| seg.points.iter()).map(|p| (p.lat, p.lon)));
        let before = self.history_snapshot(tracklist_history_key(command));
        self.tracks[index] = Arc::new(prepared.track);
        self.track_centers[index] = center;
        // Source indices have changed even if some still fall in range.
        // Preserve selections on unrelated objects and tracks.
        self.selection.points.retain(|&(track, _, _)| track != id);
        self.record_history(before);
        Ok((prepared.affected, prepared.stitch))
    }

    /// D structural edits use exactly the current map permission token, not
    /// all point keys in Selection. Prepare every replacement before any
    /// source or history is changed, without opening/building a TrackTable.
    fn apply_map_point_edit(&mut self, revision: &str, command: TrackListEditCommand)
        -> Result<usize, TrackListEditError> {
        use TrackListEditError::*;
        if !matches!(command, TrackListEditCommand::Delete { .. }
            | TrackListEditCommand::Break | TrackListEditCommand::Join) { return Err(InvalidSelection); }
        let scope = self.map_vertex_scope(revision).ok_or(StaleGeometry)?;
        if scope.is_empty() || !scope.is_subset(&self.selection.tracks) { return Err(InvalidSelection); }
        if self.track_centers.len() != self.tracks.len() { return Err(StaleGeometry); }
        let mut by_track = std::collections::HashMap::<u64, HashSet<(usize, usize)>>::new();
        for &(id, seg, point) in &self.selection.points {
            if scope.contains(&id) { by_track.entry(id).or_default().insert((seg, point)); }
        }
        let mut replacements = Vec::new();
        let mut affected = 0usize;
        for (index, current) in self.tracks.iter().enumerate() {
            let Some(keys) = by_track.remove(&current.id) else { continue; };
            if !current.visible || current.area.is_some() { return Err(StaleGeometry); }
            if self.tracklist_slot_protected(current.id) { return Err(ProtectedTrack); }
            match prepare_track_point_edit(current, &keys, command) {
                Ok(edit) => {
                    let center = center_of(edit.track.segments.iter()
                        .flat_map(|seg| seg.points.iter()).map(|p| (p.lat, p.lon)));
                    affected += edit.affected;
                    replacements.push((index, Arc::new(edit.track), center));
                }
                // A track may contain selected points but no eligible link.
                // Keep its geometry and selection unchanged.
                Err(NoEffect) => continue,
                Err(error) => return Err(error),
            }
        }
        if !by_track.is_empty() { return Err(StaleGeometry); }
        if replacements.is_empty() { return Err(NoEffect); }
        let before = self.history_snapshot(tracklist_history_key(command));
        let changed: HashSet<_> = replacements.iter().map(|(_, t, _)| t.id).collect();
        for (index, track, center) in replacements {
            self.tracks[index] = track;
            self.track_centers[index] = center;
        }
        self.selection.points.retain(|&(id, _, _)| !changed.contains(&id));
        self.sidebar_double_click.reset();
        self.record_history(before);
        Ok(affected)
    }

    /// Iced applies the filter to the selected tracks as a batch, excluding
    /// Areas. In Slint reject the entire batch if any source is stale or
    /// managed, rather than silently simplifying a subset.
    fn simplification_selection(&self) -> Result<(), TrackListEditError> {
        self.simplification_targets(&self.selection.tracks)
    }

    fn simplification_targets(&self, ids: &HashSet<u64>) -> Result<(), TrackListEditError> {
        if ids.is_empty() { return Err(TrackListEditError::InvalidSelection); }
        if self.track_centers.len() != self.tracks.len() { return Err(TrackListEditError::StaleGeometry); }
        let mut found = 0;
        for track in &self.tracks {
            if !ids.contains(&track.id) { continue; }
            found += 1;
            if track.area.is_some() { return Err(TrackListEditError::RequiresLine); }
            if self.tracklist_slot_protected(track.id) || matches!(&track.source, FileSource::Synced { .. }) {
                return Err(TrackListEditError::ProtectedTrack);
            }
        }
        if found != ids.len() { return Err(TrackListEditError::StaleGeometry); }
        Ok(())
    }

    fn apply_simplification(&mut self, tolerance_m: f64) -> Result<(usize, usize, usize), TrackListEditError> {
        let ids = self.selection.tracks.clone();
        self.apply_simplification_targets(&ids, tolerance_m)
    }

    fn apply_simplification_targets(&mut self, ids: &HashSet<u64>, tolerance_m: f64) -> Result<(usize, usize, usize), TrackListEditError> {
        self.simplification_targets(ids)?;
        let tolerance_m = normalize_simplify_tolerance(tolerance_m).ok_or(TrackListEditError::InvalidSelection)?;
        if self.drawing.is_some() { return Err(TrackListEditError::InvalidSelection); }
        // One history entry for the entire selection, even if the existing
        // filter only clears needs_simplification (matching Iced).
        let before = self.history_snapshot("track-simplify");
        let (mut original_count, mut retained_count) = (0usize, 0usize);
        for (index, track) in self.tracks.iter_mut().enumerate() {
            if !ids.contains(&track.id) { continue; }
            original_count += track.segments.iter().map(|s| s.points.len()).sum::<usize>();
            let track = Arc::make_mut(track);
            simplify::simplify_track(track, tolerance_m);
            retained_count += track.cached_points;
            self.track_centers[index] = center_of(track.segments.iter()
                .flat_map(|seg| seg.points.iter()).map(|p| (p.lat, p.lon)));
        }
        // Old source keys may now denote different fixes. Unrelated points
        // and object selections must not be changed by this command.
        self.selection.points.retain(|&(id, _, _)| !ids.contains(&id));
        if self.tracklist.active_track_id().is_some_and(|id| ids.contains(&id)) {
            self.tracklist.reset_anchor();
        }
        self.sidebar_double_click.reset();
        self.last_track_clicked = None;
        self.last_waypoint_clicked = None; self.waypoint_measure_destination = None;
        self.record_history(before);
        Ok((ids.len(), original_count, retained_count))
    }

    fn merge_selection(&self) -> Result<(), TrackListEditError> {
        self.simplification_selection()?;
        if self.selection.tracks.len() < 2 { return Err(TrackListEditError::InvalidSelection); }
        Ok(())
    }

    fn segment_split_selection(&self) -> Result<(usize, u64), TrackListEditError> {
        use TrackListEditError::*;
        self.simplification_selection()?;
        let index = self.single_selected_index(true).ok_or(InvalidSelection)?;
        let count = self.tracks[index].segments.len();
        if count <= 1 { return Err(NoEffect); }
        let (first, _) = self.next_local_object_id().ok_or(InvalidSelection)?;
        first.checked_add(u64::try_from(count - 1).map_err(|_| InvalidSelection)?)
            .ok_or(InvalidSelection)?;
        Ok((index, first))
    }

    fn apply_merge_tracks(&mut self) -> Result<usize, TrackListEditError> {
        use TrackListEditError::*;
        self.merge_selection()?;
        if self.drawing.is_some() { return Err(InvalidSelection); }
        let merged = foxy_core::domain::merge_tracks_in_order(self.tracks.iter()
            .filter(|t| self.selection.tracks.contains(&t.id)).map(|t| t.as_ref())).ok_or(InvalidSelection)?;
        let target = merged.id;
        let affected = self.selection.tracks.clone();
        let center = center_of(merged.segments.iter().flat_map(|s| s.points.iter()).map(|p| (p.lat,p.lon)));
        let before = self.history_snapshot("track-merge");
        // Prepare the result before mutating; preserve unrelated Arc identities
        // and the relative list order of all remaining objects.
        let mut tracks = Vec::with_capacity(self.tracks.len() - affected.len() + 1);
        let mut centers = Vec::with_capacity(tracks.capacity());
        let merged = Arc::new(merged);
        for (track, old_center) in self.tracks.iter().zip(&self.track_centers) {
            if track.id == target { tracks.push(merged.clone()); centers.push(center); }
            else if !affected.contains(&track.id) { tracks.push(track.clone()); centers.push(*old_center); }
        }
        self.next_id = self.local_id_floor();
        self.tracks = tracks;
        self.track_centers = centers;
        self.selection.tracks = HashSet::from([target]);
        self.selection.points.retain(|&(id, _, _)| !affected.contains(&id));
        if self.tracklist.active_track_id().is_some_and(|id| affected.contains(&id)) {
            self.tracklist.reset_anchor();
        }
        self.tracklist.retire_unavailable(&self.tracks, &mut self.selection);
        self.last_track_clicked = None;
        self.sidebar_double_click.reset();
        self.record_history(before);
        Ok(affected.len())
    }

    fn apply_split_by_segments(&mut self) -> Result<usize, TrackListEditError> {
        use TrackListEditError::*;
        let (index, first_new_id) = self.segment_split_selection()?;
        if self.drawing.is_some() { return Err(InvalidSelection); }
        let id = self.tracks[index].id;
        let (parts, next) = foxy_core::domain::split_track_by_segments(&self.tracks[index], first_new_id)
            .ok_or(InvalidSelection)?;
        let count = parts.len();
        let centers: Vec<_> = parts.iter().map(|track| center_of(track.segments.iter()
            .flat_map(|s| s.points.iter()).map(|p| (p.lat,p.lon)))).collect();
        let before = self.history_snapshot("track-split-segments");
        drop(self.tracks.splice(index..=index, parts.into_iter().map(Arc::new)));
        drop(self.track_centers.splice(index..=index, centers));
        self.next_id = next;
        // Iced clears the track selection after a split. Do not retain
        // any old point keys on the first (ID-preserving) result.
        self.selection.tracks.clear();
        self.selection.points.retain(|&(track, _, _)| track != id);
        if self.tracklist.active_track_id() == Some(id) { self.tracklist.close(); }
        self.last_track_clicked = None;
        self.sidebar_double_click.reset();
        self.record_history(before);
        Ok(count)
    }

    fn current_split_index(&self, target: &desktop_context::SplitTarget) -> Result<usize, TrackListEditError> {
        use TrackListEditError::*;
        let id = target.vertex.track_id;
        let index = self.tracks.iter().position(|t| t.id == id).ok_or(StaleGeometry)?;
        let track = &self.tracks[index];
        if self.tracklist_slot_protected(id) || matches!(&track.source,FileSource::Synced { .. }) { return Err(ProtectedTrack); }
        if track.area.is_some() { return Err(RequiresLine); }
        if self.track_centers.len() != self.tracks.len() || !track.visible || !Arc::ptr_eq(track,&target.source) {
            return Err(StaleGeometry);
        }
        if !foxy_core::domain::can_split_track_at_vertex(track,target.vertex.segment,target.vertex.point) { return Err(NoEffect); }
        Ok(index)
    }

    /// An explicit map context action targets one track independently of the
    /// D selection scope. Do not change any unrelated object or point keys.
    fn apply_split_at(&mut self, target: &desktop_context::SplitTarget, english: bool) -> Result<(), TrackListEditError> {
        use TrackListEditError::*;
        if self.drawing.is_some() { return Err(InvalidSelection); }
        let index = self.current_split_index(target)?;
        let id = target.vertex.track_id;
        let (new_id, _) = self.next_local_object_id().ok_or(InvalidSelection)?;
        let name = format!("{}_{}", self.tracks[index].name, if english { "Segment2" } else { "Сегмент2" });
        let (first, second, next) = foxy_core::domain::split_track_at_vertex(&self.tracks[index],
            target.vertex.segment,target.vertex.point,new_id,name).ok_or(InvalidSelection)?;
        let center = |track: &Track| center_of(track.segments.iter().flat_map(|s| s.points.iter()).map(|p| (p.lat,p.lon)));
        let first_center = center(&first);
        let second_center = center(&second);
        let before = self.history_snapshot("track-split-here");
        self.tracks[index] = Arc::new(first);
        self.track_centers[index] = first_center;
        // Match Iced: the second result is appended to the list, unlike
        // Split by segments, which replaces the original in place.
        self.tracks.push(Arc::new(second));
        self.track_centers.push(second_center);
        self.next_id = next;
        self.selection.points.retain(|&(track, _, _)| track != id);
        if self.tracklist.active_track_id() == Some(id) { self.tracklist.close(); }
        self.last_track_clicked = None;
        self.sidebar_double_click.reset();
        self.record_history(before);
        Ok(())
    }

    fn single_selected_index(&self, track: bool) -> Option<usize> {
        if track { single_selected_index(self.tracks.iter().map(|t| t.id), &self.selection.tracks) }
        else { single_selected_index(self.waypoints.iter().map(|w| w.id), &self.selection.waypoints) }
    }

    /// Exactly two selected, currently existing waypoints, regardless of
    /// sidebar filtering or visibility. Last explicit WPT click is the
    /// destination; a marquee/select-all has no click order, so use list order.
    fn selected_waypoint_pair(&self) -> Option<(&Waypoint, &Waypoint)> {
        if self.selection.waypoints.len() != 2 { return None; }
        let mut points = self.waypoints.iter().filter(|w| self.selection.waypoints.contains(&w.id));
        let a = points.next()?.as_ref();
        let b = points.next()?.as_ref();
        if a.id == b.id || points.next().is_some() { return None; }
        if self.waypoint_measure_destination == Some(a.id) { Some((b, a)) }
        else { Some((a, b)) }
    }

    fn measure_waypoints(&self, declination: Option<f64>) -> Option<WaypointMeasurement<'_>> {
        let (from, to) = self.selected_waypoint_pair()?;
        if ![from, to].iter().all(|w| w.lat.abs() <= 90.0 && w.lon.abs() <= 180.0) { return None; }
        let distance_m = foxy_core::domain::haversine_m(from.lat, from.lon, to.lat, to.lon);
        if !distance_m.is_finite() { return None; }
        // Same initial true bearing and centre declination as Iced. A zero
        // length measurement or missing declination has no useful bearing.
        let magnetic_bearing = declination.filter(|d| d.is_finite() && distance_m > 0.0)
            .map(|d| foxy_core::map::magnetic_from_true(
                foxy_core::map::true_bearing(from.lat, from.lon, to.lat, to.lon), d))
            .filter(|a| a.is_finite());
        // The true bearing needs no declination; it is shown whenever the
        // measurement has positive length.
        let true_bearing = (distance_m > 0.0)
            .then(|| foxy_core::map::true_bearing(from.lat, from.lon, to.lat, to.lon))
            .map(foxy_core::map::normalize_bearing)
            .filter(|a| a.is_finite());
        Some(WaypointMeasurement { from, to, distance_m, magnetic_bearing, true_bearing })
    }

    fn publish_list_controls(&self, ui: &DesktopWindow, track: bool) {
        self.status_dirty.set(true);
        ui.set_vertices_selected(!self.selection.points.is_empty());
        ui.set_objects_selected(!self.selection.tracks.is_empty() || !self.selection.waypoints.is_empty());
        ui.set_upload_tracks_selected(!self.selection.tracks.is_empty());
        ui.set_upload_points_selected(!self.selection.waypoints.is_empty());
        ui.set_selected_area_edit_available(!tracklist_busy(ui) && self.selected_area_edit_id().is_some());
        let index = self.single_selected_index(track);
        if track {
            ui.set_tracks_selected_tracklist_available(index.is_some_and(|i| desktop_tracklist::available(&self.tracks[i])));
            ui.set_tracks_selected_cleanup_available(self.selected_cleanup_target().is_some());
            ui.set_tracks_selected_simplify_available(self.simplification_selection().is_ok());
            ui.set_tracks_selected_merge_available(self.merge_selection().is_ok());
            ui.set_tracks_selected_split_segments_available(self.segment_split_selection().is_ok());
        }
        let id = index.map(|i| if track { self.tracks[i].id } else { self.waypoints[i].id });
        let index = index.and_then(|i| i32::try_from(i).ok()).unwrap_or(-1);
        let id = id.map(|id| id.to_string()).unwrap_or_default();
        if track {
            ui.set_tracks_selected_index(index);
            ui.set_tracks_selected_id(id.into());
        } else {
            ui.set_waypoints_selected_index(index);
            ui.set_waypoints_selected_id(id.into());
            ui.set_waypoints_measure_available(self.selected_waypoint_pair().is_some());
        }
    }

    fn publish_list(&self, ui: &DesktopWindow, track: bool) {
        self.publish_history(ui);
        ui.set_visible_objects(self.tracks.iter().any(|t| t.visible)
            || self.waypoints.iter().any(|w| w.visible));
        self.publish_list_controls(ui, track);
        if track {
            ui.set_track_grouping(match self.track_groups.mode {
                GroupMode::Flat => 0, GroupMode::Date => 1, GroupMode::Transport => 2,
            });
            ui.set_tracks_count(i32::try_from(self.tracks.len()).unwrap_or(i32::MAX));
            ui.set_tracks_all_visible(self.tracks.iter().all(|t| t.visible));
            self.publish_track_rows();
        } else {
            ui.set_waypoint_grouping(match self.waypoint_groups.mode {
                WaypointMode::Flat => 0, WaypointMode::Date => 1, WaypointMode::Category => 2,
            });
            ui.set_waypoints_count(i32::try_from(self.waypoints.len()).unwrap_or(i32::MAX));
            ui.set_waypoints_all_visible(self.waypoints.iter().all(|w| w.visible));
            self.publish_waypoint_rows();
        }
    }

    fn publish_selection(&mut self) {
        if self.area_edit.is_some() && !self.area_edit_current() {self.area_edit_invalid=true;}
        self.tracklist.reconcile(&self.tracks, &self.selection);
        if !self.sync_map_vertices() { self.map_vertices.refresh_selection(&self.selection); }
        self.publish_object_selection();
    }

    // SharedSegments keeps the vertex buffers shared even in a styled copy.
    fn display_track(&self, source: &Arc<Track>) -> Arc<Track> {
        let track = self.track_edit.as_ref().filter(|e| e.id() == source.id)
            .map(|e| e.render_track()).unwrap_or(source);
        foxy_services::track_display::render_track(track, &self.display_colors)
    }

    fn sync_selection_layer(&mut self) {
        if !self.display_colors.is_empty() {
            let selected: Vec<_> = self.tracks.iter()
                .filter(|t| t.visible && self.selection.tracks.contains(&t.id))
                .filter(|t| self.area_edit.as_ref().is_none_or(|a| a.id != t.id))
                .map(|t| self.display_track(t)).collect();
            self.selection_layer.sync(&self.selection.tracks, &selected, None);
            return;
        }
        if let Some(source)=self.area_edit.as_ref() {
            let mut ids=self.selection.tracks.clone();ids.remove(&source.id);
            self.selection_layer.sync(&ids,&self.tracks,self.track_edit.as_ref().map(|edit|edit.render_track()));
        } else { self.selection_layer.sync(&self.selection.tracks,&self.tracks,self.track_edit.as_ref().map(|edit|edit.render_track())); }
    }

    fn publish_object_selection(&mut self) {
        self.status_dirty.set(true);
        self.sync_selection_layer();
        self.waypoint_labels.set_selected(&self.selection.waypoints);
        publish_selected_rows(&self.track_rows, &self.selection.tracks);
        publish_selected_rows(&self.waypoint_rows, &self.selection.waypoints);
    }

    fn grouped(&self, track: bool) -> bool {
        if track { self.track_groups.mode != GroupMode::Flat }
        else { self.waypoint_groups.mode != WaypointMode::Flat }
    }

    fn select_object(&mut self, track: bool, id: u64, ctrl: bool, shift: bool) -> bool {
        let (query, anchor) = if track { (&self.tracks_query, self.last_track_clicked) }
            else { (&self.waypoints_query, self.last_waypoint_clicked) };
        if shift && self.grouped(track) {
            // Folders have no object ID. Follow the actual expanded, filtered order.
            let model = if track { &self.track_rows } else { &self.waypoint_rows };
            let ids: Vec<u64> = model.iter()
                .filter_map(|row| row.object_id.as_str().parse().ok()).collect();
            let selected = if track { &mut self.selection.tracks } else { &mut self.selection.waypoints };
            if !foxy_core::selection::extend_sidebar_range(&ids, anchor, id, selected) {
                return false;
            }
        } else if !select_sidebar_click(&mut self.selection, &self.tracks, &self.waypoints,
            !track, id, query, anchor, ctrl, shift) { return false; }
        if track { self.last_track_clicked = Some(id); }
        else { self.last_waypoint_clicked = Some(id); self.waypoint_measure_destination = Some(id); }
        self.publish_selection();
        true
    }

    // Hit the complete current session, not the filtered sidebar model or
    // a stale rendered frame. None means empty space; the gesture owner
    // may start a marquee.
    fn select_map_at(&mut self, v: Viewport, c: Camera, x: f64, y: f64,
        ctrl: bool, shift: bool) -> Option<(bool, u64, bool)> {
        if !(x >= 0.0 && x < v.w && y >= 0.0 && y < v.h) { return None; }
        self.sidebar_double_click.reset();
        let hit = hit_session_object(&mut self.map_hit_index, &self.tracks,
            &self.waypoints, c.projection(v), (x, y))?;
        let (track, id) = match hit {
            SessionObjectHit::Waypoint(w) => (false, w.id),
            SessionObjectHit::Track(TrackHit::Line(h)) => (true, h.track_id),
            SessionObjectHit::Track(TrackHit::AreaInterior { track_id }) => (true, track_id),
        };
        let selected = select_map_object(&mut self.selection, !track, id, ctrl, shift);
        // A map click must not become a sidebar double click or introduce a
        // hidden filter-dependent range anchor.
        self.last_track_clicked = None;
        self.last_waypoint_clicked = None;
        if !track && selected { self.waypoint_measure_destination = Some(id); }
        else if self.waypoint_measure_destination.is_some_and(|id| !self.selection.waypoints.contains(&id)) {
            self.waypoint_measure_destination = None;
        }
        self.publish_selection();
        Some((track, id, selected))
    }

    /// S (or explicit selection in the object list) defines the edit scope.
    /// No selected eligible track means no vertex gesture, never all tracks.
    /// An open TrackList still restricts map editing to its own selected line.
    fn standalone_vertex_sources(&self) -> Vec<Arc<Track>> {
        if self.tracklist.active_track_id().is_some() {return Vec::new();}
        self.tracks.iter().filter(|t|t.visible && t.area.is_none()
            && self.selection.tracks.contains(&t.id)
            && t.segments.iter().any(|s|!s.points.is_empty())).cloned().collect()
    }

    fn sync_map_vertices(&mut self) -> bool {
        let sources=self.standalone_vertex_sources();
        self.map_vertices.sync(&sources,&self.selection)
    }

    fn map_vertex_token(&self) -> Option<u64> {
        if let Some(id)=self.tracklist.active_track_id() {
            if !self.selection.tracks.contains(&id) {return None;}
            self.tracklist.map_token(&self.tracks)?.checked_mul(2)
        } else {
            let sources=self.standalone_vertex_sources();
            if !self.map_vertices.matches(&sources) {return None;}
            self.map_vertices.token()
        }
    }

    /// Reject a stale generation or invalid scope rather than treating it
    /// as empty space. Even tokens belong to the table, odd to the map.
    fn map_vertex_scope(&self,revision:&str)->Option<HashSet<u64>> {
        let token=revision.parse::<u64>().ok()?;
        if self.map_vertex_token()!=Some(token) {return None;}
        if token%2==0 {
            if !self.tracklist.action_is_current(&self.tracks,&(token/2).to_string()) {return None;}
            Some(HashSet::from([self.tracklist.active_track_id()?]))
        } else {Some(self.map_vertices.ids().clone())}
    }

    /// Read-only hit query using original geometry and logical-pixel radius.
    /// Outer None means invalid, inner None means genuine empty map.
    fn map_vertex_hit(&mut self, v: Viewport, c: Camera, x: f64, y: f64,
        revision: &str) -> Option<Option<VertexHit>> {
        if !(x >= 0.0 && x < v.w && y >= 0.0 && y < v.h) { return None; }
        let ids = self.map_vertex_scope(revision)?;
        Some(self.map_hit_index.hit_vertex(&self.tracks, &ids,
            c.projection(v), (x,y)).hit)
    }

    fn select_map_vertex(&mut self, v: Viewport, c: Camera, x: f64, y: f64,
        revision: &str, ctrl: bool, shift: bool) -> bool {
        let Some(hit) = self.map_vertex_hit(v,c,x,y,revision) else { return false; };
        let previous_count = self.selection.tracks.len();
        let token = revision.parse::<u64>().expect("validated map token");
        let changed = if token % 2 == 0 {
            self.tracklist.map_click(&self.tracks, &mut self.selection, &(token / 2).to_string(), hit.as_ref(), ctrl, shift)
        } else {
            self.map_vertices.click(&mut self.selection, hit.as_ref(), ctrl, shift)
        };
        if !changed { return false; }
        self.finish_tracklist_map_selection(previous_count);
        true
    }

    /// Plain D-click on a real source edge, after the same vertex-hit test
    /// used by selection. Only the current table or selected visible lines
    /// may be edited. A miss or existing vertex keeps the old click behavior.
    fn apply_map_vertex_insert(&mut self, v: Viewport, c: Camera, point: (f64,f64), revision: &str)
        -> Result<Option<foxy_core::map::hit::VertexRef>, TrackListEditError> {
        use foxy_core::{map::hit::LineElement, tracklist::prepare_track_point_insert};
        use TrackListEditError::*;
        if !(0.0..v.w).contains(&point.0) || !(0.0..v.h).contains(&point.1) { return Err(StaleGeometry); }
        let scope = self.map_vertex_scope(revision).ok_or(StaleGeometry)?;
        if !scope.is_subset(&self.selection.tracks) || self.track_centers.len() != self.tracks.len() {
            return Err(StaleGeometry);
        }
        let projection = c.projection(v);
        if self.map_hit_index.hit_vertex(&self.tracks, &scope, projection, point).hit.is_some() {
            return Ok(None);
        }
        let Some(hit) = self.map_hit_index.checked_hit_line_in(&self.tracks, &scope, projection, point) else {
            return Ok(None);
        };
        let edge = hit.hit();
        if !matches!(edge.element, LineElement::Edge { t, .. } if 0.0 < t && t < 1.0) {
            return Ok(None);
        }
        let id = edge.track_id;
        if self.tracklist_slot_protected(id) { return Err(ProtectedTrack); }
        let index = self.tracks.iter().position(|t| t.id == id).ok_or(StaleGeometry)?;
        let (replacement, vertex) = match prepare_track_point_insert(&self.tracks[index], &hit, v) {
            Ok(result) => result,
            Err(NoEffect) => return Ok(None),
            Err(error) => return Err(error),
        };
        let center = center_of(replacement.segments.iter()
            .flat_map(|seg| seg.points.iter()).map(|p| (p.lat, p.lon)));
        let before = self.history_snapshot("vertex-insert");
        self.tracks[index] = Arc::new(replacement);
        self.track_centers[index] = center;
        // A plain click replaces point selection in the edit scope. Old
        // indices on the changed track must never select the shifted points.
        self.selection.points.retain(|&(id,_,_)| !scope.contains(&id));
        self.selection.points.insert(vertex.into());
        self.sidebar_double_click.reset();
        self.last_track_clicked = None;
        self.last_waypoint_clicked = None;
        self.waypoint_measure_destination = None;
        self.record_history(before);
        Ok(Some(vertex))
    }

    fn begin_vertex_move(&mut self,press:VertexGesture,ctrl:bool)
        ->Result<desktop_map_vertices::VertexMoveBatch,TrackListEditError> {
        use TrackListEditError::*;
        let revision=press.revision.to_string();
        let ids=self.map_vertex_scope(&revision).ok_or(StaleGeometry)?;
        let hit=self.map_vertex_hit(press.viewport,press.camera,press.start.0,press.start.1,&revision)
            .flatten().ok_or(StaleGeometry)?;
        let source=self.tracklist_target(hit.vertex.track_id).ok_or(StaleGeometry)?;
        if hit.resolve_current(&source).is_none() {return Err(StaleGeometry);}
        desktop_map_vertices::VertexMoveBatch::new(&self.tracks,ids,&self.selection,hit.vertex,ctrl,
            |id|self.tracklist_slot_protected(id))
    }

    fn vertex_move_current(&self,batch:&desktop_map_vertices::VertexMoveBatch)->bool {
        batch.matches_selection(&self.selection)
            && batch.plans().iter().all(|plan|!self.tracklist_slot_protected(plan.source().id)
            && self.tracks.iter().any(|t|t.id==plan.source().id && plan.matches_source(t)))
    }

    /// Prepare all coordinate-only replacements first, then install them as
    /// one history transaction. Neither source nor selection can be partly
    /// published if any track is stale, protected or outside the XYZ world.
    fn apply_vertex_move(&mut self,batch:&desktop_map_vertices::VertexMoveBatch,delta:(f64,f64))
        ->Result<(Vec<Arc<Track>>,usize),TrackListEditError> {
        use TrackListEditError::*;
        if self.track_centers.len()!=self.tracks.len() {return Err(StaleGeometry);}
        // Preserve the single-source VertexMove validation order: a protected
        // or replaced source must be rejected before comparing its selection.
        // Preflight every moving source before preparing any geometry.
        let mut indices=Vec::with_capacity(batch.plans().len());
        for plan in batch.plans() {
            let id=plan.source().id;
            if self.tracklist_slot_protected(id) {return Err(ProtectedTrack);}
            let index=self.tracks.iter().position(|t|t.id==id).ok_or(StaleGeometry)?;
            let current=&self.tracks[index];
            if current.area.is_some() || matches!(&current.source,FileSource::Synced { .. }) {
                return Err(ProtectedTrack);
            }
            if !plan.matches_source(current) {return Err(StaleGeometry);}
            indices.push(index);
        }
        if !batch.matches_selection(&self.selection) {return Err(InvalidSelection);}
        let mut prepared=Vec::with_capacity(indices.len());
        for (plan,index) in batch.plans().iter().zip(indices) {
            let replacement=Arc::new(batch.prepare(plan,&self.tracks[index],delta)?);
            let center=center_of(replacement.segments.iter().flat_map(|seg|seg.points.iter()).map(|p|(p.lat,p.lon)));
            prepared.push((index,replacement,center));
        }
        let before=self.history_snapshot("vertex-move");
        let mut moved=Vec::with_capacity(prepared.len());
        for (index,replacement,center) in prepared {
            self.tracks[index]=replacement.clone();self.track_centers[index]=center;moved.push(replacement);
        }
        batch.publish_selection(&mut self.selection);
        self.last_track_clicked=None;self.last_waypoint_clicked=None;self.waypoint_measure_destination=None;self.sidebar_double_click.reset();
        self.record_history(before);
        Ok((moved,batch.len()))
    }

    /// Commit only on release. The rectangle result has source refs, not
    /// raster pixels or LOD indices. Query and apply in one controller borrow.
    fn select_map_vertex_rect(&mut self, v: Viewport, c: Camera, start: (f64,f64), end: (f64,f64),
        revision: &str, append: bool, subtract: bool) -> bool {
        let Some(rect) = map_drag_rect(v,start,end) else { return false; };
        let Some(ids) = self.map_vertex_scope(revision) else { return false; };
        let hits = {
            let count:usize = self.tracks.iter().filter(|t|ids.contains(&t.id)).map(|t|t.cached_points).sum();
            let _span = desktop_tracklist::GuiSpan::new("map_vertex_rect_query", if subtract { 2 } else if append { 1 } else { 0 }, count);
            self.map_hit_index.vertices_in_rect(&self.tracks, &ids, c.projection(v), rect)
        };
        let previous_count = self.selection.tracks.len();
        let token = revision.parse::<u64>().expect("validated map token");
        let changed = if token % 2 == 0 {
            self.tracklist.map_marquee(&self.tracks, &mut self.selection, &(token / 2).to_string(), &hits.vertices, append, subtract)
        } else {
            self.map_vertices.marquee(&mut self.selection, &hits.vertices, append, subtract)
        };
        if !changed { return false; }
        self.finish_tracklist_map_selection(previous_count);
        true
    }

    fn finish_tracklist_map_selection(&mut self, previous_count: usize) {
        self.sidebar_double_click.reset();
        self.last_track_clicked = None;
        self.last_waypoint_clicked = None; self.waypoint_measure_destination = None;
        if self.selection.tracks.len() != previous_count {
            self.sync_map_vertices();
            self.publish_object_selection();
        }
    }

    /// Commit a completed gesture, not a moving preview. Both corners are
    /// viewport-local logical pixels. A grabbed pointer may end outside the
    /// map; clamp to the same viewport edge as the visible rectangle.
    fn select_map_rect(&mut self, v: Viewport, c: Camera, start: (f64,f64), end: (f64,f64),
        append: bool, subtract: bool) -> Option<(Option<i32>,Option<i32>)> {
        let rect = map_drag_rect(v,start,end)?;
        let projection = c.projection(v);
        let hits = if subtract {
            self.map_hit_index.selected_objects_in_rect(&self.tracks,&self.waypoints,projection,rect,
                &self.selection.tracks,&self.selection.waypoints)
        } else {
            self.map_hit_index.objects_in_rect(&self.tracks,&self.waypoints,projection,rect,MarqueeMode::Contained)
        };
        select_map_marquee(&mut self.selection,&hits.tracks,&hits.waypoints,append,subtract);
        self.sidebar_double_click.reset();
        self.last_track_clicked = None;
        self.last_waypoint_clicked = None; self.waypoint_measure_destination = None;
        self.publish_selection();
        // A subtractive gesture never reveals a row. A filtered-out hit
        // must not redirect scrolling to an unrelated selected object.
        Some(if subtract { (None,None) } else {
            if self.track_groups.mode != GroupMode::Flat && !hits.tracks.is_empty()
                && first_hit_row(&self.track_rows, &hits.tracks).is_none() {
                let query = NameQuery::new(&self.tracks_query);
                let ids: HashSet<_> = hits.tracks.iter().copied().collect();
                if let Some(t) = self.tracks.iter().find(|t| ids.contains(&t.id) && query.matches(&t.name)) {
                    self.reveal_track_folder(t.id);
                }
            }
            if self.grouped(false) && !hits.waypoints.is_empty()
                && first_hit_row(&self.waypoint_rows, &hits.waypoints).is_none() {
                let query = NameQuery::new(&self.waypoints_query);
                let ids: HashSet<_> = hits.waypoints.iter().copied().collect();
                if let Some(id) = self.waypoints.iter().find(|p| ids.contains(&p.id) && query.matches(&p.name)).map(|p| p.id) {
                    if self.unfold_waypoint(id) { self.publish_waypoint_rows(); }
                }
            }
            (first_hit_row(&self.track_rows,&hits.tracks),
             first_hit_row(&self.waypoint_rows,&hits.waypoints))
        })
    }

    fn context_at(&mut self, v:Viewport, c:Camera, pointer:(f64,f64), english:bool,
        grid:impl FnOnce()->Option<WikiPoint>, wiki:impl FnOnce()->Option<WikiPoint>,
        place:impl FnOnce()->Option<desktop_context::PlaceTarget>) -> Option<desktop_context::Menu> {
        use desktop_context::{Menu, map_coordinates};
        if !(pointer.0>=0.0 && pointer.0<v.w && pointer.1>=0.0 && pointer.1<v.h) { return None; }
        let hit=hit_context(&mut self.map_hit_index,&self.tracks,&self.waypoints,
            c.projection(v),pointer,grid,wiki)?;
        let point=map_coordinates(v,c,pointer);
        Some(match hit {
            ContextHit::Waypoint(w) => {
                let w=self.waypoints.iter().find(|p|p.id==w.id && p.visible)?;
                let removable=self.deletion_targets(&HashSet::new(),&HashSet::from([w.id])).2==0;
                Menu::waypoint(w,english,removable)
            }
            ContextHit::Track(hit) => {
                let id=match hit { TrackHit::Line(h)=>h.track_id, TrackHit::AreaInterior{track_id}=>track_id };
                let t=self.tracks.iter().find(|t|t.id==id && t.visible)?;
                let removable=self.deletion_targets(&HashSet::from([id]),&HashSet::new()).2==0;
                let menu = Menu::track(t,point,english,removable,self.cleanup_diagnostics);
                if t.area.is_some() {
                    menu.capture_area_conversion(t)
                } else if removable && self.drawing.is_none() && self.next_local_object_id().is_some() {
                    menu.capture_split(t,c.projection(v),pointer)
                } else { menu }
            }
            ContextHit::Grid(p)|ContextHit::Wiki(p)=>Menu::reference(p,english),
            ContextHit::EmptyMap=>Menu::map(point,place(),english),
        })
    }

    fn take_map_context(&mut self, action:i32) -> Option<(desktop_context::Menu,desktop_context::Command)> {
        let menu=self.map_context.take()?;
        let command=menu.allowed(action)?;
        if let desktop_context::Target::Object{track,id}=&menu.target {
            let visible=if *track { self.tracks.iter().any(|t|t.id==*id && t.visible) }
                else { self.waypoints.iter().any(|w|w.id==*id && w.visible) };
            if !visible { return None; }
            // Revalidate protection at dispatch as well as when opening the
            // menu. The final deletion handler still checks it independently.
            if command == desktop_context::Command::Clean && (!*track || !self.cleanup_allowed(*id)) { return None; }
            if command == desktop_context::Command::EditTrack && (!*track || !self.context_track_edit_allowed(*id)) { return None; }
            if command == desktop_context::Command::EditArea && (!*track || !self.area_edit_allowed(*id)) { return None; }
            if command == desktop_context::Command::AreaToTrack {
                let source = menu.area_conversion_target.as_ref()?;
                if !*track || source.id != *id || !self.area_conversion_allowed(*id)
                    || !self.tracks.iter().any(|t| Arc::ptr_eq(t, source)) { return None; }
            }
            if command == desktop_context::Command::Split {
                let target = menu.split_target.as_ref()?;
                if !*track || target.vertex.track_id != *id || self.current_split_index(target).is_err()
                    || self.drawing.is_some() || self.next_local_object_id().is_none() { return None; }
            }
            if command == desktop_context::Command::Delete {
                let (tracks,waypoints) = if *track { (HashSet::from([*id]),HashSet::new()) }
                    else { (HashSet::new(),HashSet::from([*id])) };
                if self.deletion_targets(&tracks,&waypoints).2 != 0 { return None; }
            }
        }
        Some((menu,command))
    }

    fn select_all_or_clear(&mut self, all: bool, vertex_mode: bool) -> bool {
        // Ctrl/Cmd+A is a whole-object shortcut, not a D gesture. It must
        // never silently enlarge the explicitly chosen vertex edit scope.
        // Ctrl/Cmd+D remains an explicit global clear (only shrinks scope).
        if all && vertex_mode { return false; }
        self.sidebar_double_click.reset();
        self.tracklist.reset_anchor();
        self.selection = if all { selection_for_visible_objects(&self.tracks, &self.waypoints) }
            else { Selection::default() };
        self.last_track_clicked = None;
        self.last_waypoint_clicked = None; self.waypoint_measure_destination = None;
        self.publish_selection();
        true
    }

    fn filter(&mut self, ui: &DesktopWindow, track: bool, query: String) {
        self.sidebar_double_click.reset();
        if track {
            self.track_groups.restart_search();
            self.tracks_query = query;
        } else {
            self.waypoint_groups.restart_search();
            self.waypoints_query = query;
        }
        self.publish_list(ui, track);
    }

    // None means all objects of this kind, including filtered-out rows.
    // Resolve a stable ID before applying Solo: the legacy core command would
    // otherwise hide every object if given a stale ID.
    fn toggle(&mut self, track: bool, id: Option<u64>, solo: bool) -> bool {
        let command = if let Some(id) = id {
            let visible = if track { self.tracks.iter().find(|t| t.id == id).map(|t| t.visible) }
                else { self.waypoints.iter().find(|w| w.id == id).map(|w| w.visible) };
            let Some(visible) = visible else { return false; };
            if solo {
                let unchanged = if track { self.tracks.iter().all(|t| t.visible == (t.id == id)) }
                    else { self.waypoints.iter().all(|w| w.visible == (w.id == id)) };
                if unchanged { return false; }
                VisibilityCommand::Solo(id)
            } else { VisibilityCommand::Set { id, visible: !visible } }
        } else {
            if solo || (if track { self.tracks.is_empty() } else { self.waypoints.is_empty() }) { return false; }
            VisibilityCommand::ToggleAll
        };
        let before = solo.then(|| self.history_snapshot("solo"));
        if track { apply_track_visibility(&mut self.tracks, command); }
        else {
            apply_waypoint_visibility(&mut self.waypoints, command);
            self.waypoint_labels.invalidate();
        }
        if let Some(before) = before { self.record_history(before); }
        true
    }

    // Buttons and drag share the same transaction. The parallel center cache
    // must move in lockstep; no geometry traversal, cloning or selection changes.
    fn move_object_to(&mut self, track: bool, from: usize, to: usize) -> bool {
        self.sidebar_double_click.reset();
        if self.grouped(track) { return false; }
        let (query, len, centers_len) = if track {
            (&self.tracks_query, self.tracks.len(), self.track_centers.len())
        } else { (&self.waypoints_query, self.waypoints.len(), self.waypoint_centers.len()) };
        if !query.is_empty() || len != centers_len || from >= len || to >= len || from == to { return false; }
        let before = self.history_snapshot("order");
        if track {
            move_to_index(&mut self.tracks, from, to);
            move_to_index(&mut self.track_centers, from, to);
        } else {
            move_to_index(&mut self.waypoints, from, to);
            move_to_index(&mut self.waypoint_centers, from, to);
            self.waypoint_labels.invalidate();
        }
        self.record_history(before);
        true
    }

    fn move_selected(&mut self, track: bool, up: bool) -> bool {
        let Some(from) = self.single_selected_index(track) else { return false; };
        let Some(to) = (if up { from.checked_sub(1) } else { from.checked_add(1) }) else { return false; };
        self.move_object_to(track, from, to)
    }

    // Resolve the dragged object by stable ID, not by selection. The UI sends
    // the insertion gap in the current unfiltered list, including its ends.
    fn move_dragged(&mut self, track: bool, id: u64, gap: usize) -> bool {
        let (from, len) = if track {
            (self.tracks.iter().position(|t| t.id == id), self.tracks.len())
        } else {
            (self.waypoints.iter().position(|w| w.id == id), self.waypoints.len())
        };
        let Some(from) = from else { return false; };
        let Some(to) = sidebar_gap_target(from, gap, len) else { return false; };
        self.move_object_to(track, from, to)
    }

    // Shared allocation floor for every local creation path and snapshot.
    // Reserve even absent managed objects in legacy session metadata. Do
    // not lower the counter after deleting or merging the highest live ID.
    fn local_id_floor(&self) -> u64 {
        let managed = self.session_metadata.as_ref().and_then(|s|
            s.sync_track_slots.keys().chain(s.sync_waypoint_slots.keys()).copied().max())
            .map_or(0, |id| id.saturating_add(1));
        next_object_id(self.next_id.max(managed), &self.tracks, &self.waypoints)
            .map_or(u64::MAX, |(id, _)| id)
    }

    // Reserve only on commit, including capacity for the following counter.
    fn next_local_object_id(&self) -> Option<(u64,u64)> {
        let next = self.local_id_floor();
        Some((next, next.checked_add(1)?))
    }

    fn drawing_target_current(&self, target: &Arc<Track>) -> bool {
        target.area.is_none() && !matches!(&target.source, FileSource::Synced { .. })
            && !self.tracklist_slot_protected(target.id)
            && self.tracks.iter().any(|t| Arc::ptr_eq(t,target))
    }

    fn drawing_target(&self, shift: bool) -> Result<Option<Arc<Track>>,DrawError> {
        if !shift || self.selection.tracks.len()!=1 {return Ok(None);}
        let id=*self.selection.tracks.iter().next().unwrap();
        let target=self.tracks.iter().find(|t|t.id==id).cloned().ok_or(DrawError::Stale)?;
        if !self.drawing_target_current(&target) {return Err(DrawError::Protected);}
        Ok(Some(target))
    }

    fn clear_drawing_selection(&mut self) {
        self.selection=Selection::default();
        self.last_track_clicked=None; self.last_waypoint_clicked=None;self.waypoint_measure_destination=None;
        self.tracklist.reset_anchor();
        self.sidebar_double_click.reset();
    }

    fn add_drawing_point(&mut self, point: (f64,f64), shift: bool) -> Result<(),DrawError> {
        if !desktop_drawing::Draft::valid_point(point) {return Err(DrawError::Invalid);}
        if self.drawing.is_none() {
            let target=self.drawing_target(shift)?;
            if target.is_none() {
                // Match Iced: a fresh non-append draft replaces the old
                // selection on its first point, not at tool activation.
                self.clear_drawing_selection();
            }
            self.drawing=Some(desktop_drawing::Draft::new(target));
        }
        if self.drawing.as_ref().is_some_and(|d|d.freehand || d.target.as_ref().is_some_and(|t|!self.drawing_target_current(t))) {
            self.drawing=None; return Err(DrawError::Stale);
        }
        self.drawing.as_mut().unwrap().points.push(point);
        Ok(())
    }

    // Shift-append keeps the source track separate. Only uncommitted clicks
    // can be removed, and the next first click chooses a fresh target.
    fn undo_draft_point(&mut self, tool: i32) -> bool {
        match tool {
            4 => {
                let Some(draft) = self.drawing.as_mut() else { return false; };
                if draft.freehand || draft.points.pop().is_none() { return false; }
                if draft.points.is_empty() { self.drawing = None; }
                self.drawing_layer.invalidate();
            }
            7 => {
                if self.polygon_draft.pop().is_none() { return false; }
                self.area_layer.invalidate_polygon();
            }
            _ => return false,
        }
        true
    }

    fn start_freehand(&mut self, point:(f64,f64), shift:bool)->Result<(),DrawError> {
        if !desktop_drawing::Draft::valid_point(point) {return Err(DrawError::Invalid);}
        if self.drawing.is_some() {return Err(DrawError::Stale);}
        // Iced rejects Shift + Area even at press, but chooses the actual
        // continuation target only on the first accepted move.
        if shift && self.selection.tracks.len()==1 && self.tracks.iter().any(|t|
            self.selection.tracks.contains(&t.id) && t.area.is_some()) {return Err(DrawError::Protected);}
        self.drawing=Some(desktop_drawing::Draft::start_freehand(point));
        Ok(())
    }

    fn sample_freehand(&mut self,v:Viewport,c:Camera,screen:(f64,f64),shift:bool)->Result<bool,DrawError> {
        let draft=self.drawing.as_ref().filter(|d|d.freehand).ok_or(DrawError::Stale)?;
        if draft.target.as_ref().is_some_and(|t|!self.drawing_target_current(t)) {
            self.drawing=None; return Err(DrawError::Stale);
        }
        if !draft.should_sample(v,c,screen) {return Ok(false);}
        let Some((lat,lon))=desktop_context::map_coordinates(v,c,screen) else {return Ok(false);};
        if draft.points.len()==1 {
            let target=match self.drawing_target(shift) {
                Ok(target)=>target,
                Err(error)=>{self.drawing=None; return Err(error);}
            };
            // Legacy Freehand differs from DrawTrack for Shift with multiple
            // objects: leave selection intact unless Shift is not held.
            if !shift {self.clear_drawing_selection();}
            let draft=self.drawing.as_mut().unwrap();
            if let Some(t)=&target {draft.color=t.props.line_color;}
            draft.target=target;
        }
        self.drawing.as_mut().unwrap().points.push((lon,lat));
        Ok(true)
    }

    fn finish_drawing(&mut self, english: bool, tolerance_m: f64) -> Result<(u64,bool,usize),DrawError> {
        let draft=self.drawing.take().ok_or(DrawError::Invalid)?;
        if draft.points.len()<2 {return Err(DrawError::TooShort);}
        let points=draft.prepared_points(tolerance_m).ok_or(DrawError::Invalid)?;
        let count=points.len();
        if self.tracks.len()!=self.track_centers.len() {return Err(DrawError::Stale);}
        // Prepare the entire candidate and resolve ID before changing history.
        let append=draft.target.is_some();
        let (track,index,next)=if let Some(target)=draft.target {
            if !self.drawing_target_current(&target) {return Err(DrawError::Stale);}
            let index=self.tracks.iter().position(|t|Arc::ptr_eq(t,&target)).ok_or(DrawError::Stale)?;
            let mut track=target.as_ref().clone();
            append_drawn_points(&mut track,points);
            (track,Some(index),self.next_id)
        } else {
            let (id,next)=self.next_local_object_id().ok_or(DrawError::IdExhausted)?;
            let name=format!("{} #{id}",if english {"New track"} else {"Новый трек"});
            (new_drawn_track(id,name,draft.color,points),None,next)
        };
        let center=center_of(track.segments.iter().flat_map(|seg|seg.points.iter()).map(|p|(p.lat,p.lon)));
        let id=track.id;
        let before=self.history_snapshot(if draft.freehand {"track-freehand"} else {"track-draw"});
        if let Some(index)=index {
            self.tracks[index]=Arc::new(track); self.track_centers[index]=center;
            self.selection.points.retain(|&(t,_,_)|t!=id);
        } else {
            self.tracks.push(Arc::new(track)); self.track_centers.push(center);
            self.next_id=next;
            self.selection.tracks.clear(); self.selection.tracks.insert(id);
        }
        self.last_track_clicked=None; self.last_waypoint_clicked=None;self.waypoint_measure_destination=None;
        self.sidebar_double_click.reset();
        self.record_history(before);
        Ok((id,append,count))
    }

    fn finish_circle(&mut self,english:bool)->Result<u64,DrawError> {
        if self.area_edit.is_some() {return Err(DrawError::Invalid);}
        let (kind,ring)=self.circle_draft.as_ref().and_then(|d|d.prepared()).ok_or(DrawError::Invalid)?;
        let id=self.insert_area(kind,ring,english)?;
        self.circle_draft=None;
        Ok(id)
    }

    fn add_polygon_point(&mut self,point:(f64,f64))->bool {
        if self.drawing.is_some() || self.area_edit.is_some() || self.circle_draft.is_some() || !desktop_drawing::Draft::valid_point(point) {return false;}
        self.polygon_draft.push(point);
        true
    }

    fn finish_polygon(&mut self,english:bool)->Result<u64,DrawError> {
        if self.area_edit.is_some() {return Err(DrawError::Invalid);}
        let ring=foxy_core::map::hit::polygon_ring(&self.polygon_draft).ok_or(DrawError::TooShort)?;
        let id=self.insert_area(foxy_core::domain::AreaKind::Polygon,ring,english)?;
        self.polygon_draft.clear();
        Ok(id)
    }

    fn insert_area(&mut self,kind:foxy_core::domain::AreaKind,ring:Vec<(f64,f64)>,english:bool)->Result<u64,DrawError> {
        if self.tracks.len()!=self.track_centers.len() {return Err(DrawError::Stale);}
        let (id,next)=self.next_local_object_id().ok_or(DrawError::IdExhausted)?;
        let (name,label)=match &kind {
            foxy_core::domain::AreaKind::Circle {..}=>(desktop_areas::circle_name(id,english),"area-circle"),
            foxy_core::domain::AreaKind::Polygon=>(desktop_areas::polygon_name(id,english),"area-polygon"),
        };
        let track=foxy_core::domain::new_area_track(id,name,kind,ring);
        let center=center_of(track.segments.iter().flat_map(|seg|seg.points.iter()).map(|p|(p.lat,p.lon)));
        let before=self.history_snapshot(label);
        self.tracks.push(Arc::new(track));self.track_centers.push(center);self.next_id=next;
        self.clear_drawing_selection();self.selection.tracks.insert(id);
        self.tracks_query.clear();
        self.record_history(before);
        Ok(id)
    }

    fn new_waypoint(&self, lat: f64, lon: f64, name: impl FnOnce(u64) -> String) -> Option<Arc<Waypoint>> {
        if !(lat.abs() <= 90.0 && lon.abs() <= 180.0) { return None; }
        let (id, _) = self.next_local_object_id()?;
        Some(Arc::new(new_user_waypoint(id, name(id), lon, lat)))
    }

    fn insert_new_waypoint(&mut self, waypoint: Arc<Waypoint>, select: bool) -> bool {
        self.insert_waypoint_with_history(waypoint, select, "waypoint-create")
    }

    fn insert_waypoint_with_history(&mut self, waypoint: Arc<Waypoint>, select: bool, label: &str) -> bool {
        let Some((id, next)) = self.next_local_object_id() else { return false; };
        if waypoint.id != id || !matches!(&waypoint.source, FileSource::New)
            || !(waypoint.lat.abs() <= 90.0 && waypoint.lon.abs() <= 180.0)
            || self.waypoints.len() != self.waypoint_centers.len() { return false; }
        let before = self.history_snapshot(label);
        self.next_id = next;
        self.waypoint_centers.push(center_of([(waypoint.lat, waypoint.lon)]));
        self.waypoints.push(waypoint);
        if select {
            // Named grid/Wiki copies use Iced's explicit replacement selection.
            self.selection = Selection::default();
            self.selection.waypoints.insert(id);
            self.last_track_clicked = None;
            self.last_waypoint_clicked = Some(id); self.waypoint_measure_destination = Some(id);
            self.tracklist.reset_anchor();
            self.waypoints_query.clear();
            self.unfold_waypoint(id);
        }
        self.sidebar_double_click.reset();
        self.waypoint_labels.invalidate();
        self.record_history(before);
        true
    }

    fn copy_track(&mut self, id: u64, label: &str) -> Result<String, CopyTrackError> {
        let index = self.tracks.iter().position(|t| t.id == id).ok_or(CopyTrackError::MissingTrack)?;
        if self.track_centers.len() != self.tracks.len() {
            return Err(CopyTrackError::CenterCacheMismatch);
        }
        let center = self.track_centers[index];
        let original = &self.tracks[index];
        let name = unique_track_copy_name(&original.name, self.tracks.iter().map(|t| t.name.as_str()), label);
        let (id, next) = self.next_local_object_id().ok_or(CopyTrackError::IdExhausted)?;
        let copy = if let Some(m) = &self.session_metadata {
            foxy_core::sync_policy::Slots { tracks: &m.sync_track_slots, waypoints: &m.sync_waypoint_slots }
                .copy_track(original, id, name.clone())
        } else { independent_track_copy(original, id, name.clone()) };
        let before = self.history_snapshot("copy");
        self.next_id = next;
        self.tracks.push(Arc::new(copy));
        self.track_centers.push(center);
        self.selection = Selection::default();
        self.selection.tracks.insert(id);
        self.last_track_clicked = None;
        self.last_waypoint_clicked = None; self.waypoint_measure_destination = None;
        self.sidebar_double_click.reset();
        self.tracks_query.clear();
        self.record_history(before);
        Ok(name)
    }

    // A legacy Synced source without its file ordinal cannot be dismissed
    // safely. Never infer a slot from the current (possibly reordered) list.
    fn deletion_targets(&self, tracks: &HashSet<u64>, waypoints: &HashSet<u64>) -> (HashSet<u64>, HashSet<u64>, usize) {
        use foxy_core::sync_policy::source_path;
        let mut blocked = 0;
        let mut allowed_tracks = HashSet::new();
        let mut allowed_waypoints = HashSet::new();
        for t in self.tracks.iter().filter(|t| tracks.contains(&t.id)) {
            let slot = self.tracklist_slot_protected(t.id);
            if (slot && source_path(&t.source).is_none()) || (!slot && matches!(t.source, FileSource::Synced { .. })) {
                blocked += 1;
            } else { allowed_tracks.insert(t.id); }
        }
        for w in self.waypoints.iter().filter(|w| waypoints.contains(&w.id)) {
            let slot = self.waypoint_slot_protected(w.id);
            if (slot && source_path(&w.source).is_none()) || (!slot && matches!(w.source, FileSource::Synced { .. })) {
                blocked += 1;
            } else { allowed_waypoints.insert(w.id); }
        }
        (allowed_tracks, allowed_waypoints, blocked)
    }

    fn remove_local_objects(&mut self, tracks: &HashSet<u64>, waypoints: &HashSet<u64>) -> (usize, usize, usize) {
        let (tracks, waypoints, blocked) = self.deletion_targets(tracks, waypoints);
        if tracks.is_empty() && waypoints.is_empty() { return (0, 0, blocked); }
        let mut dismissed = 0;
        if let Some(m) = self.session_metadata.as_mut() {
            let slots = foxy_core::sync_policy::Slots { tracks: &m.sync_track_slots, waypoints: &m.sync_waypoint_slots };
            for t in self.tracks.iter().filter(|t| tracks.contains(&t.id)) {
                if slots.dismiss_track(t, &mut m.sync_dismissed) { dismissed += 1; }
            }
            for w in self.waypoints.iter().filter(|w| waypoints.contains(&w.id)) {
                if slots.dismiss_waypoint(w, &mut m.sync_dismissed) { dismissed += 1; }
            }
        }
        // A mixed deletion can undo its local part only.
        let before = (dismissed < tracks.len() + waypoints.len()).then(|| self.history_snapshot("remove"));
        // Never reuse a removed high ID, even with a legacy stale next_id.
        self.next_id = self.local_id_floor();
        // Keep the parallel center vectors aligned without scanning geometry.
        let track_objects = &self.tracks;
        let mut i = 0;
        self.track_centers.retain(|_| { let keep = track_objects.get(i).is_some_and(|t| !tracks.contains(&t.id)); i += 1; keep });
        let waypoint_objects = &self.waypoints;
        let mut i = 0;
        self.waypoint_centers.retain(|_| { let keep = waypoint_objects.get(i).is_some_and(|w| !waypoints.contains(&w.id)); i += 1; keep });
        let nt = remove_objects_by_ids(&mut self.tracks, &tracks, |t| t.id);
        let nw = remove_objects_by_ids(&mut self.waypoints, &waypoints, |w| w.id);
        self.selection.tracks.retain(|id| !tracks.contains(id));
        self.selection.waypoints.retain(|id| !waypoints.contains(id));
        self.selection.points.retain(|(id, _, _)| !tracks.contains(id));
        self.tracklist.retire_unavailable(&self.tracks, &mut self.selection);
        if nt > 0 { self.last_track_clicked = None; }
        if nw > 0 { self.last_waypoint_clicked = None; self.waypoint_measure_destination = None; self.waypoint_labels.invalidate(); }
        self.sidebar_double_click.reset();
        if let Some(before) = before { self.record_history(before); }
        (nt, nw, blocked)
    }

    fn clear_vertex_live(&mut self,ui:&DesktopWindow) {
        self.vertex_live_hold=None;
        self.vertex_live_dragging=false;
        desktop_vertex_preview::clear(ui);
    }

    fn stop_vertex_live_drag(&mut self,ui:&DesktopWindow,v:Option<Viewport>,c:Camera) {
        self.vertex_live_dragging=false;
        if let (Some(held),Some(v))=(&mut self.vertex_live_hold,v) {
            // A second drag can start before the first replacement is ready.
            // Cancelling it must restore the first committed frame, not older tiles.
            held.publish(ui,v,c,true);
        } else { desktop_vertex_preview::clear(ui); }
    }

    fn replace_overlay(&mut self, ui: &DesktopWindow, geometry: io::Result<geometry::Geometry>) {
        self.clear_vertex_live(ui);
        self.vertex_scene_revision=self.vertex_scene_revision.wrapping_add(1);
        self.overlay = None;
        self.pending_overlay = None;
        self.rebuild_after = None;
        match geometry {
            Ok(g) => {
                let overlay = desktop_overlay::Overlay::new(g);
                overlay.attach(ui);
                ui.set_geometry_info("".into());
                ui.set_geometry_waiting(false);
                ui.set_geometry_raster(false);
                self.overlay = Some(overlay);
            }
            Err(e) => {
                // Large sessions can still be inspected in the list and centered.
                ui.set_geometry_tiles(Rc::new(VecModel::<DesktopTile>::default()).into());
                ui.set_waypoint_images(Rc::new(VecModel::<DesktopTile>::default()).into());
                ui.set_geometry_waiting(false);
                ui.set_geometry_raster(false);
                ui.set_geometry_info(e.to_string().into());
                eprintln!("[desktop] geometry preview unavailable: {e}");
            }
        }
    }

    fn invalidate_geometry(&mut self, ui: &DesktopWindow) {
        self.vertex_scene_revision=self.vertex_scene_revision.wrapping_add(1);
        self.status_dirty.set(true);
        // Retire changed/deleted source versions promptly, but keep the
        // scale-independent index for unchanged tracks (including hidden ones).
        if self.map_hit_index.cached_tracks() != 0 { self.map_hit_index.retain_current(&self.tracks); }
        let had_overrides = !self.display_colors.is_empty();
        self.display_colors = self.track_display.colors(&self.tracks);
        // Color modes can change without replacing the list, including
        // returning to Properties. Never write these colors to the objects.
        if had_overrides || !self.display_colors.is_empty() {
            for i in 0..self.track_rows.row_count() {
                let Some(mut row) = self.track_rows.row_data(i) else { continue; };
                let Some(t) = self.tracks.get(row.source_index as usize) else { continue; };
                if row.object_id.as_str().parse::<u64>().ok() != Some(t.id) { continue; }
                let marker = sidebar_color(self.display_colors.get(&t.id).copied().unwrap_or(t.props.line_color));
                if row.marker != marker {
                    row.marker = marker;
                    self.track_rows.set_row_data(i, row);
                }
            }
        }
        self.sync_selection_layer();
        // Keep the published geometry, including the old visibility of the
        // changed objects, until the replacement covers the current view.
        // Do not publish an intermediate empty or partially built model.
        if let Some(overlay) = self.overlay.as_mut() { overlay.retire(); }
        if let Some(pending) = self.pending_overlay.as_mut() { pending.retire(); }
        ui.set_geometry_waiting(true);
        // Coalesce rapid clicks; no new job before obsolete work has drained.
        self.rebuild_after = Some(Instant::now() + Duration::from_millis(32));
    }

    fn update_geometry(&mut self, ui: &DesktopWindow, v: Viewport, c: Camera) {
        // Selection changes, replacement geometry or a blocking operation
        // retire the edit instead of silently retargeting the draft.
        if self.area_edit.is_some() && (ui.get_map_tool()!=8 || other_operation_busy(ui)
            || ui.get_inspection_active() || !self.area_edit_current()) {
            self.discard_area_edit(ui);
            if ui.get_map_tool()==8 {ui.set_map_tool(1);}
            ui.set_object_action_status(if ui.get_english(){"Area edit cancelled"}else{"Редактирование области отменено"}.into());
        }
        // Labels follow the current camera even while line tiles are pending.
        // Arrow angle needs centre declination; the status bar shows a dash
        // when it is unavailable, and the arrow then keeps the stored angle.
        let (c_lat, c_lon) = c.lat_lon();
        let (c_year, c_ordinal) = foxy_services::calendar::local_today();
        let label_declination = declination::declination_deg(c_lat, c_lon, c_year, c_ordinal)
            .ok().filter(|d| d.is_finite());
        self.waypoint_labels.update(&self.waypoints, self.waypoint_edit.as_ref(), v, c, label_declination);
        self.selection_layer.update(v,c);
        let table_source=self.tracklist.marker_source(&self.tracks)
            .filter(|s|ui.get_map_tool()!=2 || self.selection.tracks.contains(&s.track.id));
        let from_table=table_source.is_some();
        let sources=if let Some(source)=table_source {vec![source]}
            else if ui.get_map_tool()==2 && self.tracklist.active_track_id().is_none() {self.map_vertices.marker_sources()}
            else {Vec::new()};
        let Self {vertex_layer,tracklist,map_vertices,..}=self;
        vertex_layer.update(sources,from_table,||if from_table {vec![tracklist.marker_mask()]}
            else {map_vertices.marker_masks()},v,c);
        // Never carry an append draft into a replaced/edited source track.
        let stale=self.drawing.as_ref().and_then(|d|d.target.as_ref()).is_some_and(|t|!self.drawing_target_current(t));
        let wrong_tool=self.drawing.as_ref().is_some_and(|d| if d.freehand {
            ui.get_map_tool()!=5 || !ui.get_freehand_pressed() || other_operation_busy(ui)
        } else {ui.get_map_tool()!=4});
        if stale || wrong_tool {
            self.drawing=None;
            if stale {ui.set_object_action_status(DrawError::Stale.text(ui.get_english()).into());}
        }
        if let Some(draft)=&self.drawing {
            let cursor=(!other_operation_busy(ui) && ui.get_draw_cursor_visible()).then(||(f64::from(ui.get_map_mouse_x()),f64::from(ui.get_map_mouse_y())));
            self.drawing_layer.update(ui,draft,v,c,cursor);
        } else if ui.get_draw_active() {self.drawing_layer.clear(ui);}
        // The live outline and analytic measurement never enter the tile cache.
        if (ui.get_map_tool()!=6 && ui.get_map_tool()!=8) || other_operation_busy(ui) || ui.get_inspection_active() {
            self.circle_draft=None;
        }
        let cursor=ui.get_circle_cursor_visible().then(||(f64::from(ui.get_map_mouse_x()),f64::from(ui.get_map_mouse_y())));
        if let Some(draft)=self.circle_draft.as_mut().filter(|d|!d.fixed) {
            if let Some((lat,lon))=cursor.and_then(|p|desktop_context::map_coordinates(v,c,p)) {
                draft.pointer_moved((lon,lat));
            }
        }
        if let Some(draft)=self.circle_draft {
            let id=self.area_edit.as_ref().map_or_else(||self.next_local_object_id().map_or(self.next_id,|(id,_)|id),|t|t.id);
            self.area_layer.update_draft(ui,draft,id,self.area_edit.as_deref(),v,c,cursor);
        } else if let (Some(draft),Some(source))=(&mut self.polygon_edit_draft,&self.area_edit) {
            draft.cancel_if_view_changed(v,c);
            self.area_layer.update_polygon_edit(ui,draft,source,v,c);
        } else if ui.get_circle_active() {self.area_layer.clear_circle(ui);}
        if ui.get_map_tool()!=7 || other_operation_busy(ui) || ui.get_inspection_active() {
            self.polygon_draft.clear();
        }
        if !self.polygon_draft.is_empty() {
            let cursor=ui.get_polygon_cursor_visible().then(||(f64::from(ui.get_map_mouse_x()),f64::from(ui.get_map_mouse_y())));
            let id=self.next_local_object_id().map_or(self.next_id,|(id,_)|id);
            self.area_layer.update_polygon(ui,&self.polygon_draft,id,v,c,cursor);
        } else if ui.get_polygon_active() {self.area_layer.clear_polygon(ui);}
        self.area_layer.update_labels(ui,&self.tracks,self.track_edit.as_ref(),self.area_edit.as_ref().map(|t|t.id),v,c);
        if self.rebuild_after.is_some() || self.pending_overlay.is_some() {
            if !self.vertex_live_dragging {
                if let Some(held)=self.vertex_live_hold.as_mut() {held.publish(ui,v,c,false);}
            }
            if let Some(overlay) = self.overlay.as_mut() { overlay.reproject_held(v,c); }
            if let Some(deadline) = self.rebuild_after {
                let idle = self.overlay.as_mut().is_none_or(|overlay| overlay.retired());
                let pending_idle = self.pending_overlay.as_mut().is_none_or(|overlay| overlay.retired());
                if !idle || !pending_idle || Instant::now() < deadline { return; }
                self.rebuild_after = None;
                self.pending_overlay = None;
                let geometry = if !self.display_colors.is_empty() {
                    let tracks: Vec<_> = self.tracks.iter().filter(|t| t.visible)
                        .filter(|t| self.area_edit.as_ref().is_none_or(|a| a.id != t.id))
                        .map(|t| self.display_track(t)).collect();
                    geometry::Geometry::from_session_objects(&tracks, &[])
                } else if let Some(source)=self.area_edit.as_ref() {
                    let tracks=self.tracks.iter().filter(|t|t.id!=source.id).cloned().collect::<Vec<_>>();
                    geometry::Geometry::from_session_objects(&tracks,&[])
                } else if let Some(edit) = &self.track_edit {
                    let mut tracks = self.tracks.clone();
                    if let Some(track) = tracks.iter_mut().find(|t| t.id == edit.id()) {
                        *track = edit.render_track().clone();
                    }
                    geometry::Geometry::from_session_objects(&tracks, &[])
                } else { geometry::Geometry::from_session_objects(&self.tracks, &[]) };
                match geometry {
                    Ok(g) => self.pending_overlay = Some(desktop_overlay::Overlay::new(g)),
                    Err(e) => { self.replace_overlay(ui, Err(e)); return; }
                }
            }
            if self.pending_overlay.as_mut().is_some_and(|pending| pending.update(ui,v,c,false)) {
                let next = self.pending_overlay.take().expect("ready overlay");
                // Both models are replaced in one UI callback. The old
                // displayed images live until this complete replacement.
                next.attach(ui);
                self.overlay = Some(next);
                // Only swap the committed preview after its replacement
                // covers this view; never flash back to the old geometry.
                if self.vertex_live_hold.take().is_some() && !self.vertex_live_dragging {
                    desktop_vertex_preview::clear(ui);
                }
            }
            return;
        }
        if let Some(overlay) = self.overlay.as_mut() { overlay.update(ui,v,c,true); }
    }
}

// Native dialogs can run a nested event loop on some platforms. A dialog
// parented to the main window is not necessarily modal for TrackList.
// This GUI-thread guard also covers the interval before import/export stages
// are set, and releases on cancellation, failure or an early return.
thread_local! {
    static NATIVE_DIALOG_ACTIVE: Cell<bool> = const { Cell::new(false) };
}

pub(crate) struct ConfirmationPrompt {
    title: &'static str,
    description: String,
    accept_label: Option<&'static str>,
    lines: Vec<(String, slint::Color)>,
}

impl ConfirmationPrompt {
    pub(crate) fn new(title: &'static str, description: impl Into<String>) -> Self {
        Self { title, description: description.into(), accept_label: None, lines: Vec::new() }
    }

    /// Replace the default "Confirm"/"Подтвердить" accept button label.
    pub(crate) fn with_accept_label(mut self, label: &'static str) -> Self {
        self.accept_label = Some(label);
        self
    }

    /// Colored lines rendered under the description (multi-save destination
    /// list): green new file, orange overwrite, red duplicate name.
    pub(crate) fn with_lines(mut self, lines: Vec<(String, slint::Color)>) -> Self {
        self.lines = lines;
        self
    }
}

pub(crate) type DestinationChoice = (PathBuf, Option<ConfirmationPrompt>);
type ConfirmationAction = Box<dyn FnOnce(&DesktopWindow, bool)>;

thread_local! {
    static PENDING_CONFIRMATION: RefCell<Option<ConfirmationAction>> = const { RefCell::new(None) };
}

fn confirmation_pending() -> bool {
    PENDING_CONFIRMATION.with(|slot| slot.borrow().is_some())
}

// A continuation owns its prepared input (IDs, preview or destination),
// not a live RefCell borrow. Cancel never invokes the destructive branch.
fn confirm_or_continue(ui: &DesktopWindow, prompt: Option<ConfirmationPrompt>, action: impl FnOnce(&DesktopWindow, bool) + 'static) {
    if confirmation_pending() { return; }
    let Some(prompt) = prompt else { action(ui, true); return; };
    PENDING_CONFIRMATION.with(|slot| *slot.borrow_mut() = Some(Box::new(action)));
    ui.set_confirmation_title(prompt.title.into());
    ui.set_confirmation_description(prompt.description.into());
    ui.set_confirmation_accept_label(prompt.accept_label.unwrap_or("").into());
    let rows: Vec<DesktopConfirmLine> = prompt.lines.into_iter()
        .map(|(text, color)| DesktopConfirmLine { text: text.into(), color })
        .collect();
    ui.set_confirmation_lines(Rc::new(VecModel::from(rows)).into());
    ui.set_confirmation_active(true);
}

fn resolve_confirmation(ui: &DesktopWindow, accepted: bool) {
    if NativeDialogGuard::active() { return; }
    let action = PENDING_CONFIRMATION.with(|slot| slot.borrow_mut().take());
    if let Some(action) = action {
        // Keep the existing reentrancy guard during the continuation itself.
        let _guard = NativeDialogGuard::enter();
        ui.set_confirmation_active(false);
        action(ui, accepted);
    }
}

struct NativeDialogGuard(std::marker::PhantomData<Rc<()>>);

impl NativeDialogGuard {
    fn enter() -> Option<Self> {
        if confirmation_pending() { return None; }
        NATIVE_DIALOG_ACTIVE.with(|active| {
            if active.get() { return None; }
            active.set(true);
            Some(Self(std::marker::PhantomData))
        })
    }

    fn active() -> bool { NATIVE_DIALOG_ACTIVE.with(Cell::get) }
}

impl Drop for NativeDialogGuard {
    fn drop(&mut self) { NATIVE_DIALOG_ACTIVE.with(|active| active.set(false)); }
}

fn polygon_draft_hint(english: bool) -> &'static str {
    if english {
        "Backspace — undo last vertex · Enter — close polygon · Esc — cancel"
    } else {
        "Backspace — убрать последнюю вершину · Enter — замкнуть многоугольник · Esc — отменить"
    }
}

fn publish_simplification_result(
    ui: &DesktopWindow, state: &mut PreviewState,
    autosave: &RefCell<desktop_autosave::DesktopAutosave>,
    tolerance_m: f64, result: Result<(usize, usize, usize), TrackListEditError>,
) {
    match result {
        Ok((tracks, original, retained)) => {
            state.sync_tracklist(ui);
            state.publish_selection();
            state.publish_list(ui, true);
            state.publish_list(ui, false);
            state.invalidate_geometry(ui);
            ui.set_import_dirty(true);
            ui.set_session_save_status("".into());
            autosave.borrow_mut().request_soon();
            let message = if ui.get_english() {
                format!("Simplified {tracks} track(s) ({tolerance_m:.1} m): {original} → {retained} points")
            } else {
                format!("Упрощено треков: {tracks} ({tolerance_m:.1} м), точек: {original} → {retained}")
            };
            ui.set_object_action_status(message.into());
        }
        Err(error) => ui.set_object_action_status(tracklist_edit_error(error, ui.get_english()).into()),
    }
}

fn tracklist_busy(ui: &DesktopWindow) -> bool {
    confirmation_pending() || other_operation_busy(ui)
}

fn other_operation_busy(ui: &DesktopWindow) -> bool {
    NativeDialogGuard::active() || ui.get_toolbar_dialog() != 0 || ui.get_foxydrop_dialog_open() || ui.get_kit_download_stage() != 0 || ui.get_import_stage() != 0 || ui.get_export_stage() != 0
        || ui.get_prop_active() || ui.get_prop_saving() || ui.get_wm_selected()
}

fn open_waypoint_projection(ui: &DesktopWindow, state: &mut PreviewState, camera: Camera, id: u64) {
    if tracklist_busy(ui) || state.waypoint_edit.is_some() || state.waypoint_projection.is_some() { return; }
    let Some(source) = state.waypoints.iter().find(|w| w.id == id).cloned() else { return; };
    let (lat, lon) = camera.lat_lon();
    let (year, ordinal) = foxy_services::calendar::local_today();
    let declination = declination::declination_deg(lat, lon, year, ordinal).unwrap_or(f64::NAN);
    if !declination.is_finite() {
        ui.set_object_action_status(if ui.get_english() { "Magnetic declination unavailable" }
            else { "Магнитное склонение недоступно" }.into());
        return;
    }
    ui.set_projection_name(source.name.as_str().into());
    ui.set_projection_declination(format!("{declination:+.2}°").into());
    ui.set_projection_azimuth("0".into());
    ui.set_projection_true_azimuth(format!("{:.0}", foxy_core::map::normalize_bearing(declination)).into());
    ui.set_projection_distance("100".into());
    let projection = WaypointProjection { source, declination };
    ui.set_projection_error(projection.input_error("0", "100", ui.get_english()).into());
    state.waypoint_projection = Some(projection);
    ui.set_prop_projection(true);
    ui.set_prop_active(true);
}

fn creation_error(english: bool) -> &'static str {
    if english { "Cannot create waypoint: invalid position, ID or session state" }
    else { "Не удалось создать точку: координаты, ID или состояние сессии" }
}

fn tracklist_history_key(command: TrackListEditCommand) -> &'static str {
    use TrackListEditCommand::*;
    match command {
        Split { .. } => "tracklist-split", Stitch => "tracklist-stitch",
        Break => "tracklist-break", Join => "tracklist-join",
        Delete { leave_gap: false } => "tracklist-delete",
        Delete { leave_gap: true } => "tracklist-delete-gap",
    }
}

fn tracklist_edit_message(command: TrackListEditCommand, affected: usize,
    stitch: Option<SegmentStitch>, english: bool) -> String {
    if let Some(result) = stitch {
        let distance = result.distance_m;
        return match (english, result.deduplicated) {
            (true, true) => format!("Stitched: {distance:.1} m, duplicate removed"),
            (true, false) => format!("Stitched: {distance:.1} m, both points kept"),
            (false, true) => format!("Сшито: {distance:.1} м, дубль удалён"),
            (false, false) => format!("Сшито: {distance:.1} м, обе точки сохранены"),
        };
    }
    let label = history_label(tracklist_history_key(command), english);
    format!("{label}: {affected}")
}

fn tracklist_edit_error(error: TrackListEditError, english: bool) -> &'static str {
    use TrackListEditError::*;
    match (error, english) {
        (StaleGeometry, true) => "Track has changed; try again",
        (StaleGeometry, false) => "Трек изменился; повторите операцию",
        (ProtectedTrack, true) => "Protected track: read only",
        (ProtectedTrack, false) => "Защищённый трек: только просмотр",
        (RequiresLine, true) => "Requires a line track",
        (RequiresLine, false) => "Требуется линейный трек",
        (InvalidSelection | InvalidStitch(_), true) => "Invalid point selection",
        (InvalidSelection | InvalidStitch(_), false) => "Недопустимый выбор точек",
        (NoEffect, true) => "No changes",
        (NoEffect, false) => "Нет изменений",
    }
}

fn history_label(label: &str, english: bool) -> &str {
    match (label, english) {
        ("import", true) => "Import", ("import", false) => "Импорт",
        ("solo", true) => "Show only one object", ("solo", false) => "Показ одного объекта",
        ("order", true) => "Reorder", ("order", false) => "Изменение порядка",
        ("copy", true) => "Copy track", ("copy", false) => "Копирование трека",
        ("remove", true) => "Remove objects", ("remove", false) => "Удаление объектов",
        ("track-properties", true) => "Track properties", ("track-properties", false) => "Свойства трека",
        ("area-edit", true) => "Edit area", ("area-edit", false) => "Редактировать область",
        ("area-to-track", true) => "Convert to track", ("area-to-track", false) => "В трек",
        ("area-circle", true) => "Create circle", ("area-circle", false) => "Создать окружность",
        ("area-polygon", true) => "Create polygon", ("area-polygon", false) => "Создать многоугольник",
        ("track-draw", true) => "Draw track", ("track-draw", false) => "Нарисовать трек",
        ("track-freehand", true) => "Freehand", ("track-freehand", false) => "Свободное рисование",
        ("track-simplify", true) => "Simplify tracks", ("track-simplify", false) => "Упрощение треков",
        ("track-merge", true) => "Join tracks", ("track-merge", false) => "Объединить треки",
        ("track-split-segments", true) => "Split track by segments", ("track-split-segments", false) => "Разделить трек по сегментам",
        ("track-split-here", true) => "Split track", ("track-split-here", false) => "Разделить трек",
        ("waypoint-create", true) => "Create waypoint", ("waypoint-create", false) => "Создание точки",
        ("waypoint-project", true) => "Project waypoint", ("waypoint-project", false) => "Проекция WPT",
        ("waypoint-properties", true) => "Waypoint properties", ("waypoint-properties", false) => "Свойства точки",
        ("vertex-move", true) => "Move track points", ("vertex-move", false) => "Перемещение точек трека",
        ("vertex-insert", true) => "Insert track point", ("vertex-insert", false) => "Добавление точки трека",
        ("tracklist-split", true) => "Split", ("tracklist-split", false) => "Разделить",
        ("tracklist-stitch", true) => "Stitch", ("tracklist-stitch", false) => "Сшить",
        ("tracklist-break", true) => "Break", ("tracklist-break", false) => "Разорвать",
        ("tracklist-join", true) => "Join", ("tracklist-join", false) => "Соединить",
        ("tracklist-delete", true) => "Delete track points", ("tracklist-delete", false) => "Удалить точки трека",
        ("tracklist-delete-gap", true) => "Delete and split", ("tracklist-delete-gap", false) => "Удалить с разрывом",
        ("cleanup-join", true) => "Restore track links", ("cleanup-join", false) => "Восстановление связей трека",
        ("cleanup-restore", true) => "Restore track chronology", ("cleanup-restore", false) => "Восстановление хронологии трека",
        ("cleanup-untangle", true) => "Untangle track sequences", ("cleanup-untangle", false) => "Распутывание последовательностей трека",
        ("cleanup-duplicates", true) => "Restore track and remove exact duplicates", ("cleanup-duplicates", false) => "Восстановление трека и удаление дубликатов",
        _ => label,
    }
}

fn read_preview(path: &Path) -> io::Result<SessionPreview> { read_preview_with_kit(path, None) }

fn read_preview_with_kit(path: &Path, current: Option<&Path>) -> io::Result<SessionPreview> {
    if !path.is_file() { return Err(io::Error::other("not a regular file")); }
    let mut session = load_session_from(path).ok_or_else(|| io::Error::other("cannot read session (unsupported or damaged file)"))?;
    let path = std::path::absolute(path)?;
    desktop_session::resolve_portable_kit(&mut session, &path, current);
    Ok(preview_from_session(&path, session))
}

fn preview_from_session(path: &Path, mut session: Session) -> SessionPreview {
    // The portable codec deliberately skips derived statistics. Restore
    // them on every desktop session load/recovery, just as Iced does.
    // This updates only metadata, not the shared original segments.
    for track in &mut session.tracks {
        foxy_core::domain::recompute_track_stats(Arc::make_mut(track));
    }
    SessionPreview {
        next_id: session.next_id,
        camera: Camera::from_mercator(MercatorView {
            cx: session.view.cx, cy: session.view.cy, scale: session.view.scale,
        }),
        name: path.file_name().unwrap_or(path.as_os_str()).to_string_lossy().into_owned(),
        show_grid: session.view.show_grid,
        show_utm_grid: session.view.show_utm_grid,
        show_grid_labels: session.view.show_labels,
        show_dem: session.view.show_dem,
        show_wiki: session.view.show_wiki,
        show_area_labels: session.view.show_area_labels,
        kit_overlays: session.kit_overlays.take(),
        track_centers: session.tracks.iter().map(|t| center_of(t.segments.iter()
            .flat_map(|seg| seg.points.iter()).map(|p| (p.lat,p.lon)))).collect(),
        waypoint_centers: session.waypoints.iter().map(|w| center_of([(w.lat,w.lon)])).collect(),
        // The native label layer owns waypoint presentation, not raster geometry.
        geometry: geometry::Geometry::from_session_objects(&session.tracks,&[]),
        tracks: std::mem::take(&mut session.tracks),
        waypoints: std::mem::take(&mut session.waypoints),
        metadata: session,
        source_path: path.to_path_buf(),
    }
}

fn delete_objects(ui: &DesktopWindow, state: &Rc<RefCell<PreviewState>>, tracks: HashSet<u64>, waypoints: HashSet<u64>) {
    let Some(_dialog_guard) = NativeDialogGuard::enter() else { return; };
    let english = ui.get_english();
    let (local_tracks, local_waypoints, blocked) = state.borrow().deletion_targets(&tracks, &waypoints);
    let count = local_tracks.len() + local_waypoints.len();
    if count == 0 {
        if blocked > 0 { ui.set_object_action_status(if english { "Missing FoxySync source slot" } else { "Неизвестны исходные позиции объектов FoxySync" }.into()); }
        return;
    }
    // Capture the exact IDs before asking; no live borrow across the prompt.
    let managed = {
        let s = state.borrow();
        local_tracks.iter().any(|&id| s.tracklist_slot_protected(id))
            || local_waypoints.iter().any(|&id| s.waypoint_slot_protected(id))
    };
    let mut description = if english {
        format!("Remove {count} object(s) from the session? Source files will not be deleted.")
    } else {
        format!("Удалить из сессии объектов: {count}? Исходные файлы останутся на диске.")
    };
    if blocked > 0 {
        description.push_str(&format!(" {} {blocked}.", if english { "Skipped without a source slot:" }
            else { "Пропущено без позиции в файле:" }));
    }
    if managed {
        description.push_str(if english { " Undo will not restore managed objects." }
            else { " Отмена действия не восстановит управляемые объекты." });
    }
    let state = state.clone();
    confirm_or_continue(ui, Some(ConfirmationPrompt::new(
        if english { "Remove objects?" } else { "Удалить объекты?" }, description)), move |ui, accepted| {
        if !accepted { return; }
        let mut state = state.borrow_mut();
        let (nt, nw, _) = state.remove_local_objects(&local_tracks, &local_waypoints);
        if nt + nw == 0 { return; }
        state.publish_list(ui, true);
        state.publish_list(ui, false);
        state.publish_selection();
        if nt > 0 { state.invalidate_geometry(ui); }
        ui.set_import_dirty(true);
        ui.set_object_action_status(if english { format!("Removed: {}. FoxySync skipped: {blocked}", nt+nw) }
            else { format!("Удалено: {}. Пропущено FoxySync: {blocked}", nt+nw) }.into());
    });
}

fn session_save_error(ui: &DesktopWindow, error: &io::Error) {
    eprintln!("[desktop] session save failed: {error}");
    ui.set_session_save_status(format!("{}: {error}", if ui.get_english() { "Session not saved" } else { "Сессия не сохранена" }).into());
}

fn install_preview(ui: &DesktopWindow, preview: SessionPreview, state: &mut PreviewState, grids: &mut GridDisplay) -> Camera {
    // IDs may repeat across sessions; never retain a table from the old one.
    state.tracklist.close();
    state.drawing=None;
    state.drawing_layer.clear(ui);
    state.cancel_area_edit();state.polygon_draft.clear();state.area_layer.clear(ui);
    if state.waypoint_edit.take().is_some() {
        ui.invoke_dismiss_waypoint_properties();
        ui.set_prop_active(false);
        ui.set_prop_waypoint(false);
    }
    if state.waypoint_projection.take().is_some() {
        ui.set_prop_active(false);
        ui.set_prop_projection(false);
    }
    if ui.get_prop_measure() {
        ui.set_prop_measure(false);
        ui.set_prop_active(false);
    }
    grids.set_session(preview.kit_overlays);
    ui.set_show_grid(preview.show_grid);
    ui.set_show_utm_grid(preview.show_utm_grid);
    ui.set_show_grid_labels(preview.show_grid_labels);
    ui.set_show_dem(preview.show_dem);
    ui.set_show_wiki(preview.show_wiki);
    ui.set_show_area_labels(preview.show_area_labels);
    ui.set_session_camera(preview.camera.is_some());
    ui.set_session_name(preview.name.as_str().into());
    ui.set_status_notice("".into());
    ui.set_session_error("".into());
    ui.set_import_status("".into());
    ui.set_export_status("".into());
    ui.set_object_action_status("".into());
    ui.set_import_dirty(false);
    // Reset both filters only on a successful new session load. No edits to
    // the previous session or its in-flight result may reach the new one.
    if let Some(theme) = preview.metadata.theme.as_deref() {
        match theme { "light" => ui.set_dark_mode(false), "dark" => ui.set_dark_mode(true), _ => {} }
    }
    state.last_open_dir = preview.metadata.last_open_dir.clone();
    state.last_save_dir = preview.metadata.last_save_dir.clone();
    let portable = preview.metadata.portable.clone();
    ui.set_show_wikimapia(portable.as_ref().is_some_and(|p| p.wikimapia));
    state.session_metadata = Some(preview.metadata);
    state.ftp_remote_folder_override = None;
    state.session_path = Some(preview.source_path);
    ui.set_session_save_status("".into());
    state.clear_history();
    state.next_id = preview.next_id;
    state.track_display = portable.as_ref().map(|p| TrackDisplay::from(p.palette)).unwrap_or_default();
    state.track_groups = TrackGroups::default();
    state.waypoint_groups = WaypointGroups::default();
    state.display_colors.clear();
    ui.set_track_display_mode(match state.track_display { TrackDisplay::Properties => 0, TrackDisplay::Rainbow(_) => 1, TrackDisplay::Chronology => 2 });
    state.tracks = preview.tracks;
    state.waypoints = preview.waypoints;
    state.selection = Selection::default();
    state.map_hit_index.clear();
    state.map_context=None;
    ui.set_map_context_open(false);
    ui.set_map_tool(0);
    state.last_track_clicked = None;
    state.last_waypoint_clicked = None; state.waypoint_measure_destination = None;
    state.sidebar_double_click.reset();
    state.waypoint_labels.clear();
    state.selection_layer.clear();
    state.vertex_layer.clear();
    state.map_vertices.clear();
    state.track_centers = preview.track_centers;
    state.waypoint_centers = preview.waypoint_centers;
    state.tracks_query.clear();
    state.waypoints_query.clear();
    state.rebuild_after = None;
    ui.set_tracks_query("".into());
    ui.set_waypoints_query("".into());
    state.publish_list(ui, true);
    state.publish_list(ui, false);
    state.replace_overlay(ui, preview.geometry);
    if !matches!(state.track_display, TrackDisplay::Properties) { state.invalidate_geometry(ui); }
    preview.camera.unwrap_or_else(|| start_camera(ui))
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let opts = options(std::env::args_os().skip(1)).map_err(io::Error::other)?;
    if opts.version || opts.help {
        println!("FoxyXplorer {} (Slint)", env!("FOXY_APP_VERSION"));
        if opts.version {
            return Ok(());
        }
        println!("--help, -h    show this help\n--version, -V    show version\n--simulate-kit DIR    local kit simulation without kit downloads; FTP remains explicit\n--cleanup    read-only expert inspection (experimental)\n--tracklist-bench N    headless TrackList benchmark (3..1000000 points)\n--tracklist-fixture DIR    optionally write a synthetic tracklist.foxy into a NEW directory; requires --tracklist-bench\n--cache DIR    XYZ cache (default: system cache/foxy; writable only when online)\nFOXY_TILE_DIAGNOSTICS=1    log XYZ network/cache/queue timings to stderr\n--session FILE open .foxy session geometry, lists and initial camera\n--img-perf    observe Garmin GUI ticks, input events and completed render callbacks\n--img-event-camera    present the cached IMG and geometry on camera input (default)\n--img-timer-camera    use the previous timer-based presentation for comparison\nXYZ maps load visible tiles automatically. DEM and Wikimapia use the network when their layer is enabled. DEM and Wikimapia use their shared system caches. Portable session saves and local autosave are available. --autosave-test uses 5 seconds instead of 300. Local kits are restored from sessions; global IMG and XYZ preferences are profile-local. Interactive map editing, track/waypoint/Area creation and editing, TrackList, and global Undo/Redo are available. HTTPS map kit download, explicit FTP kit retrieval/import and manual FoxyDrop start/stop are available. FoxySync starts only on request.");
        return Ok(());
    }
    if let Some(count) = opts.tracklist_bench {
        desktop_tracklist::run_benchmark(count, opts.tracklist_fixture.as_deref())?;
        return Ok(());
    }
    let profile = desktop_profile::directory()?;
    // The guard remains alive through the final settings and session flush.
    let (mut autosave, recovered, startup_notice) = desktop_autosave::DesktopAutosave::open(&profile, opts.autosave_test)?;
    let legacy_folder = desktop_profile::initialize(&profile, recovered.as_ref().and_then(|s| s.view.window_size))?;
    let fallback_kit = if recovered.is_none() && startup_notice.is_none() && opts.session.is_none() {
        foxy_core::session::SessionPaths::new(&profile).load_last_kit()
    } else { None };
    let system_cache = dirs::cache_dir().ok_or_else(|| io::Error::other("no system cache directory"))?;
    let root = opts.cache.unwrap_or_else(|| system_cache.join("foxy"));
    let extra = system_cache.join("foxy-slint");
    let prefs = Preferences::load(&profile);
    // Match Iced and the installed foxyxplorer.desktop entry for every
    // top-level window. Set the ID after backend selection and before the
    // first window, keeping --help and the benchmark headless.
    #[cfg(target_os = "linux")]
    {
        slint::BackendSelector::new().select()?;
        slint::set_xdg_app_id("foxyxplorer")?;
    }
    let ui = DesktopWindow::new()?;
    {
        let weak = ui.as_weak();
        ui.on_confirmation_answer(move |accepted| {
            if let Some(ui) = weak.upgrade() { resolve_confirmation(&ui, accepted); }
        });
    }
    let img_perf = opts.img_perf.then(|| Rc::new(RefCell::new(desktop_img_perf::ImgPerf::default())));
    if let Some(perf) = &img_perf {
        println!("[desktop-img-perf] camera_mode={}", if opts.img_timer_camera { "timer" } else { "events" });
        let probe = perf.clone();
        match ui.window().set_rendering_notifier(move |state, _api| probe.borrow_mut().rendering(state)) {
            Ok(()) => perf.borrow_mut().notifier = true,
            Err(error) => eprintln!("[desktop-img-perf] render notifier unavailable: {error:?}; measuring GUI ticks only"),
        }
    }
    ui.set_english(prefs.english);
    ui.set_grid_color_index(prefs.grid_color);
    ui.set_custom_grid(desktop_settings::pack(prefs.grid_rgb));
    ui.set_start_location(format!("{} {}", prefs.start.0, prefs.start.1).into());
    ui.set_key_mode(prefs.key_mode);
    ui.set_desktop_version(env!("FOXY_APP_VERSION").into());
    ui.set_cleanup_diagnostics(opts.cleanup_diagnostics);
    ui.set_dark_mode(prefs.dark);
    ui.set_sidebar_visible(prefs.sidebar_visible);
    ui.set_sidebar_width(prefs.sidebar_width);
    ui.set_simplify_tenths((prefs.simplify_tolerance_m * 10.0).round() as f32);
    ui.set_kit_download_scope(prefs.kit_download_scope.index());
    ui.set_ftp_enabled(prefs.ftp_enabled);
    ui.window().set_size(LogicalSize::new(prefs.window_width, prefs.window_height));
    ui.window().set_maximized(prefs.maximized);

    // The local checkpoint and global map preferences are separate from all
    // portable session files.
    let preview_state = Rc::new(RefCell::new(PreviewState { cleanup_diagnostics: opts.cleanup_diagnostics, ..Default::default() }));
    desktop_track_groups::install(&ui, &preview_state);
    desktop_waypoint_groups::install(&ui, &preview_state);
    let inspection = Rc::new(RefCell::new(desktop_inspection::InspectionDisplay::default()));
    let grids = Rc::new(RefCell::new(GridDisplay::default()));
    let search_display = Rc::new(RefCell::new(desktop_search::SearchDisplay::default()));
    let importer = Rc::new(RefCell::new(ImportDisplay::default()));
    let exporter = Rc::new(RefCell::new(ExportDisplay::default()));
    let uploader = Rc::new(RefCell::new(desktop_upload::UploadDisplay::default()));
    let simulated_kit = opts.simulated_kit.map(|path| std::path::absolute(path)).transpose()?;
    ui.set_kit_download_simulated(simulated_kit.is_some());
    if simulated_kit.is_some() { println!("[desktop-kit] simulation enabled (HTTPS disabled for kit downloads)"); }
    let kit_download = Rc::new(RefCell::new(desktop_kit_download::DownloadDisplay::new(simulated_kit)));
    let export_kit = Rc::new(RefCell::new(None::<PathBuf>));
    let foxydrop = Rc::new(RefCell::new(desktop_foxydrop::DropDisplay::new(prefs.drop_port)));
    grids.borrow().attach(&ui);
    {
        let state = preview_state.borrow();
        ui.set_tracks(state.track_rows.clone().into());
        ui.set_waypoints(state.waypoint_rows.clone().into());
        state.waypoint_labels.attach(&ui);
        state.selection_layer.attach(&ui);
        state.vertex_layer.attach(&ui);
    }
    let map_preferences = MapPreferences::load(&profile);
    if let Some(notice) = startup_notice {
        eprintln!("[desktop-autosave] {notice}");
        ui.set_autosave_notice(notice.into());
    }
    let explicit = opts.session.as_deref().filter(|path| !desktop_autosave::is_internal_session(&profile,path));
    let restore_global_selection = explicit.is_none();
    let use_legacy_folder = explicit.is_none() && recovered.as_ref().is_none_or(|s| s.foxydrop_folder.is_empty());
    let initial = if let Some(path) = explicit {
        let preview = read_preview(path)?;
        if recovered.is_some() {
            let backup = desktop_autosave::preserve_before_cli_open(&profile)?;
            println!("[desktop-autosave] previous workspace preserved: {}", backup.display());
        }
        autosave.request_soon();
        install_preview(&ui, preview, &mut preview_state.borrow_mut(), &mut grids.borrow_mut())
    } else if let Some(saved) = recovered {
        let previous = saved.last_session_file.clone().filter(|path| !desktop_autosave::is_internal_session(&profile, path));
        let dirty = previous.is_some() || saved.last_kit.is_some() || !saved.tracks.is_empty() || !saved.waypoints.is_empty()
            || !saved.foxydrop_folder.is_empty();
        let fallback = profile.join("session.foxy");
        let preview = preview_from_session(previous.as_deref().unwrap_or(&fallback), saved);
        let next = install_preview(&ui, preview, &mut preview_state.borrow_mut(), &mut grids.borrow_mut());
        preview_state.borrow_mut().session_path = previous;
        if preview_state.borrow().session_path.is_none() {
            ui.set_session_name((if ui.get_english() { "Local session" } else { "Локальная сессия" }).into());
        }
        // The session codec has no dirty bit. Conservatively require confirmation
        // before discarding recovered objects; never mark a portable file saved.
        ui.set_import_dirty(dirty);
        ui.set_autosave_status((if ui.get_english() { "Local autosave restored" } else { "Локальная копия восстановлена" }).into());
        println!("[desktop-autosave] workspace restored: {}", fallback.display());
        next
    } else { start_camera(&ui) };
    foxydrop.borrow_mut().restore_folder(&ui, preview_state.borrow().session_metadata.as_ref());
    let autosave = Rc::new(RefCell::new(autosave));
    let initial = Rc::new(Cell::new(initial));
    println!("[desktop] profile={} cache={} (automatic downloads for the active XYZ map)", profile.display(), root.display());
    let mut cache = DesktopCache::new(root, extra)?;
    ui.set_attribution(desktop_tiles::attribution(BasemapSource::Osm).into());
    let camera = Rc::new(Cell::new(initial.get()));
    let waypoint_window = desktop_waypoint_window::install(&ui, &preview_state, &autosave, &camera, &grids)?;
    let local_cache = Rc::new(RefCell::new(None::<LocalCache>));
    let garmin_cache = Rc::new(RefCell::new(GarminCache::default()));
    // Load the kit for the already installed session, without fitting its
    // bounds or overwriting its embedded reference data. Reopening the
    // regional IMG keeps any valid kit layer restored from the session.
    restore_session_kit(&ui, &preview_state.borrow(), &mut local_cache.borrow_mut(),
        &mut grids.borrow_mut(), &mut export_kit.borrow_mut());
    if restore_global_selection { ui.set_basemap_index(map_preferences.xyz_index); }
    map_preferences.reopen_garmin(&ui, &mut garmin_cache.borrow_mut());
    desktop_maps::restore_portable_layer(&ui, &preview_state.borrow(), local_cache.borrow().as_ref());
    let dem = Rc::new(RefCell::new(DemDisplay::new(&ui)?));
    let wikimapia = Rc::new(RefCell::new(WikimapiaDisplay::new(&ui, Some(system_cache.join("foxy/wikimapia/v1")))?));
    let foxysync = desktop_foxysync::SyncDisplay::install(&ui, &profile, &export_kit, &grids, &foxydrop)?;
    let about = desktop_about::About::install(&ui)?;
    let settings = desktop_settings::Settings::install(
        &ui, &garmin_cache, &foxydrop, &export_kit, &autosave, &wikimapia, &search_display,
    )?;
    let rows = Rc::new(VecModel::<DesktopTile>::default());
    ui.set_tiles(rows.clone().into());
    // Capture on the GUI thread; only owned Session data crosses to the
    // autosave worker. Portable saves use the very same snapshot builder.
    let capture_session = {
        let state = preview_state.clone();
        let camera = camera.clone();
        let grids = grids.clone();
        let local_cache = local_cache.clone();
        let export_kit = export_kit.clone();
        let drop_display = foxydrop.clone();
        Rc::new(move |ui: &DesktopWindow, local: bool| -> io::Result<Session> {
            let active = local_cache.borrow().as_ref().map_or(0, |cache| {
                cache.session_layer(if ui.get_local_active() && !ui.get_garmin_active() { ui.get_local_index() } else { -1 })
            });
            let kit_path = export_kit.borrow();
            let state = state.borrow();
            let flags = desktop_session::ViewFlags::from_ui(ui);
            let overlays = grids.borrow().session_overlays();
            let kit = kit_path.as_deref().map(|path| (path, active));
            let mut session = if local {
                desktop_session::local_snapshot(&state, camera.get(), flags, overlays, kit)
            } else {
                desktop_session::snapshot(&state, camera.get(), flags, overlays, kit)
            }?;
            drop_display.borrow().capture_folder(&mut session);
            use foxy_core::session::{PortableView, SessionLayer};
            let layer = if ui.get_local_active() && !ui.get_garmin_active() {
                let i = ui.get_local_index();
                let name = usize::try_from(i).ok().and_then(|i| ui.get_local_maps().row_data(i)).unwrap_or_default();
                SessionLayer::Kit { name: name.to_string(), slot: active }
            } else if ui.get_garmin_active() { SessionLayer::Img } else {
                match BasemapSource::from_index(ui.get_basemap_index().max(0) as usize).unwrap_or(BasemapSource::Osm) {
                    BasemapSource::Osm => SessionLayer::Osm, BasemapSource::OpenTopoMap => SessionLayer::OpenTopoMap,
                    BasemapSource::Esri => SessionLayer::Esri, BasemapSource::Sentinel2 => SessionLayer::Sentinel2,
                }
            };
            let kit_name = kit_path.as_deref().or(session.last_kit.as_deref())
                .and_then(Path::file_name).and_then(|n| n.to_str()).map(str::to_owned)
                .or_else(|| session.portable.as_ref().and_then(|p| p.kit_name.clone()));
            session.portable = Some(PortableView { kit_name, layer,
                wikimapia: ui.get_show_wikimapia(), palette: state.track_display.into() });
            Ok(session)
        })
    };
    // Present existing IMG frames directly on camera input by default.
    // The timer remains responsible for scheduling and polling IMG jobs.
    // The timer-only presentation path is retained for comparison.
    let apply_camera_input = {
        let camera = camera.clone();
        let garmin_cache = garmin_cache.clone();
        let preview_state = preview_state.clone();
        let grids = grids.clone();
        let dem = dem.clone();
        let wikimapia = wikimapia.clone();
        let rows = rows.clone();
        let img_perf = img_perf.clone();
        let event_camera = !opts.img_timer_camera;
        Rc::new(move |ui: &DesktopWindow, next: Camera, pan: bool| {
            if camera.get() == next { return; }
            camera.set(next);
            if !ui.get_garmin_active() { return; }
            let started = img_perf.is_some().then(Instant::now);
            let mut presented = false;
            if event_camera {
                if let Some(v) = viewport(ui) {
                    // DEM is viewport-specific: hide/cancel its old image in
                    // the same callback that moves the cached IMG frame.
                    if ui.get_show_dem() { dem.borrow_mut().observe(ui, v, next, false); }
                    presented = garmin_cache.borrow_mut().present_camera(ui, &rows, v, next);
                    if presented {
                        // Both layers follow the same camera in one callback.
                        // Reuse the normal geometry update path, including
                        // its background cache and pending visibility swap.
                        preview_state.borrow_mut().update_geometry(ui,v,next);
                        // Reference grids must follow the same immediate camera.
                        grids.borrow_mut().update(ui,v,next,None);
                        wikimapia.borrow_mut().present(ui,v,next);
                    }
                }
            }
            if let (Some(perf), Some(started)) = (&img_perf, started) {
                perf.borrow_mut().input(pan,presented,started);
            }
        })
    };
    {
        let camera = camera.clone();
        let weak = ui.as_weak();
        let apply = apply_camera_input.clone();
        ui.on_pan_by(move |dx, dy| {
            let Some(ui) = weak.upgrade() else { return };
            if ui.get_foxydrop_dialog_open() || ui.get_kit_download_stage() != 0 { return; }
            let mut c = camera.get();
            c.pan_by(f64::from(dx), f64::from(dy));
            apply(&ui,c,true);
        });
    }
    {
        let camera = camera.clone();
        let weak = ui.as_weak();
        let apply = apply_camera_input;
        ui.on_zoom_at(move |x, y, delta| {
            let Some(ui) = weak.upgrade() else { return };
            if ui.get_foxydrop_dialog_open() || ui.get_kit_download_stage() != 0 { return; }
            let Some(v) = viewport(&ui) else { return };
            let mut c = camera.get();
            c.zoom_at(v, f64::from(x), f64::from(y), f64::from(delta));
            apply(&ui,c,false);
        });
    }
    {
        let camera = camera.clone();
        let grids = grids.clone();
        let weak = ui.as_weak();
        ui.on_fit_map(move || {
            let Some(ui) = weak.upgrade() else { return };
            if tracklist_busy(&ui) { return; }
            let Some(v) = viewport(&ui) else { return };
            let fit = grids.borrow().fit_camera(v);
            if let Some(next) = fit {
                camera.set(next);
            } else if ui.get_garmin_active() {
                ui.invoke_fit_garmin_map();
            } else if ui.get_local_active() {
                ui.invoke_fit_local_map();
            }
        });
    }
    {
        let state = preview_state.clone();
        let weak = ui.as_weak();
        ui.on_cycle_track_display(move || {
            let Some(ui) = weak.upgrade() else { return };
            if tracklist_busy(&ui) { return; }
            let Ok(mut state) = state.try_borrow_mut() else { return };
            state.track_display = state.track_display.next();
            ui.set_track_display_mode(match &state.track_display {
                TrackDisplay::Properties => 0,
                TrackDisplay::Rainbow(_) => 1,
                TrackDisplay::Chronology => 2,
            });
            state.invalidate_geometry(&ui);
        });
    }
    {
        let camera = camera.clone();
        let initial = initial.clone();
        let weak = ui.as_weak();
        // Retain the last directory for this process only, without modifying
        // production preferences.
        let preview_state = preview_state.clone();
        let grids = grids.clone();
        let last_dir = Rc::new(RefCell::new(preview_state.borrow().session_path.as_deref().and_then(Path::parent).map(Path::to_path_buf)));
        let local_cache = local_cache.clone();
        let export_kit = export_kit.clone();
        let autosave = autosave.clone();
        let profile = profile.clone();
        let search = search_display.clone();
        let drop_display = foxydrop.clone();
        let sync = foxysync.clone();
        ui.on_open_session(move || {
            let Some(ui) = weak.upgrade() else { return };
            if ui.get_foxydrop_dialog_open() || ui.get_kit_download_stage() != 0 || ui.get_import_stage() != 0 || ui.get_export_stage() != 0 || ui.get_prop_active() { return; }
            let Some(_dialog_guard) = NativeDialogGuard::enter() else { return; };
            let parent = ui.window().window_handle();
            let mut dialog = rfd::FileDialog::new()
                .set_parent(&parent)
                .set_title(if ui.get_english() { "Open session" } else { "Открыть сессию" })
                .add_filter("FoxyXplorer (.foxy)", &["foxy"]);
            if let Some(dir) = last_dir.borrow().as_ref() { dialog = dialog.set_directory(dir); }
            let Some(path) = dialog.pick_file() else { return };
            if desktop_autosave::is_internal_session(&profile, &path) {
                ui.set_session_error((if ui.get_english() { "Internal autosave; restored on startup" } else { "Служебная копия; восстанавливается при запуске" }).into());
                return;
            }
            let current = export_kit.borrow().clone();
            match read_preview_with_kit(&path, current.as_deref()) {
                Ok(preview) => {
                    let drop_display = drop_display.clone();
                    let search = search.clone();
                    let preview_state = preview_state.clone();
                    let grids = grids.clone();
                    let local_cache = local_cache.clone();
                    let export_kit = export_kit.clone();
                    let initial = initial.clone();
                    let camera = camera.clone();
                    let last_dir = last_dir.clone();
                    let autosave = autosave.clone();
                    let prompt = desktop_import::discard_prompt(&ui);
                    let sync = sync.clone();
                    // The prepared preview is consumed only after acceptance.
                    confirm_or_continue(&ui, prompt, move |ui, accepted| {
                        if !accepted { return; }
                        sync.stop(ui);
                        drop_display.borrow_mut().restore_folder(&ui, Some(&preview.metadata));
                        search.borrow_mut().reset_source(&ui);
                        let next = install_preview(&ui, preview, &mut preview_state.borrow_mut(), &mut grids.borrow_mut());
                        restore_session_kit(&ui, &preview_state.borrow(), &mut local_cache.borrow_mut(),
                            &mut grids.borrow_mut(), &mut export_kit.borrow_mut());
                        ui.set_basemap_index(BasemapSource::Osm.index() as i32);
                        desktop_maps::restore_portable_layer(ui, &preview_state.borrow(), local_cache.borrow().as_ref());
                        initial.set(next);
                        camera.set(next);
                        *last_dir.borrow_mut() = path.parent().map(Path::to_path_buf);
                        autosave.borrow_mut().request_soon();
                        ui.set_autosave_status("".into());
                        println!("[desktop] session opened: {}", path.display());
                    });
                }
                Err(e) => {
                    eprintln!("[desktop] cannot open {}: {e}", path.display());
                    ui.set_session_error(path.file_name().unwrap_or(path.as_os_str()).to_string_lossy().as_ref().into());
                }
            }
        });
    }
    // A checked download and a manual folder selection use exactly the
    // same kit adapter. Preparation must succeed before the current kit,
    // grid, camera, or export/import directory can change.
    let kit_last_dir = Rc::new(RefCell::new(export_kit.borrow().as_deref().and_then(Path::parent).map(Path::to_path_buf)));
    let install_kit = {
        let camera = camera.clone();
        let initial = initial.clone();
        let local_cache = local_cache.clone();
        let grids = grids.clone();
        let last_dir = kit_last_dir.clone();
        let export_kit = export_kit.clone();
        let search = search_display.clone();
        let autosave = autosave.clone();
        let drop_display = foxydrop.clone();
        let state = preview_state.clone();
        let sync = foxysync.clone();
        Rc::new(move |ui: &DesktopWindow, path: &Path, downloaded: bool| -> io::Result<()> {
            let path = std::path::absolute(path)?;
            let kit = if downloaded { PreparedKit::read_downloaded(&path)? } else { PreparedKit::read(&path)? };
            // Only a prepared, actually opened kit retires the previous server.
            sync.stop(ui);
            drop_display.borrow_mut().kit_changed(ui, export_kit.borrow().as_deref(), &path);
            search.borrow_mut().reset_source(ui);
            let fit = kit.install(ui, &path, &mut local_cache.borrow_mut(), &mut grids.borrow_mut(), None);
            if let Some(next) = fit { initial.set(next); camera.set(next); }
            *last_dir.borrow_mut() = path.parent().map(Path::to_path_buf);
            let same_kit = export_kit.borrow().as_deref().and_then(|p| std::path::absolute(p).ok())
                .is_some_and(|p| p == path);
            if !same_kit { state.borrow_mut().ftp_remote_folder_override = Some(String::new()); }
            *export_kit.borrow_mut() = Some(path.clone());
            ui.set_upload_kit_open(true);
            ui.set_import_dirty(true);
            ui.set_session_save_status("".into());
            autosave.borrow_mut().request_soon();
            println!("[desktop-ozf] read-only kit opened: {}", path.display());
            Ok(())
        })
    };
    if let Some(path) = fallback_kit {
        match install_kit(&ui, &path, false) {
            Ok(()) => ui.set_import_dirty(false),
            Err(error) => ui.set_autosave_notice(format!("{}: {error}", path.display()).into()),
        }
    }
    if use_legacy_folder {
        if let Some(path) = legacy_folder { foxydrop.borrow_mut().set_folder(&ui, path); }
    }
    {
        let install_kit = install_kit.clone();
        let last_dir = kit_last_dir.clone();
        let weak = ui.as_weak();
        ui.on_open_kit(move || {
            let Some(ui) = weak.upgrade() else { return };
            if ui.get_foxydrop_dialog_open() || ui.get_kit_download_stage() != 0 || ui.get_import_stage() != 0 || ui.get_export_stage() != 0 || ui.get_prop_active() { return; }
            let Some(_dialog_guard) = NativeDialogGuard::enter() else { return; };
            let parent = ui.window().window_handle();
            let mut dialog = rfd::FileDialog::new().set_parent(&parent)
                .set_title(if ui.get_english() { "Open map kit (read-only)" } else { "Открыть комплект (только чтение)" });
            if let Some(dir) = last_dir.borrow().as_ref() { dialog = dialog.set_directory(dir); }
            let Some(path) = dialog.pick_folder() else { return };
            if let Err(error) = install_kit(&ui, &path, false) {
                eprintln!("[desktop-ozf] cannot open {}: {error}", path.display());
                ui.set_kit_error(path.file_name().unwrap_or(path.as_os_str()).to_string_lossy().as_ref().into());
            }
        });
    }
    {
        use desktop_file_drop::DropAction;
        let install = install_kit.clone();
        let importer = importer.clone();
        let grids = grids.clone();
        let state = preview_state.clone();
        desktop_file_drop::install(&ui, move |ui, action| match action {
            DropAction::Kit(path) => {
                if let Err(error) = install(ui, &path, false) {
                    eprintln!("[desktop] cannot open kit: {error}");
                    ui.set_kit_error(path.file_name().unwrap_or(path.as_os_str()).to_string_lossy().as_ref().into());
                }
            }
            DropAction::Import(paths) => {
                state.borrow_mut().last_open_dir = paths.first().and_then(|p| p.parent()).map(Path::to_owned);
                importer.borrow_mut().start(ui, paths, grids.borrow().import_grid());
            }
            DropAction::Garmin => ui.set_import_status((if ui.get_english() {
                "Choose the Garmin IMG in Settings → Maps."
            } else { "Выберите Garmin IMG в настройках на вкладке «Карты»." }).into()),
            DropAction::Unsupported => ui.set_import_status((if ui.get_english() {
                "Drop geodata files together or one map kit separately."
            } else { "Перетащите файлы геоданных вместе или один комплект карт отдельно." }).into()),
        });
    }
    // FoxyDrop is application-owned; closing the dialog does not stop it.
    {
        let drop_display = foxydrop.clone();
        let weak = ui.as_weak();
        ui.on_foxydrop_open(move || {
            let Some(ui) = weak.upgrade() else { return; };
            if tracklist_busy(&ui) || !ui.get_track_structure_allowed() { return; }
            if !ui.get_sync_blocked() { drop_display.borrow_mut().open(&ui); }
        });
    }
    {
        let weak = ui.as_weak();
        ui.on_foxydrop_close(move || {
            if let Some(ui) = weak.upgrade() {
                if !NativeDialogGuard::active() { ui.set_foxydrop_dialog_open(false); }
            }
        });
    }
    {
        let weak = ui.as_weak();
        let drop_display = foxydrop.clone();
        ui.on_foxydrop_select_ip(move |index| {
            if let Some(ui) = weak.upgrade().filter(|ui| ui.get_foxydrop_dialog_open()) {
                drop_display.borrow_mut().select_ip(&ui, index);
            }
        });
    }
    {
        let weak = ui.as_weak();
        let drop_display = foxydrop.clone();
        ui.on_foxydrop_refresh(move || {
            if let Some(ui) = weak.upgrade().filter(|ui| ui.get_foxydrop_dialog_open()) {
                drop_display.borrow_mut().refresh(&ui);
            }
        });
    }
    {
        let weak = ui.as_weak();
        let drop_display = foxydrop.clone();
        let current_kit = export_kit.clone();
        let autosave = autosave.clone();
        ui.on_foxydrop_choose_folder(move || {
            let Some(ui) = weak.upgrade().filter(|ui| ui.get_foxydrop_dialog_open()) else { return; };
            if !drop_display.borrow().can_choose_folder() { return; }
            let Some(_dialog_guard) = NativeDialogGuard::enter() else { return; };
            let parent = ui.window().window_handle();
            let mut dialog = rfd::FileDialog::new().set_parent(&parent)
                .set_title(if ui.get_english() { "Choose FoxyDrop upload folder" } else { "Выберите папку приёма FoxyDrop" });
            if let Some(path) = drop_display.borrow().folder_picker_start(current_kit.borrow().as_deref()) {
                dialog = dialog.set_directory(path);
            }
            // No borrow of the controller or kit during the native dialog.
            if let Some(path) = dialog.pick_folder() {
                match std::path::absolute(path) {
                    Ok(path) => {
                        if drop_display.borrow_mut().set_folder(&ui, path) {
                            ui.set_import_dirty(true);
                            ui.set_session_save_status("".into());
                            autosave.borrow_mut().request_soon();
                        }
                    }
                    Err(error) => ui.set_foxydrop_error(error.to_string().into()),
                }
            }
        });
    }
    {
        let weak = ui.as_weak();
        let drop_display = foxydrop.clone();
        ui.on_foxydrop_start(move || {
            if let Some(ui) = weak.upgrade().filter(|ui| ui.get_foxydrop_dialog_open()) {
                if !ui.get_sync_blocked() && !NativeDialogGuard::active() { drop_display.borrow_mut().start(&ui); }
            }
        });
    }
    {
        let weak = ui.as_weak();
        let drop_display = foxydrop.clone();
        ui.on_foxydrop_stop(move || {
            if let Some(ui) = weak.upgrade().filter(|ui| ui.get_foxydrop_dialog_open()) {
                if !NativeDialogGuard::active() { drop_display.borrow_mut().stop(&ui); }
            }
        });
    }
    {
        let download = kit_download.clone();
        let weak = ui.as_weak();
        ui.on_kit_download_open(move || {
            let Some(ui) = weak.upgrade() else { return; };
            if tracklist_busy(&ui) || !ui.get_track_structure_allowed() { return; }
            download.borrow_mut().open(&ui);
        });
    }
    {
        let download = kit_download.clone();
        let weak = ui.as_weak();
        ui.on_kit_download_check(move || {
            if let Some(ui) = weak.upgrade() {
                if !NativeDialogGuard::active() { download.borrow_mut().check(&ui); }
            }
        });
    }
    {
        let download = kit_download.clone();
        let weak = ui.as_weak();
        let current_kit = export_kit.clone();
        let last_parent = kit_last_dir.clone();
        ui.on_kit_download_choose(move || {
            let Some(ui) = weak.upgrade() else { return; };
            let Some(name) = download.borrow().ready_name().map(str::to_owned) else { return; };
            let Some(_dialog_guard) = NativeDialogGuard::enter() else { return; };
            let parent = ui.window().window_handle();
            let title = if ui.get_english() { format!("Choose parent directory for {name}") } else { format!("Выберите родительскую папку для {name}") };
            let mut dialog = rfd::FileDialog::new().set_parent(&parent).set_title(&title);
            let directory = current_kit.borrow().as_deref().and_then(Path::parent).map(Path::to_path_buf)
                .or_else(|| last_parent.borrow().clone());
            if let Some(directory) = directory.filter(|p| p.is_dir()) { dialog = dialog.set_directory(directory); }
            // No controller borrow across the native dialog. Cancellation
            // leaves the checked plan available, with no created files.
            let Some(path) = dialog.pick_folder() else { return; };
            match std::path::absolute(path) {
                Ok(path) => download.borrow_mut().start_download(&ui, path),
                Err(error) => ui.set_kit_download_message(error.to_string().into()),
            }
        });
    }
    {
        let download = kit_download.clone();
        let weak = ui.as_weak();
        ui.on_kit_download_cancel(move || {
            if let Some(ui) = weak.upgrade() {
                if !NativeDialogGuard::active() { download.borrow_mut().cancel(&ui); }
            }
        });
    }
    {
        let download = kit_download.clone();
        let weak = ui.as_weak();
        ui.on_kit_download_back(move || {
            if let Some(ui) = weak.upgrade() {
                if !NativeDialogGuard::active() { download.borrow_mut().back(&ui); }
            }
        });
    }
    {
        let download = kit_download.clone();
        let weak = ui.as_weak();
        ui.on_kit_download_ftp_settings(move || {
            if let Some(ui) = weak.upgrade() {
                if !NativeDialogGuard::active() { download.borrow_mut().edit_profile(&ui); }
            }
        });
    }
    {
        let download = kit_download.clone();
        let weak = ui.as_weak();
        ui.on_kit_download_ftp_save(move || {
            if let Some(ui) = weak.upgrade() {
                if !NativeDialogGuard::active() { download.borrow_mut().save_profile(&ui); }
            }
        });
    }
    {
        let download = kit_download.clone();
        let current_kit = export_kit.clone();
        let grids = grids.clone();
        let weak = ui.as_weak();
        ui.on_kit_download_ftp_fetch(move |missing_only| {
            let Some(ui) = weak.upgrade() else { return; };
            if NativeDialogGuard::active() || ui.get_import_stage() != 0 || ui.get_export_stage() != 0 || ui.get_prop_active() { return; }
            download.borrow_mut().start_ftp_fetch(&ui, current_kit.borrow().as_deref(), grids.borrow().kit_grid(), missing_only);
        });
    }
    {
        let download = kit_download.clone();
        let current_kit = export_kit.clone();
        let grids = grids.clone();
        let weak = ui.as_weak();
        ui.on_import_ftp_open(move || {
            let Some(ui) = weak.upgrade() else { return };
            if NativeDialogGuard::active() || ui.get_import_stage() != 0 || ui.get_export_stage() != 0 || ui.get_prop_active() { return; }
            if ui.get_kit_download_stage() != 0 { return; }
            let kit_ref = current_kit.borrow();
            let Some(kit) = kit_ref.as_deref() else {
                ui.set_object_action_status(if ui.get_english() {
                    "FTP geodata requires an open map kit"
                } else {
                    "FTP-геоданные требуют открытого комплекта карт"
                }.into());
                return;
            };
            download.borrow_mut().start_ftp_import(&ui, kit, grids.borrow().kit_grid().cloned());
        });
    }
    {
        let download = kit_download.clone();
        let current_kit = export_kit.clone();
        let grids = grids.clone();
        let importer = importer.clone();
        let weak = ui.as_weak();
        ui.on_kit_download_ftp_import(move || {
            let Some(ui) = weak.upgrade() else { return; };
            if NativeDialogGuard::active() || ui.get_import_stage() != 0 || ui.get_export_stage() != 0 || ui.get_prop_active() { return; }
            let paths = download.borrow_mut().take_ftp_import(&ui, current_kit.borrow().as_deref());
            if let Some(paths) = paths {
                // The normal importer owns parsing, duplicate resolution,
                // protected-object checks, live IDs, history and publishing.
                importer.borrow_mut().start(&ui, paths, grids.borrow().import_grid());
            }
        });
    }
    {
        let download = kit_download.clone();
        let grids = grids.clone();
        let weak = ui.as_weak();
        ui.on_kit_download_install(move || {
            let Some(ui) = weak.upgrade() else { return; };
            let Some(_dialog_guard) = NativeDialogGuard::enter() else { return; };
            let Some(path) = download.borrow().open_path() else { return; };
            match desktop_kit_download::prepare_open(&path).and_then(|_| install_kit(&ui, &path, true)) {
                Ok(()) => {
                    // Do not mistake retained portable session overlays for
                    // the newly installed kit's own reference grid.
                    let local_grid = grids.borrow().kit_grid().cloned();
                    download.borrow_mut().after_open(&ui, &path, local_grid);
                }
                Err(error) => ui.set_kit_download_detail(format!("{}: {error}", if ui.get_english() { "Cannot open the downloaded kit" } else { "Не удалось открыть скачанный комплект" }).into()),
            }
        });
    }
    {
        let state = preview_state.clone();
        let export_kit = export_kit.clone();
        let capture_session = capture_session.clone();
        let autosave = autosave.clone();
        let profile = profile.clone();
        let weak = ui.as_weak();
        ui.on_save_session(move || {
            let Some(ui) = weak.upgrade() else { return; };
            if ui.get_foxydrop_dialog_open() || ui.get_kit_download_stage() != 0 || ui.get_import_stage() != 0 || ui.get_export_stage() != 0 || ui.get_prop_active() { return; }
            let Some(_dialog_guard) = NativeDialogGuard::enter() else { return; };
            let previous = state.borrow().session_path.clone();
            let kit_path = export_kit.borrow().clone();
            let (path, prompt) = match desktop_session::choose_destination(&ui, previous.as_deref(), kit_path.as_deref()) {
                Ok(Some(choice)) => choice,
                Ok(None) => return,
                Err(error) => {
                    session_save_error(&ui, &error);
                    return;
                }
            };
            let state = state.clone();
            let capture_session = capture_session.clone();
            let autosave = autosave.clone();
            let profile = profile.clone();
            confirm_or_continue(&ui, prompt, move |ui, accepted| {
                if !accepted { return; }
                let result = (|| -> io::Result<PathBuf> {
                    if desktop_autosave::is_internal_session(&profile, &path) {
                        return Err(io::Error::other(if ui.get_english() { "Choose a portable file, not the internal autosave" } else { "Выберите отдельный файл, а не служебную копию" }));
                    }
                    let snapshot = capture_session(ui, false)?;
                    let path = std::path::absolute(path)?;
                    write_session_to(&snapshot, &path)?;
                    Ok(path)
                })();
                match result {
                    Ok(path) => {
                        state.borrow_mut().session_path = Some(path.clone());
                        ui.set_session_name(path.file_name().unwrap_or(path.as_os_str()).to_string_lossy().as_ref().into());
                        ui.set_session_camera(true);
                        ui.set_import_dirty(false);
                        autosave.borrow_mut().request_soon();
                        ui.set_session_error("".into());
                        ui.set_session_save_status((if ui.get_english() { "Session saved" } else { "Сессия сохранена" }).into());
                        println!("[desktop] session saved: {}", path.display());
                    }
                    Err(error) => session_save_error(ui, &error),
                }
            });
        });
    }
    {
        let camera = camera.clone();
        let initial = initial.clone();
        let local_cache = local_cache.clone();
        let weak = ui.as_weak();
        ui.on_fit_local_map(move || {
            let Some(ui)=weak.upgrade() else { return };
            if ui.get_foxydrop_dialog_open() || ui.get_kit_download_stage() != 0 { return; }
            let Some(v)=viewport(&ui) else { return };
            let cache=local_cache.borrow();
            let Some(cache)=cache.as_ref() else { return };
            let Some(index)=cache.valid_index(ui.get_local_index()) else { return };
            if let Some(next)=cache.fit_camera(index,v) { initial.set(next);camera.set(next); }
        });
    }
    {
        let camera=camera.clone();
        let initial=initial.clone();
        let garmin_cache=garmin_cache.clone();
        let weak=ui.as_weak();
        ui.on_fit_garmin_map(move || {
            let Some(ui)=weak.upgrade() else { return };
            if ui.get_foxydrop_dialog_open() || ui.get_kit_download_stage() != 0 { return; }
            let Some(v)=viewport(&ui) else { return };
            if let Some(next)=garmin_cache.borrow().fit_camera(v) { initial.set(next); camera.set(next); }
        });
    }
    {
        let camera = camera.clone();
        let preview_state = preview_state.clone();
        let weak = ui.as_weak();
        ui.on_center_object(move |track,index| {
            if !weak.upgrade().is_some_and(|ui| !ui.get_foxydrop_dialog_open() && ui.get_kit_download_stage() == 0) { return; }
            if let Some(next) = preview_state.borrow().center(track,index,camera.get()) { camera.set(next); }
        });
    }
    {
        let state = preview_state.clone();
        let camera = camera.clone();
        let weak = ui.as_weak();
        ui.on_map_select_at(move |x, y, ctrl, shift| {
            let Some(ui) = weak.upgrade() else { return -1; };
            if ui.get_map_tool() != 1 || ui.get_foxydrop_dialog_open() || ui.get_kit_download_stage() != 0 || ui.get_import_stage() != 0 || ui.get_export_stage() != 0
                || ui.get_prop_active() || ui.get_wm_selected() { return -1; }
            let Some(v) = viewport(&ui) else { return -1; };
            let (x,y) = (f64::from(x),f64::from(y));
            if !(x >= 0.0 && x < v.w && y >= 0.0 && y < v.h) { return -1; }
            let mut state = state.borrow_mut();
            let Some((track,id,selected)) = state.select_map_at(v,camera.get(),x,y,ctrl,shift)
                else { return 0; };
            state.publish_list_controls(&ui, true);
            state.publish_list_controls(&ui, false);
            state.publish_tracklist_edit_controls(&ui);
            if selected {
                // Reveal a currently listed row by stable ID, without clearing
                // the user's filter or changing the camera.
                if track { state.reveal_track_folder(id); }
                else if state.unfold_waypoint(id) { state.publish_waypoint_rows(); }
                let model = if track { &state.track_rows } else { &state.waypoint_rows };
                let id = id.to_string();
                if let Some(row) = model.iter().position(|r| r.object_id.as_str() == id.as_str()) {
                    if let Ok(row) = i32::try_from(row) { ui.invoke_reveal_search_object(track, row); }
                }
            }
            1
        });
    }
    let waypoint_press = Rc::new(Cell::new(None::<(Viewport, Camera, (f64,f64))>));
    {
        let camera = camera.clone(); let weak = ui.as_weak(); let press = waypoint_press.clone();
        ui.on_map_waypoint_press(move |x,y| {
            press.set(None);
            let Some(ui) = weak.upgrade() else { return false; };
            if ui.get_map_tool() != 3 || tracklist_busy(&ui) { return false; }
            let Some(v) = viewport(&ui) else { return false; };
            let p = (f64::from(x),f64::from(y));
            if !(p.0 >= 0.0 && p.0 < v.w && p.1 >= 0.0 && p.1 < v.h) { return false; }
            let c = camera.get();
            if desktop_context::map_coordinates(v,c,p).is_none() { return false; }
            press.set(Some((v,c,p)));
            true
        });
    }
    {
        let state = preview_state.clone(); let camera = camera.clone(); let weak = ui.as_weak();
        let child = waypoint_window.as_weak();
        ui.on_map_waypoint_click(move |x,y| {
            let press = waypoint_press.take();
            let Some(ui) = weak.upgrade() else { return; };
            if ui.get_map_tool() != 3 || tracklist_busy(&ui) { return; }
            let Some(v) = viewport(&ui) else { return; };
            let p = (f64::from(x),f64::from(y));
            if !(p.0 >= 0.0 && p.0 < v.w && p.1 >= 0.0 && p.1 < v.h) { return; }
            let c = camera.get();
            if press != Some((v,c,p)) { return; }
            let Some((lat,lon)) = desktop_context::map_coordinates(v,c,p) else { return; };
            if let Some(editor) = child.upgrade() {
                desktop_waypoint_window::open_new(&ui, &editor, &state, c, lat, lon, false);
            }
        });
    }
    // Iced records DrawTrack vertices on press, not motion. The gesture is
    // routed once by Slint; the f64 geographic point is captured immediately.
    {
        let state=preview_state.clone(); let camera=camera.clone(); let weak=ui.as_weak();
        ui.on_draw_point(move |x,y,shift| {
            let Some(ui)=weak.upgrade() else {return false;};
            if ui.get_map_tool()!=4 || tracklist_busy(&ui) {return false;}
            let Some(v)=viewport(&ui) else {return false;};
            let p=(f64::from(x),f64::from(y));
            if !(p.0>=0.0 && p.0<v.w && p.1>=0.0 && p.1<v.h) {return false;}
            let c=camera.get();
            let Some((lat,lon))=desktop_context::map_coordinates(v,c,p) else {return false;};
            let Ok(mut state)=state.try_borrow_mut() else {return false;};
            let first=state.drawing.is_none();
            match state.add_drawing_point((lon,lat),shift) {
                Ok(())=>{
                    if first {state.publish_selection();state.publish_list_controls(&ui,true);state.publish_list_controls(&ui,false);state.publish_tracklist_edit_controls(&ui);}
                    ui.set_draw_active(true);
                    ui.set_object_action_status("".into());
                    true
                }
                Err(error)=>{
                    if state.drawing.is_none() {state.drawing_layer.clear(&ui);}
                    ui.set_object_action_status(error.text(ui.get_english()).into()); false
                }
            }
        });
    }
    {
        let state = preview_state.clone();
        let weak = ui.as_weak();
        ui.on_undo_draft_point(move || {
            let Some(ui) = weak.upgrade() else { return; };
            if tracklist_busy(&ui) || ui.get_inspection_active() { return; }
            let Ok(mut state) = state.try_borrow_mut() else { return; };
            let tool = ui.get_map_tool();
            if !state.undo_draft_point(tool) { return; }
            if tool == 4 && state.drawing.is_none() {
                state.drawing_layer.clear(&ui);
                state.publish_tracklist_edit_controls(&ui);
            } else if tool == 7 && state.polygon_draft.is_empty() {
                state.area_layer.clear_polygon(&ui);
            }
            ui.set_object_action_status(if tool == 7 && !state.polygon_draft.is_empty() {
                polygon_draft_hint(ui.get_english()).into()
            } else {
                "".into()
            });
        });
    }
    // Freehand captures motion only while its own left-button gesture is
    // active. No cursor timer may invent fixes or commit a lost grab.
    {
        let state=preview_state.clone(); let camera=camera.clone(); let weak=ui.as_weak();
        ui.on_freehand_start(move |x,y,shift| {
            let Some(ui)=weak.upgrade() else {return false;};
            if ui.get_map_tool()!=5 || tracklist_busy(&ui) {return false;}
            let Some(v)=viewport(&ui) else {return false;};
            let p=(f64::from(x),f64::from(y));
            if !(p.0>=0.0 && p.0<v.w && p.1>=0.0 && p.1<v.h) {return false;}
            let Some((lat,lon))=desktop_context::map_coordinates(v,camera.get(),p) else {return false;};
            let Ok(mut state)=state.try_borrow_mut() else {return false;};
            match state.start_freehand((lon,lat),shift) {
                Ok(())=>{
                    ui.set_draw_active(true); ui.set_object_action_status("".into()); true
                }
                Err(error)=>{ui.set_object_action_status(error.text(ui.get_english()).into()); false}
            }
        });
    }
    {
        let state=preview_state.clone(); let camera=camera.clone(); let weak=ui.as_weak();
        ui.on_freehand_move(move |x,y,shift| {
            let Some(ui)=weak.upgrade() else {return false;};
            if ui.get_map_tool()!=5 || !ui.get_freehand_pressed() || tracklist_busy(&ui) {return false;}
            let Some(v)=viewport(&ui) else {return false;};
            let p=(f64::from(x),f64::from(y));
            if !(p.0>=0.0 && p.0<v.w && p.1>=0.0 && p.1<v.h) {return true;}
            let Ok(mut state)=state.try_borrow_mut() else {return false;};
            let first=state.drawing.as_ref().is_some_and(|d|d.points.len()==1);
            match state.sample_freehand(v,camera.get(),p,shift) {
                Ok(added)=>{
                    if added && first {state.publish_selection();state.publish_list_controls(&ui,true);state.publish_list_controls(&ui,false);state.publish_tracklist_edit_controls(&ui);}
                    true
                }
                Err(error)=>{
                    state.drawing=None; state.drawing_layer.clear(&ui);
                    ui.set_object_action_status(error.text(ui.get_english()).into()); false
                }
            }
        });
    }
    {
        let state=preview_state.clone(); let weak=ui.as_weak(); let autosave=autosave.clone();
        ui.on_draw_finish(move || {
            let Some(ui)=weak.upgrade() else {return;};
            if !matches!(ui.get_map_tool(),4|5) || tracklist_busy(&ui) {return;}
            let Ok(mut state)=state.try_borrow_mut() else {return;};
            let Some(draft)=&state.drawing else {return;};
            let (freehand,raw)=(draft.freehand,draft.points.len());
            if freehand!=(ui.get_map_tool()==5) {return;}
            let result=state.finish_drawing(ui.get_english(), slider_simplify_tolerance(ui.get_simplify_tenths()));
            state.drawing_layer.clear(&ui);
            match result {
                Ok((_id,append,count))=>{
                    state.sync_tracklist(&ui);
                    state.publish_selection();
                    state.publish_list(&ui,true); state.publish_list(&ui,false);
                    state.invalidate_geometry(&ui);
                    ui.set_import_dirty(true); ui.set_session_save_status("".into()); autosave.borrow_mut().request_soon();
                    let message=if freehand {match (ui.get_english(),append) {
                        (true,true)=>format!("Freehand: added {count} points (simplified {raw} → {count})"),
                        (false,true)=>format!("Freehand: добавлено {count} точек (упрощено {raw} → {count})"),
                        (true,false)=>format!("Freehand: track created (simplified {raw} → {count})"),
                        (false,false)=>format!("Freehand: создан трек (упрощено {raw} → {count})"),
                    }} else {match (ui.get_english(),append) {
                        (true,true)=>format!("Added {count} points to track"), (false,true)=>format!("Добавлено {count} точек к треку"),
                        (true,false)=>format!("New track created ({count} points)"), (false,false)=>format!("Создан новый трек ({count} точек)"),
                    }};
                    ui.set_object_action_status(message.into());
                }
                Err(error)=>ui.set_object_action_status(error.text(ui.get_english()).into()),
            }
        });
    }
    {
        let state=preview_state.clone(); let weak=ui.as_weak();
        ui.on_draw_cancel(move || {
            let Some(ui)=weak.upgrade() else {return;};
            let Ok(mut state)=state.try_borrow_mut() else {return;};
            if state.drawing.take().is_some() {
                state.drawing_layer.clear(&ui);
                ui.set_object_action_status(if ui.get_english(){"Creation canceled"}else{"Рисование отменено"}.into());
            }
        });
    }
    {
        let state=preview_state.clone();let weak=ui.as_weak();let autosave=autosave.clone();
        ui.on_begin_area_edit(move |object_id| {
            let Some(ui)=weak.upgrade() else {return;};
            if tracklist_busy(&ui) || ui.get_inspection_active() {return;}
            let explicit=!object_id.as_str().is_empty();
            let id=if explicit {object_id.as_str().parse::<u64>().ok()} else {state.borrow().selected_area_edit_id()};
            let Some(id)=id else {return;};
            if !state.borrow().area_edit_allowed(id) {return;}
            // Reopening the same editor must not discard its changes.
            if state.borrow().area_edit.as_ref().is_some_and(|t|t.id==id) {return;}
            if explicit {ui.invoke_prepare_context_track_edit();}
            if tracklist_busy(&ui) || ui.get_inspection_active() {return;}
            let Ok(mut live)=state.try_borrow_mut() else {return;};
            let Some(revealed)=live.begin_area_edit(id,explicit) else {return;};
            live.sync_tracklist(&ui);live.publish_list(&ui,true);live.publish_list_controls(&ui,false);
            live.invalidate_geometry(&ui);
            if revealed {
                ui.set_import_dirty(true);ui.set_session_save_status("".into());autosave.borrow_mut().request_soon();
            }
            let polygon=live.polygon_edit_draft.is_some();
            live.reveal_track_folder(id);
            let row=first_hit_row(&live.track_rows,&[id]);drop(live);
            ui.set_map_tool(8);ui.set_circle_active(true);
            ui.set_object_action_status(match (polygon,ui.get_english()) {
                (true,true)=>"Drag center or vertex; Shift: insert; Ctrl: remove; Enter: apply; Esc: cancel",
                (true,false)=>"Центр или вершина — перемещение; Shift — вставить; Ctrl — удалить; Enter — принять; Esc — отменить",
                (false,true)=>"Drag center or edge; Enter: apply; Esc: cancel",
                (false,false)=>"Центр — перемещение, контур — радиус. Enter — принять, Esc — отменить",
            }.into());
            if let Some(row)=row {ui.invoke_reveal_search_object(true,row);}
        });
    }
    // Shared closed-area gestures. Circle creation locks the radius on the
    // second press; saved Areas dispatch only to their own draft handles.
    {
        let state=preview_state.clone();let camera=camera.clone();let weak=ui.as_weak();
        ui.on_circle_press(move |x,y,ctrl,shift| {
            let Some(ui)=weak.upgrade() else {return 0;};
            if (ui.get_map_tool()!=6 && ui.get_map_tool()!=8) || tracklist_busy(&ui) || ui.get_inspection_active() {return 0;}
            let Some(v)=viewport(&ui) else {return 0;};let c=camera.get();
            let p=(f64::from(x),f64::from(y));
            if !(p.0>=0.0&&p.0<v.w&&p.1>=0.0&&p.1<v.h) {return 0;}
            let Some((lat,lon))=desktop_context::map_coordinates(v,c,p) else {return 0;};
            let Ok(mut state)=state.try_borrow_mut() else {return 0;};
            if state.drawing.is_some() || !state.polygon_draft.is_empty() || (ui.get_map_tool()==6 && state.area_edit.is_some()) {return 0;}
            if ui.get_map_tool()==8 {
                if !state.area_edit_current() {return 0;}
                if let Some(draft)=state.polygon_edit_draft.as_mut() {
                    return match draft.press(v,c,p,ctrl,shift) {
                        Ok(true)=>2,Ok(false)=>1,
                        Err(())=>{
                            ui.set_object_action_status(if ui.get_english(){"An area needs at least three distinct vertices"}else{"Область должна иметь не менее трёх различных вершин"}.into());1
                        }
                    };
                }
                return if state.circle_draft.as_mut().is_some_and(|d|d.start_edit_drag(v,c,p)) {2} else {1};
            }
            let action=match state.circle_draft.as_mut() {
                None=>{
                    state.circle_draft=desktop_areas::CircleDraft::new((lon,lat));
                    if state.circle_draft.is_none() {return 0;}
                    ui.set_object_action_status(if ui.get_english(){"Choose radius with the second click"}else{"Задайте радиус вторым щелчком"}.into());
                    1
                }
                Some(draft) if !draft.fixed=>{
                    let locked=draft.lock((lon,lat));
                    ui.set_object_action_status(match (ui.get_english(),locked) {
                        (true,true)=>"Drag edge to resize. Enter: apply; Esc: cancel.",
                        (false,true)=>"Контур — радиус. Enter — принять, Esc — отменить.",
                        (true,false)=>"Radius must be at least 1 m",(false,false)=>"Радиус должен быть не менее 1 м",
                    }.into());1
                }
                Some(draft)=>if draft.start_edge_drag(v,c,p) {2} else {1},
            };
            ui.set_circle_active(true);action
        });
    }
    {
        let state=preview_state.clone();let camera=camera.clone();let weak=ui.as_weak();
        ui.on_circle_move(move |x,y| {
            let Some(ui)=weak.upgrade() else {return;};
            if (ui.get_map_tool()!=6 && ui.get_map_tool()!=8) || tracklist_busy(&ui) || ui.get_inspection_active() {return;}
            let Some(v)=viewport(&ui) else {return;};
            let p=(f64::from(x),f64::from(y));
            if !(p.0>=0.0&&p.0<v.w&&p.1>=0.0&&p.1<v.h) {return;}
            let Some((lat,lon))=desktop_context::map_coordinates(v,camera.get(),p) else {return;};
            let Ok(mut state)=state.try_borrow_mut() else {return;};
            if ui.get_map_tool()==8 && !state.area_edit_current() {return;}
            if let Some(draft)=state.polygon_edit_draft.as_mut() {draft.drag_to(v,camera.get(),p);}
            else if let Some(draft)=state.circle_draft.as_mut() {draft.drag_to(v,camera.get(),p,(lon,lat));}
        });
    }
    {
        let state=preview_state.clone();let camera=camera.clone();let weak=ui.as_weak();
        ui.on_circle_release(move |abort| {
            let Ok(mut state)=state.try_borrow_mut() else {return;};
            if let Some(draft)=state.circle_draft.as_mut() {
                if abort {draft.abort_drag();} else {draft.release();}
            }
            if let Some(draft)=state.polygon_edit_draft.as_mut() {
                if abort {draft.abort_drag();} else if let Some(v)=weak.upgrade().and_then(|ui|viewport(&ui)) {
                    draft.cancel_if_view_changed(v,camera.get());draft.release();
                } else {draft.abort_drag();}
            }
        });
    }
    {
        let state=preview_state.clone();let weak=ui.as_weak();
        ui.on_circle_cancel(move || {
            let Some(ui)=weak.upgrade() else {return;};
            let Ok(mut state)=state.try_borrow_mut() else {return;};
            if state.area_edit.is_some() {
                state.discard_area_edit(&ui);
                drop(state);
                if ui.get_map_tool()==8 {ui.set_map_tool(1);}
                ui.set_object_action_status(if ui.get_english(){"Area edit cancelled"}else{"Редактирование области отменено"}.into());
                return;
            }
            if state.circle_draft.take().is_some() {
                state.area_layer.clear_circle(&ui);
                ui.set_object_action_status(if ui.get_english(){"Area construction cancelled"}else{"Построение области отменено"}.into());
            }
        });
    }
    {
        let state=preview_state.clone();let weak=ui.as_weak();let autosave=autosave.clone();let camera=camera.clone();
        ui.on_circle_finish(move |leaving| {
            let Some(ui)=weak.upgrade() else {return;};
            if (ui.get_map_tool()!=6 && ui.get_map_tool()!=8) || tracklist_busy(&ui) || ui.get_inspection_active() {return;}
            let Ok(mut state)=state.try_borrow_mut() else {return;};
            if state.circle_draft.is_none() && state.polygon_edit_draft.is_none() {return;}
            if leaving {
                if let Some(draft)=state.circle_draft.as_mut() {draft.release();}
                if let Some(draft)=state.polygon_edit_draft.as_mut() {
                    if let Some(v)=viewport(&ui) {draft.cancel_if_view_changed(v,camera.get());draft.release();}
                    else {draft.abort_drag();}
                }
            }
            if state.area_edit.is_some() {
                match state.finish_area_edit() {
                    Ok(changed)=>{
                        state.area_layer.clear_circle(&ui);state.sync_tracklist(&ui);state.publish_selection();
                        state.publish_list(&ui,true);state.publish_list_controls(&ui,false);state.invalidate_geometry(&ui);
                        if changed {
                            ui.set_import_dirty(true);ui.set_session_save_status("".into());autosave.borrow_mut().request_soon();
                        }
                        ui.set_object_action_status(if ui.get_english(){"Area edit finished"}else{"Редактирование области завершено"}.into());
                        drop(state);if !leaving {ui.set_map_tool(0);}
                    }
                    Err(error)=>{
                        if leaving || error==DrawError::Stale {
                            state.discard_area_edit(&ui);drop(state);
                            if !leaving {ui.set_map_tool(1);}
                        }
                        ui.set_object_action_status(if error==DrawError::TooShort {
                            if ui.get_english(){"An area needs at least three distinct vertices"}else{"Область должна иметь не менее трёх различных вершин"}
                        } else {error.text(ui.get_english())}.into());
                    }
                }
                return;
            }
            match state.finish_circle(ui.get_english()) {
                Ok(id)=>{
                    state.area_layer.clear_circle(&ui);
                    ui.set_tracks_query("".into());
                    state.sync_tracklist(&ui);state.publish_selection();
                    state.publish_list(&ui,true);state.publish_list(&ui,false);
                    state.publish_tracklist_edit_controls(&ui);state.invalidate_geometry(&ui);
                    ui.set_import_dirty(true);ui.set_session_save_status("".into());autosave.borrow_mut().request_soon();
                    ui.set_object_action_status(if ui.get_english(){"Area saved in session"}else{"Область сохранена в сеансе"}.into());
                    state.reveal_track_folder(id);
                    let row=first_hit_row(&state.track_rows,&[id]);drop(state);
                    if let Some(row)=row {ui.invoke_reveal_search_object(true,row);}
                }
                Err(error)=>{
                    if leaving {state.circle_draft=None;state.area_layer.clear_circle(&ui);}
                    ui.set_object_action_status(if error==DrawError::Invalid {
                        if ui.get_english(){"Lock a radius of at least 1 m first"}else{"Сначала зафиксируйте радиус не менее 1 м"}
                    } else {error.text(ui.get_english())}.into());
                }
            }
        });
    }
    // New polygon: each press records a source coordinate. Only Enter
    // closes the ring; tool changes and Escape discard the open ruler.
    {
        let state=preview_state.clone();let camera=camera.clone();let weak=ui.as_weak();
        ui.on_polygon_point(move |x,y| {
            let Some(ui)=weak.upgrade() else {return false;};
            if ui.get_map_tool()!=7 || tracklist_busy(&ui) || ui.get_inspection_active() {return false;}
            let Some(v)=viewport(&ui) else {return false;};
            let p=(f64::from(x),f64::from(y));
            if !(p.0>=0.0&&p.0<v.w&&p.1>=0.0&&p.1<v.h) {return false;}
            let Some((lat,lon))=desktop_context::map_coordinates(v,camera.get(),p) else {return false;};
            let Ok(mut state)=state.try_borrow_mut() else {return false;};
            if !state.add_polygon_point((lon,lat)) {return false;}
            ui.set_polygon_active(true);
            ui.set_object_action_status(polygon_draft_hint(ui.get_english()).into());
            true
        });
    }
    {
        let state=preview_state.clone();let weak=ui.as_weak();
        ui.on_polygon_cancel(move || {
            let Some(ui)=weak.upgrade() else {return;};
            let Ok(mut state)=state.try_borrow_mut() else {return;};
            if !state.polygon_draft.is_empty() {
                state.polygon_draft.clear();state.area_layer.clear_polygon(&ui);
                ui.set_object_action_status(if ui.get_english(){"Area construction cancelled"}else{"Построение области отменено"}.into());
            }
        });
    }
    {
        let state=preview_state.clone();let weak=ui.as_weak();let autosave=autosave.clone();
        ui.on_polygon_finish(move || {
            let Some(ui)=weak.upgrade() else {return;};
            if ui.get_map_tool()!=7 || tracklist_busy(&ui) || ui.get_inspection_active() {return;}
            let Ok(mut state)=state.try_borrow_mut() else {return;};
            if state.polygon_draft.is_empty() {return;}
            match state.finish_polygon(ui.get_english()) {
                Ok(id)=>{
                    state.area_layer.clear_polygon(&ui);
                    ui.set_tracks_query("".into());
                    state.sync_tracklist(&ui);state.publish_selection();
                    state.publish_list(&ui,true);state.publish_list(&ui,false);
                    state.publish_tracklist_edit_controls(&ui);state.invalidate_geometry(&ui);
                    ui.set_import_dirty(true);ui.set_session_save_status("".into());autosave.borrow_mut().request_soon();
                    ui.set_object_action_status(if ui.get_english(){"Area saved in session"}else{"Область сохранена в сеансе"}.into());
                    state.reveal_track_folder(id);
                    let row=first_hit_row(&state.track_rows,&[id]);drop(state);
                    if let Some(row)=row {ui.invoke_reveal_search_object(true,row);}
                }
                Err(error)=>ui.set_object_action_status(if error==DrawError::TooShort {
                    if ui.get_english(){"An area needs at least three distinct vertices"}else{"Область должна иметь не менее трёх различных вершин"}
                } else {error.text(ui.get_english())}.into()),
            }
        });
    }
    // The press chooses between a vertex click and a marquee candidate,
    // without modifying selection. A press on a vertex is reserved for
    // coordinate translation; Alt bypasses that hit classification.
    let vertex_gesture = Rc::new(Cell::new(None::<VertexGesture>));
    let vertex_drag = Rc::new(RefCell::new(None::<VertexDrag>));
    {
        let state = preview_state.clone();
        let camera = camera.clone();
        let capture = vertex_gesture.clone();
        let weak = ui.as_weak();
        ui.on_map_vertex_press(move |revision, x, y, subtract| {
            capture.set(None);
            let Some(ui) = weak.upgrade() else { return -1; };
            if ui.get_map_tool() != 2 || tracklist_busy(&ui) { return -1; }
            let Some(v) = viewport(&ui) else { return -1; };
            let Ok(mut state) = state.try_borrow_mut() else { return -1; };
            let Ok(token) = revision.as_str().parse::<u64>() else { return -1; };
            let c = camera.get();
            let start = (f64::from(x),f64::from(y));
            if map_drag_rect(v,start,start).is_none() { return -1; }
            let hit = if subtract {
                if state.map_vertex_scope(revision.as_str()).is_none() { return -1; }
                false
            } else {
                let Some(hit) = state.map_vertex_hit(v,c,start.0,start.1,revision.as_str()) else { return -1; };
                hit.is_some()
            };
            capture.set(Some(VertexGesture { viewport:v, camera:c, start, revision:token }));
            if hit { 1 } else { 0 }
        });
    }
    {
        let drag=vertex_drag.clone(); let capture=vertex_gesture.clone(); let weak=ui.as_weak();
        let state=preview_state.clone();let camera=camera.clone();
        ui.on_map_vertex_cancel(move || {
            drag.borrow_mut().take(); capture.set(None);
            if let Some(ui)=weak.upgrade() {
                desktop_drawing::clear_vertex_move(&ui);
                if let Ok(mut state)=state.try_borrow_mut() {state.stop_vertex_live_drag(&ui,viewport(&ui),camera.get());}
                else {desktop_vertex_preview::clear(&ui);}
            }
        });
    }
    {
        let state=preview_state.clone(); let camera=camera.clone(); let capture=vertex_gesture.clone();
        let drag=vertex_drag.clone(); let weak=ui.as_weak();
        ui.on_map_vertex_move(move |revision,x,y,ctrl| {
            let Some(ui)=weak.upgrade() else { return false; };
            if ui.get_map_tool()!=2 || tracklist_busy(&ui) {return false;}
            let Some(v)=viewport(&ui) else {return false;};
            let Ok(token)=revision.as_str().parse::<u64>() else {return false;};
            let c=camera.get(); let Some(press)=capture.get() else {return false;};
            if !press.current(v,c,token) {return false;}
            let delta=press.delta((f64::from(x),f64::from(y)));
            if !delta.0.is_finite() || !delta.1.is_finite() {return false;}
            let Ok(mut state)=state.try_borrow_mut() else {return false;};
            if state.map_vertex_scope(revision.as_str()).is_none() {return false;}
            let mut active=drag.borrow_mut();
            if active.is_none() {
                if delta.0.hypot(delta.1)<=3.0 {return false;}
                let plan=match state.begin_vertex_move(press,ctrl) {
                    Ok(plan)=>plan,
                    Err(error)=>{ui.set_object_action_status(tracklist_edit_error(error,ui.get_english()).into());return false;}
                };
                let displayed=state.tracks.iter().filter(|t|t.visible).map(|t|state.display_track(t)).collect::<Vec<_>>();
                let preview=match desktop_vertex_preview::LiveScene::new(&state.tracks,&displayed,&state.selection,&plan,v,c,delta) {
                    Ok(preview)=>preview,
                    Err(error)=>{
                        ui.set_object_action_status(format!("{}: {error}",if ui.get_english() {"Edit preview unavailable"} else {"Не удалось отрисовать редактирование"}).into());
                        return false;
                    }
                };
                // The camera is captured for the entire drag. Calculate the
                // same center declination as the drawing tool only once.
                let declination=if plan.len()==1 {
                    let (lat,lon)=c.lat_lon(); let (year,ordinal)=foxy_services::calendar::local_today();
                    declination::declination_deg(lat,lon,year,ordinal).ok()
                } else {None};
                let started=VertexDrag{press,plan,preview,requested:None,scene_revision:state.vertex_scene_revision,declination};
                // Publish a complete first frame before masking the old layer.
                started.preview.publish(&ui);
                started.publish_measurements(&ui,started.preview.delta());
                state.vertex_live_dragging=true;
                *active=Some(started);
            }
            let active=active.as_mut().unwrap();
            if active.scene_revision!=state.vertex_scene_revision || !state.vertex_move_current(&active.plan) {return false;}
            // Coalesce pointer events on the existing 16 ms GUI timer.
            // Rendering is limited to the moving geometry, not the session.
            active.requested=Some(delta);
            true
        });
    }
    {
        let state=preview_state.clone(); let camera=camera.clone(); let capture=vertex_gesture.clone();
        let drag=vertex_drag.clone(); let weak=ui.as_weak(); let autosave=autosave.clone();
        ui.on_map_vertex_finish(move |revision,x,y| {
            capture.set(None);
            let active=drag.borrow_mut().take();
            let Some(ui)=weak.upgrade() else {return;};
            desktop_drawing::clear_vertex_move(&ui);
            let Ok(mut state)=state.try_borrow_mut() else {desktop_vertex_preview::clear(&ui);return;};
            let c=camera.get();
            let view=viewport(&ui);
            // Do not unmask old tiles on a successful release. On any
            // rejected release restore the previous committed presentation.
            let committed=(||{
                let Some(mut active)=active else {return false;};
                if ui.get_map_tool()!=2 || tracklist_busy(&ui) {return false;}
                let Some(v)=view else {return false;};
                let Ok(token)=revision.as_str().parse::<u64>() else {return false;};
                if !active.press.current(v,c,token) || active.scene_revision!=state.vertex_scene_revision {return false;}
                let screen_delta=active.press.delta((f64::from(x),f64::from(y)));
                let delta=(screen_delta.0/c.world_size(),screen_delta.1/c.world_size());
                if state.map_vertex_scope(revision.as_str()).as_ref()!=Some(active.plan.scope()) {return false;}
                // The final release may precede the next GUI timer tick.
                if let Err(error)=active.preview.update(&active.plan,screen_delta) {
                    ui.set_object_action_status(error.to_string().into());return false;
                }
                let _span=desktop_tracklist::GuiSpan::new("map_vertex_move",0,active.plan.plans().iter().map(|p|p.source().cached_points).sum());
                match state.apply_vertex_move(&active.plan,delta) {
                    Ok((moved,count))=>{
                        let english=ui.get_english();let dark=ui.get_dark_mode();
                        if token%2==0 {
                            let PreviewState {tracklist,selection,..}=&mut *state;
                            tracklist.sync_coordinate_edit(moved[0].clone(),selection,active.plan.primary().hit(),english,dark);
                        } else {
                            let sources=state.standalone_vertex_sources();
                            let PreviewState {map_vertices,selection,..}=&mut *state;
                            map_vertices.sync_coordinate_edit(&sources,selection);
                        }
                        state.publish_selection();
                        state.publish_tracklist_edit_controls(&ui);
                        state.publish_list(&ui,true); state.publish_list_controls(&ui,false);
                        state.invalidate_geometry(&ui);
                        let mut held=active.preview.held();
                        held.publish(&ui,v,c,true);
                        state.vertex_live_hold=Some(held);
                        state.vertex_live_dragging=false;
                        ui.set_import_dirty(true); ui.set_session_save_status("".into()); autosave.borrow_mut().request_soon();
                        let message=format!("{}: {count}",history_label("vertex-move",english));
                        state.tracklist.edit_status(&message); ui.set_object_action_status(message.into());
                        true
                    }
                    Err(error)=>{
                        ui.set_object_action_status(tracklist_edit_error(error,ui.get_english()).into());
                        false
                    }
                }
            })();
            if !committed {state.stop_vertex_live_drag(&ui,view,c);}
        });
    }
    {
        let state = preview_state.clone();
        let camera = camera.clone();
        let capture = vertex_gesture.clone();
        let weak = ui.as_weak();
        let autosave = autosave.clone();
        ui.on_map_vertex_click(move |revision, x, y, ctrl, shift, insert| {
            let press = capture.take();
            let Some(ui) = weak.upgrade() else { return; };
            if ui.get_map_tool() != 2 || tracklist_busy(&ui) { return; }
            let Some(v) = viewport(&ui) else { return; };
            let Ok(token) = revision.as_str().parse::<u64>() else { return; };
            let c = camera.get();
            let start = (f64::from(x),f64::from(y));
            if press != Some(VertexGesture { viewport:v, camera:c, start, revision:token }) { return; }
            let Ok(mut state) = state.try_borrow_mut() else { return; };
            if insert && !ctrl && !shift {
                let english = ui.get_english();
                match state.apply_map_vertex_insert(v, c, start, revision.as_str()) {
                    Ok(Some(vertex)) => {
                        // This is a structural replacement, not a coordinate
                        // move. Rebuild the table/markers and revoke old indices.
                        state.sync_tracklist(&ui);
                        {
                            let PreviewState { tracklist, map_vertices, selection, .. } = &mut *state;
                            if tracklist.active_track_id().is_some() {
                                // Structural sync deliberately clears old keys.
                                // Select the exact new row in the rebuilt table.
                                tracklist.select_inserted_vertex(selection, vertex);
                            } else {
                                map_vertices.anchor_inserted(vertex);
                            }
                        }
                        state.publish_selection();
                        state.publish_list(&ui, true);
                        state.publish_list_controls(&ui, false);
                        state.publish_tracklist_edit_controls(&ui);
                        state.invalidate_geometry(&ui);
                        ui.set_import_dirty(true); ui.set_session_save_status("".into());
                        autosave.borrow_mut().request_soon();
                        let message = history_label("vertex-insert", english);
                        state.tracklist.edit_status(message);
                        ui.set_object_action_status(message.into());
                        return;
                    }
                    Ok(None) => {}, // preserve an ordinary vertex or empty click
                    Err(error) => {
                        ui.set_object_action_status(tracklist_edit_error(error, english).into());
                        return;
                    }
                }
            }
            if state.select_map_vertex(v, c, start.0, start.1, revision.as_str(), ctrl, shift) {
                state.publish_list_controls(&ui,true);
                state.publish_list_controls(&ui,false);
                state.publish_tracklist_edit_controls(&ui);
            }
        });
    }
    {
        let state = preview_state.clone();
        let camera = camera.clone();
        let capture = vertex_gesture.clone();
        let weak = ui.as_weak();
        ui.on_map_vertex_rect(move |revision, x0,y0,x1,y1,append,subtract| {
            let press = capture.take();
            let Some(ui) = weak.upgrade() else { return; };
            if ui.get_map_tool() != 2 || tracklist_busy(&ui) { return; }
            let Some(v) = viewport(&ui) else { return; };
            let Ok(token) = revision.as_str().parse::<u64>() else { return; };
            let c = camera.get();
            let start = (f64::from(x0),f64::from(y0));
            if press != Some(VertexGesture { viewport:v, camera:c, start, revision:token }) { return; }
            let Ok(mut state) = state.try_borrow_mut() else { return; };
            if state.select_map_vertex_rect(v,c,start,(f64::from(x1),f64::from(y1)),revision.as_str(),append,subtract) {
                state.publish_list_controls(&ui,true);
                state.publish_list_controls(&ui,false);
                state.publish_tracklist_edit_controls(&ui);
            }
        });
    }
    {
        let state = preview_state.clone(); let weak = ui.as_weak();
        let drag = vertex_drag.clone(); let autosave = autosave.clone();
        ui.on_map_point_edit(move |revision, action| {
            let Some(ui) = weak.upgrade() else { return; };
            if ui.get_map_tool() != 2 || tracklist_busy(&ui) || ui.get_inspection_active()
                || ui.get_map_context_open() || drag.borrow().is_some() { return; }
            let command = match action {
                0 => TrackListEditCommand::Delete { leave_gap: false },
                1 => TrackListEditCommand::Delete { leave_gap: true },
                2 => TrackListEditCommand::Break,
                3 => TrackListEditCommand::Join,
                _ => return,
            };
            let Ok(mut state) = state.try_borrow_mut() else { return; };
            let english = ui.get_english();
            match state.apply_map_point_edit(revision.as_str(), command) {
                Ok(affected) => {
                    state.sync_tracklist(&ui);
                    state.publish_selection();
                    state.publish_list(&ui, true);
                    state.publish_list_controls(&ui, false);
                    state.invalidate_geometry(&ui);
                    ui.set_import_dirty(true);
                    ui.set_session_save_status("".into());
                    autosave.borrow_mut().request_soon();
                    let message = tracklist_edit_message(command, affected, None, english);
                    state.tracklist.edit_status(&message);
                    ui.set_object_action_status(message.into());
                }
                Err(error) => ui.set_object_action_status(tracklist_edit_error(error, english).into()),
            }
        });
    }
    {
        let state = preview_state.clone();
        let camera = camera.clone();
        let weak = ui.as_weak();
        ui.on_map_select_rect(move |x0,y0,x1,y1,append,subtract| {
            let Some(ui) = weak.upgrade() else { return; };
            if ui.get_map_tool() != 1 || ui.get_foxydrop_dialog_open() || ui.get_kit_download_stage() != 0 || ui.get_import_stage() != 0 || ui.get_export_stage() != 0
                || ui.get_prop_active() || ui.get_wm_selected() { return; }
            let Some(v) = viewport(&ui) else { return; };
            let mut state = state.borrow_mut();
            let Some((track_row,waypoint_row)) = state.select_map_rect(v,camera.get(),
                (f64::from(x0),f64::from(y0)),(f64::from(x1),f64::from(y1)),append,subtract) else { return; };
            state.publish_list_controls(&ui,true);
            state.publish_list_controls(&ui,false);
            state.publish_tracklist_edit_controls(&ui);
            for (track,row) in [(true,track_row),(false,waypoint_row)] {
                if let Some(row) = row { ui.invoke_reveal_search_object(track,row); }
            }
        });
    }
    {
        let state = preview_state.clone();
        let weak = ui.as_weak();
        let autosave = autosave.clone();
        ui.on_simplify_selected(move || {
            let Some(ui) = weak.upgrade() else { return; };
            if tracklist_busy(&ui) { return; }
            let Ok(mut state) = state.try_borrow_mut() else { return; };
            if state.drawing.is_some() || state.area_edit.is_some() || state.circle_draft.is_some() || !state.polygon_draft.is_empty() { return; }
            let tolerance_m = slider_simplify_tolerance(ui.get_simplify_tenths());
            let result = state.apply_simplification(tolerance_m);
            publish_simplification_result(&ui, &mut state, &autosave, tolerance_m, result);
        });
    }
    {
        let state = preview_state.clone();
        let weak = ui.as_weak();
        let autosave = autosave.clone();
        ui.on_track_structure_action(move |split| {
            let Some(ui) = weak.upgrade() else { return; };
            if tracklist_busy(&ui) || !ui.get_track_structure_allowed() { return; }
            let Ok(mut state) = state.try_borrow_mut() else { return; };
            let result = if split { state.apply_split_by_segments() } else { state.apply_merge_tracks() };
            match result {
                Ok(count) => {
                    state.sync_tracklist(&ui);
                    state.publish_selection();
                    state.publish_list(&ui, true);
                    state.publish_list_controls(&ui, false);
                    state.invalidate_geometry(&ui);
                    ui.set_import_dirty(true);
                    ui.set_session_save_status("".into());
                    autosave.borrow_mut().request_soon();
                    let message = match (split, ui.get_english()) {
                        (false, true) => format!("Tracks joined: {count}"),
                        (false, false) => format!("Объединено треков: {count}"),
                        (true, true) => format!("Split into {count} tracks"),
                        (true, false) => format!("Разделено на {count} треков"),
                    };
                    ui.set_object_action_status(message.into());
                }
                Err(error) => {
                    let message = if matches!(error, TrackListEditError::InvalidSelection) {
                        if ui.get_english() { "Invalid track selection or object ID limit reached" }
                        else { "Недопустимый выбор треков или исчерпан диапазон ID" }
                    } else { tracklist_edit_error(error, ui.get_english()) };
                    ui.set_object_action_status(message.into());
                }
            }
        });
    }
    {
        let state = preview_state.clone();
        let weak = ui.as_weak();
        ui.on_select_object(move |track, object_id, ctrl, shift| {
            let Some(ui) = weak.upgrade() else { return; };
            if ui.get_foxydrop_dialog_open() || ui.get_kit_download_stage() != 0 || ui.get_import_stage() != 0 || ui.get_export_stage() != 0 || ui.get_prop_active() { return; }
            let Ok(id) = object_id.as_str().parse::<u64>() else { return; };
            let mut state = state.borrow_mut();
            let Some(index) = state.object_index(track, id) else { state.sidebar_double_click.reset(); return; };
            if state.sidebar_double_click.click(track, id, ctrl || shift, Instant::now()) {
                // Release RefCell before reusing the existing editor callback.
                drop(state);
                if track { ui.invoke_open_track_properties(index); }
                else { ui.invoke_open_waypoint_properties(index); }
            } else if state.select_object(track, id, ctrl, shift) {
                state.publish_list_controls(&ui, true);
                state.publish_list_controls(&ui, false);
                state.publish_tracklist_edit_controls(&ui);
            }
        });
    }
    {
        let state = preview_state.clone();
        ui.on_reset_sidebar_click(move || {
            // A model/filter update can synchronously emit a scroll event
            // while state is already borrowed; never re-enter that borrow.
            if let Ok(mut state) = state.try_borrow_mut() { state.sidebar_double_click.reset(); }
        });
    }
    {
        let state = preview_state.clone();
        let weak = ui.as_weak();
        let camera = camera.clone();
        let autosave = autosave.clone();
        let grids = grids.clone();
        let inspection = inspection.clone();
        // Both explicit TrackList and ordinary cleanup review use this path.
        // Do not recursively invoke the same Slint callback.
        let open_tracklist = {
            let state = state.clone(); let camera = camera.clone();
            let autosave = autosave.clone(); let grids = grids.clone();
            move |ui: &DesktopWindow, id: u64| {
                if tracklist_busy(&ui) || ui.get_map_tool()==8 { return; }
                let weak_state = Rc::downgrade(&state);
                let weak_parent = ui.as_weak();
                let mut state = state.borrow_mut();
                let Some(source) = state.tracklist_target(id) else { return; };
                let PreviewState { tracklist, tracks, selection, .. } = &mut *state;
                tracklist.sync(tracks, selection, ui.get_english(), ui.get_dark_mode());
                if let Err(error) = tracklist.open(&ui, source, selection, ui.get_english(), ui.get_dark_mode()) {
                    ui.set_object_action_status(format!("{}: {error}", if ui.get_english() { "Cannot open TrackList" } else { "Не удалось открыть список точек" }).into());
                } else {
                    let edit_state = weak_state.clone();
                    let edit_parent = weak_parent.clone();
                    let edit_autosave = autosave.clone();
                    tracklist.bind_edit_actions(move |revision, action| {
                        let (Some(state), Some(ui)) = (edit_state.upgrade(), edit_parent.upgrade()) else { return; };
                        let Ok(mut state) = state.try_borrow_mut() else { return; };
                        if tracklist_busy(&ui) { return; }
                        let Some((table, command)) = state.tracklist.edit_request(&state.tracks, revision.as_str(), action) else { return; };
                        let _span = desktop_tracklist::GuiSpan::new("edit", action, table.len());
                        let english = ui.get_english();
                        match state.apply_tracklist_edit(&table, command) {
                            Ok((affected, stitch)) => {
                                state.sync_tracklist(&ui);
                                state.publish_selection();
                                state.publish_list(&ui, true);
                                state.publish_list_controls(&ui, false);
                                state.invalidate_geometry(&ui);
                                ui.set_import_dirty(true);
                                ui.set_session_save_status("".into());
                                edit_autosave.borrow_mut().request_soon();
                                let message = tracklist_edit_message(command, affected, stitch, english);
                                state.tracklist.edit_status(&message);
                                ui.set_object_action_status(message.into());
                            }
                            Err(error) => {
                                state.tracklist.edit_status(tracklist_edit_error(error, english));
                                state.publish_tracklist_edit_controls(&ui);
                            }
                        }
                    });
                    let history_state = weak_state.clone();
                    let history_parent = weak_parent.clone();
                    tracklist.bind_history_actions(move |revision, redo| {
                        let (Some(state), Some(ui)) = (history_state.upgrade(), history_parent.upgrade()) else { return; };
                        if tracklist_busy(&ui) { return; }
                        {
                            let Ok(state) = state.try_borrow() else { return; };
                            if !state.tracklist.action_is_current(&state.tracks, revision.as_str()) { return; }
                        }
                        // Release the state borrow before forwarding to the
                        // existing global handler; no focus/raise or remap.
                        ui.invoke_history_action(redo);
                    });
                    let table_grids = grids.clone();
                    let table_camera = camera.clone();
                    tracklist.bind_actions(move |revision, action, row, ctrl, shift| {
                        let (Some(state), Some(ui)) = (weak_state.upgrade(), weak_parent.upgrade()) else { return; };
                        // A non-modal table must not dispatch selection into
                        // a parent session being replaced or a modal editor.
                        if tracklist_busy(&ui) { return; }
                        let Ok(mut state) = state.try_borrow_mut() else { return; };
                        if action == 6 {
                            let Some(v) = viewport(&ui) else { return; };
                            if let Some(next) = state.tracklist.center_request(&state.tracks, &state.selection,
                                revision.as_str(), table_camera.get(), v) {
                                table_camera.set(next);
                            }
                            return;
                        }
                        let previous_track_count = state.selection.tracks.len();
                        let PreviewState { tracklist, tracks, selection, .. } = &mut *state;
                        let changed = if action == 5 {
                            let Ok(grids) = table_grids.try_borrow() else { return; };
                            // Nearest-node distances do not depend on magnetic
                            // declination; only the unused azimuth does.
                            tracklist.select_outside_grid(tracks, selection, revision.as_str(), grids.active_grid(), 0.0)
                        } else {
                            tracklist.selection_action(tracks, selection, revision.as_str(), action, row, ctrl, shift)
                        };
                        if !changed { return; }
                        // The row projection is already current. Do not scan
                        // a large point selection again on every Ctrl-click.
                        if action == 4 {
                            state.last_track_clicked = None;
                            state.last_waypoint_clicked = None; state.waypoint_measure_destination = None;
                            state.sidebar_double_click.reset();
                        }
                        if action == 4 || state.selection.tracks.len() != previous_track_count {
                            state.publish_object_selection();
                            state.publish_list_controls(&ui, true);
                            state.publish_list_controls(&ui, false);
                        }
                        state.publish_tracklist_edit_controls(&ui);
                    });
                }
                state.sync_map_vertices();
                state.publish_tracklist_edit_controls(&ui);
            }
        };
        ui.on_object_menu_action(move |track, object_id, action| {
            let Some(ui) = weak.upgrade() else { return; };
            if track && action == 3 { eprintln!("Track copy: menu command received"); }
            if ui.get_foxydrop_dialog_open() || ui.get_kit_download_stage() != 0 || ui.get_import_stage() != 0 || ui.get_export_stage() != 0 || ui.get_prop_active() {
                if track && action == 3 {
                    eprintln!("Track copy blocked: another operation is active");
                    ui.set_object_action_status(if ui.get_english() { "Finish the current operation before copying" }
                        else { "Завершите текущую операцию перед копированием" }.into());
                }
                return;
            }
            let Ok(id) = object_id.as_str().parse::<u64>() else {
                if track && action == 3 {
                    eprintln!("Track copy failed: invalid object ID");
                    ui.set_object_action_status(if ui.get_english() { "Invalid track ID" } else { "Некорректный ID трека" }.into());
                }
                return;
            };
            if track && action == 13 {
                if tracklist_busy(&ui) || !ui.get_track_processing_allowed() { return; }
                let Ok(mut live) = state.try_borrow_mut() else { return; };
                if live.drawing.is_some() || live.area_edit.is_some() || live.circle_draft.is_some() || !live.polygon_draft.is_empty() { return; }
                let tolerance_m = slider_simplify_tolerance(ui.get_simplify_tenths());
                let result = live.apply_simplification_targets(&HashSet::from([id]), tolerance_m);
                publish_simplification_result(&ui, &mut live, &autosave, tolerance_m, result);
                return;
            }
            if track && action == 12 {
                if tracklist_busy(&ui) || !ui.get_track_structure_allowed() { return; }
                let mut live = state.borrow_mut();
                if live.convert_area_to_track(id) {
                    live.sync_tracklist(&ui);
                    live.publish_selection();
                    live.publish_list(&ui, true);
                    live.publish_list_controls(&ui, false);
                    live.invalidate_geometry(&ui);
                    ui.set_import_dirty(true);
                    ui.set_session_save_status("".into());
                    autosave.borrow_mut().request_soon();
                    ui.set_object_action_status(if ui.get_english() { "Area converted to track" }
                        else { "Область преобразована в трек" }.into());
                }
                return;
            }
            if track && action == 11 {ui.invoke_begin_area_edit(id.to_string().into());return;}
            if track && action == 10 {
                if tracklist_busy(&ui) || ui.get_inspection_active() { return; }
                if !state.borrow().context_track_edit_allowed(id) { return; }
                // No RefCell borrow while Slint finishes/cancels a previous
                // drawing or pointer gesture through its existing callbacks.
                ui.invoke_prepare_context_track_edit();
                if ui.get_map_tool() != 1 || tracklist_busy(&ui) || ui.get_inspection_active() { return; }
                let mut live = state.borrow_mut();
                let Some(revealed) = live.begin_context_track_edit(id) else { return; };
                live.sync_tracklist(&ui);
                live.publish_list(&ui, true);
                live.publish_list_controls(&ui, false);
                live.publish_tracklist_edit_controls(&ui);
                if revealed {
                    live.invalidate_geometry(&ui);
                    ui.set_import_dirty(true);
                    ui.set_session_save_status("".into());
                    autosave.borrow_mut().request_soon();
                }
                live.reveal_track_folder(id);
                let row = first_hit_row(&live.track_rows, &[id]);
                let available = live.map_vertex_token().is_some();
                drop(live);
                if let Some(row) = row { ui.invoke_reveal_search_object(true, row); }
                if available { ui.set_map_tool(2); }
                return;
            }
            if track && action == 6 {
                if tracklist_busy(&ui) { return; }
                let mut live = state.borrow_mut();
                if live.cleanup_diagnostics {
                    let Some(source) = live.tracklist_target(id) else { return; };
                    drop(live);
                    inspection.borrow_mut().open(&ui,source);
                    return;
                }
                let mut plan = match live.apply_cleanup(id) {
                    Ok(plan) => plan,
                    Err(error) => { ui.set_object_action_status(tracklist_edit_error(error,ui.get_english()).into()); return; }
                };
                // sync first: stale indices from the old geometry must never
                // erase a review on the repaired geometry.
                live.sync_tracklist(&ui);
                live.apply_cleanup_review(id, &mut plan);
                live.publish_selection();
                live.publish_list(&ui, true);
                live.publish_list_controls(&ui, true);
                live.publish_list_controls(&ui, false);
                if plan.history.is_some() {
                    live.invalidate_geometry(&ui);
                    ui.set_import_dirty(true);
                    ui.set_session_save_status("".into());
                    autosave.borrow_mut().request_soon();
                }
                live.publish_tracklist_edit_controls(&ui);
                let show_review = plan.review.is_some();
                let open_table = show_review && live.tracklist.active_track_id() != Some(id);
                if show_review && !open_table { live.tracklist.reveal_review(id); }
                drop(live);
                // Slint's accepted vertex tool is scoped to the open table.
                // Use the ordinary TrackList opening path (including bindings)
                // rather than adding a second editable selection/window.
                if open_table { open_tracklist(&ui,id); }
                let mut status = desktop_cleanup::status(&plan, ui.get_english());
                let activate_vertex = {
                    let live = state.borrow();
                    if live.tracklist.active_track_id() == Some(id) {
                        live.tracklist.edit_status(&status);
                        show_review && live.tracklist.map_token(&live.tracks).is_some()
                    } else {
                        if show_review {
                            status.push_str(if ui.get_english() { " · Cannot open TrackList" } else { " · Не удалось открыть список точек" });
                        }
                        false
                    }
                };
                if activate_vertex { ui.set_map_tool(2); }
                ui.set_object_action_status(status.into());
                return;
            }
            if track && action == 5 {
                open_tracklist(&ui,id);
                return;
            }
            // Do not silently discard a copy request during the generic menu
            // index lookup. Report its actual failure, if any.
            if track && action == 3 {
                let mut state = state.borrow_mut();
                let english = ui.get_english();
                match state.copy_track(id, if english { "copy" } else { "копия" }) {
                    Ok(name) => {
                        ui.set_tracks_query("".into());
                        state.publish_list(&ui, true);
                        state.publish_list(&ui, false);
                        state.publish_selection();
                        state.invalidate_geometry(&ui);
                        ui.set_import_dirty(true);
                        ui.set_object_action_status(format!("{}: {name}", if english { "Copied" } else { "Создана копия" }).into());
                    }
                    Err(error) => {
                        eprintln!("Track copy failed: {error:?}");
                        let message = match (english, error) {
                            (true, CopyTrackError::MissingTrack) => "Track no longer exists",
                            (false, CopyTrackError::MissingTrack) => "Трек больше не существует",
                            (true, CopyTrackError::CenterCacheMismatch) => "Track center cache is inconsistent",
                            (false, CopyTrackError::CenterCacheMismatch) => "Несоответствие списка центров треков",
                            (true, CopyTrackError::IdExhausted) => "Cannot allocate a new object ID",
                            (false, CopyTrackError::IdExhausted) => "Не удалось выделить новый ID объекта",
                        };
                        ui.set_object_action_status(message.into());
                    }
                }
                return;
            }
            if !track && action == 7 {
                open_waypoint_projection(&ui, &mut state.borrow_mut(), camera.get(), id);
                return;
            }
            let Some(index) = state.borrow().object_index(track, id) else { return; };
            match action {
                0 => {
                    if track { ui.invoke_open_track_properties(index); }
                    else { ui.invoke_open_waypoint_properties(index); }
                }
                1 => { if let Some(next) = state.borrow().center(track, index, camera.get()) { camera.set(next); } }
                2 if track => {
                    let Some(v) = viewport(&ui) else { return; };
                    let mut state = state.borrow_mut();
                    if let Some(next) = state.fit_track(id, v) {
                        state.publish_list_controls(&ui, true);
                        camera.set(next);
                    }
                }
                4 => {
                    let (tracks, waypoints) = if track { (HashSet::from([id]), HashSet::new()) }
                        else { (HashSet::new(), HashSet::from([id])) };
                    delete_objects(&ui, &state, tracks, waypoints);
                }
                _ => {}
            }
        });
    }
    {
        let inspector = inspection.clone();
        let weak = ui.as_weak();
        ui.on_inspection_close(move || {
            if let Some(ui) = weak.upgrade() { inspector.borrow_mut().close(&ui); }
        });
    }
    {
        let inspector = inspection.clone(); let state = preview_state.clone(); let weak = ui.as_weak();
        ui.on_inspection_mode_changed(move |index| {
            let Some(ui) = weak.upgrade() else { return; };
            if tracklist_busy(&ui) { return; }
            if let (Ok(mut inspector),Ok(state)) = (inspector.try_borrow_mut(),state.try_borrow()) {
                inspector.change_mode(&ui,&state.tracks,index);
            }
        });
    }
    {
        let inspector = inspection.clone(); let state = preview_state.clone(); let weak = ui.as_weak();
        ui.on_inspection_page_step(move |delta| {
            let Some(ui) = weak.upgrade() else { return; };
            if tracklist_busy(&ui) { return; }
            if let (Ok(mut inspector),Ok(state)) = (inspector.try_borrow_mut(),state.try_borrow()) {
                inspector.step(&ui,&state.tracks,delta);
            }
        });
    }
    {
        let state = preview_state.clone(); let weak = ui.as_weak();
        ui.on_cleanup_selected(move || {
            let Some(ui) = weak.upgrade() else { return; };
            if tracklist_busy(&ui) || !ui.get_track_structure_allowed() { return; }
            let id = state.try_borrow().ok().and_then(|state| state.selected_cleanup_target());
            // Release the controller borrow before dispatching the same
            // Clean/Inspect action used by the list and context menus.
            if let Some(id) = id {
                ui.invoke_object_menu_action(true, id.to_string().into(), 6);
            }
        });
    }
    {
        let state = preview_state.clone();
        ui.on_tracklist_available(move |id| id.as_str().parse::<u64>().ok()
            .is_some_and(|id| state.borrow().tracklist_target(id).is_some()));
        let state = preview_state.clone();
        ui.on_simplify_available(move |id| id.as_str().parse::<u64>().ok()
            .is_some_and(|id| state.borrow().simplification_targets(&HashSet::from([id])).is_ok()));
        let state = preview_state.clone();
        ui.on_cleanup_available(move |id| id.as_str().parse::<u64>().ok()
            .is_some_and(|id| state.borrow().cleanup_allowed(id)));
        let state = preview_state.clone();
        ui.on_track_edit_available(move |id| id.as_str().parse::<u64>().ok()
            .is_some_and(|id| state.borrow().context_track_edit_allowed(id)));
        let state=preview_state.clone();
        ui.on_area_edit_available(move |id| id.as_str().parse::<u64>().ok()
            .is_some_and(|id| state.borrow().area_edit_allowed(id)));
        let state=preview_state.clone();
        ui.on_area_conversion_available(move |id| id.as_str().parse::<u64>().ok()
            .is_some_and(|id| state.borrow().area_conversion_allowed(id)));
    }
    {
        let state = preview_state.clone();
        let weak = ui.as_weak();
        let camera = camera.clone();
        ui.on_fit_sidebar_tracks(move || {
            let Some(ui) = weak.upgrade() else { return; };
            if tracklist_busy(&ui) || !ui.get_track_structure_allowed() { return; }
            let Some(v) = viewport(&ui) else { return; };
            let state = state.borrow();
            let tracks = state.tracks.iter().filter(|t| state.selection.tracks.contains(&t.id));
            if let Some(next) = PreviewState::fit_tracks(tracks, v) { camera.set(next); }
        });
    }
    {
        let state = preview_state.clone();
        let weak = ui.as_weak();
        ui.on_delete_sidebar_selection(move |tracks| {
            let Some(ui) = weak.upgrade() else { return; };
            if tracklist_busy(&ui) || !ui.get_track_structure_allowed() || matches!(ui.get_map_tool(), 2 | 8) { return; }
            let (tracks, points) = {
                let s = state.borrow();
                if tracks { (s.selection.tracks.clone(), HashSet::new()) }
                else { (HashSet::new(), s.selection.waypoints.clone()) }
            };
            delete_objects(&ui, &state, tracks, points);
        });
    }
    {
        let exporter = exporter.clone();
        let state = preview_state.clone();
        let export_kit = export_kit.clone();
        let weak = ui.as_weak();
        ui.on_export_sidebar_selection(move |format| {
            let Some(ui) = weak.upgrade() else { return; };
            if tracklist_busy(&ui) || !ui.get_track_structure_allowed() { return; }
            let Some(plan) = desktop_export::Plan::from_selection(&state.borrow(), format) else { return; };
            // Prefer the kit's existing 10-Tracks directory, as in Iced.
            // Never create a directory or change kit data automatically.
            let directory = export_kit.borrow().as_ref().map(|kit| {
                let tracks = kit.join("10-Tracks");
                if tracks.is_dir() { tracks } else { kit.clone() }
            }).or_else(|| state.borrow().last_save_dir.clone().filter(|dir| dir.is_dir()));
            // Do not hold an exporter borrow across a native modal dialog.
            let Some(_dialog_guard) = NativeDialogGuard::enter() else { return; };
            // Multi-track PLT: pick a folder, then confirm the prepared list
            // of per-track destinations before the worker writes anything.
            if plan.is_multi_plt() {
                let english = ui.get_english();
                let dir = match desktop_export::choose_multi_destination(&ui, directory.as_deref()) {
                    Ok(Some(dir)) => dir,
                    _ => return,
                };
                let names = plan.multi_plt_names();
                let paths: Vec<PathBuf> = names.iter().map(|name| dir.join(name)).collect();
                if paths.iter().any(|path| desktop_export::protected_destination(&state.borrow(), path)) {
                    desktop_export::report_error(&ui, if english {
                        "Choose another folder. It contains files managed by FoxySync."
                    } else { "Выберите другую папку. В ней есть файлы, защищённые FoxySync." });
                    return;
                }
                let description = String::from(if english {
                    "The following files will be saved:"
                } else { "Будут сохранены следующие файлы:" });
                // Red marks duplicate names inside the selection (they would
                // overwrite each other), orange an existing file, green a new
                // one. Duplicate detection wins over the file state.
                let mut counts: std::collections::HashMap<&str, usize> = std::collections::HashMap::new();
                for name in &names { *counts.entry(name.as_str()).or_insert(0) += 1; }
                let lines: Vec<(String, slint::Color)> = paths.iter().zip(&names).map(|(path, name)| {
                    let color = if counts[name.as_str()] > 1 { slint::Color::from_rgb_u8(0xe5, 0x39, 0x35) }
                    else if std::fs::symlink_metadata(path).is_ok() { slint::Color::from_rgb_u8(0xfb, 0x8c, 0x00) }
                    else { slint::Color::from_rgb_u8(0x43, 0xa0, 0x47) };
                    let kind = if counts[name.as_str()] > 1 {
                        if english { "Duplicate" } else { "Дубликат" }
                    } else if std::fs::symlink_metadata(path).is_ok() {
                        if english { "Overwrite" } else { "Перезапись" }
                    } else {
                        if english { "New file" } else { "Новый файл" }
                    };
                    (format!("{kind}: {}", path.display()), color)
                }).collect();
                let prompt = ConfirmationPrompt::new(
                    if english { "Confirm multiple saves" } else { "Подтверждение множественного сохранения" },
                    description).with_accept_label(if english { "Save" } else { "Сохранить" })
                    .with_lines(lines);
                let exporter = exporter.clone();
                confirm_or_continue(&ui, Some(prompt), move |ui, accepted| {
                    if accepted { exporter.borrow_mut().start_multi(ui, plan, dir); }
                });
                return;
            }
            match desktop_export::choose_destination(&ui, &plan, directory.as_deref()) {
                Ok(Some((path, prompt))) => {
                    if desktop_export::protected_destination(&state.borrow(), &path) {
                        desktop_export::report_error(&ui, if ui.get_english() {
                            "Choose another file. This file is managed by FoxySync."
                        } else { "Выберите другой файл. Этот файл защищён FoxySync." });
                        return;
                    }
                    let exporter = exporter.clone();
                    confirm_or_continue(&ui, prompt, move |ui, accepted| {
                        if accepted { exporter.borrow_mut().start(ui, plan, path); }
                    });
                },
                Ok(None) => {},
                Err(error) => desktop_export::report_error(&ui, &error),
            }
        });
    }
    {
        let state = preview_state.clone();
        let weak = ui.as_weak();
        ui.on_delete_selected_objects(move || {
            let Some(ui) = weak.upgrade() else { return; };
            if ui.get_map_tool()==8 {return;}
            if ui.get_foxydrop_dialog_open() || ui.get_kit_download_stage() != 0 || ui.get_import_stage() != 0 || ui.get_export_stage() != 0 || ui.get_prop_active() || ui.get_wm_selected() { return; }
            let (tracks, waypoints) = { let s = state.borrow(); (s.selection.tracks.clone(), s.selection.waypoints.clone()) };
            delete_objects(&ui, &state, tracks, waypoints);
        });
    }
    {
        let state = preview_state.clone();
        let weak = ui.as_weak();
        ui.on_waypoint_coordinate_text(move |object_id, action| {
            let Some(ui) = weak.upgrade() else { return Default::default(); };
            if ui.get_foxydrop_dialog_open() || ui.get_kit_download_stage() != 0 || ui.get_import_stage() != 0 || ui.get_export_stage() != 0 || ui.get_prop_active() { return Default::default(); }
            let Ok(id) = object_id.as_str().parse::<u64>() else { return Default::default(); };
            state.borrow().waypoints.iter().find(|w| w.id == id)
                .and_then(|w| match action {
                    2 => Some(foxy_core::coordinates::format_decimal_pair(w.lat, w.lon)),
                    8 | 9 => Some(foxy_core::coordinates::waypoint_sexagesimal_copy(w.lat, w.lon, action == 9)),
                    _ => None,
                }).map(Into::into).unwrap_or_default()
        });
    }
    {
        let state = preview_state.clone();
        let weak = ui.as_weak();
        ui.on_select_all_or_clear(move |all| {
            let Some(ui) = weak.upgrade() else { return; };
            if ui.get_foxydrop_dialog_open() || ui.get_kit_download_stage() != 0 || ui.get_import_stage() != 0 || ui.get_export_stage() != 0 || ui.get_prop_active() { return; }
            let mut state = state.borrow_mut();
            if !state.select_all_or_clear(all, ui.get_map_tool() == 2 || ui.get_map_tool()==8) { return; }
            state.publish_list_controls(&ui, true);
            state.publish_list_controls(&ui, false);
            state.publish_tracklist_edit_controls(&ui);
        });
    }
    {
        let state = preview_state.clone();
        let weak = ui.as_weak();
        ui.on_filter_objects(move |track,query| {
            let Some(ui) = weak.upgrade() else { return };
            state.borrow_mut().filter(&ui, track, query.to_string());
        });
    }
    {
        let state = preview_state.clone();
        let weak = ui.as_weak();
        let autosave = autosave.clone();
        ui.on_history_action(move |redo| {
            let Some(ui) = weak.upgrade() else { return; };
            if tracklist_busy(&ui) { return; }
            let Ok(mut state) = state.try_borrow_mut() else { return; };
            if state.area_edit.is_some() {
                state.discard_area_edit(&ui);ui.set_map_tool(1);
            }
            state.circle_draft=None;state.polygon_draft.clear();state.area_layer.clear_draft(&ui);
            match state.history_step(redo) {
                Ok(Some(label)) => {
                    state.drawing_layer.clear(&ui);
                    state.sync_tracklist(&ui);
                    state.publish_list(&ui, true);
                    state.publish_list(&ui, false);
                    state.publish_selection();
                    state.publish_tracklist_edit_controls(&ui);
                    state.invalidate_geometry(&ui);
                    ui.set_import_dirty(true);
                    ui.set_session_save_status("".into());
                    autosave.borrow_mut().request_soon();
                    let english = ui.get_english();
                    let action = match (english, redo) {
                        (true, false) => "Undo", (true, true) => "Redo",
                        (false, false) => "Отмена", (false, true) => "Повтор",
                    };
                    let message = format!("{action}: {}", history_label(&label, english));
                    state.tracklist.edit_status(&message);
                    ui.set_object_action_status(message.into());
                }
                Ok(None) => state.publish_history(&ui),
                Err(error) => {
                    let message = format!("{}: {error}",
                        if ui.get_english() { "Cannot restore history" } else { "Не удалось восстановить историю" });
                    state.tracklist.edit_status(&message);
                    ui.set_object_action_status(message.into());
                }
            }
        });
    }
    {
        let state = preview_state.clone();
        let weak = ui.as_weak();
        ui.on_toggle_object(move |track,object_id,solo| {
            let Some(ui) = weak.upgrade() else { return };
            if ui.get_foxydrop_dialog_open() || ui.get_kit_download_stage() != 0 || ui.get_import_stage() != 0 || ui.get_export_stage() != 0 || ui.get_prop_active() { return; }
            let mut state = state.borrow_mut();
            let id = if object_id.is_empty() { None }
                else { let Ok(id) = object_id.as_str().parse::<u64>() else { return; }; Some(id) };
            if state.toggle(track,id,solo) {
                state.publish_list(&ui,track);
                if track { state.invalidate_geometry(&ui); }
                ui.set_import_dirty(true);
            }
        });
    }
    {
        let state = preview_state.clone();
        let weak = ui.as_weak();
        ui.on_move_selected_object(move |track,up| {
            let Some(ui) = weak.upgrade() else { return; };
            if ui.get_foxydrop_dialog_open() || ui.get_kit_download_stage() != 0 || ui.get_import_stage() != 0 || ui.get_export_stage() != 0 || ui.get_prop_active() { return; }
            let mut state = state.borrow_mut();
            if state.move_selected(track, up) {
                state.publish_list(&ui, track);
                if track { state.invalidate_geometry(&ui); }
                ui.set_import_dirty(true);
            }
        });
    }
    {
        let state = preview_state.clone();
        let weak = ui.as_weak();
        ui.on_move_dragged_object(move |track,object_id,gap| {
            let Some(ui) = weak.upgrade() else { return; };
            if ui.get_foxydrop_dialog_open() || ui.get_kit_download_stage() != 0 || ui.get_import_stage() != 0 || ui.get_export_stage() != 0 || ui.get_prop_active() { return; }
            let (Ok(id), Ok(gap)) = (object_id.as_str().parse::<u64>(), usize::try_from(gap)) else { return; };
            let mut state = state.borrow_mut();
            if state.move_dragged(track, id, gap) {
                state.publish_list(&ui, track);
                if track { state.invalidate_geometry(&ui); }
                ui.set_import_dirty(true);
            }
        });
    }
    let track_window = desktop_track_window::install(&ui, &preview_state, &autosave, &export_kit)?;
    {
        let state = preview_state.clone();
        let weak = ui.as_weak();
        let camera = camera.clone();
        ui.on_measure_waypoints(move || {
            let Some(ui) = weak.upgrade() else { return; };
            // Opening a read-only measurement must not cancel an active
            // drawing/area edit or interrupt another gesture/modal.
            if tracklist_busy(&ui) || !ui.get_track_structure_allowed() { return; }
            let (lat, lon) = camera.get().lat_lon();
            let (year, ordinal) = foxy_services::calendar::local_today();
            let declination = declination::declination_deg(lat, lon, year, ordinal).ok();
            let english = ui.get_english();
            let values = {
                let state = state.borrow();
                if state.drawing.is_some() || state.circle_draft.is_some() || !state.polygon_draft.is_empty()
                    || state.area_edit.is_some() || state.polygon_edit_draft.is_some()
                    || state.track_edit.is_some() || state.waypoint_edit.is_some() || state.waypoint_projection.is_some() { return; }
                let Some(result) = state.measure_waypoints(declination) else {
                    ui.set_object_action_status(if english { "Select two waypoints with valid coordinates" }
                        else { "Выберите две точки с допустимыми координатами" }.into());
                    return;
                };
                (WaypointMeasurement::endpoint_text(result.from), WaypointMeasurement::endpoint_text(result.to),
                    result.distance_text(english), result.magnetic_bearing.map_or_else(|| "—".to_string(), |a| format!("{a:.0}°")),
                    result.true_bearing.map_or_else(|| "—".to_string(), |a| format!("{a:.0}°")))
            };
            ui.set_measure_from(values.0.into());
            ui.set_measure_to(values.1.into());
            ui.set_measure_distance(values.2.into());
            ui.set_measure_bearing(values.3.into());
            ui.set_measure_bearing_true(values.4.into());
            ui.set_prop_measure(true);
            ui.set_prop_active(true);
        });
    }
    {
        let weak = ui.as_weak();
        ui.on_close_waypoint_measure(move || {
            let Some(ui) = weak.upgrade() else { return; };
            if !ui.get_prop_active() || !ui.get_prop_measure() { return; }
            ui.set_prop_measure(false);
            ui.set_prop_active(false);
        });
    }
    {
        let state = preview_state.clone();
        let weak = ui.as_weak();
        ui.on_edit_waypoint_projection(move |azimuth, distance| {
            let Some(ui) = weak.upgrade() else { return; };
            if !ui.get_prop_active() || !ui.get_prop_projection() { return; }
            let state = state.borrow();
            let Some(projection) = state.waypoint_projection.as_ref() else { return; };
            ui.set_projection_error(projection.input_error(azimuth.as_str(), distance.as_str(), ui.get_english()).into());
            // Keep the derived true-azimuth field in sync while typing.
            if let Ok(value) = azimuth.trim().replace(',', ".").parse::<f64>() {
                if value.is_finite() {
                    let true_az = foxy_core::map::true_from_magnetic(value, projection.declination);
                    ui.set_projection_true_azimuth(format!("{true_az:.0}").into());
                }
            }
        });
    }
    {
        let state = preview_state.clone();
        let weak = ui.as_weak();
        ui.on_edit_waypoint_projection_true(move |true_azimuth| {
            let Some(ui) = weak.upgrade() else { return; };
            if !ui.get_prop_active() || !ui.get_prop_projection() { return; }
            let state = state.borrow();
            let Some(projection) = state.waypoint_projection.as_ref() else { return; };
            if let Ok(value) = true_azimuth.trim().replace(',', ".").parse::<f64>() {
                if value.is_finite() {
                    let magnetic = foxy_core::map::magnetic_from_true(value, projection.declination);
                    ui.set_projection_azimuth(format!("{magnetic:.0}").into());
                }
            }
        });
    }
    {
        let state = preview_state.clone();
        let weak = ui.as_weak();
        let autosave = autosave.clone();
        ui.on_finish_waypoint_projection(move |apply, azimuth, distance| {
            let Some(ui) = weak.upgrade() else { return; };
            if !ui.get_prop_active() || !ui.get_prop_projection() || NativeDialogGuard::active()
                || ui.get_foxydrop_dialog_open() || ui.get_kit_download_stage() != 0 || ui.get_import_stage() != 0 || ui.get_export_stage() != 0 { return; }
            let mut state = state.borrow_mut();
            if apply {
                let Some(projection) = state.waypoint_projection.as_ref() else { return; };
                // Recheck the actual submitted values even if the UI had
                // enabled the button. A queued/programmatic callback cannot
                // bypass validation or the live-source/ID guards in create.
                let error = projection.input_error(azimuth.as_str(), distance.as_str(), ui.get_english());
                ui.set_projection_error(error.into());
                if !error.is_empty() { return; }
                let Some(point) = projection.create(&state, azimuth.as_str(), distance.as_str()) else {
                    ui.set_projection_error(creation_error(ui.get_english()).into());
                    return;
                };
                let name = point.name.clone();
                if !state.insert_waypoint_with_history(point, false, "waypoint-project") {
                    ui.set_projection_error(creation_error(ui.get_english()).into());
                    return;
                }
                state.publish_list(&ui, false);
                ui.set_import_dirty(true);
                ui.set_session_save_status("".into());
                ui.set_object_action_status(format!("{}: {name}", if ui.get_english() { "Projected waypoint" }
                    else { "Создана проекция" }).into());
                autosave.borrow_mut().request_soon();
            }
            state.waypoint_projection = None;
            ui.set_prop_active(false);
            ui.set_prop_projection(false);
        });
    }
    {
        let importer = importer.clone();
        let grids = grids.clone();
        let export_kit = export_kit.clone();
        let weak = ui.as_weak();
        let state = preview_state.clone();
        ui.on_import_files(move || {
            let Some(ui) = weak.upgrade() else { return };
            if NativeDialogGuard::active() || ui.get_foxydrop_dialog_open() || ui.get_import_stage() != 0
                || ui.get_export_stage() != 0 || ui.get_prop_active() || ui.get_kit_download_stage() != 0 { return; }
            let Some(_dialog_guard) = NativeDialogGuard::enter() else { return; };
            let parent = ui.window().window_handle();
            let mut dialog = rfd::FileDialog::new().set_parent(&parent)
                .set_title(if ui.get_english() { "Import geodata" } else { "Импорт геоданных" })
                .add_filter("GPX / PLT / WPT / KML / MS / FIT / TRK",
                    &["gpx", "plt", "wpt", "kml", "klm", "ms", "fit", "trk", "GPX", "PLT", "WPT", "KML", "KLM", "MS", "FIT", "TRK"]);
            // Read the current kit at every invocation: session restoration
            // replaces this shared path, including when a kit is unavailable.
            let directory = desktop_import::import_directory(export_kit.borrow().as_deref(), state.borrow().last_open_dir.as_deref());
            if let Some(dir) = directory { dialog = dialog.set_directory(dir); }
            let Some(paths) = dialog.pick_files() else { return };
            if paths.is_empty() { return; }
            state.borrow_mut().last_open_dir = paths.first().and_then(|p| p.parent()).map(Path::to_path_buf);
            importer.borrow_mut().start(&ui, paths, grids.borrow().import_grid());
        });
    }
    {
        let importer = importer.clone();
        let state = preview_state.clone();
        let weak = ui.as_weak();
        ui.on_import_resolve(move |action| {
            if let Some(ui) = weak.upgrade() {
                importer.borrow_mut().resolve(&ui, &mut state.borrow_mut(), action);
            }
        });
    }
    {
        let uploader = uploader.clone();
        let state = preview_state.clone();
        let export_kit = export_kit.clone();
        let weak = ui.as_weak();
        ui.on_upload_open(move |mode| {
            let Some(ui) = weak.upgrade() else { return; };
            if tracklist_busy(&ui) || !ui.get_track_structure_allowed() || ui.get_sync_blocked() || !ui.get_ftp_enabled() { return; }
            let Some(kit) = export_kit.borrow().clone() else { return; };
            let (tracks, points, saved) = {
                let state = state.borrow();
                (state.tracks.iter().filter(|t| state.selection.tracks.contains(&t.id)).cloned().collect(),
                 state.waypoints.iter().filter(|w| state.selection.waypoints.contains(&w.id)).cloned().collect(),
                 state.upload_remote_folder().to_owned())
            };
            let Some(_guard) = NativeDialogGuard::enter() else { return; };
            match desktop_upload::choose_draft(&ui, &kit, mode, tracks, points) {
                Ok(Some(draft)) if draft.protected(&state.borrow()) => {
                    ui.set_object_action_status(if ui.get_english() { "FoxySync: protected destination" }
                        else { "FoxySync: файл защищён от перезаписи" }.into());
                }
                Ok(Some(draft)) => uploader.borrow_mut().open(&ui, draft, &saved),
                Ok(None) => {},
                Err(error) => ui.set_object_action_status(format!("FoxyUpload: {error}").into()),
            }
        });
    }
    {
        let uploader = uploader.clone();
        let export_kit = export_kit.clone();
        let weak = ui.as_weak();
        ui.on_upload_prepare(move || {
            let Some(ui) = weak.upgrade() else { return; };
            if NativeDialogGuard::active() || confirmation_pending() { return; }
            uploader.borrow_mut().start(&ui, export_kit.borrow().as_deref());
        });
    }
    {
        let uploader = uploader.clone();
        let export_kit = export_kit.clone();
        let grids = grids.clone();
        let weak = ui.as_weak();
        ui.on_upload_send(move || {
            let Some(ui) = weak.upgrade() else { return; };
            if NativeDialogGuard::active() || confirmation_pending() { return; }
            uploader.borrow_mut().send(&ui, export_kit.borrow().as_deref(), grids.borrow().kit_grid().cloned());
        });
    }
    {
        let uploader = uploader.clone();
        let weak = ui.as_weak();
        ui.on_upload_close(move || {
            if NativeDialogGuard::active() || confirmation_pending() { return; }
            if let Some(ui) = weak.upgrade() { uploader.borrow_mut().close(&ui); }
        });
    }
    {
        let state=preview_state.clone(); let grids=grids.clone(); let wm=wikimapia.clone();
        let camera=camera.clone(); let weak=ui.as_weak();
        ui.on_map_context_at(move |x,y| {
            let Some(ui)=weak.upgrade() else { return false; };
            if ui.get_foxydrop_dialog_open() || ui.get_kit_download_stage()!=0 || ui.get_import_stage()!=0 || ui.get_export_stage()!=0 || ui.get_prop_active() { return false; }
            let Some(v)=viewport(&ui) else { return false; };
            let c=camera.get(); let pointer=(f64::from(x),f64::from(y));
            // Right click does not select or deselect session objects. Close
            // the old reference card before creating the next context.
            if ui.get_wm_selected() { wm.borrow_mut().close(&ui); }
            let mut s=state.borrow_mut();
            s.sidebar_double_click.reset();
            s.map_context=None;
            let grids=grids.borrow();
            let Some(mut menu)=s.context_at(v,c,pointer,ui.get_english(),
                || (ui.get_show_grid() && ui.get_grid_available()).then(||
                    grids.context_grid(v,c,pointer,ui.get_show_grid_labels())).flatten(),
                || (ui.get_show_wiki() && ui.get_wiki_available()).then(||
                    grids.context_wiki(v,c,pointer,|name|ui.invoke_measure_wiki_label(name.into()))).flatten(),
                || wm.borrow().context_place(&ui,v,c,pointer)) else { return false; };
            if tracklist_busy(&ui) || !ui.get_track_structure_allowed() {
                menu.disable_split();
                menu.disable_area_conversion();
            }
            ui.set_map_context_title(menu.title.as_str().into());
            ui.set_map_context_items(Rc::new(VecModel::from(menu.rows())).into());
            s.map_context=Some(menu);
            true
        });
    }
    {
        let state=preview_state.clone();
        ui.on_map_context_step(move |current,step| {
            state.borrow().map_context.as_ref().map_or(-1, |menu| menu.navigate(current,step))
        });
    }
    {
        let state=preview_state.clone();
        ui.on_map_context_cancel(move || {
            if let Ok(mut s)=state.try_borrow_mut() { s.map_context=None; }
        });
    }
    {
        let state=preview_state.clone(); let wm=wikimapia.clone(); let weak=ui.as_weak();
        let camera=camera.clone(); let autosave=autosave.clone();
        let child = waypoint_window.as_weak();
        ui.on_map_context_action(move |action| {
            use desktop_context::{Command,Target};
            let Some(ui)=weak.upgrade() else {return Default::default();};
            if ui.get_foxydrop_dialog_open() || ui.get_kit_download_stage()!=0 || ui.get_import_stage()!=0 || ui.get_export_stage()!=0 || ui.get_prop_active() {
                state.borrow_mut().map_context=None; return Default::default();
            }
            // Consume the menu exactly once, and release the state borrow
            // before reusing existing properties/fit/delete callbacks.
            let chosen=state.borrow_mut().take_map_context(action);
            let Some((menu,command))=chosen else {return Default::default();};
            match command {
                Command::CopyCoordinates => {
                    let text=menu.coordinate_text();
                    if !text.is_empty() {
                        ui.set_object_action_status(format!("{}: {text}",if ui.get_english() {"Copied"} else {"Скопировано"}).into());
                    }
                    return text.into();
                }
                Command::AddWaypoint => {
                    if tracklist_busy(&ui) { return Default::default(); }
                    let Some((lat,lon)) = menu.coordinates else { return Default::default(); };
                    if menu.target == Target::Reference {
                        let mut state = state.borrow_mut();
                        // Copy the captured reference into a new local object;
                        // neither the grid nor the Wiki data is edited.
                        let inserted = state.new_waypoint(lat,lon,|_| menu.title)
                            .is_some_and(|w| state.insert_new_waypoint(w,true));
                        if inserted {
                            ui.set_waypoints_query("".into());
                            state.publish_list(&ui,true);
                            state.publish_list(&ui,false);
                            state.publish_selection();
                            ui.set_import_dirty(true);
                            ui.set_session_save_status("".into());
                            autosave.borrow_mut().request_soon();
                        } else { ui.set_object_action_status(creation_error(ui.get_english()).into()); }
                    } else if let Some(editor) = child.upgrade() {
                        desktop_waypoint_window::open_new(&ui, &editor, &state, camera.get(), lat, lon, true);
                    }
                }
                Command::ProjectWaypoint => {
                    if let Target::Object { track:false, id } = menu.target {
                        ui.invoke_object_menu_action(false,id.to_string().into(),7);
                    }
                }
                Command::AreaToTrack => {
                    if let Target::Object { track:true, id } = menu.target {
                        ui.invoke_object_menu_action(true,id.to_string().into(),12);
                    }
                }
                Command::EditArea => {
                    if let Target::Object {track:true,id}=menu.target {ui.invoke_object_menu_action(true,id.to_string().into(),11);}
                }
                Command::EditTrack => {
                    if let Target::Object { track:true, id } = menu.target {
                        ui.invoke_object_menu_action(true,id.to_string().into(),10);
                    }
                }
                Command::Split => {
                    if tracklist_busy(&ui) || !ui.get_track_structure_allowed() { return Default::default(); }
                    let Some(target) = menu.split_target.as_ref() else { return Default::default(); };
                    let mut state = state.borrow_mut();
                    match state.apply_split_at(target,ui.get_english()) {
                        Ok(()) => {
                            state.sync_tracklist(&ui);
                            state.publish_selection();
                            state.publish_list(&ui,true);
                            state.publish_list_controls(&ui,false);
                            state.invalidate_geometry(&ui);
                            ui.set_import_dirty(true);
                            ui.set_session_save_status("".into());
                            autosave.borrow_mut().request_soon();
                            ui.set_object_action_status(if ui.get_english() { "Track separated" } else { "Трек разделен на две части" }.into());
                        }
                        Err(error) => ui.set_object_action_status(tracklist_edit_error(error,ui.get_english()).into()),
                    }
                }
                Command::Properties|Command::Fit|Command::Delete|Command::TrackList|Command::Clean => {
                    if let Target::Object{track,id}=menu.target {
                        let action=match command { Command::Properties=>0,Command::Fit=>2,Command::TrackList=>5,Command::Clean=>6,_=>4 };
                        ui.invoke_object_menu_action(track,id.to_string().into(),action);
                    }
                }
                Command::WikimapiaInfo|Command::WikimapiaOpen => {
                    if let Target::Map(Some(place))=menu.target {
                        if ui.get_show_wikimapia() {
                            if command==Command::WikimapiaInfo { wm.borrow_mut().context_info(&ui,place); }
                            else { let _=open::that(foxy_services::wikimapia::place_url(place.id)); }
                        }
                    }
                }
            }
            Default::default()
        });
    }
    {
        let wm=wikimapia.clone(); let weak=ui.as_weak();
        ui.on_wm_info(move || {if let Some(ui)=weak.upgrade(){wm.borrow_mut().request_details(&ui);}});
    }
    {
        let wm=wikimapia.clone(); let weak=ui.as_weak();
        ui.on_wm_close(move || {if let Some(ui)=weak.upgrade(){wm.borrow_mut().close(&ui);}});
    }
    {
        let wm=wikimapia.clone();
        ui.on_wm_open(move || wm.borrow().open_url());
    }

    // Clear is deliberately independent of opening/downloading a kit. Never
    // dispatch this callback from those paths or remove a user's source files.
    {
        let weak = ui.as_weak();
        let state = preview_state.clone();
        let grids = grids.clone();
        let local_cache = local_cache.clone();
        let export_kit = export_kit.clone();
        let garmin_cache = garmin_cache.clone();
        let camera = camera.clone();
        let initial = initial.clone();
        let search = search_display.clone();
        let inspection = inspection.clone();
        let capture_session = capture_session.clone();
        let autosave = autosave.clone();
        let vertex_gesture = vertex_gesture.clone();
        let vertex_drag = vertex_drag.clone();
        let drop_display = foxydrop.clone();
        let sync = foxysync.clone();
        ui.on_clear_session(move || {
            let Some(ui) = weak.upgrade() else { return; };
            if tracklist_busy(&ui) || state.borrow().track_save.is_some() { return; }
            let Some(_dialog_guard) = NativeDialogGuard::enter() else { return; };
            let english = ui.get_english();
            let prompt = ConfirmationPrompt::new(if english { "Clear session?" } else { "Очистить сессию?" }, if english {
                "Clear all objects, kit maps, reference grid and Undo/Redo history? Unsaved session changes will be lost. FoxyUpload will be disabled. Source files and separately saved sessions will not be deleted. This cannot be undone."
            } else {
                "Очистить все объекты, карты комплекта, сетку привязки и историю Undo/Redo? Несохранённые изменения сессии будут потеряны. FoxyUpload будет выключен. Исходные файлы и отдельно сохранённые сессии останутся на диске. Отменить очистку нельзя."
            });
            let state = state.clone();
            let grids = grids.clone();
            let local_cache = local_cache.clone();
            let export_kit = export_kit.clone();
            let garmin_cache = garmin_cache.clone();
            let camera = camera.clone();
            let initial = initial.clone();
            let search = search.clone();
            let inspection = inspection.clone();
            let capture_session = capture_session.clone();
            let autosave = autosave.clone();
            let vertex_gesture = vertex_gesture.clone();
            let vertex_drag = vertex_drag.clone();
            let drop_display = drop_display.clone();
            let sync = sync.clone();
            confirm_or_continue(&ui, Some(prompt), move |ui, accepted| {
                if !accepted { return; }
                // Clearing also retires the remote destination. Require a
                // fresh explicit upload opt-in; keep the saved FTP profile.
                sync.stop(ui);
                ui.set_ftp_enabled(false);
                drop_display.borrow_mut().restore_folder(&ui, None);

                vertex_gesture.set(None);
                vertex_drag.borrow_mut().take();
                desktop_drawing::clear_vertex_move(&ui);
                inspection.borrow_mut().close(&ui);
                search.borrow_mut().reset_source(&ui);
                ui.set_search_query("".into());
                {
                    let mut state = state.borrow_mut();
                    state.drawing_layer.clear(&ui);
                    state.area_layer.clear(&ui);
                    state.clear_session_data();
                    ui.set_track_display_mode(0);
                    state.replace_overlay(&ui, geometry::Geometry::from_session_objects(&[], &[]));
                }
                ui.set_map_context_open(false);
                ui.set_map_tool(0);
                ui.set_tracks_query("".into());
                ui.set_waypoints_query("".into());
                {
                    let state = state.borrow();
                    state.publish_list(&ui, true);
                    state.publish_list(&ui, false);
                    state.publish_tracklist_edit_controls(&ui);
                }
                // Forget both embedded and kit overlays. The shared kit restore
                // also drops the old map cache and export/import destination.
                grids.borrow_mut().set_session(None);
                restore_session_kit(&ui, &state.borrow(), &mut local_cache.borrow_mut(),
                    &mut grids.borrow_mut(), &mut export_kit.borrow_mut());
                let next = start_camera(&ui);
                initial.set(next);
                camera.set(next);
                ui.set_session_name("".into());
                ui.set_status_notice("".into());
                ui.set_session_camera(false);
                ui.set_session_error("".into());
                ui.set_import_status("".into());
                ui.set_export_status("".into());
                ui.set_object_action_status("".into());
                ui.set_import_dirty(false);
                // Replace only the internal recovery checkpoint. Serialize after
                // clearing metadata and the kit, and join any older writer first.
                // Portable files, recovery backups and disk caches are untouched.
                let maps = MapPreferences::capture(&ui, &garmin_cache.borrow());
                let result = autosave.borrow_mut().flush(&ui, capture_session(&ui, true), maps);
                if result.is_err() { autosave.borrow_mut().request_soon(); }
                ui.set_session_save_status(match (result.is_ok(), english) {
                    (true, true) => "Session cleared",
                    (true, false) => "Сессия очищена",
                    (false, true) => "Session cleared in memory; autosave failed",
                    (false, false) => "Сессия очищена в памяти; ошибка автосохранения",
                }.into());
            });
        });
    }

    // Save the real geometry while the window still exists, not after hide().
    let normal_size = Rc::new(Cell::new((prefs.window_width, prefs.window_height)));
    let closing = Rc::new(Cell::new(None::<Preferences>));
    {
        let weak = ui.as_weak();
        let normal_size = normal_size.clone();
        let closing = closing.clone();
        let importer = importer.clone();
        let download = kit_download.clone();
        let uploader = uploader.clone();
        let drop_display = foxydrop.clone();
        let capture_session = capture_session.clone();
        let autosave = autosave.clone();
        let garmin_cache = garmin_cache.clone();
        let state = preview_state.clone();
        let sync = foxysync.clone();
        ui.window().on_close_requested(move || {
            if let Some(ui) = weak.upgrade() {
                if confirmation_pending() || ui.get_toolbar_dialog() != 0 { return CloseRequestResponse::KeepWindowShown; }
                if ui.get_kit_download_stage() != 0 {
                    if !NativeDialogGuard::active() { download.borrow_mut().cancel(&ui); }
                    return CloseRequestResponse::KeepWindowShown;
                }
                if ui.get_export_stage() >= 3 {
                    if !NativeDialogGuard::active() { uploader.borrow_mut().close(&ui); }
                    return CloseRequestResponse::KeepWindowShown;
                }
                if ui.get_import_stage() != 0 || ui.get_export_stage() != 0 || ui.get_prop_active() || ui.get_prop_saving() { return CloseRequestResponse::KeepWindowShown; }
                if NativeDialogGuard::active() { return CloseRequestResponse::KeepWindowShown; }
                let Some(_dialog_guard) = NativeDialogGuard::enter() else { return CloseRequestResponse::KeepWindowShown; };
                let maps = MapPreferences::capture(&ui, &garmin_cache.borrow());
                let result = autosave.borrow_mut().flush(&ui, capture_session(&ui, true), maps);
                let finish_close = {
                    let drop_display = drop_display.clone();
                    let importer = importer.clone();
                    let state = state.clone();
                    let normal_size = normal_size.clone();
                    let closing = closing.clone();
                    let sync = sync.clone();
                    move |ui: &DesktopWindow| {
                        sync.stop(ui);
                        // No FoxyDrop prompt or second close. Stop is signalled
                        // now; shutdown() joins work after ui.run() returns.
                        drop_display.borrow_mut().stop(ui);
                        importer.borrow_mut().cancel();
                        state.borrow_mut().tracklist.close();
                        remember_normal_size(ui, &normal_size);
                        closing.set(Some(capture_preferences(ui, normal_size.get(), ui.window().is_maximized(), prefs.drop_port)));
                    }
                };
                if let Err(error) = result {
                    let english = ui.get_english();
                    let prompt = ConfirmationPrompt::new(
                        if english { "Autosave failed" } else { "Ошибка автосохранения" },
                        format!("{error}\n\n{}", if english { "Exit without saving the latest local changes? Cancel to keep working and save a separate file." } else { "Выйти без сохранения последних изменений в локальной копии? Отмена — остаться и сохранить отдельный файл." }));
                    confirm_or_continue(&ui, Some(prompt), move |ui, accepted| {
                        if accepted {
                            finish_close(ui);
                            if let Err(error) = ui.hide() { eprintln!("[desktop] hide failed: {error}"); }
                        }
                    });
                    return CloseRequestResponse::KeepWindowShown;
                }
                finish_close(&ui);
            }
            CloseRequestResponse::HideWindow
        });
    }
    {
        let weak = ui.as_weak();
        let search = search_display.clone();
        ui.on_search_changed(move |query| {
            if let Some(ui) = weak.upgrade() { search.borrow_mut().change(&ui, query.to_string()); }
        });
    }
    {
        let weak = ui.as_weak();
        let search = search_display.clone();
        ui.on_search_close(move || {
            if let Some(ui) = weak.upgrade() { search.borrow_mut().close(&ui); }
        });
    }
    {
        let weak = ui.as_weak();
        ui.on_search_step(move |direction| {
            if let Some(ui) = weak.upgrade() { desktop_search::SearchDisplay::step(&ui, direction); }
        });
    }
    {
        let weak = ui.as_weak();
        let search = search_display.clone();
        let state = preview_state.clone();
        let grids = grids.clone();
        let camera = camera.clone();
        let autosave = autosave.clone();
        let garmin_cache = garmin_cache.clone();
        ui.on_search_navigate(move |revision, row, member, fit, append| {
            let Some(ui) = weak.upgrade() else { return; };
            let (Ok(revision), Ok(row), Some(v)) = (revision.as_str().parse::<u64>(), usize::try_from(row), viewport(&ui)) else { return; };
            let member = if member.as_str().is_empty() { None } else { let Ok(id) = member.as_str().parse::<usize>() else { return; }; Some(id) };
            if let Some((next, dirty)) = search.borrow_mut().navigate(&ui, &mut state.borrow_mut(), &grids.borrow(), camera.get(), v, revision, row, member, fit, append, &garmin_cache.borrow().search) {
                camera.set(next);
                if dirty { ui.set_import_dirty(true); ui.set_session_save_status("".into()); autosave.borrow_mut().request_soon(); }
            }
        });
    }
    // Also retire the auxiliary window if the platform event loop exits
    // without going through the normal main-window close callback.
    let shutdown_state = preview_state.clone();
    let shutdown_upload = uploader.clone();
    let shutdown_editor = track_window.as_weak();
    let sync_points = waypoint_window.as_weak();
    let sync = foxysync.clone();
    let mut sync_tick = Instant::now();
    let timer = Timer::default();
    let weak = ui.as_weak();
    let sampled_size = normal_size.clone();
    let mut status = desktop_status::StatusBar::default();
    let mut map_scale = map_scale::ScaleDisplay::default();
    let mut previous = None;
    let mut keys: Vec<TileId> = Vec::new();
    timer.start(TimerMode::Repeated, Duration::from_millis(16), move || {
        let tick_started = img_perf.is_some().then(Instant::now);
        let Some(ui) = weak.upgrade() else { return };
        remember_normal_size(&ui, &sampled_size);
        settings.poll();
        about.poll();
        // Poll imports even when a basemap has its own early return or the
        // viewport has not yet been laid out. Only this GUI thread installs data.
        importer.borrow_mut().poll(&ui, &mut preview_state.borrow_mut());
        if let Some(dir) = exporter.borrow_mut().poll(&ui) {
            preview_state.borrow_mut().last_save_dir = Some(dir);
        }
        if let Some(folder) = uploader.borrow_mut().poll(&ui) {
            preview_state.borrow_mut().ftp_remote_folder_override = Some(folder);
            ui.set_import_dirty(true);
            ui.set_session_save_status("".into());
            autosave.borrow_mut().request_soon();
        }
        desktop_track_window::poll(&ui, &track_window, &preview_state, &autosave);
        if Instant::now() >= sync_tick {
            sync_tick = Instant::now() + Duration::from_millis(100);
            if let Some(points) = sync_points.upgrade() {
                if sync.poll(&ui, &preview_state, &track_window, &points) {
                    autosave.borrow_mut().request_soon();
                }
            }
        }
        {
            let mut autosave = autosave.borrow_mut();
            autosave.poll(&ui);
            if ui.get_import_stage() == 0 && ui.get_export_stage() == 0 && autosave.ready() {
                let maps = MapPreferences::capture(&ui, &garmin_cache.borrow());
                autosave.start(&ui, capture_session(&ui, true), maps);
            }
        }
        // A table follows the live session, including history. Only a source
        // geometry replacement retires obsolete vertex indices here; normal
        // scrolling and timer ticks never scan or mutate the selection.
        {
            let mut state = preview_state.borrow_mut();
            state.sync_tracklist(&ui);
            inspection.borrow_mut().poll(&ui,&state.tracks);
        }
        garmin_cache.borrow_mut().update_index();
        search_display.borrow_mut().tick(&ui, &preview_state.borrow(), &grids.borrow(), camera.get(), viewport(&ui), &garmin_cache.borrow().search);
        let Some(v) = viewport(&ui) else { return };
        let c = camera.get();
        map_scale.update(&ui, v, c, ui.get_english());
        let retire_drag=vertex_drag.borrow().as_ref().is_some_and(|active| {
            let state=preview_state.borrow();
            tracklist_busy(&ui) || ui.get_map_tool()!=2 || !active.press.current(v,c,active.press.revision)
                || active.scene_revision!=state.vertex_scene_revision
                || state.map_vertex_scope(&active.press.revision.to_string()).as_ref()!=Some(active.plan.scope())
                || !state.vertex_move_current(&active.plan)
        });
        if retire_drag {ui.invoke_abort_vertex_gesture();}
        else {
            // One live frame at most per timer tick; no source transaction
            // until release. Drop the borrow before the cancel callback.
            let error=vertex_drag.borrow_mut().as_mut().and_then(|active|active.render_requested(&ui).err());
            if let Some(error)=error {
                ui.invoke_abort_vertex_gesture();
                ui.set_object_action_status(error.to_string().into());
            }
        }
        // A Slint token change can synchronously cancel while the controller
        // is borrowed. Reconcile the presentation at the next safe tick.
        if vertex_drag.borrow().is_none() {
            let mut state=preview_state.borrow_mut();
            if state.vertex_live_dragging {state.stop_vertex_live_drag(&ui,Some(v),c);}
        }
        let source = usize::try_from(ui.get_basemap_index()).ok().and_then(BasemapSource::from_index).unwrap_or(BasemapSource::Osm);
        preview_state.borrow_mut().update_geometry(&ui,v,c);
        grids.borrow_mut().update(&ui,v,c,local_cache.borrow().as_ref());
        // Independent terrain overlay: poll before the IMG/OZF early returns.
        dem.borrow_mut().update(&ui, v, c, false);
        wikimapia.borrow_mut().update(&ui,v,c,local_cache.borrow().as_ref());
        // Garmin uses the same basemap image model, never a network overlay.
        // Poll file-open jobs even when another map has been selected.
        garmin_cache.borrow_mut().update(&ui,&rows,v,c,false);
        if ui.get_garmin_active() && garmin_cache.borrow().unavailable() {
            // Recover the kit raster if available, otherwise use XYZ.
            // A manual switch during opening bypasses this branch.
            ui.set_garmin_active(false);
            ui.set_local_active(local_cache.borrow().as_ref()
                .and_then(|local| local.valid_index(ui.get_local_index())).is_some());
            previous = None;
            keys.clear();
        }
        // Cursor and object status also update on stationary views and before
        // either local basemap takes its early return.
        status.update(&ui, &preview_state.borrow(), &grids.borrow(), v, c);
        if ui.get_garmin_active() {
            if let Some(local)=local_cache.borrow_mut().as_mut() { local.suspend(); }
            cache.suspend(source);
            ui.set_local_active(false);
            ui.set_local_limited(false);
            ui.set_provider_pause(false);
            previous=None;
            keys.clear();
            if let (Some(perf), Some(started)) = (&img_perf, tick_started) {
                perf.borrow_mut().tick(v,c,started);
            }
            return;
        }
        if let Some(perf) = &img_perf { perf.borrow_mut().reset(); }
        // Local maps are an alternative basemap, not a second network layer.
        // Suspend online scheduling and invalidate any old online model key.
        if ui.get_local_active() {
            let mut local = local_cache.borrow_mut();
            if let Some(local) = local.as_mut() {
                if let Some(index) = local.valid_index(ui.get_local_index()) {
                    cache.suspend(source);
                    ui.set_provider_pause(false);
                    previous=None;
                    keys.clear();
                    ui.set_attribution(ui.get_local_maps().row_data(index).unwrap_or_default());
                    local.update(&ui,&rows,index,v,c,false);
                    return;
                }
            }
            // A transient invalid combo-box index must never retain stale rows.
            ui.set_local_active(false);
        }
        if let Some(local)=local_cache.borrow_mut().as_mut() { local.suspend(); }
        ui.set_local_limited(false);
        let key = (v, c, source);
        let (min_z, max_z) = source.zoom_bounds();
        let (z, tiles) = visible(c, v, min_z, max_z);
        // Request the center of the displayed view first. No prefetch.
        let mut prioritized: Vec<_> = tiles.iter().collect();
        prioritized.sort_by(|a,b| {
            let distance = |p: &foxy_core::map::xyz::Placement| {
                (f64::from(p.x + p.w / 2.0) - v.w / 2.0).powi(2) + (f64::from(p.y + p.h / 2.0) - v.h / 2.0).powi(2)
            };
            distance(a).total_cmp(&distance(b))
        });
        let ids: Vec<_> = prioritized.iter().map(|p| p.id).collect();
        let changed = cache.update_basemap(source, &ids);
        ui.set_tile_pending(cache.pending() as i32);
        ui.set_tile_failed(cache.failed() as i32);
        ui.set_provider_pause(cache.cooling_down());
        status.online(&ui, source, z, &cache, changed || previous != Some(key));
        if previous == Some(key) && !changed { return; }
        let had_online_view = previous.is_some();
        if previous.is_none_or(|(_, _, old_source)| old_source != source) {
            ui.set_attribution(desktop_tiles::attribution(source).into());
        }
        previous = Some(key);
        let mut next_keys = Vec::new();
        let mut next_rows = Vec::new();
        for p in &tiles {
            if let Some(picture) = cache.image(p.id) {
                next_keys.push(p.id);
                next_rows.push(DesktopTile { left: p.x, top: p.y, tile_width: p.w, tile_height: p.h, picture });
            }
        }
        ui.set_tile_ready(next_rows.len() as i32);
        ui.set_tile_total(tiles.len() as i32);
        if had_online_view && keys == next_keys {
            for (i, row) in next_rows.into_iter().enumerate() { rows.set_row_data(i, row); }
        } else {
            rows.set_vec(next_rows);
            keys = next_keys;
        }
        let (lat, lon) = c.lat_lon();
        ui.set_camera_info(format!("{lat:.6}, {lon:.6} · z {:.2} (XYZ {z}) · DPI {:.2}×", c.zoom, v.dpi).into());
    });
    let download_timer = Timer::default();
    {
        let download = kit_download.clone();
        let weak = ui.as_weak();
        download_timer.start(TimerMode::Repeated, Duration::from_millis(100), move || {
            if let Some(ui) = weak.upgrade() { download.borrow_mut().poll(&ui); }
        });
    }
    let foxydrop_timer = Timer::default();
    {
        let drop_display = foxydrop.clone();
        let weak = ui.as_weak();
        foxydrop_timer.start(TimerMode::Repeated, Duration::from_millis(100), move || {
            if let Some(ui) = weak.upgrade() { drop_display.borrow_mut().poll(&ui); }
        });
    }
    let run_result = ui.run();
    PENDING_CONFIRMATION.with(|slot| { slot.borrow_mut().take(); });
    foxysync.shutdown();
    foxydrop_timer.stop();
    drop(foxydrop_timer);
    foxydrop.borrow_mut().shutdown();
    download_timer.stop();
    drop(download_timer);
    // The adapter joins a still-running job on exceptional event-loop exit.
    kit_download.borrow_mut().shutdown();
    timer.stop();
    shutdown_upload.borrow_mut().shutdown();
    if let Some(editor) = shutdown_editor.upgrade() {
        if editor.window().is_visible() {
            if let Err(error) = editor.hide() { eprintln!("[track-properties] hide: {error}"); }
        }
    }
    if let Err(error) = waypoint_window.hide() { eprintln!("[waypoint-properties] hide: {error}"); }
    shutdown_state.borrow_mut().tracklist.close();
    drop(timer);
    run_result?;
    let next = closing.get().unwrap_or_else(|| capture_preferences(&ui, normal_size.get(), prefs.maximized, prefs.drop_port));
    if next != prefs { next.save(&profile)?; }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn native_dialog_guard_blocks_nested_dialogs_and_releases_on_return() {
        assert!(!NativeDialogGuard::active());
        {
            let _guard = NativeDialogGuard::enter().unwrap();
            assert!(NativeDialogGuard::active());
            assert!(NativeDialogGuard::enter().is_none());
            assert!(NativeDialogGuard::active());
        }
        assert!(!NativeDialogGuard::active());
        let early_return = || -> Option<()> {
            let _guard = NativeDialogGuard::enter()?;
            None
        };
        assert!(early_return().is_none());
        assert!(!NativeDialogGuard::active());
    }

    #[test]
    fn pending_confirmation_blocks_new_native_dialog_until_taken() {
        assert!(!confirmation_pending());
        PENDING_CONFIRMATION.with(|slot| *slot.borrow_mut() = Some(Box::new(|_, _| panic!("discarded continuation ran"))));
        assert!(confirmation_pending());
        assert!(NativeDialogGuard::enter().is_none());
        let pending = PENDING_CONFIRMATION.with(|slot| slot.borrow_mut().take());
        assert!(pending.is_some());
        assert!(!confirmation_pending());
        assert!(PENDING_CONFIRMATION.with(|slot| slot.borrow_mut().take()).is_none());
        assert!(NativeDialogGuard::enter().is_some());
    }

    #[test]
    fn grid_color_defaults_to_auto_and_rejects_bad_preferences() {
        for value in ["", "grid_color=-1", "grid_color=6", "grid_color=abc"] {
            assert_eq!(Preferences::parse(value).grid_color, 0);
        }
        for index in 0..=5 {
            assert_eq!(Preferences::parse(&format!("grid_color={index}")).grid_color, index);
        }
    }

    #[test]
    fn display_modes_leave_session_and_geometry_intact() {
        let mut state = history_fixture();
        let first = state.tracks[0].clone();
        let stored = first.props.line_color;
        state.track_display = state.track_display.next();
        state.display_colors = state.track_display.colors(&state.tracks);
        let painted = state.display_track(&first);
        assert_eq!(painted.props.line_color, state.display_colors[&first.id]);
        assert_eq!(painted.segments.identity(), first.segments.identity());
        assert_eq!(first.props.line_color, stored);
        assert!(Arc::ptr_eq(&state.tracks[0], &first));
        state.track_display = state.track_display.next().next();
        state.display_colors = state.track_display.colors(&state.tracks);
        assert!(Arc::ptr_eq(&state.display_track(&first), &first));
        assert!(state.undo_stack.is_empty() && state.redo_stack.is_empty());
    }

    fn history_fixture() -> PreviewState {
        let mut state = PreviewState::default();
        state.tracks = (1..=2).map(|id| Arc::new(Track {
            id, name: format!("Track {id}"), color: [1,2,3], visible: true,
            source: FileSource::File { path: "original.plt".into(), read_only: false },
            segments: Default::default(), props: Default::default(), area: None,
            needs_simplification: false, cached_points: 0, cached_distance_m: 0.0,
        })).collect();
        state.track_centers = vec![None; 2];
        state.next_id = 3;
        state
    }

    #[test]
    fn clear_session_retires_objects_metadata_history_and_old_checkpoint() {
        use foxy_core::session::{Autosave, SessionPaths};
        let dir = tempfile::tempdir().unwrap();
        let kit = dir.path().join("kit");
        std::fs::create_dir(&kit).unwrap();
        let source = kit.join("original.plt");
        std::fs::write(&source, b"original source").unwrap();
        let portable = dir.path().join("named.foxy");
        let mut state = history_fixture();
        state.cleanup_diagnostics = true;
        Arc::make_mut(&mut state.tracks[0]).source = FileSource::File { path: source.clone(), read_only: false };
        state.waypoints.push(Arc::new(new_user_waypoint(3, "Point".into(), 83.0, 55.0)));
        state.waypoint_centers.push(Some((55.0, 83.0)));
        state.next_id = 4;
        state.session_path = Some(portable.clone());
        state.selection.tracks.insert(1);
        state.selection.waypoints.insert(3);
        state.selection.points.insert((1, 0, 0));
        state.tracks_query = "old tracks".into();
        state.waypoints_query = "old points".into();
        state.drawing = Some(desktop_drawing::Draft::new(None));
        state.polygon_draft.push((83.0, 55.0));
        state.record_history(state.history_snapshot("import"));
        let flags = desktop_session::ViewFlags { grid: true, utm: false, labels: true,
            wiki: true, area_labels: true, dem: false, dark: true };
        let mut old = desktop_session::local_snapshot(&state, default_camera(), flags, None,
            Some((&kit, 0))).unwrap();
        old.ftp_remote_folder = "old-remote".into();
        old.foxydrop_folder = "old-drop".into();
        old.sync_track_slots.insert(77, 3);
        write_session_to(&old, &portable).unwrap();
        let portable_bytes = std::fs::read(&portable).unwrap();
        state.session_metadata = Some(old.clone());
        let paths = SessionPaths::new(dir.path());
        let saver = Autosave::new(paths.clone());
        saver.run(saver.begin(), old.clone(), true).unwrap().1.unwrap();
        let stale_generation = saver.begin();
        let track_rows = state.track_rows.clone();
        let waypoint_rows = state.waypoint_rows.clone();
        state.clear_session_data();
        assert!(Rc::ptr_eq(&state.track_rows, &track_rows));
        assert!(Rc::ptr_eq(&state.waypoint_rows, &waypoint_rows));
        assert!(state.cleanup_diagnostics);
        assert!(state.tracks.is_empty() && state.waypoints.is_empty());
        assert!(state.track_centers.is_empty() && state.waypoint_centers.is_empty());
        assert!(state.selection.tracks.is_empty() && state.selection.waypoints.is_empty() && state.selection.points.is_empty());
        assert!(state.undo_stack.is_empty() && state.redo_stack.is_empty());
        assert!(state.history_step(false).unwrap().is_none());
        assert!(state.session_path.is_none() && state.session_metadata.is_none());
        assert!(state.drawing.is_none() && state.polygon_draft.is_empty());
        assert!(state.tracks_query.is_empty() && state.waypoints_query.is_empty());
        assert_eq!(state.local_id_floor(), 0);
        let fresh = desktop_session::local_snapshot(&state, default_camera(), flags, None, None).unwrap();
        assert!(fresh.last_kit.is_none() && fresh.last_session_file.is_none());
        assert!(fresh.ftp_remote_folder.is_empty() && fresh.foxydrop_folder.is_empty());
        assert!(fresh.sync_track_slots.is_empty() && fresh.sync_waypoint_slots.is_empty());
        assert_eq!(fresh.kit_overlays, Some(KitOverlays::capture(None, &[], &[])));
        saver.run(saver.begin(), fresh, true).unwrap().1.unwrap();
        assert!(saver.run(stale_generation, old, true).is_none());
        let (recovered, issue) = paths.load_session();
        assert!(issue.is_none());
        let recovered = recovered.unwrap();
        assert!(recovered.tracks.is_empty() && recovered.waypoints.is_empty());
        assert!(recovered.last_kit.is_none() && recovered.last_session_file.is_none());
        assert_eq!(std::fs::read(&portable).unwrap(), portable_bytes);
        assert_eq!(std::fs::read(&source).unwrap(), b"original source");
    }

    #[test]
    fn polygon_creation_validates_closure_and_is_one_history_transaction() {
        let mut state=history_fixture();let original=state.tracks.clone();
        state.selection.tracks.insert(1);
        let a=(82.987654321,55.123456789);let b=(83.01,55.12);let c=(83.02,55.15);
        assert!(!state.add_polygon_point((f64::NAN,55.0)));
        for p in [a,a,b,b] {assert!(state.add_polygon_point(p));}
        let flags=desktop_session::ViewFlags {grid:true,utm:false,labels:true,wiki:true,area_labels:true,dem:false,dark:false};
        let saved=desktop_session::snapshot(&state,default_camera(),flags,None,None).unwrap();
        assert_eq!(saved.tracks.len(),2);assert_eq!(saved.next_id,3);
        assert_eq!(state.finish_polygon(false),Err(DrawError::TooShort));
        assert_eq!(state.polygon_draft,vec![a,a,b,b]);assert!(state.undo_stack.is_empty());
        assert_eq!(state.selection.tracks,HashSet::from([1]));
        assert!(state.add_polygon_point(c));assert!(state.add_polygon_point(a));
        assert_eq!(state.finish_polygon(false),Ok(3));
        assert!(state.polygon_draft.is_empty());assert_eq!(state.next_id,4);
        assert_eq!(state.selection.tracks,HashSet::from([3]));
        for (old,new) in original.iter().zip(&state.tracks) {assert!(Arc::ptr_eq(old,new));}
        let t=state.tracks.last().unwrap();
        assert_eq!(t.name,"Многоугольник 3");assert_eq!(t.area.as_ref(),Some(&foxy_core::domain::AreaKind::Polygon));
        assert_eq!(t.props.line_color,[255,140,0]);assert_eq!(t.props.fill_type,foxy_core::domain::FillType::Diagonal1);
        assert_eq!(t.segments[0].points.iter().map(|p|(p.lon,p.lat)).collect::<Vec<_>>(),vec![a,b,c,a]);
        assert_eq!(t.cached_points,4);assert_eq!(state.undo_stack.len(),1);
        let snapshot=desktop_session::snapshot(&state,default_camera(),flags,None,None).unwrap();
        let temp=tempfile::tempdir().unwrap();let path=temp.path().join("polygon.foxy");
        foxy_core::session::write_session_to(&snapshot,&path).unwrap();
        let loaded=foxy_core::session::load_session_from(&path).unwrap();
        assert_eq!(loaded.tracks[2].area.as_ref(),Some(&foxy_core::domain::AreaKind::Polygon));
        assert_eq!(loaded.tracks[2].segments[0].points.iter().map(|p|(p.lon,p.lat)).collect::<Vec<_>>(),vec![a,b,c,a]);
        assert_eq!(state.history_step(false).unwrap().as_deref(),Some("area-polygon"));
        assert_eq!(state.tracks.len(),2);assert_eq!(state.next_id,4);
        assert_eq!(state.history_step(true).unwrap().as_deref(),Some("area-polygon"));
        assert_eq!(state.tracks[2].area.as_ref(),Some(&foxy_core::domain::AreaKind::Polygon));
    }

    #[test]
    fn polygon_cancel_exhaustion_and_other_draft_do_not_modify_session() {
        let mut state=history_fixture();
        let points=[(0.0,0.0),(0.01,0.0),(0.01,0.01)];
        let flags=desktop_session::ViewFlags {grid:true,utm:false,labels:true,wiki:true,area_labels:true,dem:false,dark:false};
        let mut metadata=desktop_session::snapshot(&state,default_camera(),flags,None,None).unwrap();
        metadata.sync_track_slots.insert(40,1);metadata.sync_waypoint_slots.insert(30,2);
        state.session_metadata=Some(metadata);
        state.circle_draft=desktop_areas::CircleDraft::new(points[0]);
        assert!(!state.add_polygon_point(points[0]));state.circle_draft=None;
        for p in points {assert!(state.add_polygon_point(p));}
        state.polygon_draft.clear();assert!(state.undo_stack.is_empty());assert_eq!(state.next_id,3);
        for p in points {assert!(state.add_polygon_point(p));}
        assert_eq!(state.finish_polygon(true),Ok(41));assert_eq!(state.tracks[2].name,"Polygon 41");
        assert_eq!(state.history_step(false).unwrap().as_deref(),Some("area-polygon"));
        state.next_id=u64::MAX;
        for p in points {assert!(state.add_polygon_point(p));}
        assert_eq!(state.finish_polygon(true),Err(DrawError::IdExhausted));
        assert_eq!(state.polygon_draft,points);
        assert_eq!(state.tracks.len(),2);assert_eq!(state.redo_stack.len(),1);assert!(state.undo_stack.is_empty());
    }

    fn polygon_edit_fixture()->PreviewState {
        let mut state=history_fixture();
        let a=(0.0,0.0);let b=(0.02,0.0);let c=(0.02,0.02);let d=(0.0,0.02);
        let mut t=foxy_core::domain::new_area_track(1,"Existing polygon".into(),foxy_core::domain::AreaKind::Polygon,vec![a,b,c,d,a]);
        t.source=FileSource::File{path:"original.plt".into(),read_only:false};
        t.props.line_color=[17,22,33];t.props.line_width=12.0;t.props.fill_type=foxy_core::domain::FillType::Solid;
        state.tracks[0]=Arc::new(t);state.selection.tracks.insert(1);state
    }

    #[test]
    fn polygon_edit_uses_shared_transaction_and_preserves_style_and_other_objects() {
        use desktop_context::{Command,Menu};
        let mut state=polygon_edit_fixture();let original=state.tracks.clone();
        assert_eq!(Menu::track(&original[0],None,false,true,false).allowed(Command::EditArea as i32),Some(Command::EditArea));
        assert_eq!(state.begin_area_edit(1,false),Some(false));assert!(state.circle_draft.is_none());
        let draft=state.polygon_edit_draft.as_mut().unwrap();draft.points[0]=(-0.01,-0.01);
        let ring=draft.prepared().unwrap();
        let flags=desktop_session::ViewFlags{grid:true,utm:false,labels:true,wiki:true,area_labels:true,dem:false,dark:false};
        let snapshot=desktop_session::snapshot(&state,default_camera(),flags,None,None).unwrap();
        assert_eq!(snapshot.tracks[0].segments[0].points[0].lon,0.0);
        assert_eq!(state.finish_area_edit(),Ok(true));assert!(state.polygon_edit_draft.is_none());
        assert_eq!(state.next_id,3);assert_eq!(state.tracks.len(),2);assert_eq!(state.undo_stack.len(),1);
        let t=&state.tracks[0];assert_eq!(t.id,1);assert_eq!(t.name,original[0].name);
        assert_eq!(t.props,original[0].props);assert_eq!(t.color,original[0].color);
        assert_eq!(t.source,original[0].source);assert_eq!(t.area,original[0].area);
        assert_eq!(t.segments[0].points.iter().map(|p|(p.lon,p.lat)).collect::<Vec<_>>(),ring);
        assert!(Arc::ptr_eq(&state.tracks[1],&original[1]));
        assert_eq!(state.history_step(false).unwrap().as_deref(),Some("area-edit"));
        assert_eq!(state.tracks[0].segments[0].points[0].lon,0.0);
        assert_eq!(state.history_step(true).unwrap().as_deref(),Some("area-edit"));
        assert_eq!(state.tracks[0].segments[0].points[0].lon,-0.01);
    }

    #[test]
    fn polygon_edit_rejects_invalid_stale_and_protected_drafts_without_history() {
        let mut state=polygon_edit_fixture();let original=state.tracks[0].clone();
        assert_eq!(state.begin_area_edit(1,false),Some(false));assert_eq!(state.finish_area_edit(),Ok(false));
        assert!(Arc::ptr_eq(&state.tracks[0],&original));
        assert_eq!(state.begin_area_edit(1,false),Some(false));state.polygon_edit_draft.as_mut().unwrap().points.truncate(2);
        assert_eq!(state.finish_area_edit(),Err(DrawError::TooShort));assert!(state.polygon_edit_draft.is_some());
        state.cancel_area_edit();assert!(Arc::ptr_eq(&state.tracks[0],&original));
        assert_eq!(state.begin_area_edit(1,false),Some(false));state.selection.tracks.insert(2);state.publish_selection();
        state.selection.tracks.remove(&2);state.publish_selection();assert_eq!(state.finish_area_edit(),Err(DrawError::Stale));
        state.cancel_area_edit();assert_eq!(state.begin_area_edit(1,false),Some(false));
        let flags=desktop_session::ViewFlags{grid:true,utm:false,labels:true,wiki:true,area_labels:true,dem:false,dark:false};
        let mut metadata=desktop_session::snapshot(&state,default_camera(),flags,None,None).unwrap();
        metadata.sync_track_slots.insert(1,1);state.session_metadata=Some(metadata);
        assert_eq!(state.finish_area_edit(),Err(DrawError::Stale));state.cancel_area_edit();
        assert_eq!(state.begin_area_edit(1,true),None);assert!(state.undo_stack.is_empty());
        assert!(Arc::ptr_eq(&state.tracks[0],&original));
    }

    fn circle_edit_fixture()->PreviewState {
        let mut state=history_fixture();
        let kind=foxy_core::domain::AreaKind::Circle{center_lon:82.0,center_lat:55.0,radius_m:1000.0};
        let mut circle=foxy_core::domain::new_area_track(1,"Existing area".into(),kind,foxy_core::map::hit::circle_ring(82.0,55.0,1000.0));
        circle.source=FileSource::File{path:"original.plt".into(),read_only:false};
        circle.props.line_color=[17,22,33];circle.props.line_width=12.0;
        circle.props.fill_type=foxy_core::domain::FillType::Solid;
        state.tracks[0]=Arc::new(circle);state.selection.tracks.insert(1);
        state
    }

    #[test]
    fn area_conversion_preserves_exact_geometry_metadata_style_and_identity() {
        for mut state in [circle_edit_fixture(), polygon_edit_fixture()] {
            // Imported Area points may carry receiver metadata. Conversion
            // must not regenerate them from the analytic AreaKind.
            let t=Arc::make_mut(&mut state.tracks[0]);
            let p=&mut t.segments[0].points[0];
            p.ele=Some(123.25);p.time=Some(1712345678.0);p.hdop=Some(0.8);p.speed_m_s=Some(4.5);
            let original=state.tracks.clone();
            let centers=state.track_centers.clone();
            let next=state.next_id;
            state.selection.tracks.insert(2);
            state.selection.points.insert((1,0,0));
            assert!(state.tracklist_target(1).is_none());
            assert!(state.convert_area_to_track(1));
            let t=&state.tracks[0];
            let mut expected=original[0].as_ref().clone();expected.area=None;
            assert_eq!(serde_json::to_value(t.as_ref()).unwrap(),serde_json::to_value(&expected).unwrap());
            assert_eq!(t.segments.identity(),original[0].segments.identity());
            assert_eq!(t.cached_points,original[0].cached_points);
            assert_eq!(t.cached_distance_m,original[0].cached_distance_m);
            assert!(Arc::ptr_eq(&state.tracks[1],&original[1]));
            assert_eq!(state.track_centers,centers);assert_eq!(state.next_id,next);
            assert_eq!(state.selection.tracks,HashSet::from([1,2]));
            assert!(!state.selection.points.contains(&(1,0,0)));
            assert!(state.tracklist_target(1).is_some());assert!(state.context_track_edit_allowed(1));
            assert!(!state.area_edit_allowed(1));
            assert!(!state.convert_area_to_track(1));assert_eq!(state.undo_stack.len(),1);
            assert_eq!(state.history_step(false).unwrap().as_deref(),Some("area-to-track"));
            assert_eq!(state.tracks[0].area,original[0].area);
            assert!(state.tracklist_target(1).is_none());
            assert_eq!(state.history_step(true).unwrap().as_deref(),Some("area-to-track"));
            assert!(state.tracks[0].area.is_none());assert_eq!(state.next_id,next);
            assert_eq!(serde_json::to_value(state.tracks[0].as_ref()).unwrap(),serde_json::to_value(&expected).unwrap());
        }
    }

    #[test]
    fn area_conversion_of_hidden_explicit_target_survives_session_roundtrip() {
        let mut state=polygon_edit_fixture();
        Arc::make_mut(&mut state.tracks[0]).visible=false;
        state.selection.tracks=HashSet::from([2]);
        assert!(state.convert_area_to_track(1));
        assert_eq!(state.selection.tracks,HashSet::from([2]));
        assert!(!state.tracks[0].visible);
        let flags=desktop_session::ViewFlags{grid:true,utm:false,labels:true,wiki:true,area_labels:true,dem:false,dark:false};
        let snapshot=desktop_session::snapshot(&state,default_camera(),flags,None,None).unwrap();
        let temp=tempfile::tempdir().unwrap();let path=temp.path().join("converted.foxy");
        foxy_core::session::write_session_to(&snapshot,&path).unwrap();
        let loaded=foxy_core::session::load_session_from(&path).unwrap();
        assert!(loaded.tracks[0].area.is_none());
        assert_eq!(serde_json::to_value(&loaded.tracks[0]).unwrap(),serde_json::to_value(state.tracks[0].as_ref()).unwrap());
        assert_eq!(loaded.next_id,state.next_id);
    }

    #[test]
    fn area_conversion_rejects_drafts_protected_and_non_area_targets() {
        let mut state=circle_edit_fixture();let original=state.tracks[0].clone();
        assert!(!state.convert_area_to_track(2));assert!(!state.convert_area_to_track(99));
        assert_eq!(state.begin_area_edit(1,false),Some(false));
        state.circle_draft.as_mut().unwrap().radius_m=2000.0;
        assert!(!state.convert_area_to_track(1));assert!(state.area_edit.is_some());
        assert_eq!(state.circle_draft.as_ref().unwrap().radius_m,2000.0);
        state.cancel_area_edit();
        state.polygon_draft.push((0.0,0.0));assert!(!state.convert_area_to_track(1));state.polygon_draft.clear();
        let flags=desktop_session::ViewFlags{grid:true,utm:false,labels:true,wiki:true,area_labels:true,dem:false,dark:false};
        let mut metadata=desktop_session::snapshot(&state,default_camera(),flags,None,None).unwrap();
        metadata.sync_track_slots.insert(1,1);state.session_metadata=Some(metadata);
        assert!(!state.convert_area_to_track(1));assert!(Arc::ptr_eq(&state.tracks[0],&original));
        state.session_metadata=None;
        Arc::make_mut(&mut state.tracks[0]).source=FileSource::Synced{path:"managed.plt".into()};
        let synced=state.tracks[0].clone();
        assert!(!state.convert_area_to_track(1));assert!(Arc::ptr_eq(&state.tracks[0],&synced));
        assert!(state.undo_stack.is_empty() && state.redo_stack.is_empty());assert_eq!(state.next_id,3);
    }

    #[test]
    fn area_conversion_map_context_revalidates_exact_source_and_consumes_menu_once() {
        use desktop_context::{Command,Menu};
        let mut state=polygon_edit_fixture();
        let action=Command::AreaToTrack as i32;
        let menu=Menu::track(&state.tracks[0],None,true,true,false).capture_area_conversion(&state.tracks[0]);
        assert_eq!(menu.allowed(action),Some(Command::AreaToTrack));
        state.map_context=Some(menu);
        Arc::make_mut(&mut state.tracks[0]).name="Replacement".into();
        assert!(state.take_map_context(action).is_none());
        let mut menu=Menu::track(&state.tracks[0],None,false,true,false).capture_area_conversion(&state.tracks[0]);
        menu.disable_area_conversion();state.map_context=Some(menu);
        assert!(state.take_map_context(action).is_none());
        state.map_context=Some(Menu::track(&state.tracks[0],None,false,true,false).capture_area_conversion(&state.tracks[0]));
        let flags=desktop_session::ViewFlags{grid:true,utm:false,labels:true,wiki:true,area_labels:true,dem:false,dark:false};
        let mut metadata=desktop_session::snapshot(&state,default_camera(),flags,None,None).unwrap();
        metadata.sync_track_slots.insert(1,1);state.session_metadata=Some(metadata);
        assert!(state.take_map_context(action).is_none());state.session_metadata=None;
        state.map_context=Some(Menu::track(&state.tracks[0],None,false,true,false).capture_area_conversion(&state.tracks[0]));
        assert!(state.take_map_context(action).is_some());assert!(state.take_map_context(action).is_none());
        assert!(state.undo_stack.is_empty());assert!(state.convert_area_to_track(1));
    }

    #[test]
    fn circle_edit_commits_once_without_allocating_id_and_preserves_properties() {
        let mut state=circle_edit_fixture();let original=state.tracks.clone();
        assert_eq!(state.begin_area_edit(1,false),Some(false));
        let draft=state.circle_draft.as_mut().unwrap();draft.center=(82.02,55.01);draft.radius_m=2200.0;
        let (kind,ring)=draft.prepared().unwrap();
        let flags=desktop_session::ViewFlags{grid:true,utm:false,labels:true,wiki:true,area_labels:true,dem:false,dark:false};
        let snapshot=desktop_session::snapshot(&state,default_camera(),flags,None,None).unwrap();
        assert_eq!(snapshot.tracks[0].area,original[0].area);assert_eq!(snapshot.next_id,3);
        assert_eq!(state.finish_area_edit(),Ok(true));assert!(state.area_edit.is_none());
        assert_eq!(state.next_id,3);assert_eq!(state.tracks.len(),2);assert_eq!(state.undo_stack.len(),1);
        let t=&state.tracks[0];assert_eq!(t.id,1);assert_eq!(t.name,original[0].name);
        assert_eq!(t.props,original[0].props);assert_eq!(t.color,original[0].color);
        assert_eq!(t.source,original[0].source);
        assert_eq!(t.area.as_ref(),Some(&kind));assert_eq!(t.cached_points,129);
        assert_eq!(t.segments[0].points.iter().map(|p|(p.lon,p.lat)).collect::<Vec<_>>(),ring);
        assert!(Arc::ptr_eq(&state.tracks[1],&original[1]));
        assert_eq!(state.history_step(false).unwrap().as_deref(),Some("area-edit"));
        assert_eq!(state.tracks[0].area,original[0].area);
        assert_eq!(state.history_step(true).unwrap().as_deref(),Some("area-edit"));
        assert_eq!(state.tracks[0].area.as_ref(),Some(&kind));
    }

    #[test]
    fn circle_edit_noop_and_cancel_leave_geometry_and_history_unchanged() {
        let mut state=circle_edit_fixture();let original=state.tracks[0].clone();
        assert_eq!(state.begin_area_edit(1,false),Some(false));
        assert_eq!(state.finish_area_edit(),Ok(false));assert!(Arc::ptr_eq(&state.tracks[0],&original));
        assert_eq!(state.begin_area_edit(1,false),Some(false));
        state.circle_draft.as_mut().unwrap().radius_m=2000.0;
        state.cancel_area_edit();assert!(state.circle_draft.is_none());
        assert!(Arc::ptr_eq(&state.tracks[0],&original));assert!(state.undo_stack.is_empty());assert_eq!(state.next_id,3);
    }

    #[test]
    fn circle_edit_requires_explicit_scope_and_rejects_stale_and_managed_sources() {
        use desktop_context::{Command,Menu};
        let mut state=circle_edit_fixture();
        assert_eq!(state.selected_area_edit_id(),Some(1));
        state.selection.tracks.insert(2);assert_eq!(state.selected_area_edit_id(),None);
        assert_eq!(state.begin_area_edit(1,false),None);
        assert_eq!(state.begin_area_edit(1,true),Some(false));
        assert_eq!(state.selection.tracks,HashSet::from([1]));
        state.selection.tracks.insert(2);state.publish_selection();assert_eq!(state.finish_area_edit(),Err(DrawError::Stale));
        state.selection.tracks.remove(&2);state.publish_selection();
        assert_eq!(state.finish_area_edit(),Err(DrawError::Stale));state.cancel_area_edit();
        assert_eq!(state.begin_area_edit(1,false),Some(false));Arc::make_mut(&mut state.tracks[0]).name="Changed".into();
        assert_eq!(state.finish_area_edit(),Err(DrawError::Stale));state.cancel_area_edit();
        let menu=Menu::track(&state.tracks[0],None,false,true,false);
        assert_eq!(menu.allowed(Command::EditArea as i32),Some(Command::EditArea));
        state.map_context=Some(menu);
        let flags=desktop_session::ViewFlags{grid:true,utm:false,labels:true,wiki:true,area_labels:true,dem:false,dark:false};
        let mut metadata=desktop_session::snapshot(&state,default_camera(),flags,None,None).unwrap();
        metadata.sync_track_slots.insert(1,1);state.session_metadata=Some(metadata);
        assert!(state.take_map_context(Command::EditArea as i32).is_none());assert_eq!(state.begin_area_edit(1,true),None);
        state.session_metadata=None;
        Arc::make_mut(&mut state.tracks[0]).source=FileSource::Synced{path:"synced.plt".into()};
        assert_eq!(state.begin_area_edit(1,true),None);assert!(state.undo_stack.is_empty());
    }

    #[test]
    fn circle_creation_keeps_draft_out_of_snapshot_and_commits_one_history_entry() {
        let mut state=history_fixture();
        let original=state.tracks.clone();
        state.selection.tracks.insert(1);
        let mut draft=desktop_areas::CircleDraft::new((82.987654321,55.123456789)).unwrap();
        draft.pointer_moved((82.998765432,55.124567891));
        state.circle_draft=Some(draft);
        let flags=desktop_session::ViewFlags {grid:true,utm:false,labels:true,wiki:true,area_labels:true,dem:false,dark:false};
        let saved=desktop_session::snapshot(&state,default_camera(),flags,None,None).unwrap();
        assert_eq!(saved.tracks.len(),2);assert_eq!(saved.next_id,3);
        assert_eq!(state.finish_circle(true),Err(DrawError::Invalid));
        assert!(state.circle_draft.is_some());assert!(state.undo_stack.is_empty());
        assert_eq!(state.selection.tracks,HashSet::from([1]));
        assert!(draft.lock((82.998765432,55.124567891)));state.circle_draft=Some(draft);
        let (kind,ring)=draft.prepared().unwrap();
        assert_eq!(state.finish_circle(true),Ok(3));
        assert!(state.circle_draft.is_none());assert_eq!(state.next_id,4);
        assert_eq!(state.selection.tracks,HashSet::from([3]));
        for (old,new) in original.iter().zip(&state.tracks) {assert!(Arc::ptr_eq(old,new));}
        let t=state.tracks.last().unwrap();
        assert_eq!(t.name,"Circle 3");assert_eq!(t.area.as_ref(),Some(&kind));
        assert_eq!(t.segments[0].points.iter().map(|p|(p.lon,p.lat)).collect::<Vec<_>>(),ring);
        assert_eq!(t.cached_points,129);assert_eq!(state.undo_stack.len(),1);
        let snapshot=desktop_session::snapshot(&state,default_camera(),flags,None,None).unwrap();
        let temp=tempfile::tempdir().unwrap();let path=temp.path().join("circle.foxy");
        foxy_core::session::write_session_to(&snapshot,&path).unwrap();
        let loaded=foxy_core::session::load_session_from(&path).unwrap();
        assert_eq!(loaded.tracks[2].area.as_ref(),Some(&kind));
        assert_eq!(loaded.tracks[2].segments[0].points.len(),129);
        assert_eq!(state.history_step(false).unwrap().as_deref(),Some("area-circle"));
        assert_eq!(state.tracks.len(),2);assert_eq!(state.next_id,4);
        assert_eq!(state.history_step(true).unwrap().as_deref(),Some("area-circle"));
        assert_eq!(state.tracks[2].area.as_ref(),Some(&kind));
    }

    #[test]
    fn circle_cancel_and_id_exhaustion_leave_history_and_sources_unchanged() {
        let mut state=history_fixture();
        let flags=desktop_session::ViewFlags {grid:true,utm:false,labels:true,wiki:true,area_labels:true,dem:false,dark:false};
        let mut metadata=desktop_session::snapshot(&state,default_camera(),flags,None,None).unwrap();
        metadata.sync_track_slots.insert(40,1);metadata.sync_waypoint_slots.insert(30,2);
        state.session_metadata=Some(metadata);
        let mut draft=desktop_areas::CircleDraft::new((0.0,0.0)).unwrap();
        assert!(draft.lock((0.01,0.0)));state.circle_draft=Some(draft);
        state.circle_draft.take();assert!(state.undo_stack.is_empty());assert_eq!(state.next_id,3);
        state.circle_draft=Some(draft);assert_eq!(state.finish_circle(false),Ok(41));
        assert_eq!(state.tracks[2].name,"Окружность 41");
        assert_eq!(state.history_step(false).unwrap().as_deref(),Some("area-circle"));
        state.next_id=u64::MAX;state.circle_draft=Some(draft);
        assert_eq!(state.finish_circle(false),Err(DrawError::IdExhausted));
        assert_eq!(state.tracks.len(),2);assert_eq!(state.redo_stack.len(),1);
        assert!(state.undo_stack.is_empty());
    }

    #[test]
    fn backspace_removes_only_uncommitted_clicks_and_allows_restart() {
        let mut state = history_fixture();
        let original = state.tracks[0].clone();
        state.selection.tracks.insert(1);
        let (a, b, c) = ((82.0, 55.0), (82.1, 55.0), (82.1, 55.1));
        state.add_drawing_point(a, true).unwrap();
        state.add_drawing_point(b, false).unwrap();
        assert!(state.undo_draft_point(4));
        let draft = state.drawing.as_ref().unwrap();
        assert_eq!(draft.points, vec![a]);
        assert!(Arc::ptr_eq(draft.target.as_ref().unwrap(), &original));
        assert!(state.undo_draft_point(4));
        assert!(state.drawing.is_none());
        assert!(!state.undo_draft_point(4));
        assert!(Arc::ptr_eq(&state.tracks[0], &original));
        assert!(state.undo_stack.is_empty());
        assert_eq!(state.next_id, 3);

        for p in [a, b, c] { state.add_drawing_point(p, false).unwrap(); }
        assert!(state.undo_draft_point(4));
        assert!(state.undo_draft_point(4));
        state.add_drawing_point(c, false).unwrap();
        assert_eq!(state.finish_drawing(true, DEFAULT_TOLERANCE_M), Ok((3, false, 2)));
        let points = &state.tracks[2].segments[0].points;
        assert_eq!((points[1].lon, points[1].lat), c);
        assert_eq!(state.undo_stack.len(), 1);
        state.start_freehand(a, false).unwrap();
        assert!(!state.undo_draft_point(5));
        assert!(!state.undo_draft_point(4));
        assert_eq!(state.drawing.as_ref().unwrap().points, vec![a]);
    }

    #[test]
    fn polygon_backspace_revalidates_remaining_vertices_before_commit() {
        let mut state = history_fixture();
        let (a, b, c) = ((82.0, 55.0), (82.1, 55.0), (82.1, 55.1));
        for p in [a, b, c] { assert!(state.add_polygon_point(p)); }
        assert!(state.undo_draft_point(7));
        assert_eq!(state.polygon_draft, vec![a, b]);
        assert_eq!(state.finish_polygon(true), Err(DrawError::TooShort));
        assert!(state.undo_draft_point(7));
        assert_eq!(state.polygon_draft, vec![a]);
        assert!(state.undo_draft_point(7));
        assert!(!state.undo_draft_point(7));
        assert!(state.polygon_draft.is_empty());
        assert!(state.undo_stack.is_empty());
        assert_eq!(state.next_id, 3);
        for p in [a, b, b] { assert!(state.add_polygon_point(p)); }
        assert!(state.undo_draft_point(7));
        assert!(state.add_polygon_point(c));
        assert_eq!(state.finish_polygon(true), Ok(3));
        assert!(!state.undo_draft_point(7));
        assert_eq!(state.undo_stack.len(), 1);
    }

    #[test]
    fn drawing_new_track_is_transient_and_commits_one_history_entry() {
        let mut state=history_fixture();
        state.selection.tracks.insert(1);
        let a=(82.987654321,55.123456789); let b=(82.998765432,55.124567891);
        state.add_drawing_point(a,false).unwrap();
        assert!(state.selection.tracks.is_empty());
        assert_eq!(state.tracks.len(),2); assert_eq!(state.next_id,3);
        assert!(state.undo_stack.is_empty());
        // A one-point draft cannot consume an ID or create history.
        assert_eq!(state.finish_drawing(true, DEFAULT_TOLERANCE_M),Err(DrawError::TooShort));
        state.add_drawing_point(a,false).unwrap(); state.add_drawing_point(b,false).unwrap();
        assert_eq!(state.history_snapshot("draft").tracks.len(),2);
        let flags=desktop_session::ViewFlags {grid:true,utm:false,labels:true,wiki:true, area_labels: true,dem:false,dark:false};
        let saved=desktop_session::snapshot(&state,default_camera(),flags,None,None).unwrap();
        assert_eq!(saved.tracks.len(),2); assert_eq!(saved.next_id,3);
        let color=state.drawing.as_ref().unwrap().color;
        assert!(!foxy_core::track_style::exclusive_track_color(color));
        assert_eq!(state.finish_drawing(true, DEFAULT_TOLERANCE_M),Ok((3,false,2)));
        let t=state.tracks.last().unwrap();
        assert_eq!(t.name,"New track #3"); assert_eq!(t.props.description,t.name);
        assert_eq!(t.props.line_color,color); assert_eq!(t.color,color);
        assert!(t.visible && t.area.is_none() && !t.needs_simplification);
        assert!(matches!(&t.source,FileSource::New));
        assert_eq!(t.cached_points,2); assert!(t.cached_distance_m>0.0);
        assert_eq!((t.segments[0].points[0].lon,t.segments[0].points[0].lat),a);
        assert_eq!((t.segments[0].points[1].lon,t.segments[0].points[1].lat),b);
        assert_eq!(state.selection.tracks,HashSet::from([3]));
        assert_eq!(state.undo_stack.len(),1);
        assert_eq!(state.history_step(false).unwrap().as_deref(),Some("track-draw"));
        assert_eq!(state.tracks.len(),2);
        assert_eq!(state.history_step(true).unwrap().as_deref(),Some("track-draw"));
        assert_eq!(state.tracks.len(),3); assert_eq!(state.tracks[2].id,3);
        state.add_drawing_point(a,false).unwrap(); state.drawing.take();
        assert_eq!(state.tracks.len(),3); assert_eq!(state.next_id,4);
        assert_eq!(state.undo_stack.len(),1);
    }

    #[test]
    fn drawing_append_preserves_source_segments_and_clears_legacy_time_height_only() {
        use foxy_core::domain::{TrackPoint,TrackSegment,recompute_track_stats};
        let mut state=history_fixture();
        let fix=TrackPoint {lon:82.0,lat:55.0,ele:Some(123.0),time:Some(456.0),hdop:Some(0.9),speed_m_s:Some(2.0)};
        let track=Arc::make_mut(&mut state.tracks[0]);
        track.segments=vec![TrackSegment {points:vec![fix.clone()]},TrackSegment {points:vec![fix]}].into();
        recompute_track_stats(track);
        let original=state.tracks[0].clone();
        state.selection.tracks.insert(1);
        state.selection.points.insert((1,0,0)); state.selection.points.insert((2,0,0));
        let a=(82.1,55.1); let b=(82.2,55.2);
        state.add_drawing_point(a,true).unwrap(); state.add_drawing_point(b,false).unwrap();
        assert_eq!(state.drawing.as_ref().unwrap().color,original.props.line_color);
        assert!(Arc::ptr_eq(&state.tracks[0],&original));
        assert_eq!(state.finish_drawing(true, DEFAULT_TOLERANCE_M),Ok((1,true,2)));
        let track=&state.tracks[0];
        assert_eq!(track.id,original.id); assert_eq!(track.name,original.name);
        assert_eq!(track.props,original.props); assert_eq!(track.source,original.source);
        assert_eq!(track.segments.len(),2); assert_eq!(track.segments[0].points.len(),1);
        assert_eq!(track.segments[1].points.len(),3);
        for p in [&track.segments[0].points[0],&track.segments[1].points[0]] {
            assert_eq!(p.ele,None); assert_eq!(p.time,None);
            assert_eq!(p.hdop,Some(0.9)); assert_eq!(p.speed_m_s,Some(2.0));
        }
        assert_eq!(track.segments[1].points[1].time,None);
        assert_eq!(original.segments[0].points[0].ele,Some(123.0));
        assert_eq!(track.cached_points,4); assert_eq!(state.next_id,3);
        assert!(state.selection.points.contains(&(2,0,0)));
        assert!(!state.selection.points.contains(&(1,0,0)));
        assert_eq!(state.undo_stack.len(),1);
        state.history_step(false).unwrap();
        assert_eq!(state.tracks[0].segments[0].points[0].time,Some(456.0));
        assert_eq!(state.tracks[0].cached_points,2);
    }

    #[test]
    fn drawing_rejects_protected_stale_and_exhausted_targets_without_history() {
        let mut state=history_fixture();
        state.selection.tracks.insert(1);
        let a=(82.1,55.1); let b=(82.2,55.2);
        Arc::make_mut(&mut state.tracks[0]).source=FileSource::Synced {path:"remote.plt".into()};
        assert_eq!(state.add_drawing_point(a,true),Err(DrawError::Protected));
        assert!(state.drawing.is_none());
        Arc::make_mut(&mut state.tracks[0]).source=FileSource::New;
        Arc::make_mut(&mut state.tracks[0]).area=Some(foxy_core::domain::AreaKind::Polygon);
        assert_eq!(state.add_drawing_point(a,true),Err(DrawError::Protected));
        Arc::make_mut(&mut state.tracks[0]).area=None;
        let flags=desktop_session::ViewFlags {grid:true,utm:false,labels:true,wiki:true, area_labels: true,dem:false,dark:false};
        let mut metadata=desktop_session::snapshot(&state,default_camera(),flags,None,None).unwrap();
        metadata.sync_track_slots.insert(1,0);
        state.session_metadata=Some(metadata);
        assert_eq!(state.add_drawing_point(a,true),Err(DrawError::Protected));
        state.session_metadata=None;
        state.add_drawing_point(a,true).unwrap(); state.add_drawing_point(b,true).unwrap();
        Arc::make_mut(&mut state.tracks[0]).name="Changed".into();
        assert_eq!(state.finish_drawing(true, DEFAULT_TOLERANCE_M),Err(DrawError::Stale));
        assert_eq!(state.add_drawing_point((f64::NAN,0.0),false),Err(DrawError::Invalid));
        state.next_id=u64::MAX;
        state.add_drawing_point(a,false).unwrap(); state.add_drawing_point(b,false).unwrap();
        assert_eq!(state.finish_drawing(true, DEFAULT_TOLERANCE_M),Err(DrawError::IdExhausted));
        assert_eq!(state.tracks.len(),2); assert!(state.undo_stack.is_empty());
    }

    #[test]
    fn configurable_tolerance_is_used_by_both_freehand_and_explicit_filter() {
        let raw = [(0.0,0.0), (0.00005,0.000027), (0.0001,0.0)];
        for (tolerance, expected) in [(0.1,3), (10.0,2)] {
            let mut state = history_fixture();
            // Same source fixes, no dependency on GUI event sampling.
            let mut draft = desktop_drawing::Draft::start_freehand(raw[0]);
            draft.points.extend_from_slice(&raw[1..]);
            state.drawing = Some(draft);
            let (_,_,retained) = state.finish_drawing(true,tolerance).unwrap();
            assert_eq!(retained,expected);
            let freehand: Vec<_> = state.tracks[2].segments[0].points.iter().map(|p| (p.lon,p.lat)).collect();
            let mut state = history_fixture();
            let track = Arc::make_mut(&mut state.tracks[0]);
            track.segments = vec![foxy_core::domain::TrackSegment {points: raw.iter().map(|&(lon,lat)|
                foxy_core::domain::TrackPoint {lon,lat,ele:None,time:None,hdop:None,speed_m_s:None}).collect()}].into();
            foxy_core::domain::recompute_track_stats(track);
            state.selection.tracks.insert(1);
            assert_eq!(state.apply_simplification(tolerance),Ok((1,3,expected)));
            let filtered: Vec<_> = state.tracks[0].segments[0].points.iter().map(|p| (p.lon,p.lat)).collect();
            assert_eq!(filtered,freehand);
            assert_eq!(filtered.first(),Some(&raw[0]));
            assert_eq!(filtered.last(),Some(&raw[2]));
        }
    }

    #[test]
    fn freehand_samples_logical_pixels_and_short_click_keeps_selection() {
        let c=Camera::from_lat_lon(0.0,0.0,0.0).unwrap();
        for dpi in [1.0,1.25,2.0] {
            let v=Viewport::new(200.0,200.0,dpi).unwrap();
            let mut state=history_fixture();
            state.selection.tracks.insert(1);
            state.start_freehand((0.0,0.0),false).unwrap();
            assert_eq!(state.sample_freehand(v,c,(101.0,100.0),false),Ok(false));
            assert_eq!(state.sample_freehand(v,c,(102.99,100.0),false),Ok(false));
            assert_eq!(state.selection.tracks,HashSet::from([1]));
            assert_eq!(state.finish_drawing(true, DEFAULT_TOLERANCE_M),Err(DrawError::TooShort));
            assert_eq!(state.next_id,3); assert!(state.undo_stack.is_empty());
            state.start_freehand((0.0,0.0),false).unwrap();
            assert_eq!(state.sample_freehand(v,c,(103.0,100.0),false),Ok(true));
            assert!(state.selection.tracks.is_empty());
            assert_eq!(state.sample_freehand(v,c,(105.0,100.0),false),Ok(false));
            assert_eq!(state.drawing.as_ref().unwrap().points.len(),2);
            state.drawing.take();
            assert_eq!(state.tracks.len(),2); assert_eq!(state.next_id,3);
            assert!(state.undo_stack.is_empty());
        }
    }

    #[test]
    fn freehand_simplifies_only_on_finish_and_commits_original_endpoints() {
        let v=Viewport::new(800.0,600.0,1.25).unwrap();
        let c=Camera::from_lat_lon(0.0,0.0,18.0).unwrap();
        let mut state=history_fixture();
        state.start_freehand((0.0,0.0),false).unwrap();
        for x in [404.0,408.0,412.0] {
            assert_eq!(state.sample_freehand(v,c,(x,300.0),false),Ok(true));
        }
        let raw=state.drawing.as_ref().unwrap().points.clone();
        assert_eq!(raw.len(),4); assert_eq!(state.next_id,3);
        assert_eq!(state.history_snapshot("draft").tracks.len(),2);
        let flags=desktop_session::ViewFlags {grid:true,utm:false,labels:true,wiki:true, area_labels: true,dem:false,dark:false};
        assert_eq!(desktop_session::snapshot(&state,c,flags,None,None).unwrap().tracks.len(),2);
        assert_eq!(state.finish_drawing(true, DEFAULT_TOLERANCE_M),Ok((3,false,2)));
        let track=&state.tracks[2];
        assert_eq!(track.cached_points,2); assert_eq!(track.segments.len(),1);
        let fixes=&track.segments[0].points;
        assert_eq!((fixes[0].lon,fixes[0].lat),raw[0]);
        assert_eq!((fixes[1].lon,fixes[1].lat),raw[3]);
        assert!(fixes.iter().all(|p|p.ele.is_none() && p.time.is_none() && p.hdop.is_none() && p.speed_m_s.is_none()));
        assert!(!track.needs_simplification);
        assert_eq!(state.undo_stack.len(),1);
        assert_eq!(state.history_step(false).unwrap().as_deref(),Some("track-freehand"));
        assert_eq!(state.tracks.len(),2);
        assert_eq!(state.history_step(true).unwrap().as_deref(),Some("track-freehand"));
        assert_eq!(state.tracks[2].cached_points,2);
    }

    #[test]
    fn freehand_shift_is_resolved_on_first_sample_and_append_is_one_transaction() {
        use foxy_core::domain::{TrackPoint,TrackSegment,recompute_track_stats};
        let v=Viewport::new(800.0,600.0,1.0).unwrap();
        let c=Camera::from_lat_lon(0.0,0.0,16.0).unwrap();
        let mut state=history_fixture();
        let fix=TrackPoint {lon:-0.01,lat:0.0,ele:Some(12.0),time:Some(123.0),hdop:Some(0.8),speed_m_s:Some(2.0)};
        let track=Arc::make_mut(&mut state.tracks[0]);
        track.segments=vec![TrackSegment {points:vec![fix.clone()]},TrackSegment {points:vec![fix]}].into();
        track.props.line_color=[30,120,190]; recompute_track_stats(track);
        let original=state.tracks[0].clone();
        state.selection.tracks.insert(1);
        state.start_freehand((0.0,0.0),false).unwrap();
        assert!(state.drawing.as_ref().unwrap().target.is_none());
        assert_eq!(state.sample_freehand(v,c,(402.0,300.0),false),Ok(false));
        assert_eq!(state.sample_freehand(v,c,(405.0,300.0),true),Ok(true));
        assert!(Arc::ptr_eq(state.drawing.as_ref().unwrap().target.as_ref().unwrap(),&original));
        assert_eq!(state.drawing.as_ref().unwrap().color,original.props.line_color);
        assert_eq!(state.sample_freehand(v,c,(410.0,300.0),false),Ok(true));
        assert!(Arc::ptr_eq(&state.tracks[0],&original));
        assert_eq!(state.finish_drawing(true, DEFAULT_TOLERANCE_M),Ok((1,true,2)));
        let track=&state.tracks[0];
        assert_eq!(track.id,original.id); assert_eq!(track.props,original.props);
        assert_eq!(track.source,original.source);
        assert_eq!(track.segments[0].points.len(),1); assert_eq!(track.segments[1].points.len(),3);
        assert_eq!(track.segments[0].points[0].ele,None); assert_eq!(track.segments[0].points[0].time,None);
        assert_eq!(track.segments[0].points[0].hdop,Some(0.8));
        assert_eq!(track.segments[0].points[0].speed_m_s,Some(2.0));
        assert_eq!(state.undo_stack.len(),1); assert_eq!(state.next_id,3);
        state.history_step(false).unwrap(); assert_eq!(state.tracks[0].segments[0].points[0].ele,Some(12.0));
        assert_eq!(state.tracks[0].segments[0].points[0].time,Some(123.0));
        // Shift released before the first actual move creates a new track.
        state.selection.tracks.insert(1);
        state.start_freehand((0.0,0.0),true).unwrap();
        assert_eq!(state.sample_freehand(v,c,(405.0,300.0),false),Ok(true));
        assert!(state.drawing.as_ref().unwrap().target.is_none());
        assert!(state.selection.tracks.is_empty());
        state.drawing.take();
        // Iced keeps selection on a Shift stroke with multiple tracks.
        state.selection.tracks.extend([1,2]);
        state.start_freehand((0.0,0.0),true).unwrap();
        assert_eq!(state.sample_freehand(v,c,(405.0,300.0),true),Ok(true));
        assert_eq!(state.selection.tracks,HashSet::from([1,2]));
        assert!(state.drawing.as_ref().unwrap().target.is_none());
    }

    #[test]
    fn freehand_protected_area_and_stale_target_never_commit() {
        let v=Viewport::new(800.0,600.0,1.0).unwrap();
        let c=Camera::from_lat_lon(0.0,0.0,16.0).unwrap();
        let mut state=history_fixture();
        state.selection.tracks.insert(1);
        Arc::make_mut(&mut state.tracks[0]).area=Some(foxy_core::domain::AreaKind::Polygon);
        assert_eq!(state.start_freehand((0.0,0.0),true),Err(DrawError::Protected));
        Arc::make_mut(&mut state.tracks[0]).area=None;
        Arc::make_mut(&mut state.tracks[0]).source=FileSource::Synced {path:"remote.plt".into()};
        state.start_freehand((0.0,0.0),false).unwrap();
        assert_eq!(state.sample_freehand(v,c,(405.0,300.0),true),Err(DrawError::Protected));
        assert!(state.drawing.is_none());
        Arc::make_mut(&mut state.tracks[0]).source=FileSource::New;
        let flags=desktop_session::ViewFlags {grid:true,utm:false,labels:true,wiki:true, area_labels: true,dem:false,dark:false};
        let mut metadata=desktop_session::snapshot(&state,c,flags,None,None).unwrap();
        metadata.sync_track_slots.insert(1,0);
        state.session_metadata=Some(metadata);
        state.start_freehand((0.0,0.0),true).unwrap();
        assert_eq!(state.sample_freehand(v,c,(405.0,300.0),true),Err(DrawError::Protected));
        state.session_metadata=None;
        state.start_freehand((0.0,0.0),true).unwrap();
        assert_eq!(state.sample_freehand(v,c,(405.0,300.0),true),Ok(true));
        Arc::make_mut(&mut state.tracks[0]).name="Changed".into();
        assert_eq!(state.finish_drawing(true, DEFAULT_TOLERANCE_M),Err(DrawError::Stale));
        assert!(state.drawing.is_none()); assert!(state.undo_stack.is_empty());
        assert_eq!(state.tracks.len(),2); assert_eq!(state.next_id,3);
    }

    #[test]
    fn new_waypoint_draft_is_not_a_session_object_and_commits_one_undo() {
        use desktop_waypoint_properties::WaypointEdit;
        let mut state = history_fixture();
        let lat = 55.123456789;
        let lon = 82.987654321;
        state.selection.tracks.insert(1);
        let camera = Camera::from_lat_lon(lat,lon,13.0).unwrap();
        let flags = desktop_session::ViewFlags { grid:true,utm:false,labels:true,wiki:true, area_labels: true,dem:false,dark:false };
        let original = state.new_waypoint(lat,lon,|id| format!("Point {id}")).unwrap();
        assert_eq!(original.id,3);
        assert_eq!(state.next_id,3);
        let mut draft = WaypointEdit::new_draft(original,0.0);
        assert!(draft.edit(0,"new point"));
        assert!(draft.edit(4,"123.45"));
        state.waypoint_edit = Some(draft);
        let saved = desktop_session::snapshot(&state,camera,flags,None,None).unwrap();
        assert!(saved.waypoints.is_empty());
        assert_eq!(saved.next_id,3);
        assert!(state.undo_stack.is_empty());
        let waypoint = state.waypoint_edit.take().unwrap().into_new().unwrap();
        assert!(state.insert_new_waypoint(waypoint.clone(),false));
        assert_eq!(state.next_id,4);
        assert_eq!(state.waypoints[0].as_ref(),waypoint.as_ref());
        assert_eq!((waypoint.lat,waypoint.lon),(lat,lon));
        assert_eq!(waypoint.ele,Some(123.45));
        assert_eq!(waypoint.source,FileSource::New);
        assert_eq!(state.waypoint_centers,vec![center_of([(lat,lon)])]);
        assert_eq!(state.selection.tracks,HashSet::from([1]));
        assert_eq!(state.undo_stack.len(),1);
        assert_eq!(state.history_step(false).unwrap().as_deref(),Some("waypoint-create"));
        assert!(state.waypoints.is_empty() && state.waypoint_centers.is_empty());
        assert_eq!(state.next_id,4); // committed IDs are not reused after Undo
        assert_eq!(state.history_step(true).unwrap().as_deref(),Some("waypoint-create"));
        assert_eq!(state.waypoints[0].as_ref(),waypoint.as_ref());
    }

    #[test]
    fn canceled_invalid_and_stale_waypoint_drafts_do_not_consume_history_or_ids() {
        use desktop_waypoint_properties::WaypointEdit;
        let mut state = history_fixture();
        let original = state.new_waypoint(55.0,82.0,|_| "draft".into()).unwrap();
        let mut edit = WaypointEdit::new_draft(original.clone(),0.0);
        assert!(!edit.edit_coordinates("91 82",None));
        assert!(edit.into_new().is_none());
        drop(WaypointEdit::new_draft(original.clone(),0.0)); // Cancel
        assert!(state.waypoints.is_empty());
        assert_eq!(state.next_id,3);
        assert!(state.undo_stack.is_empty());
        assert!(state.new_waypoint(f64::NAN,0.0,|_| "invalid".into()).is_none());
        assert!(state.insert_new_waypoint(original.clone(),false));
        assert_eq!(state.history_step(false).unwrap().as_deref(),Some("waypoint-create"));
        assert!(!state.insert_new_waypoint(original,false));
        assert_eq!(state.redo_stack.len(),1);
        assert!(state.waypoints.is_empty());
        assert_eq!(state.next_id,4);
        state.next_id = u64::MAX;
        assert!(state.new_waypoint(55.0,82.0,|_| "exhausted".into()).is_none());
    }

    #[test]
    fn waypoint_measurement_direction_and_units_are_deterministic() {
        let mut state = history_fixture();
        state.waypoints = vec![Arc::new(new_user_waypoint(3, "West".into(), 0.0, 0.0)),
            Arc::new(new_user_waypoint(4, "East".into(), 0.01, 0.0))];
        state.selection.waypoints = HashSet::from([3,4]);
        let m = state.measure_waypoints(Some(10.0)).unwrap();
        assert_eq!((m.from.id,m.to.id),(3,4));
        assert!((m.distance_m - 1111.949266).abs() < 0.001);
        assert_eq!(m.distance_text(true),"1.11 km");
        assert_eq!(m.distance_text(false),"1.11 км");
        assert!((m.magnetic_bearing.unwrap() - 80.0).abs() < 1e-8);
        state.waypoint_measure_destination = Some(3);
        let reversed = state.measure_waypoints(Some(10.0)).unwrap();
        assert_eq!((reversed.from.id,reversed.to.id),(4,3));
        assert!((reversed.magnetic_bearing.unwrap() - 260.0).abs() < 1e-8);
        assert_eq!(WaypointMeasurement::endpoint_text(reversed.to),"West (0.000000, 0.000000)");
        state.waypoint_measure_destination = None;
        state.waypoints[1] = Arc::new(new_user_waypoint(4, "East".into(), 0.0001, 0.0));
        let short = state.measure_waypoints(None).unwrap();
        assert_eq!(short.distance_text(false),"11 м");
        assert!(short.magnetic_bearing.is_none());
    }

    #[test]
    fn waypoint_measurement_tracks_map_and_sidebar_click_order_without_changing_range_anchor() {
        let (mut state,v,c) = map_selection_fixture();
        state.waypoints.push(Arc::new(new_user_waypoint(9,"Second".into(),0.03,0.0)));
        let (x,y) = c.projection(v).world_to_screen(foxy_core::map::xyz::project_world(0.0,0.03).unwrap());
        assert_eq!(state.select_map_at(v,c,x,y,false,false),Some((false,9,true)));
        assert_eq!(state.select_map_at(v,c,400.0,300.0,true,false),Some((false,8,true)));
        let m = state.measure_waypoints(Some(0.0)).unwrap();
        assert_eq!((m.from.id,m.to.id),(9,8));
        assert_eq!(state.last_waypoint_clicked,None);
        assert!(state.select_object(false,8,false,false));
        assert!(state.select_object(false,9,true,false));
        let m = state.measure_waypoints(Some(0.0)).unwrap();
        assert_eq!((m.from.id,m.to.id),(8,9));
        assert_eq!(state.last_waypoint_clicked,Some(9));
        assert!(state.select_all_or_clear(true,false));
        assert_eq!(state.waypoint_measure_destination,None);
        let m = state.measure_waypoints(Some(0.0)).unwrap();
        assert_eq!((m.from.id,m.to.id),(8,9));
    }

    #[test]
    fn waypoint_measurement_is_read_only_and_rejects_missing_or_invalid_points() {
        let mut state = history_fixture();
        let a = Arc::new(new_user_waypoint(3, "A".into(), 82.0, 55.0));
        let b = Arc::new(new_user_waypoint(4, "B".into(), 82.0, 55.0));
        state.waypoints = vec![a.clone(), b.clone()];
        state.waypoint_centers = vec![None;2];
        state.next_id = 5;
        state.selection.waypoints = HashSet::from([3,4]);
        let selected = state.selection.waypoints.clone();
        let before = (state.next_id, state.undo_stack.len(), state.redo_stack.len());
        let m = state.measure_waypoints(Some(10.0)).unwrap();
        assert_eq!(m.distance_m,0.0);
        assert!(m.magnetic_bearing.is_none());
        assert!(state.measure_waypoints(None).unwrap().magnetic_bearing.is_none());
        assert_eq!(state.selection.waypoints,selected);
        assert_eq!((state.next_id,state.undo_stack.len(),state.redo_stack.len()),before);
        assert!(Arc::ptr_eq(&state.waypoints[0],&a) && Arc::ptr_eq(&state.waypoints[1],&b));
        state.selection.waypoints.remove(&4);
        assert!(state.measure_waypoints(Some(0.0)).is_none());
        state.selection.waypoints.insert(99);
        assert!(state.measure_waypoints(Some(0.0)).is_none());
        state.selection.waypoints = HashSet::from([3,4]);
        state.waypoints[1] = Arc::new(new_user_waypoint(4, "B".into(), 82.0, f64::NAN));
        assert!(state.measure_waypoints(Some(0.0)).is_none());
    }

    #[test]
    fn projected_waypoint_is_local_transactional_and_preserves_selection() {
        let mut state = history_fixture();
        let original = state.new_waypoint(55.123456789,82.987654321,|_| "Origin".into()).unwrap();
        assert!(state.insert_new_waypoint(original.clone(),true));
        let projection = WaypointProjection { source:original.clone(), declination:7.0 };
        let before = state.undo_stack.len();
        let id = state.next_id;
        for invalid in ["", "abc", "NaN", "inf", "-0,1", "-360", "360", "360,01", "720"] {
            assert!(projection.create(&state,invalid,"100").is_none());
        }
        for invalid in ["", "abc", "NaN", "inf", "-1"] {
            assert!(projection.create(&state,"0",invalid).is_none());
        }
        for valid in ["0", "359", "359,99"] {
            assert!(projection.create(&state,valid,"100").is_some());
        }
        assert_eq!(state.next_id,id);
        assert_eq!(state.undo_stack.len(),before);
        let point = projection.create(&state,"12,5","100,5").unwrap();
        assert_eq!(point.as_ref(), &project_waypoint(&original,id,12.5,100.5,7.0).unwrap());
        assert!(state.insert_waypoint_with_history(point.clone(),false,"waypoint-project"));
        assert_eq!(state.selection.waypoints,HashSet::from([original.id]));
        assert!(Arc::ptr_eq(&state.waypoints[0],&original));
        assert_eq!(state.undo_stack.len(),before+1);
        assert_eq!(state.history_step(false).unwrap().as_deref(),Some("waypoint-project"));
        assert_eq!(state.waypoints.len(),1);
        assert_eq!(state.history_step(true).unwrap().as_deref(),Some("waypoint-project"));
        assert_eq!(state.waypoints[1].as_ref(),point.as_ref());
        state.waypoints[0] = Arc::new((*original).clone());
        assert!(projection.create(&state,"0","100").is_none());
    }

    #[test]
    fn projection_live_validation_checks_both_fields_and_has_no_session_effects() {
        let mut state = history_fixture();
        let original = state.new_waypoint(55.0,82.0,|_| "Origin".into()).unwrap();
        assert!(state.insert_new_waypoint(original.clone(),true));
        let projection = WaypointProjection { source:original.clone(), declination:10.0 };
        let before = (state.next_id, state.undo_stack.len(), state.redo_stack.len());
        let selected = state.selection.waypoints.clone();
        // In the order of actual edits: initially valid, both fields wrong,
        // one fixed (still invalid), both fixed (immediately valid), then
        // invalid again. Editing one field never hides the other's error.
        for (az, dist, valid) in [
            ("0", "100", true), ("360", "100", false), ("360", "-1", false),
            ("359,99", "-1", false), ("359,99", "0", true),
            ("", "0", false), ("12,5", "0", true), ("12,5", "", false),
            ("12,5", "100,5", true), ("NaN", "100,5", false),
            ("0", "inf", false), ("abc", "100", false), ("0", "abc", false),
            ("-0,1", "100", false), ("0", "-0,1", false), ("0", "0", true),
        ] {
            for english in [true,false] {
                assert_eq!(projection.input_error(az,dist,english).is_empty(),valid,"{az} / {dist}");
            }
            assert_eq!(projection.create(&state,az,dist).is_some(),valid);
        }
        assert_eq!((state.next_id, state.undo_stack.len(), state.redo_stack.len()),before);
        assert_eq!(state.selection.waypoints,selected);
        assert_eq!(state.waypoints.len(),1);
        assert!(Arc::ptr_eq(&state.waypoints[0],&original));
        // Input can be valid but still cannot commit against a stale source.
        state.waypoints[0] = Arc::new((*original).clone());
        assert!(projection.input_error("0","100",true).is_empty());
        assert!(projection.create(&state,"0","100").is_none());
    }

    #[test]
    fn named_reference_creation_uses_captured_position_and_skips_managed_ids() {
        let mut state = history_fixture();
        let camera = Camera::from_lat_lon(55.0,82.0,13.0).unwrap();
        let flags = desktop_session::ViewFlags { grid:true,utm:false,labels:true,wiki:true, area_labels: true,dem:false,dark:false };
        let mut metadata = desktop_session::snapshot(&state,camera,flags,None,None).unwrap();
        metadata.sync_waypoint_slots.insert(30,2);
        metadata.sync_track_slots.insert(40,1);
        state.session_metadata = Some(metadata);
        state.selection.tracks.insert(1);
        state.waypoints_query = "old filter".into();
        let lat = 55.123456789; let lon = 82.987654321;
        let menu = desktop_context::Menu::reference(WikiPoint { name:"H12".into(),lat,lon },true);
        assert_eq!(menu.allowed(desktop_context::Command::AddWaypoint as i32),Some(desktop_context::Command::AddWaypoint));
        let (lat,lon) = menu.coordinates.unwrap();
        let point = state.new_waypoint(lat,lon,|_| menu.title).unwrap();
        assert_eq!(point.id,41);
        assert_eq!(point.name,"H12");
        assert!(state.insert_new_waypoint(point.clone(),true));
        assert_eq!(state.selection.waypoints,HashSet::from([41]));
        assert!(state.selection.tracks.is_empty());
        assert!(state.waypoints_query.is_empty());
        assert_eq!(state.waypoints[0].as_ref(),point.as_ref());
        assert_eq!(state.session_metadata.as_ref().unwrap().sync_waypoint_slots.get(&30),Some(&2));
        assert_eq!(state.session_metadata.as_ref().unwrap().sync_track_slots.get(&40),Some(&1));
        assert_eq!(state.undo_stack.len(),1);
    }

    #[test]
    fn waypoint_properties_recheck_managed_slot_before_commit() {
        let mut state = history_fixture();
        let original = state.new_waypoint(55.0,82.0, |_| "Point".into()).unwrap();
        assert!(state.insert_new_waypoint(original.clone(),true));
        let mut edit = desktop_waypoint_properties::WaypointEdit::new(original.clone(),0.0);
        assert!(edit.edit(0,"changed"));
        state.waypoint_edit = Some(edit);
        assert!(state.waypoint_properties_writable());
        let flags = desktop_session::ViewFlags {grid:true,utm:false,labels:true,wiki:true,area_labels:true,dem:false,dark:false};
        let mut metadata = desktop_session::snapshot(&state,default_camera(),flags,None,None).unwrap();
        metadata.sync_waypoint_slots.insert(original.id,1);
        state.session_metadata = Some(metadata);
        assert!(!state.waypoint_properties_writable());
        let before = (state.next_id,state.undo_stack.len(),state.redo_stack.len());
        let centers = state.waypoint_centers.clone();
        let edit = state.waypoint_edit.take().unwrap();
        assert!(!state.commit_existing_waypoint_edit(edit));
        assert!(Arc::ptr_eq(&state.waypoints[0],&original));
        assert_eq!(state.waypoint_centers,centers);
        assert_eq!((state.next_id,state.undo_stack.len(),state.redo_stack.len()),before);
        state.session_metadata.as_mut().unwrap().sync_waypoint_slots.remove(&original.id);
        let mut edit = desktop_waypoint_properties::WaypointEdit::new(original.clone(),0.0);
        assert!(edit.edit(0,"local change"));
        assert!(state.commit_existing_waypoint_edit(edit));
        assert_eq!(state.undo_stack.len(),before.1+1);
        assert_eq!(state.waypoints[0].name,"local change");
        assert_eq!(state.history_step(false).unwrap().as_deref(),Some("waypoint-properties"));
        assert_eq!(state.waypoints[0].name,"Point");
    }

    #[test]
    fn track_copy_and_session_counter_reserve_absent_managed_slots() {
        let mut state = history_fixture();
        let flags = desktop_session::ViewFlags {grid:true,utm:false,labels:true,wiki:true,area_labels:true,dem:false,dark:false};
        let mut metadata = desktop_session::snapshot(&state,default_camera(),flags,None,None).unwrap();
        metadata.sync_track_slots.insert(40,1);
        metadata.sync_waypoint_slots.insert(50,2);
        state.session_metadata = Some(metadata);
        assert_eq!(desktop_session::snapshot(&state,default_camera(),flags,None,None).unwrap().next_id,51);
        assert!(state.copy_track(1,"copy").is_ok());
        assert_eq!(state.tracks.last().unwrap().id,51);
        assert_eq!(state.next_id,52);
        assert_eq!(state.history_step(false).unwrap().as_deref(),Some("copy"));
        assert_eq!(state.next_local_object_id(),Some((52,53)));
        assert_eq!(state.session_metadata.as_ref().unwrap().sync_waypoint_slots.get(&50),Some(&2));
        state.session_metadata.as_mut().unwrap().sync_track_slots.insert(u64::MAX,3);
        let before = (state.next_id,state.undo_stack.len(),state.redo_stack.len());
        assert_eq!(state.copy_track(1,"copy"),Err(CopyTrackError::IdExhausted));
        assert_eq!((state.next_id,state.undo_stack.len(),state.redo_stack.len()),before);
    }

    #[test]
    fn merge_does_not_reuse_removed_high_id_with_stale_legacy_counter() {
        let mut state = history_fixture();
        Arc::make_mut(&mut state.tracks[1]).id = 70;
        state.next_id = 1;
        state.selection.tracks = HashSet::from([1,70]);
        assert_eq!(state.apply_merge_tracks(),Ok(2));
        assert_eq!(state.tracks.len(),1);
        assert_eq!(state.tracks[0].id,1);
        assert_eq!(state.next_id,71);
        assert!(state.copy_track(1,"copy").is_ok());
        assert_eq!(state.tracks[1].id,71);
    }

    fn map_selection_fixture() -> (PreviewState, Viewport, Camera) {
        use foxy_core::domain::{TrackPoint, TrackSegment};
        let mut state = history_fixture();
        let points = |lat| TrackSegment { points: [-0.02, 0.02].into_iter().map(|lon| TrackPoint {
            lat, lon, ele: None, time: None, hdop: None, speed_m_s: None,
        }).collect() };
        Arc::make_mut(&mut state.tracks[0]).segments = [points(0.0)].into_iter().collect();
        Arc::make_mut(&mut state.tracks[1]).segments = [points(0.01)].into_iter().collect();
        state.waypoints.push(Arc::new(Waypoint {
            id: 8, name: "Point".into(), lat: 0.0, lon: 0.0, visible: true,
            ele: None, time: None, symbol: None, description: None, source: FileSource::New,
            text_color: [0,0,0], bg_color: [0,255,255], category_code: None, azimuth: None,
            timezone_id: None, utc_offset_minutes: None,
        }));
        state.next_id = 9;
        publish_rows(&state.track_rows, filtered_rows(state.tracks.iter().map(|t| (t.id,t.name.as_str(),t.visible)), "", &state.selection.tracks));
        publish_rows(&state.waypoint_rows, filtered_rows(state.waypoints.iter().map(|w| (w.id,w.name.as_str(),w.visible)), "", &state.selection.waypoints));
        (state, Viewport::new(800.0,600.0,1.25).unwrap(), Camera::from_lat_lon(0.0,0.0,13.0).unwrap())
    }

    #[test]
    fn desktop_status_counts_hidden_tracks_and_ignores_stale_ids() {
        let (mut state, _, _) = map_selection_fixture();
        Arc::make_mut(&mut state.tracks[0]).cached_distance_m = 299_900.0;
        let second = Arc::make_mut(&mut state.tracks[1]);
        second.cached_distance_m = 42_900.0;
        second.visible = false;
        state.tracks_query = "no matches".into();
        state.selection.tracks.extend([2, 99]);
        state.selection.waypoints.extend([8, 999]);
        assert_eq!(desktop_status::objects(&state, false),
            "треков: 2 (выделено 1) 342.8 км (42.9 км)  |  точек: 1 (выделено 1)");
        state.tracks.pop();
        state.waypoints.clear();
        assert_eq!(desktop_status::objects(&state, true),
            "tracks: 1 (selected 0) 299.9 km (0 m)  |  waypoints: 0 (selected 0)");
    }

    #[test]
    fn sidebar_fit_uses_all_selected_tracks_without_changing_selection() {
        let (mut state, viewport, _) = map_selection_fixture();
        state.selection.tracks = HashSet::from([1, 2]);
        state.selection.waypoints = HashSet::from([8]);
        state.tracks_query = "Track 1".into();
        let tracks = state.tracks.iter().filter(|t| state.selection.tracks.contains(&t.id));
        let (lat, lon) = PreviewState::fit_tracks(tracks, viewport).unwrap().lat_lon();
        assert!((lat - 0.005).abs() < 0.00001 && lon.abs() < 0.00001);
        assert_eq!(state.selection.tracks, HashSet::from([1, 2]));
        assert_eq!(state.selection.waypoints, HashSet::from([8]));
    }

    #[test]
    fn sidebar_track_details_use_cached_stats_and_temporary_color() {
        let mut state = history_fixture();
        let track = Arc::make_mut(&mut state.tracks[0]);
        track.cached_distance_m = 1234.0;
        track.cached_points = 135;
        track.needs_simplification = true;
        let mut row = DesktopObject::default();
        let original = track.props.line_color;
        track_details(&mut row, track, [12, 34, 56]);
        assert!(row.warning && row.kilometers);
        assert_eq!(row.metric.as_str(), "1.2");
        assert_eq!(row.detail.as_str(), "135");
        assert_eq!(row.marker, sidebar_color([12, 34, 56]));
        assert_eq!(track.props.line_color, original);
        track.cached_distance_m = 780.0;
        track_details(&mut row, track, original);
        assert!(!row.kilometers);
        assert_eq!(row.metric.as_str(), "780");
    }

    fn tracklist_edit_fixture() -> PreviewState {
        use foxy_core::domain::{TrackPoint, TrackSegment, recompute_track_stats};
        let mut state = history_fixture();
        let segment = |indices: &[usize]| TrackSegment { points: indices.iter().map(|&i| TrackPoint {
            lat: 55.123456789, lon: 82.123456789 + i as f64 * 0.001,
            ele: Some(i as f64 + 0.125), time: Some(1000.25 + i as f64), hdop: Some(0.75), speed_m_s: Some(2.5),
        }).collect() };
        let t = Arc::make_mut(&mut state.tracks[0]);
        t.segments = [segment(&[0,1,2]), segment(&[2,3])].into_iter().collect();
        recompute_track_stats(t);
        let t = Arc::make_mut(&mut state.tracks[1]);
        t.segments = [segment(&[7])].into_iter().collect();
        recompute_track_stats(t);
        state.track_centers = state.tracks.iter().map(|t| center_of(t.segments.iter()
            .flat_map(|seg| seg.points.iter()).map(|p| (p.lat,p.lon)))).collect();
        state.selection.tracks.extend([1,2]);
        state.selection.points.insert((2,0,0));
        state
    }

    #[test]
    fn vertex_move_commits_once_preserves_selection_and_restores_original_geometry() {
        use foxy_core::map::hit::VertexRef;
        let mut state=tracklist_edit_fixture();
        let original=state.tracks[0].clone(); let other=state.tracks[1].clone();
        state.selection.points.extend([(1,0,0),(1,1,1)]);
        let plan=desktop_map_vertices::VertexMoveBatch::new(&state.tracks,HashSet::from([1]),&state.selection,VertexRef::from((1,0,0)),false, |_|false).unwrap();
        assert!(state.vertex_move_current(&plan));
        // Preview construction and cancellation do not touch the live source.
        assert!(state.undo_stack.is_empty()); assert!(Arc::ptr_eq(&original,&state.tracks[0]));
        let (moved,count)=state.apply_vertex_move(&plan,(0.00001,-0.00002)).unwrap();
        let moved=&moved[0];
        assert_eq!(count,2); assert_eq!(state.undo_stack.len(),1);
        assert_eq!(state.selection.points,HashSet::from([(1,0,0),(1,1,1),(2,0,0)]));
        assert!(Arc::ptr_eq(&other,&state.tracks[1]));
        assert_eq!(moved.cached_points,original.cached_points);
        assert_eq!(moved.segments[0].points[0].time,original.segments[0].points[0].time);
        assert_ne!(moved.segments[0].points[0].lon,original.segments[0].points[0].lon);
        assert!(!state.vertex_move_current(&plan));
        assert_eq!(state.history_step(false).unwrap().as_deref(),Some("vertex-move"));
        assert_eq!(state.tracks[0].segments[0].points[0].lon,original.segments[0].points[0].lon);
        assert_eq!(state.history_step(true).unwrap().as_deref(),Some("vertex-move"));
        assert_eq!(state.tracks[0].segments[0].points[0].lon,moved.segments[0].points[0].lon);
    }

    #[test]
    fn vertex_move_rejects_managed_stale_and_changed_selection_without_history() {
        use foxy_core::map::hit::VertexRef;
        use TrackListEditError::*;
        let mut state=tracklist_edit_fixture();
        let source=state.tracks[0].clone();
        let plan=desktop_map_vertices::VertexMoveBatch::new(&state.tracks,HashSet::from([1]),&state.selection,VertexRef::from((1,0,0)),false, |_|false).unwrap();
        let flags=desktop_session::ViewFlags {grid:true,utm:false,labels:true,wiki:true, area_labels: true,dem:false,dark:false};
        let mut metadata=desktop_session::snapshot(&state,default_camera(),flags,None,None).unwrap();
        metadata.sync_track_slots.insert(1,0); state.session_metadata=Some(metadata);
        assert!(matches!(state.apply_vertex_move(&plan,(0.00001,0.0)),Err(ProtectedTrack)));
        assert!(!state.vertex_move_current(&plan));
        state.session_metadata=None;
        assert!(matches!(state.apply_vertex_move(&plan,(0.0,0.0)),Err(NoEffect)));
        state.selection.points.insert((1,0,1));
        assert!(matches!(state.apply_vertex_move(&plan,(0.00001,0.0)),Err(InvalidSelection)));
        assert!(Arc::ptr_eq(&source,&state.tracks[0]));
        Arc::make_mut(&mut state.tracks[0]).name="changed".into();
        assert!(matches!(state.apply_vertex_move(&plan,(0.00001,0.0)),Err(StaleGeometry)));
        assert!(state.undo_stack.is_empty() && state.redo_stack.is_empty());
    }

    #[test]
    fn merge_whole_tracks_uses_list_order_keeps_unrelated_objects_and_undoes_once() {
        let mut state=tracklist_edit_fixture();
        let mut unrelated=state.tracks[0].as_ref().clone(); unrelated.id=3;
        state.tracks.insert(1,Arc::new(unrelated));
        state.track_centers.insert(1,state.track_centers[0]);
        state.next_id=4;
        // Put id=2 first, despite numeric order and insertion order of selection.
        state.tracks.swap(0,2); state.track_centers.swap(0,2);
        Arc::make_mut(&mut state.tracks[0]).visible=false;
        Arc::make_mut(&mut state.tracks[2]).needs_simplification=true;
        state.selection.points.extend([(1,0,1),(3,0,0)]);
        state.selection.waypoints.insert(90);
        let old=state.tracks.clone();
        let expected=foxy_core::domain::merge_tracks_in_order([old[0].as_ref(),old[2].as_ref()]).unwrap();
        assert_eq!(state.apply_merge_tracks(),Ok(2));
        assert_eq!(state.tracks.iter().map(|t|t.id).collect::<Vec<_>>(),vec![2,3]);
        let merged=&state.tracks[0];
        assert_eq!(serde_json::to_value(merged.as_ref()).unwrap(),serde_json::to_value(&expected).unwrap());
        assert_eq!(merged.cached_points,6); assert_eq!(merged.segments.len(),3);
        assert!(Arc::ptr_eq(&state.tracks[1],&old[1]));
        assert_eq!(state.selection.tracks,HashSet::from([2]));
        assert_eq!(state.selection.points,HashSet::from([(3,0,0)]));
        assert_eq!(state.selection.waypoints,HashSet::from([90]));
        assert_eq!(state.next_id,4); assert_eq!(state.undo_stack.len(),1);
        assert_eq!(state.track_centers.len(),2);
        assert_eq!(state.track_centers[0],center_of(merged.segments.iter().flat_map(|s|s.points.iter()).map(|p|(p.lat,p.lon))));
        assert_eq!(state.history_step(false).unwrap().as_deref(),Some("track-merge"));
        assert_eq!(state.tracks.iter().map(|t|t.id).collect::<Vec<_>>(),vec![2,3,1]);
        for (restored,source) in state.tracks.iter().zip(&old) {
            assert_eq!(serde_json::to_value(restored.as_ref()).unwrap(),serde_json::to_value(source.as_ref()).unwrap());
        }
        assert_eq!(state.history_step(true).unwrap().as_deref(),Some("track-merge"));
        assert_eq!(state.tracks.len(),2); assert_eq!(state.tracks[0].cached_points,6);
    }

    #[test]
    fn split_whole_track_reserves_ids_and_replaces_at_original_position() {
        let mut state=tracklist_edit_fixture();
        state.selection.tracks=HashSet::from([1]);
        state.selection.points.insert((1,1,1));
        let source=state.tracks[0].clone(); let other=state.tracks[1].clone();
        let flags=desktop_session::ViewFlags {grid:true,utm:false,labels:true,wiki:true, area_labels: true,dem:false,dark:false};
        let mut metadata=desktop_session::snapshot(&state,default_camera(),flags,None,None).unwrap();
        metadata.sync_track_slots.insert(30,0); metadata.sync_waypoint_slots.insert(40,0);
        state.session_metadata=Some(metadata);
        assert_eq!(state.apply_split_by_segments(),Ok(2));
        assert_eq!(state.tracks.iter().map(|t|t.id).collect::<Vec<_>>(),vec![1,41,2]);
        assert_eq!(state.next_id,42); assert_eq!(state.undo_stack.len(),1);
        assert_eq!(state.tracks[0].name,"Track 1_Segment_1");
        assert_eq!(state.tracks[1].name,"Track 1_Segment_2");
        assert_eq!(state.tracks[0].cached_points,3); assert_eq!(state.tracks[1].cached_points,2);
        for (i,t) in state.tracks[..2].iter().enumerate() {
            assert_eq!(serde_json::to_value(&t.segments[0]).unwrap(),serde_json::to_value(&source.segments[i]).unwrap());
            assert_eq!(t.props.description,t.name); assert!(matches!(&t.source,FileSource::New));
            assert_eq!(state.track_centers[i],center_of(t.segments.iter().flat_map(|s|s.points.iter()).map(|p|(p.lat,p.lon))));
        }
        assert!(Arc::ptr_eq(&state.tracks[2],&other));
        assert!(state.selection.tracks.is_empty()); assert_eq!(state.selection.points,HashSet::from([(2,0,0)]));
        assert_eq!(state.history_step(false).unwrap().as_deref(),Some("track-split-segments"));
        assert_eq!(state.tracks.len(),2); assert_eq!(state.tracks[0].segments.len(),2);
        assert_eq!(state.next_id,42);
        assert_eq!(state.history_step(true).unwrap().as_deref(),Some("track-split-segments"));
        assert_eq!(state.tracks.iter().map(|t|t.id).collect::<Vec<_>>(),vec![1,41,2]);
    }

    #[test]
    fn map_split_here_uses_captured_source_vertex_not_neighbor_or_display_position() {
        use desktop_context::Command;
        use foxy_core::map::{hit::VertexRef, xyz::project_world};
        let mut state=tracklist_edit_fixture();
        // The second track is explicitly selected; the context action names
        // only the first track and must not select or edit other objects.
        state.selection.tracks=HashSet::from([2]);
        let v=Viewport::new(800.0,600.0,1.25).unwrap();
        let source=state.tracks[0].clone();
        let p=&source.segments[0].points[1];
        let c=Camera::from_lat_lon(p.lat,p.lon,18.0).unwrap();
        let screen=|p:&foxy_core::domain::TrackPoint| c.projection(v).world_to_screen(project_world(p.lat,p.lon).unwrap());
        let click=screen(p);
        let menu=state.context_at(v,c,(click.0+2.0,click.1),true,||None,||None,||None).unwrap();
        let target=menu.split_target.as_ref().unwrap();
        assert_eq!(target.vertex,VertexRef::from((1,0,1)));
        assert!(Arc::ptr_eq(&target.source,&source));
        assert_eq!(menu.allowed(Command::Split as i32),Some(Command::Split));
        assert_eq!(state.selection.tracks,HashSet::from([2]));
        let first_click=screen(&source.segments[0].points[0]);
        let menu2=state.context_at(v,c,first_click,true,||None,||None,||None).unwrap();
        assert_eq!(menu2.allowed(Command::Split as i32),None);
        state.map_context=Some(menu);
        let (menu,cmd)=state.take_map_context(Command::Split as i32).unwrap();
        assert_eq!(cmd,Command::Split);
        assert!(state.take_map_context(Command::Split as i32).is_none());
        assert_eq!(state.apply_split_at(menu.split_target.as_ref().unwrap(),true),Ok(()));
        assert_eq!(state.tracks[2].name,"Track 1_Segment2");
        assert_eq!(state.selection.tracks,HashSet::from([2]));
        assert_eq!(state.tracks[0].cached_points,2);
        assert_eq!(state.tracks[2].cached_points,4);
        assert_eq!(state.tracks[2].segments.len(),2);
    }

    #[test]
    fn map_split_here_reserves_id_and_preserves_unrelated_objects_and_history() {
        use desktop_context::SplitTarget;
        let mut state=tracklist_edit_fixture();
        let source=state.tracks[0].clone(); let other=state.tracks[1].clone();
        state.selection.points.insert((1,1,1));
        let flags=desktop_session::ViewFlags {grid:true,utm:false,labels:true,wiki:true, area_labels: true,dem:false,dark:false};
        let mut metadata=desktop_session::snapshot(&state,default_camera(),flags,None,None).unwrap();
        metadata.sync_waypoint_slots.insert(40,0); state.session_metadata=Some(metadata);
        let target=SplitTarget {source:source.clone(),vertex:(1,0,1).into()};
        let (expected_first,expected_second,_)=foxy_core::domain::split_track_at_vertex(&source,0,1,41,"Track 1_Сегмент2".into()).unwrap();
        assert_eq!(state.apply_split_at(&target,false),Ok(()));
        assert_eq!(state.tracks.iter().map(|t|t.id).collect::<Vec<_>>(),vec![1,2,41]);
        assert_eq!(state.next_id,42); assert_eq!(state.undo_stack.len(),1);
        assert_eq!(serde_json::to_value(state.tracks[0].as_ref()).unwrap(),serde_json::to_value(&expected_first).unwrap());
        assert_eq!(serde_json::to_value(state.tracks[2].as_ref()).unwrap(),serde_json::to_value(&expected_second).unwrap());
        assert!(Arc::ptr_eq(&state.tracks[1],&other));
        assert_eq!(state.selection.tracks,HashSet::from([1,2]));
        assert_eq!(state.selection.points,HashSet::from([(2,0,0)]));
        assert_eq!(state.track_centers.len(),3);
        for (track,center) in state.tracks.iter().zip(&state.track_centers) {
            assert_eq!(*center,center_of(track.segments.iter().flat_map(|s|s.points.iter()).map(|p|(p.lat,p.lon))));
        }
        assert_eq!(state.history_step(false).unwrap().as_deref(),Some("track-split-here"));
        assert_eq!(state.tracks.len(),2);
        assert_eq!(serde_json::to_value(state.tracks[0].as_ref()).unwrap(),serde_json::to_value(source.as_ref()).unwrap());
        assert_eq!(state.next_id,42);
        assert_eq!(state.history_step(true).unwrap().as_deref(),Some("track-split-here"));
        assert_eq!(state.tracks[2].id,41);
    }

    #[test]
    fn map_split_here_rejects_stale_managed_endpoints_and_exhaustion_without_mutation() {
        use desktop_context::{Command,Menu,SplitTarget};
        use TrackListEditError::*;
        let mut state=tracklist_edit_fixture();
        let source=state.tracks[0].clone(); let other=state.tracks[1].clone();
        let target=SplitTarget {source:source.clone(),vertex:(1,0,1).into()};
        let invalid=SplitTarget {source:source.clone(),vertex:(1,0,0).into()};
        assert_eq!(state.apply_split_at(&invalid,true),Err(NoEffect));
        let flags=desktop_session::ViewFlags {grid:true,utm:false,labels:true,wiki:true, area_labels: true,dem:false,dark:false};
        let mut metadata=desktop_session::snapshot(&state,default_camera(),flags,None,None).unwrap();
        metadata.sync_track_slots.insert(1,0); state.session_metadata=Some(metadata);
        assert_eq!(state.apply_split_at(&target,true),Err(ProtectedTrack));
        state.session_metadata=None;
        let v=Viewport::new(800.0,600.0,1.0).unwrap();
        let p=&source.segments[0].points[1];
        let c=Camera::from_lat_lon(p.lat,p.lon,18.0).unwrap();
        let menu=Menu::track(&source,None,true,true,false).capture_split(&source,c.projection(v),(400.0,300.0));
        assert_eq!(menu.allowed(Command::Split as i32),Some(Command::Split));
        state.map_context=Some(menu);
        Arc::make_mut(&mut state.tracks[0]).name="Changed".into();
        assert!(state.take_map_context(Command::Split as i32).is_none());
        assert_eq!(state.apply_split_at(&target,true),Err(StaleGeometry));
        state.tracks[0]=source.clone(); state.next_id=u64::MAX;
        assert_eq!(state.apply_split_at(&target,true),Err(InvalidSelection));
        state.next_id=3;
        Arc::make_mut(&mut state.tracks[0]).visible=false;
        assert_eq!(state.apply_split_at(&target,true),Err(StaleGeometry));
        state.tracks[0]=source.clone();
        assert!(Arc::ptr_eq(&state.tracks[0],&source));
        assert!(Arc::ptr_eq(&state.tracks[1],&other));
        assert_eq!(state.selection.tracks,HashSet::from([1,2]));
        assert_eq!(state.selection.points,HashSet::from([(2,0,0)]));
        assert_eq!(state.tracks.len(),2); assert_eq!(state.next_id,3);
        assert!(state.undo_stack.is_empty() && state.redo_stack.is_empty());
    }

    #[test]
    fn whole_track_edits_reject_invalid_selection_area_managed_and_stale_sources_atomically() {
        use TrackListEditError::*;
        let mut state=tracklist_edit_fixture(); let original=state.tracks.clone();
        assert_eq!(state.apply_split_by_segments(),Err(InvalidSelection));
        state.selection.tracks=HashSet::from([2]);
        assert_eq!(state.apply_split_by_segments(),Err(NoEffect));
        assert_eq!(state.apply_merge_tracks(),Err(InvalidSelection));
        state.selection.tracks=HashSet::from([1,2,99]);
        assert_eq!(state.apply_merge_tracks(),Err(StaleGeometry));
        state.selection.tracks.remove(&99);
        Arc::make_mut(&mut state.tracks[0]).area=Some(foxy_core::domain::AreaKind::Polygon);
        assert_eq!(state.apply_merge_tracks(),Err(RequiresLine));
        state.selection.tracks=HashSet::from([1]);
        assert_eq!(state.apply_split_by_segments(),Err(RequiresLine));
        state.tracks[0]=original[0].clone();
        Arc::make_mut(&mut state.tracks[0]).source=FileSource::Synced {path:"remote.plt".into()};
        assert_eq!(state.apply_split_by_segments(),Err(ProtectedTrack));
        state.selection.tracks.insert(2);
        assert_eq!(state.apply_merge_tracks(),Err(ProtectedTrack));
        state.tracks[0]=original[0].clone();
        let flags=desktop_session::ViewFlags {grid:true,utm:false,labels:true,wiki:true, area_labels: true,dem:false,dark:false};
        let mut metadata=desktop_session::snapshot(&state,default_camera(),flags,None,None).unwrap();
        metadata.sync_track_slots.insert(1,0); state.session_metadata=Some(metadata);
        assert_eq!(state.apply_merge_tracks(),Err(ProtectedTrack));
        state.selection.tracks.remove(&2);
        assert_eq!(state.apply_split_by_segments(),Err(ProtectedTrack));
        state.session_metadata=None;
        state.track_centers.pop();
        assert_eq!(state.apply_split_by_segments(),Err(StaleGeometry));
        state.track_centers.push(None); state.next_id=u64::MAX;
        assert_eq!(state.apply_split_by_segments(),Err(InvalidSelection));
        assert_eq!(state.selection.tracks,HashSet::from([1]));
        assert_eq!(state.selection.points,HashSet::from([(2,0,0)]));
        assert!(state.undo_stack.is_empty() && state.redo_stack.is_empty());
        for (a,b) in state.tracks.iter().zip(&original) {assert!(Arc::ptr_eq(a,b));}
    }

    #[test]
    fn whole_track_split_preflights_full_id_range_without_consuming_history() {
        let mut state=tracklist_edit_fixture();
        state.selection.tracks=HashSet::from([1]);
        Arc::make_mut(&mut state.tracks[0]).segments.push(foxy_core::domain::TrackSegment {points:vec![]});
        state.next_id=u64::MAX-1;
        let original=state.tracks[0].clone();
        assert_eq!(state.apply_split_by_segments(),Err(TrackListEditError::InvalidSelection));
        assert!(Arc::ptr_eq(&state.tracks[0],&original));
        assert_eq!(state.next_id,u64::MAX-1);
        assert_eq!(state.tracks.len(),2); assert!(state.undo_stack.is_empty());
    }

    #[test]
    fn simplify_context_target_preserves_unrelated_track_selection() {
        let mut state = tracklist_edit_fixture();
        state.selection.tracks = HashSet::from([2]);
        state.selection.points = HashSet::from([(1, 0, 1), (2, 0, 0)]);
        let untouched = state.tracks[1].clone();
        assert!(state.apply_simplification_targets(&HashSet::from([1]), DEFAULT_TOLERANCE_M).is_ok());
        assert_eq!(state.selection.tracks, HashSet::from([2]));
        assert_eq!(state.selection.points, HashSet::from([(2, 0, 0)]));
        assert!(Arc::ptr_eq(&state.tracks[1], &untouched));
        assert_eq!(state.undo_stack.len(), 1);
    }

    #[test]
    fn simplify_batch_preserves_metadata_segments_and_unrelated_selection() {
        let mut state = tracklist_edit_fixture();
        Arc::make_mut(&mut state.tracks[0]).needs_simplification = true;
        Arc::make_mut(&mut state.tracks[1]).needs_simplification = true;
        let mut other = state.tracks[1].as_ref().clone();
        other.id = 3;
        state.tracks.push(Arc::new(other));
        state.track_centers.push(state.track_centers[1]);
        state.next_id = 4;
        state.selection.points.extend([(1,0,1),(3,0,0)]);
        let originals = state.tracks.clone();
        let selected = state.selection.tracks.clone();
        assert_eq!(state.apply_simplification(DEFAULT_TOLERANCE_M),Ok((2,6,5)));
        assert_eq!(state.selection.tracks,selected);
        assert_eq!(state.selection.points,HashSet::from([(3,0,0)]));
        assert_eq!(state.next_id,4);
        assert_eq!(state.undo_stack.len(),1);
        assert!(Arc::ptr_eq(&state.tracks[2],&originals[2]));
        for i in [0,1] {
            let original = &originals[i];
            let track = &state.tracks[i];
            assert_eq!(track.id,original.id);
            assert_eq!(track.name,original.name);
            assert_eq!(track.props.line_width,original.props.line_width);
            assert_eq!(track.props.line_color,original.props.line_color);
            assert_eq!(track.props.description,original.props.description);
            assert!(matches!(&track.source,FileSource::File {path,..} if path == Path::new("original.plt")));
            assert!(!track.needs_simplification);
            assert_eq!(track.segments.len(),original.segments.len());
            for (segment, old) in track.segments.iter().zip(original.segments.iter()) {
                // Every retained fix (including its optional metadata) must
                // be one of the source fixes, in the same segment and order.
                let expected = [old.points.first().unwrap(),old.points.last().unwrap()];
                for (j,p) in segment.points.iter().enumerate() {
                    let q = expected[j];
                    assert_eq!((p.lon,p.lat,p.ele,p.time,p.hdop,p.speed_m_s),
                        (q.lon,q.lat,q.ele,q.time,q.hdop,q.speed_m_s));
                }
            }
            assert_eq!(state.track_centers[i],center_of(track.segments.iter()
                .flat_map(|seg|seg.points.iter()).map(|p|(p.lat,p.lon))));
        }
        assert_eq!(state.tracks[0].cached_points,4);
        assert_eq!(state.tracks[1].cached_points,1);
        assert_eq!(state.history_step(false).unwrap().as_deref(),Some("track-simplify"));
        assert_eq!(state.tracks[0].cached_points,5);
        assert!(state.tracks[0].needs_simplification && state.tracks[1].needs_simplification);
        assert_eq!(state.history_step(true).unwrap().as_deref(),Some("track-simplify"));
        assert_eq!(state.tracks[0].cached_points,4);
    }

    #[test]
    fn simplify_rejects_mixed_protected_area_stale_or_invalid_batches_atomically() {
        use TrackListEditError::*;
        let mut state = tracklist_edit_fixture();
        let before = state.tracks.clone();
        Arc::make_mut(&mut state.tracks[1]).area = Some(foxy_core::domain::AreaKind::Polygon);
        assert_eq!(state.apply_simplification(2.2),Err(RequiresLine));
        state.tracks[1] = before[1].clone();
        Arc::make_mut(&mut state.tracks[1]).source = FileSource::Synced {path:"remote.plt".into()};
        assert_eq!(state.apply_simplification(2.2),Err(ProtectedTrack));
        state.tracks[1] = before[1].clone();
        let flags=desktop_session::ViewFlags {grid:true,utm:false,labels:true,wiki:true, area_labels: true,dem:false,dark:false};
        let mut metadata=desktop_session::snapshot(&state,default_camera(),flags,None,None).unwrap();
        metadata.sync_track_slots.insert(2,0);
        state.session_metadata=Some(metadata);
        assert_eq!(state.apply_simplification(2.2),Err(ProtectedTrack));
        state.session_metadata=None;
        state.selection.tracks.insert(99);
        assert_eq!(state.apply_simplification(2.2),Err(StaleGeometry));
        state.selection.tracks.remove(&99);
        for tolerance in [0.0,-1.0,10.1,f64::INFINITY,f64::NAN] {
            assert_eq!(state.apply_simplification(tolerance),Err(InvalidSelection));
        }
        state.selection.tracks.clear();
        assert_eq!(state.apply_simplification(2.2),Err(InvalidSelection));
        assert!(Arc::ptr_eq(&state.tracks[0],&before[0]));
        assert!(Arc::ptr_eq(&state.tracks[1],&before[1]));
        assert_eq!(state.selection.points,HashSet::from([(2,0,0)]));
        assert!(state.undo_stack.is_empty() && state.redo_stack.is_empty());
        assert_eq!(state.next_id,3);
    }

    #[test]
    fn map_structural_commands_match_tracklist_and_ignore_deselected_points() {
        use TrackListEditCommand::*;
        let cases: [(TrackListEditCommand, &[(usize,usize)], &[usize]); 4] = [
            (Break, &[(0,0),(0,1)], &[1,2,2]),
            (Join, &[(0,2),(1,0)], &[5]),
            (Delete { leave_gap: false }, &[(0,1)], &[2,2]),
            (Delete { leave_gap: true }, &[(0,1)], &[1,1,2]),
        ];
        for (command, keys, expected) in cases {
            let mut state = tracklist_edit_fixture();
            state.selection.tracks.remove(&2);
            state.selection.points.extend(keys.iter().map(|&(s,p)| (1,s,p)));
            state.publish_selection();
            let revision = state.map_vertex_token().unwrap().to_string();
            let originals = state.tracks.clone();
            let table = TrackTable::new(originals[0].clone());
            let expected_edit = prepare_tracklist_edit(&table, &originals[0], &state.selection, command).unwrap();
            let expected_data = serde_json::to_vec(&expected_edit.track.segments).unwrap();
            assert_eq!(state.apply_map_point_edit(&revision, command), Ok(expected_edit.affected));
            assert_eq!(state.selection.tracks, HashSet::from([1]));
            assert_eq!(state.selection.points, HashSet::from([(2,0,0)]));
            assert!(Arc::ptr_eq(&state.tracks[1], &originals[1]));
            let changed = &state.tracks[0];
            assert_eq!(changed.segments.iter().map(|s| s.points.len()).collect::<Vec<_>>().as_slice(), expected);
            assert_eq!(serde_json::to_vec(&changed.segments).unwrap(), expected_data);
            assert_eq!(changed.cached_points, expected_edit.track.cached_points);
            assert_eq!(changed.cached_distance_m, expected_edit.track.cached_distance_m);
            assert_eq!(changed.props, originals[0].props);
            assert_eq!(changed.source, originals[0].source);
            assert_eq!(state.next_id, 3);
            assert_eq!(state.undo_stack.len(), 1);
            assert_eq!(state.apply_map_point_edit(&revision, command), Err(TrackListEditError::StaleGeometry));
            assert_eq!(state.history_step(false).unwrap().as_deref(), Some(tracklist_history_key(command)));
            assert_eq!(serde_json::to_vec(&state.tracks[0].segments).unwrap(), serde_json::to_vec(&originals[0].segments).unwrap());
            assert_eq!(state.history_step(true).unwrap().as_deref(), Some(tracklist_history_key(command)));
            assert_eq!(serde_json::to_vec(&state.tracks[0].segments).unwrap(), expected_data);
        }
    }

    #[test]
    fn map_structural_batch_is_one_history_step_and_never_joins_different_tracks() {
        use TrackListEditCommand::*;
        let mut state = tracklist_edit_fixture();
        let mut second = state.tracks[0].as_ref().clone();
        second.id = 2;
        state.tracks[1] = Arc::new(second);
        let mut neighbor = state.tracks[0].as_ref().clone();
        neighbor.id = 3;
        state.tracks.push(Arc::new(neighbor));
        state.track_centers = state.tracks.iter().map(|t| center_of(t.segments.iter()
            .flat_map(|s| s.points.iter()).map(|p| (p.lat,p.lon)))).collect();
        state.next_id = 4;
        state.selection.points = HashSet::from([(1,0,2),(2,1,0),(3,0,1)]);
        state.publish_selection();
        let revision = state.map_vertex_token().unwrap().to_string();
        let originals = state.tracks.clone();
        // Selected ends of DIFFERENT tracks never create a new link.
        assert_eq!(state.apply_map_point_edit(&revision, Join), Err(TrackListEditError::NoEffect));
        state.selection.points.extend([(1,1,0),(2,0,2)]);
        assert_eq!(state.apply_map_point_edit(&revision, Join), Ok(2));
        for i in [0,1] {
            let t = &state.tracks[i];
            assert_eq!(t.segments.len(), 1);
            assert_eq!(t.cached_points, 5);
            let actual: Vec<_> = t.segments.iter().flat_map(|s| s.points.iter()).collect();
            let expected: Vec<_> = originals[i].segments.iter().flat_map(|s| s.points.iter()).collect();
            assert_eq!(serde_json::to_vec(&actual).unwrap(), serde_json::to_vec(&expected).unwrap());
        }
        assert!(Arc::ptr_eq(&state.tracks[2], &originals[2]));
        assert_eq!(state.selection.points, HashSet::from([(3,0,1)]));
        assert_eq!(state.selection.tracks, HashSet::from([1,2]));
        assert_eq!(state.next_id, 4);
        assert_eq!(state.undo_stack.len(), 1);
        state.history_step(false).unwrap();
        assert_eq!(state.tracks[0].segments.len(), 2);
        assert_eq!(state.tracks[1].segments.len(), 2);
        assert_eq!(state.redo_stack.len(), 1);
        state.publish_selection();
        let fresh = state.map_vertex_token().unwrap().to_string();
        assert_eq!(state.apply_map_point_edit(&fresh, Break), Err(TrackListEditError::NoEffect));
        assert_eq!(state.redo_stack.len(), 1);
        state.history_step(true).unwrap();
        assert_eq!(state.tracks[0].segments.len(), 1);
        assert_eq!(state.tracks[1].segments.len(), 1);
    }

    #[test]
    fn map_structural_batch_rejects_protected_invalid_and_stale_sources_atomically() {
        use TrackListEditCommand::*;
        use TrackListEditError::*;
        let mut state = tracklist_edit_fixture();
        state.selection.points.insert((1,0,1));
        state.publish_selection();
        let revision = state.map_vertex_token().unwrap().to_string();
        let originals = state.tracks.clone();
        let selection = state.selection.points.clone();
        let flags = desktop_session::ViewFlags { grid:true,utm:false,labels:true,wiki:true, area_labels: true,dem:false,dark:false };
        let mut metadata = desktop_session::snapshot(&state, default_camera(), flags, None, None).unwrap();
        metadata.sync_track_slots.insert(2,0);
        state.session_metadata = Some(metadata);
        let cmd = Delete { leave_gap: false };
        assert_eq!(state.apply_map_point_edit(&revision, cmd), Err(ProtectedTrack));
        state.session_metadata = None;
        state.selection.points.insert((2,0,999));
        assert_eq!(state.apply_map_point_edit(&revision, cmd), Err(InvalidSelection));
        state.selection.points = selection.clone();
        Arc::make_mut(&mut state.tracks[1]).source = FileSource::Synced { path:"managed.plt".into() };
        assert_eq!(state.apply_map_point_edit(&revision, cmd), Err(StaleGeometry));
        state.publish_selection();
        let protected_revision = state.map_vertex_token().unwrap().to_string();
        assert_eq!(state.apply_map_point_edit(&protected_revision, cmd), Err(ProtectedTrack));
        state.tracks[1] = originals[1].clone();
        state.publish_selection();
        let revision = state.map_vertex_token().unwrap().to_string();
        state.selection.tracks.remove(&2);
        assert_eq!(state.apply_map_point_edit(&revision, cmd), Err(StaleGeometry));
        state.selection.tracks.clear();
        state.publish_selection();
        assert!(state.map_vertex_token().is_none());
        assert_eq!(state.apply_map_point_edit(&revision, cmd), Err(StaleGeometry));
        assert!(Arc::ptr_eq(&state.tracks[0], &originals[0]));
        assert!(Arc::ptr_eq(&state.tracks[1], &originals[1]));
        assert_eq!(state.selection.points, selection);
        assert_eq!(state.next_id, 3);
        assert!(state.undo_stack.is_empty() && state.redo_stack.is_empty());
    }

    #[test]
    fn map_structural_edit_ignores_hidden_area_and_no_effect_tracks() {
        use TrackListEditCommand::*;
        use TrackListEditError::*;
        let mut state = tracklist_edit_fixture();
        let mut hidden = state.tracks[0].as_ref().clone();
        hidden.id = 3;
        hidden.visible = false;
        let mut area = state.tracks[0].as_ref().clone();
        area.id = 4;
        area.area = Some(foxy_core::domain::AreaKind::Polygon);
        state.tracks.extend([Arc::new(hidden), Arc::new(area)]);
        state.track_centers.extend([None,None]);
        state.next_id = 5;
        state.selection.tracks.extend([3,4]);
        state.selection.points.extend([(3,0,0),(3,0,1),(4,0,0),(4,0,1)]);
        state.publish_selection();
        let revision = state.map_vertex_token().unwrap().to_string();
        let originals = state.tracks.clone();
        let selection = state.selection.points.clone();
        assert_eq!(state.apply_map_point_edit(&revision, Break), Err(NoEffect));
        assert!(state.undo_stack.is_empty());
        state.selection.points.extend([(1,0,0),(1,0,1)]);
        assert_eq!(state.apply_map_point_edit(&revision, Break), Ok(1));
        assert_eq!(state.selection.points, selection);
        assert_eq!(state.selection.tracks, HashSet::from([1,2,3,4]));
        for i in [1,2,3] { assert!(Arc::ptr_eq(&state.tracks[i], &originals[i])); }
        assert_eq!(state.tracks[0].cached_points, 5);
        assert_eq!(state.undo_stack.len(), 1);
    }

    #[test]
    fn tracklist_edit_transactions_refresh_centers_and_use_one_global_undo_step() {
        use TrackListEditCommand::*;
        let cases: [(TrackListEditCommand, &[(usize,usize)], &[usize]); 6] = [
            (Split { anchor: (1,0,1).into() }, &[(0,1)], &[2,2,2]),
            (Stitch, &[(0,2),(1,0)], &[4]),
            (Break, &[(0,0),(0,1)], &[1,2,2]),
            (Join, &[(0,2),(1,0)], &[5]),
            (Delete { leave_gap: false }, &[(0,1)], &[2,2]),
            (Delete { leave_gap: true }, &[(0,1)], &[1,1,2]),
        ];
        for (command, selected, expected) in cases {
            let mut state = tracklist_edit_fixture();
            let original = state.tracks[0].clone();
            let table = TrackTable::new(original.clone());
            let original_data = serde_json::to_vec(&original.segments).unwrap();
            let other = state.tracks[1].clone();
            state.selection.points.extend(selected.iter().map(|&(s,p)| (1,s,p)));
            let (affected, stitch) = state.apply_tracklist_edit(&table, command).unwrap();
            assert!(affected > 0);
            assert_eq!(stitch.is_some(), command == Stitch);
            assert_eq!(state.undo_stack.len(), 1);
            assert!(state.redo_stack.is_empty());
            assert_eq!(state.selection.points, HashSet::from([(2,0,0)]));
            assert_eq!(state.selection.tracks, HashSet::from([1,2]));
            assert!(Arc::ptr_eq(&state.tracks[1], &other));
            let t = &state.tracks[0];
            assert_eq!(t.segments.iter().map(|s| s.points.len()).collect::<Vec<_>>().as_slice(), expected);
            assert_eq!(t.cached_points, expected.iter().sum::<usize>());
            assert_eq!(t.id, original.id);
            assert_eq!(t.source, original.source);
            assert_eq!(t.props, original.props);
            assert_eq!(state.next_id, 3);
            assert_eq!(state.track_centers[0], center_of(t.segments.iter()
                .flat_map(|s| s.points.iter()).map(|p| (p.lat,p.lon))));
            let changed_data = serde_json::to_vec(&t.segments).unwrap();
            assert_eq!(state.apply_tracklist_edit(&table, command), Err(TrackListEditError::StaleGeometry));
            assert_eq!(state.undo_stack.len(), 1);
            assert_eq!(state.history_step(false).unwrap().as_deref(), Some(tracklist_history_key(command)));
            assert_eq!(serde_json::to_vec(&state.tracks[0].segments).unwrap(), original_data);
            assert!(state.selection.points.is_empty());
            assert!(state.undo_stack.is_empty());
            // No-op edits must not consume the available Redo branch.
            let restored = TrackTable::new(state.tracks[0].clone());
            assert_eq!(state.apply_tracklist_edit(&restored, Delete { leave_gap:false }), Err(TrackListEditError::NoEffect));
            assert_eq!(state.redo_stack.len(), 1);
            assert_eq!(state.history_step(true).unwrap().as_deref(), Some(tracklist_history_key(command)));
            assert_eq!(serde_json::to_vec(&state.tracks[0].segments).unwrap(), changed_data);
        }
    }

    #[test]
    fn tracklist_edit_guards_live_sync_slots_stale_selection_and_all_points_removed() {
        use TrackListEditCommand::*;
        use TrackListEditError::*;
        let mut state = tracklist_edit_fixture();
        let table = TrackTable::new(state.tracks[0].clone());
        let flags = desktop_session::ViewFlags { grid:true,utm:false,labels:true,wiki:true, area_labels: true,dem:false,dark:false };
        let mut metadata = desktop_session::snapshot(&state, default_camera(), flags, None, None).unwrap();
        metadata.sync_track_slots.insert(1,0);
        state.session_metadata = Some(metadata);
        state.selection.points.insert((1,0,1));
        let identity = state.tracks[0].segments.identity();
        assert_eq!(state.apply_tracklist_edit(&table, Delete { leave_gap: false }), Err(ProtectedTrack));
        assert_eq!(state.tracks[0].segments.identity(), identity);
        assert!(state.selection.points.contains(&(1,0,1)));
        assert!(state.undo_stack.is_empty());
        assert_eq!(state.session_metadata.as_ref().unwrap().sync_track_slots.get(&1), Some(&0));
        state.session_metadata.as_mut().unwrap().sync_track_slots.clear();
        Arc::make_mut(&mut state.tracks[0]).source = FileSource::Synced { path: "managed.plt".into() };
        assert_eq!(state.apply_tracklist_edit(&table, Delete { leave_gap: false }), Err(ProtectedTrack));
        Arc::make_mut(&mut state.tracks[0]).source = table.source_track().source.clone();
        state.selection.points.insert((1,0,999));
        assert_eq!(state.apply_tracklist_edit(&table, Delete { leave_gap: true }), Err(InvalidSelection));
        assert_eq!(state.tracks[0].segments.identity(), identity);
        assert!(state.undo_stack.is_empty());
        state.selection.points.remove(&(1,0,999));
        state.selection.points.extend((0..table.len()).map(|r| {
            let vertex = table.vertex_at(r).unwrap();
            (vertex.track_id, vertex.segment, vertex.point)
        }));
        assert_eq!(state.apply_tracklist_edit(&table, Delete { leave_gap:true }).unwrap().0, 5);
        assert!(state.tracks[0].segments.is_empty());
        assert_eq!(state.track_centers[0], None);
        assert_eq!(state.tracks.len(), 2);
        assert_eq!(state.undo_stack.len(), 1);
    }

    #[test]
    fn ordinary_cleanup_commits_one_history_step_and_keeps_source_metadata() {
        use foxy_core::domain::{TrackPoint, TrackSegment, recompute_track_stats};
        use cleanup::CleanupNotice;
        let mut state = history_fixture();
        let t = Arc::make_mut(&mut state.tracks[0]);
        let mut points: Vec<_> = (0..12).map(|i| TrackPoint {
            lat: 55.0, lon: 37.0 + i as f64 * 0.00001,
            ele: Some(i as f64 + 0.125), time: Some(i as f64), hdop: Some(0.75), speed_m_s: Some(1.0),
        }).collect();
        let duplicate = points[4].clone();
        points.insert(5, duplicate);
        t.segments = vec![TrackSegment { points }].into();
        t.props.description = "original description".into();
        recompute_track_stats(t);
        let original = state.tracks[0].clone();
        state.selection.points.insert((1,0,9));
        let mut plan = state.apply_cleanup(1).unwrap();
        state.apply_cleanup_review(1,&mut plan);
        assert!(plan.notices.contains(&CleanupNotice::Duplicates(1)));
        assert_eq!(state.tracks[0].segments[0].points.len(),12);
        assert_eq!(state.tracks[0].props.description,original.props.description);
        assert_eq!(state.tracks[0].name,original.name);
        assert_eq!(state.tracks[0].id,original.id);
        assert_eq!(state.tracks[0].segments[0].points[4].ele,Some(4.125));
        assert!(state.selection.points.is_empty());
        assert_eq!(state.undo_stack.len(),1);
        assert!(state.track_centers[0].is_some());
        assert_eq!(original.segments[0].points.len(),13);
        assert!(state.history_step(false).unwrap().is_some());
        assert_eq!(state.tracks[0].segments[0].points.len(),13);
        assert!(state.history_step(true).unwrap().is_some());
        assert_eq!(state.tracks[0].segments[0].points.len(),12);
        // Re-running healthy cleanup does not add a history step.
        assert!(state.apply_cleanup(1).unwrap().history.is_none());
        assert_eq!(state.undo_stack.len(),1);
    }

    #[test]
    fn ordinary_cleanup_review_is_selection_only_and_managed_targets_are_guarded() {
        use foxy_core::domain::{TrackPoint, TrackSegment, recompute_track_stats};
        use cleanup::CleanupReview;
        use TrackListEditError::*;
        let mut state = history_fixture();
        let t = Arc::make_mut(&mut state.tracks[0]);
        t.segments = (0..4).map(|i| TrackSegment { points: vec![TrackPoint {
            lat: 0.0, lon: i as f64 * 0.00002, ele: None, time: Some(i as f64 * 5.0), hdop: None, speed_m_s: None,
        }] }).collect();
        recompute_track_stats(t);
        let original = state.tracks[0].clone();
        state.selection.points.insert((2,0,0));
        let mut plan = state.apply_cleanup(1).unwrap();
        assert_eq!(plan.review,Some(CleanupReview::Joins));
        state.apply_cleanup_review(1,&mut plan);
        assert_eq!(state.selection.points,HashSet::from([(1,0,0),(1,1,0),(1,2,0),(1,3,0)]));
        assert!(Arc::ptr_eq(&original,&state.tracks[0]));
        assert!(state.undo_stack.is_empty());
        assert!(matches!(state.apply_cleanup(999),Err(StaleGeometry)));
        let flags = desktop_session::ViewFlags { grid:true,utm:false,labels:true,wiki:true, area_labels: true,dem:false,dark:false };
        let mut metadata = desktop_session::snapshot(&state, default_camera(), flags, None, None).unwrap();
        metadata.sync_track_slots.insert(1,0);
        state.session_metadata = Some(metadata);
        assert!(!state.cleanup_allowed(1));
        assert!(matches!(state.apply_cleanup(1),Err(ProtectedTrack)));
        state.cleanup_diagnostics = true;
        assert!(state.cleanup_allowed(1)); // read-only expert route only
        assert!(matches!(state.apply_cleanup(1),Err(ProtectedTrack)));
        state.session_metadata.as_mut().unwrap().sync_track_slots.clear();
        Arc::make_mut(&mut state.tracks[0]).source = FileSource::Synced { path: "managed.plt".into() };
        state.cleanup_diagnostics = false;
        assert!(!state.cleanup_allowed(1));
        assert!(matches!(state.apply_cleanup(1),Err(ProtectedTrack)));
        Arc::make_mut(&mut state.tracks[0]).area = Some(foxy_core::domain::AreaKind::Polygon);
        assert!(matches!(state.apply_cleanup(1),Err(RequiresLine)));
        assert!(state.undo_stack.is_empty());
    }

    #[test]
    fn expert_cleanup_is_launch_only_and_menu_distinguishes_protected_tracks() {
        use desktop_context::{Command,Menu};
        assert!(!options([]).unwrap().cleanup_diagnostics);
        assert!(options([OsString::from("--cleanup")]).unwrap().cleanup_diagnostics);
        assert!(options(["--tracklist-bench","30","--cleanup"].map(OsString::from)).is_err());
        let state = history_fixture();
        let t = &state.tracks[0];
        let normal = Menu::track(t,None,true,true,false);
        assert!(normal.rows().iter().any(|r| r.action == Command::Clean as i32 && r.label.as_str() == "Clean" && r.available));
        assert_eq!(Menu::track(t,None,true,false,false).allowed(Command::Clean as i32),None);
        let expert = Menu::track(t,None,true,false,true);
        assert!(expert.rows().iter().any(|r| r.action == Command::Clean as i32 && r.label.as_str() == "Inspect track" && r.available));
    }

    #[test]
    fn tracklist_target_uses_full_id_and_rejects_missing_or_area_objects() {
        let mut state = history_fixture();
        let id = u64::MAX - 1;
        Arc::make_mut(&mut state.tracks[0]).id = id;
        Arc::make_mut(&mut state.tracks[0]).visible = false;
        assert!(Arc::ptr_eq(&state.tracklist_target(id).unwrap(), &state.tracks[0]));
        assert!(state.tracklist_target(999).is_none());
        Arc::make_mut(&mut state.tracks[0]).area = Some(foxy_core::domain::AreaKind::Polygon);
        assert!(state.tracklist_target(id).is_none());
        assert!(state.selection.tracks.is_empty());
        assert!(state.undo_stack.is_empty());
    }

    #[test]
    fn context_pick_is_nearest_wpt_then_reference_then_track_and_never_selects() {
        use desktop_context::{Command,Target};
        let (mut state,v,c)=map_selection_fixture();
        let mut farther=(*state.waypoints[0]).clone();
        farther.id=9; farther.lon=0.001;
        state.waypoints.insert(0,Arc::new(farther));
        let pointer=(400.0,300.0);
        let menu=state.context_at(v,c,pointer,true,||panic!("WPT priority"),||panic!("WPT priority"),||panic!("WPT priority")).unwrap();
        assert_eq!(menu.target,Target::Object{track:false,id:8});
        assert_eq!(menu.coordinate_text(),"0.000000 0.000000");
        assert_eq!(menu.allowed(Command::ProjectWaypoint as i32),Some(Command::ProjectWaypoint));
        assert!(state.selection.tracks.is_empty() && state.selection.waypoints.is_empty());
        assert_eq!(state.map_hit_index.cached_tracks(),0);
        state.waypoints.clear();
        let menu=state.context_at(v,c,pointer,true,||Some(WikiPoint{name:"Grid".into(),lat:1.0,lon:2.0}),
            ||panic!("grid priority"),||panic!("grid priority")).unwrap();
        assert_eq!(menu.target,Target::Reference);
        assert_eq!(menu.coordinate_text(),"1.000000 2.000000");
        assert_eq!(state.map_hit_index.cached_tracks(),0);
        let menu=state.context_at(v,c,pointer,true,||None,
            ||Some(WikiPoint{name:"Wiki".into(),lat:3.0,lon:4.0}),||panic!("Wiki priority")).unwrap();
        assert_eq!(menu.target,Target::Reference);
        assert_eq!(menu.coordinate_text(),"3.000000 4.000000");
        assert_eq!(state.map_hit_index.cached_tracks(),0);
        let menu=state.context_at(v,c,(400.0,303.0),true,||None,||None,||panic!("track priority")).unwrap();
        assert_eq!(menu.target,Target::Object{track:true,id:1});
        assert_eq!(menu.coordinates,desktop_context::map_coordinates(v,c,(400.0,303.0)));
        assert_ne!(menu.coordinate_text(),"0.000000 0.000000");
        assert_eq!(menu.allowed(Command::TrackList as i32),Some(Command::TrackList));
        assert_eq!(menu.allowed(Command::Clean as i32),Some(Command::Clean));
        assert_eq!(menu.allowed(Command::Fit as i32),Some(Command::Fit));
        assert!(state.selection.tracks.is_empty() && state.selection.waypoints.is_empty());
        assert!(state.undo_stack.is_empty());
        let place=desktop_context::PlaceTarget{id:42,name:"Place".into()};
        let menu=state.context_at(v,c,(10.0,10.0),true,||None,||None,||Some(place.clone())).unwrap();
        assert_eq!(menu.target,Target::Map(Some(place)));
        state.map_context=Some(menu);
        assert!(state.take_map_context(Command::WikimapiaInfo as i32).is_some());
        assert!(state.take_map_context(Command::WikimapiaInfo as i32).is_none());
    }

    #[test]
    fn map_context_blocks_sync_deletion_hidden_targets_and_disabled_actions() {
        use desktop_context::{Command,Target};
        let (mut state,v,c)=map_selection_fixture();
        state.waypoints.clear();
        Arc::make_mut(&mut state.tracks[0]).source=FileSource::Synced{path:"synced.plt".into()};
        let menu=state.context_at(v,c,(400.0,300.0),false,||None,||None,||None).unwrap();
        assert_eq!(menu.target,Target::Object{track:true,id:1});
        assert_eq!(menu.allowed(Command::Delete as i32),None);
        state.map_context=Some(menu);
        assert!(state.take_map_context(Command::Delete as i32).is_none());
        let menu=state.context_at(v,c,(400.0,300.0),false,||None,||None,||None).unwrap();
        state.map_context=Some(menu);
        Arc::make_mut(&mut state.tracks[0]).visible=false;
        assert!(state.take_map_context(Command::Properties as i32).is_none());
        assert!(state.map_context.is_none());
    }

    #[test]
    fn map_context_navigation_and_dispatch_protect_sync_slot_targets() {
        use desktop_context::Command;
        let (mut state,v,c)=map_selection_fixture();
        let flags=desktop_session::ViewFlags { grid:true,utm:false,labels:true,wiki:true, area_labels: true,dem:false,dark:false };
        let mut metadata=desktop_session::snapshot(&state,c,flags,None,None).unwrap();
        // A known source and ordinal can be dismissed. A slot without its
        // source path cannot. No change is made until confirmation.
        let menu=state.context_at(v,c,(450.0,300.0),false,||None,||None,||None).unwrap();
        assert_eq!(menu.allowed(Command::Delete as i32),Some(Command::Delete));
        state.map_context=Some(menu);
        metadata.sync_track_slots.insert(1,1);
        metadata.sync_waypoint_slots.insert(8,2);
        state.session_metadata=Some(metadata);
        assert!(state.take_map_context(Command::Delete as i32).is_some());
        let menu=state.context_at(v,c,(400.0,300.0),false,||None,||None,||None).unwrap();
        assert_eq!(menu.allowed(Command::Delete as i32),None);
        assert_eq!(menu.navigate(-1,2),Command::ProjectWaypoint as i32);
        assert_eq!(menu.navigate(Command::ProjectWaypoint as i32,1),Command::CopyCoordinates as i32);
        state.map_context=Some(menu);
        assert!(state.take_map_context(Command::Delete as i32).is_none());
        assert_eq!(state.tracks.len(),2);
        assert_eq!(state.waypoints.len(),1);
        assert!(state.undo_stack.is_empty());
    }

    #[test]
    fn context_track_edit_explicitly_replaces_scope_and_clears_old_vertex_selection() {
        let (mut state, _, _) = map_selection_fixture();
        state.selection.tracks.extend([1, 2]);
        state.selection.waypoints.insert(8);
        state.selection.points.extend([(1,0,0),(2,0,0)]);
        state.publish_selection();
        let old_token = state.map_vertex_token().unwrap();
        let original = state.tracks.clone();
        assert_eq!(state.begin_context_track_edit(2), Some(false));
        assert_eq!(state.selection.tracks, HashSet::from([2]));
        assert!(state.selection.points.is_empty());
        assert!(state.selection.waypoints.is_empty());
        assert!(state.map_vertex_scope(&old_token.to_string()).is_none());
        let token = state.map_vertex_token().unwrap();
        assert_eq!(state.map_vertex_scope(&token.to_string()), Some(HashSet::from([2])));
        assert!(state.tracks.iter().zip(&original).all(|(a,b)| Arc::ptr_eq(a,b)));
        assert!(state.undo_stack.is_empty());
        // Explicitly editing the same track starts a fresh gesture scope.
        assert_eq!(state.begin_context_track_edit(2), Some(false));
        assert!(state.map_vertex_scope(&token.to_string()).is_none());
    }

    #[test]
    fn context_track_edit_reveals_hidden_track_without_geometry_change_or_history() {
        let (mut state, _, _) = map_selection_fixture();
        Arc::make_mut(&mut state.tracks[0]).visible = false;
        let original = state.tracks[0].clone();
        let other = state.tracks[1].clone();
        assert_eq!(state.begin_context_track_edit(1), Some(true));
        assert!(state.tracks[0].visible);
        assert_eq!(state.tracks[0].segments.identity(), original.segments.identity());
        assert_eq!(state.tracks[0].segments[0].points[0].lon, original.segments[0].points[0].lon);
        assert!(Arc::ptr_eq(&state.tracks[1], &other));
        assert_eq!(state.selection.tracks, HashSet::from([1]));
        assert!(state.map_vertex_token().is_some());
        assert!(state.undo_stack.is_empty());
    }

    #[test]
    fn context_track_edit_rejects_protected_area_empty_and_missing_targets() {
        let (mut state, _, c) = map_selection_fixture();
        state.selection.tracks.insert(2);
        state.selection.points.insert((2,0,0));
        let flags=desktop_session::ViewFlags { grid:true,utm:false,labels:true,wiki:true, area_labels: true,dem:false,dark:false };
        let mut metadata=desktop_session::snapshot(&state,c,flags,None,None).unwrap();
        metadata.sync_track_slots.insert(1,1);
        state.session_metadata=Some(metadata);
        assert_eq!(state.begin_context_track_edit(1), None);
        state.session_metadata=None;
        Arc::make_mut(&mut state.tracks[0]).source=FileSource::Synced{path:"synced.plt".into()};
        assert_eq!(state.begin_context_track_edit(1), None);
        Arc::make_mut(&mut state.tracks[0]).source=FileSource::New;
        Arc::make_mut(&mut state.tracks[0]).area=Some(foxy_core::domain::AreaKind::Polygon);
        assert_eq!(state.begin_context_track_edit(1), None);
        Arc::make_mut(&mut state.tracks[0]).area=None;
        Arc::make_mut(&mut state.tracks[0]).segments.clear();
        assert_eq!(state.begin_context_track_edit(1), None);
        assert_eq!(state.begin_context_track_edit(999), None);
        assert_eq!(state.selection.tracks, HashSet::from([2]));
        assert_eq!(state.selection.points, HashSet::from([(2,0,0)]));
        assert!(state.undo_stack.is_empty());
    }

    #[test]
    fn context_track_edit_menu_revalidates_captured_target_and_protection() {
        use desktop_context::{Command,Menu};
        let (mut state, _, c) = map_selection_fixture();
        let action=Command::EditTrack as i32;
        let menu=Menu::track(&state.tracks[0],None,false,true,false);
        assert_eq!(menu.allowed(action),Some(Command::EditTrack));
        state.map_context=Some(menu);
        assert!(state.take_map_context(action).is_some());
        assert!(state.take_map_context(action).is_none());
        let menu=Menu::track(&state.tracks[0],None,true,true,false);
        state.map_context=Some(menu);
        let flags=desktop_session::ViewFlags { grid:true,utm:false,labels:true,wiki:true, area_labels: true,dem:false,dark:false };
        let mut metadata=desktop_session::snapshot(&state,c,flags,None,None).unwrap();
        metadata.sync_track_slots.insert(1,1);
        state.session_metadata=Some(metadata);
        assert!(state.take_map_context(action).is_none());
        assert_eq!(Menu::track(&state.tracks[0],None,true,false,false).allowed(action),None);
        state.session_metadata=None;
        state.map_context=Some(Menu::track(&state.tracks[0],None,true,true,false));
        Arc::make_mut(&mut state.tracks[0]).visible=false;
        assert!(state.take_map_context(action).is_none());
    }

    #[test]
    fn map_context_area_has_area_commands_instead_of_track_editor_commands() {
        use desktop_context::{Command,Menu};
        let (mut state,_,_)=map_selection_fixture();
        Arc::make_mut(&mut state.tracks[0]).area=Some(foxy_core::domain::AreaKind::Polygon);
        let menu=Menu::track(&state.tracks[0],Some((0.0,0.0)),true,true,false);
        let rows=menu.rows();
        assert!(rows.iter().any(|r|r.action==Command::EditArea as i32 && !r.available));
        assert!(rows.iter().any(|r|r.action==Command::AreaToTrack as i32 && r.available));
        assert_eq!(Menu::track(&state.tracks[0],None,true,false,false).allowed(Command::AreaToTrack as i32),None);
        assert!(!rows.iter().any(|r|r.action==Command::TrackList as i32 || r.action==Command::Split as i32 || r.action==Command::EditTrack as i32 || r.action==Command::Clean as i32));
    }

    #[test]
    fn map_pick_priorities_update_the_same_selection_and_rows_without_history() {
        let (mut state,v,c) = map_selection_fixture();
        // WPT has priority and does not build the track index.
        assert_eq!(state.select_map_at(v,c,400.0,300.0,false,false),Some((false,8,true)));
        assert_eq!(state.map_hit_index.cached_tracks(),0);
        assert!(state.waypoint_rows.row_data(0).unwrap().selected);
        assert_eq!(state.select_map_at(v,c,450.0,300.0,false,true),Some((true,1,true)));
        assert_eq!(state.selection.tracks,HashSet::from([1]));
        assert_eq!(state.selection.waypoints,HashSet::from([8]));
        assert!(state.track_rows.row_data(0).unwrap().selected);
        assert_eq!(state.select_map_at(v,c,450.0,300.0,true,true),Some((true,1,false)));
        assert!(!state.track_rows.row_data(0).unwrap().selected);
        assert!(state.waypoint_rows.row_data(0).unwrap().selected);
        assert!(state.undo_stack.is_empty() && state.redo_stack.is_empty());
    }

    #[test]
    fn map_pick_ignores_sidebar_filter_but_respects_eye_and_viewport() {
        let (mut state,v,c) = map_selection_fixture();
        state.tracks_query = "Track 2".into();
        publish_rows(&state.track_rows, filtered_rows(state.tracks.iter().map(|t| (t.id,t.name.as_str(),t.visible)), &state.tracks_query, &state.selection.tracks));
        assert_eq!(state.track_rows.row_count(),1);
        assert_eq!(state.select_map_at(v,c,450.0,300.0,false,false),Some((true,1,true)));
        assert_eq!(state.tracks_query,"Track 2");
        assert!(!state.track_rows.row_data(0).unwrap().selected);
        Arc::make_mut(&mut state.tracks[0]).visible = false;
        assert_eq!(state.select_map_at(v,c,450.0,300.0,false,false),None);
        assert_eq!(state.select_map_at(v,c,f64::NAN,300.0,false,false),None);
        assert_eq!(state.select_map_at(v,c,800.0,300.0,false,false),None);
        // The gesture owner decides whether to clear a valid empty click.
        assert_eq!(state.selection.tracks,HashSet::from([1]));
        assert!(state.select_all_or_clear(false, false));
        assert!(state.selection.tracks.is_empty());
    }

    #[test]
    fn global_select_all_shortcut_never_expands_vertex_editor_scope() {
        let (mut state, _, _) = map_selection_fixture();
        state.selection.tracks.insert(1);
        state.selection.points.extend([(1,0,0), (2,0,0)]);
        state.selection.waypoints.insert(8);
        state.publish_selection();
        let token = state.map_vertex_token().unwrap();
        assert!(!state.select_all_or_clear(true, true));
        assert_eq!(state.selection.tracks, HashSet::from([1]));
        assert_eq!(state.selection.points, HashSet::from([(1,0,0), (2,0,0)]));
        assert_eq!(state.selection.waypoints, HashSet::from([8]));
        assert_eq!(state.map_vertex_token(), Some(token));
        assert_eq!(state.map_vertex_scope(&token.to_string()), Some(HashSet::from([1])));
        // Explicit global clear remains safe even in D; the old token dies.
        assert!(state.select_all_or_clear(false, true));
        assert!(state.selection.tracks.is_empty());
        assert!(state.selection.points.is_empty());
        assert!(state.selection.waypoints.is_empty());
        assert!(state.map_vertex_scope(&token.to_string()).is_none());
        // Outside D, the existing select-all shortcut still works.
        assert!(state.select_all_or_clear(true, false));
        assert_eq!(state.selection.tracks, HashSet::from([1,2]));
        assert_eq!(state.selection.waypoints, HashSet::from([8]));
        assert!(state.selection.points.is_empty());
        assert!(state.undo_stack.is_empty() && state.redo_stack.is_empty());
    }

    #[test]
    fn cleanup_shortcut_requires_a_single_live_eligible_track() {
        let (mut state, _, camera) = map_selection_fixture();
        assert_eq!(state.selected_cleanup_target(), None);
        state.selection.tracks.extend([1,2]);
        assert_eq!(state.selected_cleanup_target(), None);
        state.selection.tracks.remove(&2);
        assert_eq!(state.selected_cleanup_target(), Some(1));
        state.tracks_query = "not in filter".into();
        assert_eq!(state.selected_cleanup_target(), Some(1));
        let flags = desktop_session::ViewFlags { grid:true,utm:false,labels:true,wiki:true, area_labels: true,dem:false,dark:false };
        let mut metadata = desktop_session::snapshot(&state, camera, flags, None, None).unwrap();
        metadata.sync_track_slots.insert(1,1);
        state.session_metadata = Some(metadata);
        assert_eq!(state.selected_cleanup_target(), None);
        // The opt-in expert shortcut may inspect, not edit, a managed track.
        state.cleanup_diagnostics = true;
        assert_eq!(state.selected_cleanup_target(), Some(1));
        state.cleanup_diagnostics = false;
        state.session_metadata = None;
        Arc::make_mut(&mut state.tracks[0]).source = FileSource::Synced { path:"managed.plt".into() };
        assert_eq!(state.selected_cleanup_target(), None);
        state.cleanup_diagnostics = true;
        assert_eq!(state.selected_cleanup_target(), Some(1));
        Arc::make_mut(&mut state.tracks[0]).area = Some(foxy_core::domain::AreaKind::Polygon);
        assert_eq!(state.selected_cleanup_target(), None);
        state.selection.tracks = HashSet::from([999]);
        assert_eq!(state.selected_cleanup_target(), None);
        assert!(state.undo_stack.is_empty());
    }

    #[test]
    fn vertex_gesture_rejects_changed_transform_and_rectangle_clamps_end() {
        let v = Viewport::new(800.0,600.0,1.25).unwrap();
        let c = Camera::from_lat_lon(0.0,0.0,13.0).unwrap();
        let start = (400.0,300.0);
        let press = VertexGesture { viewport:v, camera:c, start, revision:5 };
        let mut moved = c;
        moved.pan_by(1.0,0.0);
        assert!(press != VertexGesture { camera:moved, ..press });
        assert!(press.current(v,c,5));
        assert!(!press.current(v,moved,5));
        assert!(!press.current(v,c,6));
        assert_eq!(press.delta((405.0,294.0)),(5.0,-6.0));
        assert!(press != VertexGesture { viewport:Viewport::new(800.0,600.0,2.0).unwrap(), ..press });
        assert!(press != VertexGesture { revision:6, ..press });
        assert!(press != VertexGesture { start:(401.0,300.0), ..press });
        let rect = map_drag_rect(v,start,(-100.0,900.0)).unwrap();
        assert_eq!(rect,QueryRect::from_corners(start,(0.0,600.0)).unwrap());
        assert!(map_drag_rect(v,(800.0,300.0),start).is_none());
        assert!(map_drag_rect(v,start,(f64::NAN,0.0)).is_none());
    }

    #[test]
    fn vertex_marquee_without_valid_scope_never_clears_selection_or_builds_index() {
        let (mut state,v,c) = map_selection_fixture();
        state.selection.points.insert((1,0,0));
        assert!(state.map_vertex_hit(v,c,400.0,300.0,"0").is_none());
        assert!(!state.select_map_vertex_rect(v,c,(10.0,10.0),(790.0,590.0),"0",false,false));
        assert!(state.selection.points.contains(&(1,0,0)));
        assert_eq!(state.map_hit_index.cached_tracks(),0);
        assert!(state.undo_stack.is_empty() && state.redo_stack.is_empty());
    }

    #[test]
    fn standalone_vertex_scope_rejects_stale_events_and_hidden_or_area_tracks() {
        let (mut state,v,c)=map_selection_fixture();
        assert_eq!(state.map_vertex_token(),None);
        state.selection.tracks.insert(1);
        assert!(state.sync_map_vertices());
        let token=state.map_vertex_token().unwrap();
        assert_eq!(token % 2,1);
        assert_eq!(state.map_vertex_scope(&token.to_string()),Some(HashSet::from([1])));
        assert!(state.map_vertex_scope(&(token-1).to_string()).is_none());
        assert!(!state.sync_map_vertices());
        state.selection.tracks.insert(2);
        assert!(state.map_vertex_scope(&token.to_string()).is_none());
        assert!(!state.select_map_vertex_rect(v,c,(10.0,10.0),(790.0,590.0),&token.to_string(),false,false));
        state.sync_map_vertices();
        state.selection.tracks.remove(&2);
        state.sync_map_vertices();
        let next=state.map_vertex_token().unwrap();
        assert_ne!(token,next);
        assert!(state.map_vertex_scope(&token.to_string()).is_none());
        Arc::make_mut(&mut state.tracks[0]).visible=false;
        assert!(state.map_vertex_scope(&next.to_string()).is_none());
        state.sync_map_vertices();
        Arc::make_mut(&mut state.tracks[0]).visible=true;
        Arc::make_mut(&mut state.tracks[0]).area=Some(foxy_core::domain::AreaKind::Polygon);
        state.sync_map_vertices();
        assert_eq!(state.map_vertex_token(),None);
        assert!(state.undo_stack.is_empty());
    }

    #[test]
    fn standalone_click_range_and_marquee_share_selection_and_raster_mask() {
        use foxy_core::map::hit::{VertexRef,vertex_position};
        use foxy_render::vertices::VertexMask;
        let (mut state,v,c)=map_selection_fixture();
        state.selection.tracks.insert(1);
        state.selection.points.insert((2,0,0));
        state.publish_selection();
        let token=state.map_vertex_token().unwrap().to_string();
        let left=vertex_position(&state.tracks[0],VertexRef::from((1,0,0)),c.projection(v)).unwrap();
        let right=vertex_position(&state.tracks[0],VertexRef::from((1,0,1)),c.projection(v)).unwrap();
        assert!(state.select_map_vertex(v,c,left.0,left.1,&token,false,false));
        assert_eq!(state.selection.points,HashSet::from([(1,0,0),(2,0,0)]));
        assert!(matches!(state.map_vertices.marker_masks()[0],VertexMask::Bits(_)));
        assert!(state.select_map_vertex(v,c,right.0,right.1,&token,false,true));
        assert_eq!(state.selection.points,HashSet::from([(1,0,0),(1,0,1),(2,0,0)]));
        assert!(matches!(state.map_vertices.marker_masks()[0],VertexMask::All));
        let marker=state.map_vertices.marker_sources().remove(0);
        assert_eq!(marker.selected_count,2);
        assert!(marker.anchor.is_none());
        assert!(state.select_map_vertex(v,c,left.0,left.1,&token,true,false));
        assert!(!state.selection.points.contains(&(1,0,0)));
        assert!(state.select_map_vertex_rect(v,c,(left.0-2.0,left.1-2.0),(left.0+2.0,left.1+2.0),&token,true,false));
        assert_eq!(state.map_vertices.marker_sources().remove(0).selected_count,2);
        assert!(state.select_map_vertex_rect(v,c,(right.0-2.0,right.1-2.0),(right.0+2.0,right.1+2.0),&token,true,true));
        assert_eq!(state.selection.points,HashSet::from([(1,0,0),(2,0,0)]));
        assert!(state.select_map_vertex(v,c,400.0,300.0,&token,false,false));
        assert_eq!(state.selection.points,HashSet::from([(2,0,0)]));
        assert!(matches!(state.map_vertices.marker_masks()[0],VertexMask::None));
        assert_eq!(state.map_vertex_token().unwrap().to_string(),token);
        assert!(state.undo_stack.is_empty());
        assert!(state.tracklist.active_track_id().is_none());
    }

    #[test]
    fn map_edge_insert_selects_exact_new_point_and_is_one_history_step() {
        let (mut state,v,c) = map_selection_fixture();
        for t in &mut state.tracks {
            foxy_core::domain::recompute_track_stats(Arc::make_mut(t));
        }
        // An unselected parallel track is nearer to the pointer than the
        // selected track. It must not steal the insertion target.
        let other_track = Arc::make_mut(&mut state.tracks[1]);
        for p in &mut other_track.segments[0].points { p.lat = -0.001; }
        foxy_core::domain::recompute_track_stats(other_track);
        state.selection.tracks.insert(1);
        state.selection.points.extend([(1,0,1),(2,0,0)]);
        state.sync_map_vertices();
        let revision = state.map_vertex_token().unwrap().to_string();
        let old = state.tracks[0].clone();
        let other = state.tracks[1].clone();
        let vertex = state.apply_map_vertex_insert(v,c,(400.0,306.0),&revision).unwrap().unwrap();
        assert_eq!(vertex, foxy_core::map::hit::VertexRef::from((1,0,1)));
        let inserted = vertex.resolve(&state.tracks[0]).unwrap();
        assert!(inserted.lat.abs()<1e-9 && inserted.lon.abs()<1e-9);
        assert_eq!(state.tracks[0].cached_points,old.cached_points+1);
        assert_eq!(state.selection.tracks,HashSet::from([1]));
        assert_eq!(state.selection.points,HashSet::from([(1,0,1),(2,0,0)]));
        assert!(Arc::ptr_eq(&state.tracks[1], &other));
        assert_eq!(state.undo_stack.len(),1);
        assert!(state.map_vertex_scope(&revision).is_none());
        state.sync_map_vertices();
        state.map_vertices.anchor_inserted(vertex);
        assert!(state.map_vertex_scope(&revision).is_none());
        assert_eq!(state.map_vertices.marker_sources()[0].selected_count,1);
        assert_eq!(state.history_step(false).unwrap().as_deref(),Some("vertex-insert"));
        assert_eq!(state.tracks[0].cached_points,old.cached_points);
        assert_eq!(state.history_step(true).unwrap().as_deref(),Some("vertex-insert"));
        assert_eq!(state.tracks[0].cached_points,old.cached_points+1);
    }

    #[test]
    fn map_edge_insert_rejects_vertex_misses_protected_and_stale_scope() {
        use foxy_core::map::hit::{VertexRef,vertex_position};
        let (mut state,v,c) = map_selection_fixture();
        state.selection.tracks.insert(1);
        state.sync_map_vertices();
        let revision = state.map_vertex_token().unwrap().to_string();
        let source = state.tracks[0].clone();
        let endpoint = vertex_position(&source,VertexRef::from((1,0,0)),c.projection(v)).unwrap();
        assert_eq!(state.apply_map_vertex_insert(v,c,endpoint,&revision),Ok(None));
        assert_eq!(state.apply_map_vertex_insert(v,c,(400.0,242.0),&revision),Ok(None));
        assert!(Arc::ptr_eq(&state.tracks[0],&source));
        Arc::make_mut(&mut state.tracks[0]).source = FileSource::Synced { path:"remote.plt".into() };
        assert_eq!(state.apply_map_vertex_insert(v,c,(400.0,300.0),&revision),Err(TrackListEditError::StaleGeometry));
        state.sync_map_vertices();
        let revision = state.map_vertex_token().unwrap().to_string();
        assert_eq!(state.apply_map_vertex_insert(v,c,(400.0,300.0),&revision),Err(TrackListEditError::ProtectedTrack));
        assert!(state.undo_stack.is_empty() && state.redo_stack.is_empty());
    }

    #[test]
    fn standalone_drag_reuses_coordinate_transaction_and_revokes_old_scope() {
        use foxy_core::map::hit::{VertexRef,vertex_position};
        let (mut state,v,c)=map_selection_fixture();
        state.selection.tracks.insert(1);
        state.selection.points.extend([(1,0,0),(1,0,1),(2,0,0)]);
        state.publish_selection();
        let source=state.tracks[0].clone();
        let other=state.tracks[1].clone();
        let start=vertex_position(&source,VertexRef::from((1,0,0)),c.projection(v)).unwrap();
        let token=state.map_vertex_token().unwrap();
        let press=VertexGesture{viewport:v,camera:c,start,revision:token};
        let plan=state.begin_vertex_move(press,false).unwrap();
        assert_eq!(plan.len(),2);
        assert!(state.undo_stack.is_empty());
        let (moved,count)=state.apply_vertex_move(&plan,(0.00001,-0.00001)).unwrap();
        let moved=&moved[0];
        assert_eq!(count,2);
        assert_ne!(moved.segments[0].points[0].lon,source.segments[0].points[0].lon);
        assert!(Arc::ptr_eq(&other,&state.tracks[1]));
        assert_eq!(state.undo_stack.len(),1);
        let sources=state.standalone_vertex_sources();
        state.map_vertices.sync_coordinate_edit(&sources,&state.selection);
        assert!(state.map_vertex_scope(&token.to_string()).is_none());
        assert_eq!(state.map_vertices.marker_sources().remove(0).selected_count,2);
        assert_eq!(state.history_step(false).unwrap().as_deref(),Some("vertex-move"));
        assert_eq!(state.tracks[0].segments[0].points[0].lon,source.segments[0].points[0].lon);
        assert!(state.map_vertex_token().is_none());
        state.sync_map_vertices();
        assert_ne!(state.map_vertex_token(),Some(token));
        assert_eq!(state.history_step(true).unwrap().as_deref(),Some("vertex-move"));
        assert_eq!(state.tracks[0].segments[0].points[0].lon,moved.segments[0].points[0].lon);
    }

    #[test]
    fn standalone_protected_source_is_inspectable_but_not_movable() {
        use foxy_core::map::hit::{VertexRef,vertex_position};
        let (mut state,v,c)=map_selection_fixture();
        state.selection.tracks.insert(1);
        Arc::make_mut(&mut state.tracks[0]).source=FileSource::Synced{path:"remote.plt".into()};
        state.sync_map_vertices();
        let start=vertex_position(&state.tracks[0],VertexRef::from((1,0,0)),c.projection(v)).unwrap();
        let revision=state.map_vertex_token().unwrap();
        assert!(state.select_map_vertex(v,c,start.0,start.1,&revision.to_string(),false,false));
        let press=VertexGesture{viewport:v,camera:c,start,revision};
        assert!(matches!(state.begin_vertex_move(press,false),Err(TrackListEditError::ProtectedTrack)));
        assert!(state.selection.points.contains(&(1,0,0)));
        assert!(state.undo_stack.is_empty());
    }

    #[test]
    fn multi_vertex_range_rectangle_and_click_are_scoped_to_selected_lines() {
        use foxy_core::map::hit::{VertexRef,vertex_position};
        use foxy_render::vertices::VertexMask;
        let (mut state,v,c)=map_selection_fixture();
        state.selection.tracks.extend([1,2]); state.publish_selection();
        let token=state.map_vertex_token().unwrap().to_string();
        assert_eq!(state.map_vertex_scope(&token),Some(HashSet::from([1,2])));
        assert_eq!(state.map_vertices.marker_sources().len(),2);
        let a=vertex_position(&state.tracks[0],VertexRef::from((1,0,1)),c.projection(v)).unwrap();
        let b=vertex_position(&state.tracks[1],VertexRef::from((2,0,0)),c.projection(v)).unwrap();
        assert!(state.select_map_vertex(v,c,a.0,a.1,&token,false,false));
        assert!(state.select_map_vertex(v,c,b.0,b.1,&token,false,true));
        assert_eq!(state.selection.points,HashSet::from([(1,0,1),(2,0,0)]));
        assert!(state.map_vertices.marker_masks().iter().all(|m|matches!(m,VertexMask::Bits(_))));
        assert!(state.select_map_vertex_rect(v,c,(270.0,230.0),(530.0,310.0),&token,false,false));
        assert_eq!(state.selection.points.len(),4);
        assert!(state.map_vertices.marker_masks().iter().all(|m|matches!(m,VertexMask::All)));
        assert!(state.select_map_vertex_rect(v,c,(270.0,230.0),(530.0,255.0),&token,false,true));
        assert_eq!(state.selection.points,HashSet::from([(1,0,0),(1,0,1)]));
        assert!(state.select_map_vertex(v,c,b.0,b.1,&token,false,false));
        assert_eq!(state.selection.points,HashSet::from([(2,0,0)]));
        assert!(state.undo_stack.is_empty());
    }

    #[test]
    fn no_selected_track_means_no_vertex_scope_or_hit_index_work() {
        let (mut state,v,c)=map_selection_fixture();
        // Existing dormant vertex selection must not implicitly select a track.
        state.selection.points.insert((2,0,0));
        state.selection.waypoints.insert(8);
        state.sync_map_vertices();
        assert_eq!(state.map_vertex_token(),None);
        assert!(state.map_vertices.marker_sources().is_empty());
        for (append,subtract) in [(false,false),(true,false),(false,true),(true,true)] {
            assert!(!state.select_map_vertex_rect(v,c,(270.0,230.0),(530.0,310.0),"1",append,subtract));
        }
        assert!(state.map_vertex_hit(v,c,283.0,300.0,"1").is_none());
        assert!(!state.select_map_vertex(v,c,283.0,300.0,"1",false,false));
        assert!(state.selection.tracks.is_empty());
        assert_eq!(state.selection.points,HashSet::from([(2,0,0)]));
        assert_eq!(state.selection.waypoints,HashSet::from([8]));
        assert_eq!(state.map_hit_index.cached_tracks(),0);
        assert!(state.undo_stack.is_empty() && state.redo_stack.is_empty());
    }

    #[test]
    fn vertex_gestures_never_enlarge_object_scope_or_touch_unselected_vertices() {
        use foxy_core::map::hit::{VertexRef,vertex_position};
        let (mut state,v,c)=map_selection_fixture();
        state.selection.tracks.insert(1);
        state.selection.points.insert((2,0,0));
        state.publish_selection();
        let token=state.map_vertex_token().unwrap();
        let revision=token.to_string();
        let other=vertex_position(&state.tracks[1],VertexRef::from((2,0,1)),c.projection(v)).unwrap();
        assert!(matches!(state.map_vertex_hit(v,c,other.0,other.1,&revision),Some(None)));
        for (ctrl,shift) in [(false,false),(true,false),(false,true)] {
            assert!(state.select_map_vertex(v,c,other.0,other.1,&revision,ctrl,shift));
            assert_eq!(state.selection.tracks,HashSet::from([1]));
            assert_eq!(state.selection.points,HashSet::from([(2,0,0)]));
        }
        for (append,subtract) in [(false,false),(true,false),(false,true)] {
            assert!(state.select_map_vertex_rect(v,c,(270.0,230.0),(530.0,310.0),&revision,append,subtract));
            assert_eq!(state.selection.tracks,HashSet::from([1]));
            assert!(state.selection.points.contains(&(2,0,0)));
            assert!(!state.selection.points.contains(&(2,0,1)));
            assert_eq!(state.selection.points.len(),if subtract {1}else{3});
        }
        let press=VertexGesture{viewport:v,camera:c,start:other,revision:token};
        assert!(matches!(state.begin_vertex_move(press,true),Err(TrackListEditError::StaleGeometry)));
        // An old gesture cannot be reused after deselecting the last track.
        state.selection.tracks.clear();
        assert!(state.map_vertex_scope(&revision).is_none());
        assert!(!state.select_map_vertex_rect(v,c,(270.0,230.0),(530.0,310.0),&revision,true,false));
        state.sync_map_vertices();
        assert!(state.map_vertex_token().is_none());
        assert!(state.selection.tracks.is_empty());
        assert_eq!(state.selection.points,HashSet::from([(2,0,0)]));
        assert!(state.undo_stack.is_empty());
    }

    #[test]
    fn hidden_or_area_only_selection_does_not_fall_back_to_other_tracks() {
        for area in [false,true] {
            let (mut state,v,c)=map_selection_fixture();
            if area {Arc::make_mut(&mut state.tracks[1]).area=Some(foxy_core::domain::AreaKind::Polygon);}
            else {Arc::make_mut(&mut state.tracks[1]).visible=false;}
            state.selection.tracks.insert(2);
            state.sync_map_vertices();
            assert!(state.map_vertex_token().is_none());
            assert!(!state.select_map_vertex_rect(v,c,(270.0,230.0),(530.0,310.0),"1",false,false));
            assert_eq!(state.selection.tracks,HashSet::from([2]));
            assert!(state.selection.points.is_empty());
            state.selection.tracks.insert(1);
            state.sync_map_vertices();
            let token=state.map_vertex_token().unwrap().to_string();
            assert_eq!(state.map_vertex_scope(&token),Some(HashSet::from([1])));
            assert!(state.select_map_vertex_rect(v,c,(270.0,230.0),(530.0,310.0),&token,false,false));
            assert_eq!(state.selection.tracks,HashSet::from([1,2]));
            assert_eq!(state.selection.points,HashSet::from([(1,0,0),(1,0,1)]));
        }
    }

    #[test]
    fn vertex_move_rejects_unselected_scope_and_deselection_before_commit() {
        use foxy_core::map::hit::VertexRef;
        use TrackListEditError::*;
        let mut state=tracklist_edit_fixture();
        state.selection.points.insert((1,0,0));
        let originals=state.tracks.clone();
        let points=state.selection.points.clone();
        let scope=HashSet::from([1,2]);
        let hit=VertexRef::from((1,0,0));
        let batch=desktop_map_vertices::VertexMoveBatch::new(&state.tracks,scope.clone(),
            &state.selection,hit,false, |_|false).unwrap();
        state.selection.tracks.remove(&2);
        assert!(matches!(desktop_map_vertices::VertexMoveBatch::new(&state.tracks,scope,
            &state.selection,hit,true, |_|false),Err(InvalidSelection)));
        assert!(!state.vertex_move_current(&batch));
        assert!(matches!(state.apply_vertex_move(&batch,(0.00001,0.0)),Err(InvalidSelection)));
        assert!(state.tracks.iter().zip(&originals).all(|(a,b)|Arc::ptr_eq(a,b)));
        assert_eq!(state.selection.tracks,HashSet::from([1]));
        assert_eq!(state.selection.points,points);
        assert!(state.undo_stack.is_empty() && state.redo_stack.is_empty());
        // A dormant point selection on the deselected track cannot join Ctrl drag.
        let single=desktop_map_vertices::VertexMoveBatch::new(&state.tracks,HashSet::from([1]),
            &state.selection,hit,true, |_|false).unwrap();
        assert_eq!(single.len(),1);
        state.apply_vertex_move(&single,(0.00001,0.0)).unwrap();
        assert!(Arc::ptr_eq(&state.tracks[1],&originals[1]));
        assert_eq!(state.selection.tracks,HashSet::from([1]));
        assert_eq!(state.selection.points,points);
        assert_eq!(state.undo_stack.len(),1);
    }

    #[test]
    fn multi_vertex_move_is_one_transaction_and_preserves_receiver_metadata() {
        use foxy_core::map::{hit::VertexRef,xyz::project_world};
        let mut state=tracklist_edit_fixture();
        state.selection.points.insert((1,0,0));
        let originals=state.tracks.clone();
        let batch=desktop_map_vertices::VertexMoveBatch::new(&state.tracks,HashSet::from([1,2]),
            &state.selection,VertexRef::from((1,0,0)),false, |_|false).unwrap();
        assert_eq!(batch.len(),2); assert_eq!(batch.plans().len(),2);
        let (moved,count)=state.apply_vertex_move(&batch,(0.00001,-0.00002)).unwrap();
        assert_eq!(count,2); assert_eq!(moved.len(),2);assert_eq!(state.undo_stack.len(),1);
        for (old,new) in originals.iter().zip(&state.tracks) {
            let p=&old.segments[0].points[0];let q=&new.segments[0].points[0];
            let a=project_world(p.lat,p.lon).unwrap();let b=project_world(q.lat,q.lon).unwrap();
            assert!((b.0-a.0-0.00001).abs()<1e-12 && (b.1-a.1+0.00002).abs()<1e-12);
            assert_eq!((p.ele,p.time,p.hdop,p.speed_m_s),(q.ele,q.time,q.hdop,q.speed_m_s));
            assert_eq!((old.id,&old.name,old.cached_points),(new.id,&new.name,new.cached_points));
            assert_eq!(old.segments.len(),new.segments.len());
        }
        assert_eq!(state.tracks[0].segments[0].points[1].lon,originals[0].segments[0].points[1].lon);
        assert_eq!(state.selection.points,HashSet::from([(1,0,0),(2,0,0)]));
        assert_eq!(state.history_step(false).unwrap().as_deref(),Some("vertex-move"));
        assert!(state.tracks.iter().zip(&originals).all(|(a,b)|a.segments[0].points[0].lon==b.segments[0].points[0].lon));
        assert_eq!(state.history_step(true).unwrap().as_deref(),Some("vertex-move"));
        assert!(state.tracks.iter().zip(&moved).all(|(a,b)|a.segments[0].points[0].lon==b.segments[0].points[0].lon));
    }

    #[test]
    fn multi_vertex_move_plain_replaces_ctrl_adds_and_protection_is_atomic() {
        use foxy_core::map::hit::VertexRef;
        use TrackListEditError::*;
        for ctrl in [false,true] {
            let mut state=tracklist_edit_fixture();
            let other=state.tracks[1].clone();
            let batch=desktop_map_vertices::VertexMoveBatch::new(&state.tracks,HashSet::from([1,2]),
                &state.selection,VertexRef::from((1,0,0)),ctrl, |_|false).unwrap();
            assert_eq!(batch.len(),if ctrl {2}else{1});
            state.apply_vertex_move(&batch,(0.00001,0.0)).unwrap();
            assert_eq!(Arc::ptr_eq(&other,&state.tracks[1]),!ctrl);
            assert_eq!(state.selection.points.contains(&(2,0,0)),ctrl);
        }
        let mut state=tracklist_edit_fixture();
        state.selection.points.insert((1,0,0));
        let batch=desktop_map_vertices::VertexMoveBatch::new(&state.tracks,HashSet::from([1,2]),
            &state.selection,VertexRef::from((1,0,0)),false, |_|false).unwrap();
        let originals=state.tracks.clone();
        assert!(matches!(desktop_map_vertices::VertexMoveBatch::new(&state.tracks,HashSet::from([1,2]),
            &state.selection,VertexRef::from((1,0,0)),false,|id|id==2),Err(ProtectedTrack)));
        let flags=desktop_session::ViewFlags {grid:true,utm:false,labels:true,wiki:true, area_labels: true,dem:false,dark:false};
        let mut metadata=desktop_session::snapshot(&state,default_camera(),flags,None,None).unwrap();
        metadata.sync_track_slots.insert(2,0);state.session_metadata=Some(metadata);
        assert!(matches!(state.apply_vertex_move(&batch,(0.00001,0.0)),Err(ProtectedTrack)));
        assert!(state.tracks.iter().zip(&originals).all(|(a,b)|Arc::ptr_eq(a,b)));
        // Even a changed selection must not mask a managed source.
        state.selection.points.insert((1,0,1));
        assert!(matches!(state.apply_vertex_move(&batch,(0.00001,0.0)),Err(ProtectedTrack)));
        state.session_metadata=None;
        assert!(matches!(state.apply_vertex_move(&batch,(0.00001,0.0)),Err(InvalidSelection)));
        state.selection.points.remove(&(1,0,1));
        assert!(matches!(state.apply_vertex_move(&batch,(1.0,0.0)),Err(InvalidSelection)));
        assert!(state.tracks.iter().zip(&originals).all(|(a,b)|Arc::ptr_eq(a,b)));
        Arc::make_mut(&mut state.tracks[1]).name="changed".into();
        assert!(matches!(state.apply_vertex_move(&batch,(0.00001,0.0)),Err(StaleGeometry)));
        // A replaced secondary source takes precedence over stale selection,
        // just as it does for the single-source transaction.
        state.selection.points.insert((1,0,1));
        let changed=state.tracks.clone();
        let selected=state.selection.points.clone();
        assert!(matches!(state.apply_vertex_move(&batch,(0.00001,0.0)),Err(StaleGeometry)));
        assert!(state.tracks.iter().zip(&changed).all(|(a,b)|Arc::ptr_eq(a,b)));
        assert!(Arc::ptr_eq(&state.tracks[0],&originals[0]));
        assert_eq!(state.selection.points,selected);
        assert!(state.undo_stack.is_empty() && state.redo_stack.is_empty());
    }

    #[test]
    fn map_marquee_contains_reverses_adds_and_subtracts_crossing_tracks() {
        let (mut state,v,c) = map_selection_fixture();
        // Track 1 extends x~283..517 at y=300; track 2 at y~242.
        assert_eq!(state.select_map_rect(v,c,(525.0,310.0),(275.0,290.0),false,false),Some((Some(0),Some(0))));
        assert_eq!(state.selection.tracks,HashSet::from([1]));
        assert_eq!(state.selection.waypoints,HashSet::from([8]));
        // A small box intersects track 2 but cannot add it by containment.
        assert_eq!(state.select_map_rect(v,c,(390.0,235.0),(410.0,250.0),true,false),Some((None,None)));
        assert_eq!(state.selection.tracks,HashSet::from([1]));
        assert_eq!(state.select_map_rect(v,c,(270.0,230.0),(530.0,255.0),true,false),Some((Some(1),None)));
        assert_eq!(state.selection.tracks,HashSet::from([1,2]));
        // Crossing only an interior edge is enough to subtract track 1.
        assert_eq!(state.select_map_rect(v,c,(445.0,295.0),(455.0,305.0),true,true),Some((None,None)));
        assert_eq!(state.selection.tracks,HashSet::from([2]));
        assert_eq!(state.selection.waypoints,HashSet::from([8]));
        assert!(!state.track_rows.row_data(0).unwrap().selected);
        assert!(state.track_rows.row_data(1).unwrap().selected);
        assert!(state.undo_stack.is_empty() && state.redo_stack.is_empty());
    }

    #[test]
    fn map_marquee_respects_filter_visibility_and_outside_release() {
        let (mut state,v,c) = map_selection_fixture();
        state.tracks_query = "Track 2".into();
        publish_rows(&state.track_rows, filtered_rows(state.tracks.iter().map(|t| (t.id,t.name.as_str(),t.visible)), &state.tracks_query, &state.selection.tracks));
        Arc::make_mut(&mut state.tracks[1]).visible = false;
        assert_eq!(state.select_map_rect(v,c,(10.0,10.0),(900.0,700.0),false,false),Some((None,Some(0))));
        assert_eq!(state.selection.tracks,HashSet::from([1]));
        assert_eq!(state.selection.waypoints,HashSet::from([8]));
        assert_eq!(state.tracks_query,"Track 2");
        assert!(!state.track_rows.row_data(0).unwrap().selected);
        assert_eq!(state.select_map_rect(v,c,(-1.0,10.0),(900.0,700.0),false,false),None);
        assert_eq!(state.select_map_rect(v,c,(10.0,10.0),(f64::NAN,700.0),false,false),None);
        assert_eq!(state.selection.tracks,HashSet::from([1]));
        assert_eq!(state.select_map_rect(v,c,(10.0,10.0),(20.0,20.0),false,false),Some((None,None)));
        assert!(state.selection.tracks.is_empty() && state.selection.waypoints.is_empty());
    }

    #[test]
    fn additive_marquee_does_not_reveal_old_selected_rows_when_hits_are_filtered_out() {
        let (mut state,v,c) = map_selection_fixture();
        state.tracks_query = "Track 2".into();
        state.selection.tracks.insert(2);
        publish_rows(&state.track_rows, filtered_rows(state.tracks.iter().map(|t| (t.id,t.name.as_str(),t.visible)), &state.tracks_query, &state.selection.tracks));
        assert!(state.track_rows.row_data(0).unwrap().selected);
        assert_eq!(state.select_map_rect(v,c,(275.0,290.0),(525.0,310.0),true,false),Some((None,Some(0))));
        assert_eq!(state.selection.tracks,HashSet::from([1,2]));
        assert_eq!(state.tracks_query,"Track 2");
        assert!(state.track_rows.row_data(0).unwrap().selected);
        assert!(state.undo_stack.is_empty());
    }

    #[test]
    fn map_pick_reuses_index_and_rejects_replaced_geometry() {
        use foxy_core::domain::{AreaKind,TrackPoint,TrackSegment};
        let (mut state,v,c) = map_selection_fixture();
        Arc::make_mut(&mut state.waypoints[0]).visible = false;
        assert_eq!(state.select_map_at(v,c,400.0,300.0,false,false),Some((true,1,true)));
        let bytes = state.map_hit_index.memory().estimated_bytes;
        assert_eq!(state.select_map_at(v,c,450.0,300.0,false,false),Some((true,1,true)));
        assert_eq!(state.map_hit_index.memory().estimated_bytes,bytes);
        // Replace the source of the same stable ID with a polygon. Its
        // old line is no longer a valid indexed target.
        let area = Arc::make_mut(&mut state.tracks[0]);
        area.area = Some(AreaKind::Polygon);
        area.segments = [TrackSegment { points: [(0.02,0.012),(0.02,0.035),(-0.02,0.035),(-0.02,0.012)].into_iter().map(|(lat,lon)| TrackPoint {
            lat,lon,ele:None,time:None,hdop:None,speed_m_s:None,
        }).collect() }].into_iter().collect();
        // Old line at the center is now outside the replacement Area.
        assert_eq!(state.select_map_at(v,c,400.0,300.0,false,false),None);
        assert_eq!(state.select_map_at(v,c,540.0,300.0,false,false),Some((true,1,true)));
        // Click outside the Area and away from the other track.
        assert_eq!(state.select_map_at(v,c,400.0,500.0,false,false),None);
        state.map_hit_index.clear();
        assert_eq!(state.map_hit_index.cached_tracks(),0);
    }

    #[test]
    fn history_copy_delete_order_and_redo_branch() {
        let mut state = history_fixture();
        let original = state.tracks[0].clone();
        state.copy_track(1, "copy").unwrap();
        let copy_id = state.tracks[2].id;
        assert_eq!(state.tracks[2].source, original.source);
        assert!(state.move_object_to(true, 2, 0));
        assert_eq!(state.remove_local_objects(&HashSet::from([copy_id]), &HashSet::new()), (1, 0, 0));
        assert_eq!(state.history_step(false).unwrap().as_deref(), Some("remove"));
        assert_eq!(state.tracks[0].id, copy_id);
        assert_eq!(state.track_centers.len(), 3);
        assert_eq!(state.history_step(false).unwrap().as_deref(), Some("order"));
        assert_eq!(state.tracks[2].id, copy_id);
        state.selection.tracks.insert(copy_id);
        assert_eq!(state.history_step(false).unwrap().as_deref(), Some("copy"));
        assert_eq!(state.tracks.len(), 2);
        assert!(!state.selection.tracks.contains(&copy_id));
        assert!(Arc::ptr_eq(&state.tracks[0], &original));
        assert_eq!(state.history_step(true).unwrap().as_deref(), Some("copy"));
        assert_eq!(state.tracks[2].id, copy_id);
        state.copy_track(1, "copy").unwrap();
        assert!(state.tracks[3].id > copy_id);
        assert!(state.redo_stack.is_empty());
    }

    #[test]
    fn history_solo_noops_and_disk_spill() {
        let mut state = history_fixture();
        assert!(state.toggle(true, Some(1), false));
        assert!(state.undo_stack.is_empty());
        assert!(state.toggle(true, Some(1), true));
        assert!(!state.toggle(true, Some(1), true));
        assert!(!state.move_object_to(true, 0, 0));
        assert_eq!(state.undo_stack.len(), 1);
        assert_eq!(state.history_step(false).unwrap().as_deref(), Some("solo"));
        assert!(!state.tracks[0].visible && state.tracks[1].visible);
        assert_eq!(state.history_step(true).unwrap().as_deref(), Some("solo"));
        assert!(state.tracks[0].visible && !state.tracks[1].visible);
        for _ in 0..55 { assert!(state.move_object_to(true, 0, 1)); }
        assert_eq!(state.undo_stack.len(), 50);
        assert!(state.undo_stack.iter().any(|entry| matches!(entry, HistoryEntry::Disk(_))));
        for _ in 0..50 { assert!(state.history_step(false).unwrap().is_some()); }
        assert!(state.history_step(false).unwrap().is_none());
        for _ in 0..50 { assert!(state.history_step(true).unwrap().is_some()); }
        state.clear_history();
        assert!(state.undo_stack.is_empty() && state.redo_stack.is_empty());
    }

    #[test]
    fn object_copy_and_delete_keep_centers_ids_and_protected_objects() {
        let mut state = PreviewState::default();
        let track = |id, source| Arc::new(Track {
            id, name: "Route".into(), color: [1,2,3], visible: true, source,
            segments: Default::default(), props: Default::default(), area: None,
            needs_simplification: false, cached_points: 0, cached_distance_m: 0.0,
        });
        let source = FileSource::File { path: "navigator.plt".into(), read_only: false };
        state.tracks = vec![track(20, source.clone()), track(30, FileSource::Synced { path: "synced.plt".into() })];
        state.track_centers = vec![Some((0.2,0.3)), Some((0.4,0.5))];
        state.next_id = 1;
        assert_eq!(state.copy_track(20, "copy").as_deref(), Ok("Route (copy)"));
        assert_eq!(state.tracks[2].id, 31);
        assert_eq!(state.tracks[2].source, source);
        assert_eq!(state.track_centers[2], state.track_centers[0]);
        assert_eq!(state.selection.tracks, HashSet::from([31]));
        state.selection.tracks.insert(30);
        assert_eq!(state.remove_local_objects(&HashSet::from([20,30,31]), &HashSet::new()), (2,0,1));
        assert_eq!(state.tracks[0].id, 30);
        assert_eq!(state.track_centers, vec![Some((0.4,0.5))]);
        assert_eq!(state.selection.tracks, HashSet::from([30]));
        assert_eq!(state.next_id, 32);
        assert_eq!(state.remove_local_objects(&HashSet::from([20]), &HashSet::new()), (0,0,0));
    }

    #[test]
    fn copy_reports_missing_track_and_id_exhaustion_without_mutation() {
        let mut state = PreviewState::default();
        assert_eq!(state.copy_track(20, "copy"), Err(CopyTrackError::MissingTrack));
        state.tracks.push(Arc::new(Track {
            id: 20, name: "Route".into(), color: [1,2,3], visible: true,
            source: FileSource::New, segments: Default::default(), props: Default::default(),
            area: None, needs_simplification: false, cached_points: 0, cached_distance_m: 0.0,
        }));
        assert_eq!(state.copy_track(20, "copy"), Err(CopyTrackError::CenterCacheMismatch));
        state.track_centers.push(None);
        state.next_id = u64::MAX;
        assert_eq!(state.copy_track(20, "copy"), Err(CopyTrackError::IdExhausted));
        assert_eq!(state.tracks.len(), 1);
        assert_eq!(state.next_id, u64::MAX);
        assert!(state.selection.tracks.is_empty());
    }

    #[test]
    fn mixed_removal_keeps_sources_slots_and_dismissals_across_history() {
        let temp = tempfile::tempdir().unwrap();
        let path = temp.path().join("original.wpt");
        std::fs::write(&path, b"original recording").unwrap();
        let make_point = |id, source| Arc::new(Waypoint {
            id, name: format!("Point {id}"), lon: 59.0, lat: 55.0,
            ele: None, time: None, symbol: None, description: None, visible: true, source,
            text_color: [0,0,0], bg_color: [255,255,255], category_code: None,
            azimuth: None, timezone_id: None, utc_offset_minutes: None,
        });
        let source = FileSource::File { path: path.clone(), read_only: false };
        let mut state = PreviewState::default();
        state.waypoints = vec![make_point(5, source.clone()), make_point(7, source)];
        state.waypoint_centers = vec![Some((0.2,0.3)), Some((0.4,0.5))];
        let flags = desktop_session::ViewFlags { grid: true, utm: false, labels: true, wiki: true, area_labels: true, dem: false, dark: false };
        let mut metadata = desktop_session::snapshot(&state, default_camera(), flags, None, None).unwrap();
        metadata.sync_waypoint_slots.insert(7, 1);
        state.session_metadata = Some(metadata);
        state.selection.waypoints.extend([5,7]);
        assert_eq!(state.remove_local_objects(&HashSet::new(), &HashSet::from([5,7])), (0,2,0));
        assert!(state.waypoints.is_empty() && state.waypoint_centers.is_empty());
        assert!(state.selection.waypoints.is_empty());
        assert!(state.session_metadata.as_ref().unwrap().sync_dismissed.waypoint_hidden(&path, 1));
        assert_eq!(state.history_step(false).unwrap().as_deref(), Some("remove"));
        assert_eq!(state.waypoints.len(), 1);
        assert_eq!(state.waypoints[0].id, 5);
        assert_eq!(state.history_step(true).unwrap().as_deref(), Some("remove"));
        assert!(state.waypoints.is_empty());
        assert_eq!(state.session_metadata.as_ref().unwrap().sync_waypoint_slots.get(&7), Some(&1));
        assert_eq!(std::fs::read(path).unwrap(), b"original recording");
        assert_eq!(state.next_id, 8);
    }

    #[test]
    fn prefs_clamp_and_ignore_invalid_values() {
        let prefs = Preferences::parse("language=en\ntheme=dark\nsidebar=hidden\nsidebar_width=999\nsidebar_width=NaN\nwindow_width=100\nwindow_height=99999\nmaximized=true\nunknown=x");
        assert_eq!(prefs, Preferences { english: true, dark: true, sidebar_visible: false, sidebar_width: 999.0, grid_color: 0, window_width: 860.0, window_height: 8192.0, maximized: true, simplify_tolerance_m: DEFAULT_TOLERANCE_M, kit_download_scope: KitDownloadScope::Full, drop_port: desktop_foxydrop::PREFERRED_PORT, ftp_enabled: false, ..Preferences::default() });
        assert_eq!(Preferences::parse("theme=invalid\nsidebar_width=inf\nwindow_width=NaN\nwindow_height=inf"), Preferences::default());
    }

    #[test]
    fn simplify_preference_bounds_rounding_and_invalid_values() {
        assert_eq!(Preferences::default().simplify_tolerance_m,DEFAULT_TOLERANCE_M);
        for (value,expected) in [("0.1",0.1),("10",10.0),("6.66",6.7)] {
            assert_eq!(Preferences::parse(&format!("simplify_tolerance_m={value}")).simplify_tolerance_m,expected);
        }
        for value in ["0","-1","0.09","10.01","NaN","inf","bad"] {
            assert_eq!(Preferences::parse(&format!("simplify_tolerance_m={value}")).simplify_tolerance_m,DEFAULT_TOLERANCE_M);
        }
        assert_eq!(Preferences::parse("simplify_tolerance_m=7.1\nsimplify_tolerance_m=bad").simplify_tolerance_m,7.1);
        assert_eq!(slider_simplify_tolerance(1.0),0.1);
        assert_eq!(slider_simplify_tolerance(100.0),10.0);
        assert_eq!(slider_simplify_tolerance(67.3),6.7);
        assert_eq!(slider_simplify_tolerance(f32::NAN),DEFAULT_TOLERANCE_M);
    }

    #[test]
    fn kit_download_scope_preferences_accept_only_known_values() {
        assert_eq!(Preferences::default().kit_download_scope, KitDownloadScope::Full);
        assert_eq!(Preferences::parse("kit_download_scope=0").kit_download_scope, KitDownloadScope::Minimal);
        assert_eq!(Preferences::parse("kit_download_scope=1\nkit_download_scope=99").kit_download_scope, KitDownloadScope::WithoutPrint);
        assert_eq!(Preferences::parse("kit_download_scope=-1").kit_download_scope, KitDownloadScope::Full);
    }

    #[test]
    fn old_preferences_keep_the_default_window_size() {
        let prefs = Preferences::parse("language=en\nsidebar_width=280");
        assert_eq!(prefs, Preferences { english: true, sidebar_width: 280.0, ..Preferences::default() });
    }

    #[test]
    fn foxydrop_port_preference_is_profile_local_and_validated() {
        assert_eq!(Preferences::parse("drop_port=18070").drop_port, 18070);
        assert_eq!(Preferences::parse("drop_port=0").drop_port, 0);
        for invalid in ["-1", "65536", "bad"] {
            assert_eq!(Preferences::parse(&format!("drop_port={invalid}")).drop_port,
                desktop_foxydrop::PREFERRED_PORT);
        }
    }

    #[test]
    fn ftp_upload_preference_defaults_off_and_ignores_invalid_values() {
        assert!(!Preferences::default().ftp_enabled);
        assert!(!Preferences::parse("language=en").ftp_enabled);
        assert!(Preferences::parse("ftp_enabled=true").ftp_enabled);
        assert!(!Preferences::parse("ftp_enabled=true\nftp_enabled=false").ftp_enabled);
        assert!(!Preferences::parse("ftp_enabled=1").ftp_enabled);
        assert!(Preferences::parse("ftp_enabled=true\nftp_enabled=invalid").ftp_enabled);
    }

    #[test]
    fn prefs_round_trip_in_an_explicit_profile() {
        let temp = tempfile::tempdir().unwrap();
        let other = temp.path().join("iced");
        std::fs::create_dir(&other).unwrap();
        let sentinel = other.join("session.foxy");
        std::fs::write(&sentinel, b"untouched").unwrap();
        let profile = temp.path().join("foxy-slint-dev");
        let prefs = Preferences { english: true, dark: true, sidebar_visible: false, sidebar_width: 950.0, grid_color: 4, window_width: 1536.0, window_height: 920.0, maximized: true, simplify_tolerance_m: 6.7, kit_download_scope: KitDownloadScope::WithoutPrint, drop_port: 18070, ftp_enabled: true, ..Preferences::default() };
        prefs.save(&profile).unwrap();
        assert_eq!(Preferences::load(&profile), prefs);
        let text = std::fs::read_to_string(profile.join("desktop-prefs.txt")).unwrap();
        assert!(text.lines().any(|line| line == "ftp_enabled=true"));
        for field in ["host=", "username=", "password="] {
            assert!(!text.lines().any(|line| line.starts_with(field)));
        }
        assert_eq!(std::fs::read(sentinel).unwrap(), b"untouched");
        assert!(!profile.join("session.foxy").exists());
    }

    #[test]
    fn binary_session_preview_keeps_names_visibility_and_camera() {
        use foxy_core::{domain::{FileSource, Track, TrackPoint, TrackSegment, Waypoint}, session::{Session, SessionView, SESSION_VERSION, write_session_to}};
        use std::sync::Arc;
        let temp = tempfile::tempdir().unwrap();
        let path = temp.path().join("preview.foxy");
        let view = default_camera().to_mercator().unwrap();
        let mut session = Session {
            version: SESSION_VERSION, last_kit: Some(temp.path().join("absent-kit")),
            last_session_file: None, theme: None,
            view: SessionView {
                cx: view.cx, cy: view.cy, scale: view.scale, active: 0,
                show_grid: true, show_utm_grid: false, show_labels: true,
                show_wiki: true, show_area_labels: true, show_dem: true,
                format_str: "Decimal".into(), window_size: None, window_pos: None,
            },
            tracks: vec![Arc::new(Track {
                id: 1, name: "Маршрут".into(), color: [15, 25, 35], visible: false,
                segments: Default::default(), source: FileSource::New,
                props: Default::default(), area: None, needs_simplification: false,
                cached_points: 0, cached_distance_m: 0.0,
            })],
            waypoints: vec![Arc::new(Waypoint {
                id: 2, name: "Точка".into(), lon: 59.0, lat: 55.0,
                ele: None, time: None, symbol: None, description: None, visible: true,
                source: FileSource::File { path: temp.path().join("absent.wpt"), read_only: true },
                text_color: [1, 2, 3], bg_color: [4, 5, 6], category_code: None,
                azimuth: None, timezone_id: None, utc_offset_minutes: None,
            })],
            next_id: 3, sync_dismissed: Default::default(),
            sync_track_slots: Default::default(), sync_waypoint_slots: Default::default(),
            last_open_dir: None, last_save_dir: None, ftp_remote_folder: String::new(),
            foxydrop_folder: String::new(), kit_overlays: None, portable: None,
        };
        let mut visible_track = (*session.tracks[0]).clone();
        visible_track.id = 3;
        visible_track.visible = true;
        visible_track.segments = vec![TrackSegment { points: vec![
            TrackPoint { lon: 59.0, lat: 55.0, ele: None, time: None, hdop: None, speed_m_s: None },
            TrackPoint { lon: 59.1, lat: 55.1, ele: None, time: None, hdop: None, speed_m_s: None },
        ] }].into();
        session.tracks.push(Arc::new(visible_track.clone()));
        let mut polygon = visible_track.clone();
        polygon.id = 6;
        polygon.props.poly_type = foxy_core::domain::PolyType::Polygon;
        polygon.props.fill_type = foxy_core::domain::FillType::Solid;
        polygon.segments = vec![TrackSegment { points: vec![
            TrackPoint { lon: 59.0, lat: 55.0, ele: None, time: None, hdop: None, speed_m_s: None },
            TrackPoint { lon: 59.1, lat: 55.0, ele: None, time: None, hdop: None, speed_m_s: None },
            TrackPoint { lon: 59.1, lat: 55.1, ele: None, time: None, hdop: None, speed_m_s: None },
        ] }].into();
        visible_track.id = 4;
        visible_track.visible = false;
        session.tracks.push(Arc::new(visible_track));
        session.tracks.push(Arc::new(polygon));
        let mut hidden_point = (*session.waypoints[0]).clone();
        hidden_point.id = 5; hidden_point.visible = false;
        hidden_point.lat = 54.9; hidden_point.lon = 58.8;
        session.waypoints.push(Arc::new(hidden_point));
        session.next_id = 7;
        write_session_to(&session, &path).unwrap();
        let original = std::fs::read(&path).unwrap();
        let preview = read_preview(&path).unwrap();
        assert_eq!(preview.name, "preview.foxy");
        assert_eq!(preview.next_id, 7);
        assert!(preview.show_grid && !preview.show_utm_grid && preview.show_grid_labels);
        assert!(preview.show_dem && preview.show_wiki);
        assert!(preview.kit_overlays.is_none());
        assert_eq!(preview.tracks.len(), 4);
        assert_eq!(preview.tracks[0].name.as_str(), "Маршрут");
        assert!(!preview.tracks[0].visible);
        assert_eq!(preview.tracks[0].cached_points, 0);
        assert_eq!(preview.tracks[0].cached_distance_m, 0.0);
        assert_eq!(preview.tracks[1].cached_points, 2);
        let expected_distance = foxy_core::domain::haversine_m(55.0, 59.0, 55.1, 59.1);
        assert_eq!(preview.tracks[1].cached_distance_m, expected_distance);
        assert_eq!(preview.tracks[2].cached_points, 2); // hidden track too
        assert_eq!(preview.tracks[2].cached_distance_m, expected_distance);
        assert_eq!(preview.tracks[3].cached_points, 3);
        assert_eq!(preview.waypoints.len(), 2);
        assert_eq!(preview.waypoints[0].name.as_str(), "Точка");
        assert!(preview.waypoints[0].visible);
        let g = preview.geometry.unwrap();
        assert_eq!((g.tracks,g.polygons,g.vertices,g.waypoints), (1,1,5,0));
        assert!(g.has_polygon_parts());
        assert!(preview.track_centers[0].is_none());
        let mut state = PreviewState { session_metadata: Some(preview.metadata), session_path: Some(preview.source_path),
            next_id: preview.next_id, track_centers: preview.track_centers,
            waypoint_centers: preview.waypoint_centers, tracks: preview.tracks,
            waypoints: preview.waypoints, ..Default::default() };
        let center = state.center(false,0,default_camera()).unwrap();
        let (lat,lon) = center.lat_lon();
        assert!((lat-55.0).abs()<1e-10 && (lon-59.0).abs()<1e-10);
        assert_eq!(center.zoom, default_camera().zoom);
        assert!(state.center(true,-1,default_camera()).is_none());
        assert!(state.center(true,0,default_camera()).is_none());
        assert!(state.center(true,1,default_camera()).is_some());
        // Selection is independent of visibility, order, and vertex geometry.
        assert!(state.select_object(true, 1, false, false));
        assert_eq!(state.selection.tracks, HashSet::from([1]));
        assert!(!state.tracks[0].visible);
        assert!(!state.select_object(true, 99, false, false));
        assert_eq!(state.selection.tracks, HashSet::from([1]));
        assert!(state.select_object(false, 5, false, false));
        assert!(state.selection.tracks.is_empty());
        assert_eq!(state.selection.waypoints, HashSet::from([5]));
        assert!(!state.waypoints[1].visible);
        assert!(state.select_object(true, 6, false, false));
        assert!(state.selection.waypoints.is_empty());
        assert_eq!(state.selection.tracks, HashSet::from([6]));
        // Ctrl toggles an individual ID, even across the two lists.
        assert!(state.select_object(false, 5, true, false));
        assert_eq!(state.selection.tracks, HashSet::from([6]));
        assert_eq!(state.selection.waypoints, HashSet::from([5]));
        assert!(state.select_object(false, 5, true, false));
        assert!(state.selection.waypoints.is_empty());
        // Shift adds the range, preserving the other list and hidden rows.
        assert!(state.select_object(false, 5, true, false));
        assert!(state.select_object(true, 1, false, true));
        assert_eq!(state.selection.tracks, state.tracks.iter().map(|t| t.id).collect::<HashSet<_>>());
        assert_eq!(state.selection.waypoints, HashSet::from([5]));
        // Ctrl+A ignores the name filter and replaces hidden selections.
        state.tracks_query = "no matches".into();
        assert!(state.select_all_or_clear(true, false));
        assert_eq!(state.selection.tracks, state.tracks.iter().filter(|t| t.visible).map(|t| t.id).collect::<HashSet<_>>());
        assert_eq!(state.selection.waypoints, state.waypoints.iter().filter(|w| w.visible).map(|w| w.id).collect::<HashSet<_>>());
        assert_eq!((state.last_track_clicked, state.last_waypoint_clicked), (None, None));
        assert!(state.select_all_or_clear(false, false));
        assert!(state.selection.tracks.is_empty() && state.selection.waypoints.is_empty());
        state.tracks_query.clear();
        // Toggle a hidden track and point, then all points (including those
        // filtered out). Read-only view changes never write the session.
        assert!(state.toggle(true, Some(4), false));
        assert!(state.tracks[2].visible);
        assert!(!state.tracks[0].visible);
        assert!(state.toggle(false, Some(5), false));
        let g = geometry::Geometry::from_session_objects(&state.tracks,&state.waypoints).unwrap();
        assert_eq!((g.tracks,g.polygons,g.vertices,g.waypoints), (2,1,7,2));
        assert!(state.toggle(false, None, false));
        assert!(state.waypoints.iter().all(|w| !w.visible));
        assert!(state.toggle(false, None, false));
        assert!(state.waypoints.iter().all(|w| w.visible));
        assert!(!state.toggle(true, None, true));
        assert!(!state.toggle(true, Some(99), false));
        let restored = preview.camera.unwrap().to_mercator().unwrap();
        assert!((restored.cx - view.cx).abs() < 1e-7);
        assert!((restored.cy - view.cy).abs() < 1e-7);
        assert!((restored.scale - view.scale).abs() < 1e-9);
        // A named save includes hidden objects as well as visible ones,
        // and must not overwrite the source when saving a different file.
        let copy = temp.path().join("copy.foxy");
        let flags = desktop_session::ViewFlags { grid: true, utm: false, labels: true,
            wiki: true, area_labels: true, dem: false, dark: false };
        let saved = desktop_session::snapshot(&state, preview.camera.unwrap(), flags, None, None).unwrap();
        write_session_to(&saved, &copy).unwrap();
        let reloaded = load_session_from(&copy).unwrap();
        assert_eq!(reloaded.tracks.len(), 4);
        assert_eq!(reloaded.waypoints.len(), 2);
        assert_eq!(reloaded.next_id, 7);
        assert!(!reloaded.tracks[0].visible && reloaded.tracks[2].visible);
        assert!(reloaded.waypoints.iter().all(|w| w.visible));
        assert_eq!(reloaded.last_kit, session.last_kit);
        assert_eq!(std::fs::read(&path).unwrap(), original);
        assert!(!temp.path().join("absent-kit").exists());
        assert!(!temp.path().join("absent.wpt").exists());

        // Solo is scoped to one list and does not change selection or filters.
        assert!(state.select_object(true, 4, false, false));
        state.tracks_query = "no matches".into();
        assert!(state.toggle(true, Some(4), true));
        assert_eq!(state.tracks.iter().filter(|t| t.visible).map(|t| t.id).collect::<Vec<_>>(), [4]);
        assert!(state.waypoints.iter().all(|w| w.visible));
        assert_eq!(state.selection.tracks, HashSet::from([4]));
        assert!(!state.toggle(true, Some(99), true));
        assert!(!state.toggle(true, Some(4), true));
        assert!(state.tracks[2].visible);
        assert!(!state.move_selected(true, true)); // no reordering under a filter
        state.tracks_query.clear();
        let center = state.track_centers[2];
        let original_track = state.tracks[2].clone();
        assert!(state.move_selected(true, true));
        assert_eq!(state.tracks.iter().map(|t| t.id).collect::<Vec<_>>(), [1, 4, 3, 6]);
        assert!(Arc::ptr_eq(&state.tracks[1], &original_track));
        assert_eq!(state.track_centers[1], center);
        assert_eq!(state.selection.tracks, HashSet::from([4]));
        assert_eq!(state.last_track_clicked, Some(4));
        assert!(state.move_selected(true, true));
        assert_eq!(state.track_centers[0], center);
        assert!(state.track_centers[1].is_none());
        assert!(!state.move_selected(true, true));
        assert!(state.select_object(true, 3, true, false));
        assert!(!state.move_selected(true, false)); // ambiguous selection

        // Waypoint ordering and cached centers remain aligned, even for
        // file-backed/read-only points. Neither provenance nor ID changes.
        assert!(state.select_object(false, 2, false, false));
        let point = state.waypoints[0].clone();
        let center = state.waypoint_centers[0];
        assert!(state.move_selected(false, false));
        assert_eq!(state.waypoints.iter().map(|w| w.id).collect::<Vec<_>>(), [5, 2]);
        assert!(Arc::ptr_eq(&state.waypoints[1], &point));
        assert_eq!(state.waypoint_centers[1], center);
        assert!(!state.move_selected(false, false));
        assert!(state.toggle(false, Some(2), true));
        assert!(!state.waypoints[0].visible && state.waypoints[1].visible);
        assert!(state.tracks.iter().find(|t| t.id == 4).unwrap().visible);
        assert_eq!(state.selection.waypoints, HashSet::from([2]));
        let ordered = desktop_session::snapshot(&state, preview.camera.unwrap(), flags, None, None).unwrap();
        assert_eq!(ordered.tracks.iter().map(|t| t.id).collect::<Vec<_>>(), [4, 1, 3, 6]);
        assert_eq!(ordered.waypoints.iter().map(|w| w.id).collect::<Vec<_>>(), [5, 2]);
        let ordered_path = temp.path().join("ordered.foxy");
        write_session_to(&ordered, &ordered_path).unwrap();
        let ordered = load_session_from(&ordered_path).unwrap();
        assert_eq!(ordered.tracks.iter().map(|t| t.id).collect::<Vec<_>>(), [4, 1, 3, 6]);
        assert_eq!(ordered.waypoints.iter().map(|w| w.id).collect::<Vec<_>>(), [5, 2]);
        assert_eq!(ordered.waypoints[1].source, point.source);
        assert!(!ordered.waypoints[0].visible && ordered.waypoints[1].visible);
        // A session saved by Iced at its closest zoom must not fall back
        // to the default desktop camera when reopened in Slint.
        let mut close = ordered;
        close.view.scale = 0.05;
        let close_path = temp.path().join("close.foxy");
        write_session_to(&close, &close_path).unwrap();
        let close_view = read_preview(&close_path).unwrap().camera.unwrap().to_mercator().unwrap();
        assert!((close_view.scale - 0.05).abs() < 1e-12);
        assert!((close_view.cx - close.view.cx).abs() < 1e-7);
        assert!((close_view.cy - close.view.cy).abs() < 1e-7);

        // Drag an unselected object to either end without changing selection.
        let selection = state.selection.tracks.clone();
        let anchors = (state.last_track_clicked, state.last_waypoint_clicked);
        let original = state.tracks[3].clone();
        let center = state.track_centers[3];
        assert!(!state.move_dragged(true, 99, 0));
        assert!(!state.move_dragged(true, 6, 5));
        assert!(!state.move_dragged(true, 6, 3));
        assert!(!state.move_dragged(true, 6, 4));
        state.tracks_query = "Fantom".into();
        assert!(!state.move_dragged(true, 6, 0));
        state.tracks_query.clear();
        assert!(state.move_dragged(true, 6, 0));
        assert_eq!(state.tracks.iter().map(|t| t.id).collect::<Vec<_>>(), [6, 4, 1, 3]);
        assert!(Arc::ptr_eq(&state.tracks[0], &original));
        assert_eq!(state.track_centers[0], center);
        assert!(state.move_dragged(true, 6, 4));
        assert_eq!(state.tracks.iter().map(|t| t.id).collect::<Vec<_>>(), [4, 1, 3, 6]);
        assert_eq!(state.selection.tracks, selection);
        assert_eq!((state.last_track_clicked, state.last_waypoint_clicked), anchors);
        assert!(state.move_dragged(false, 2, 0));
        assert_eq!(state.waypoints.iter().map(|w| w.id).collect::<Vec<_>>(), [2, 5]);
        assert!(Arc::ptr_eq(&state.waypoints[0], &point));
        assert_eq!(state.selection.waypoints, HashSet::from([2]));
    }

    #[test]
    fn filtered_rows_preserve_source_indices_and_visibility() {
        let items = [(1, "Other", true), (u64::MAX - 1, "Фантом", false), (3, "North", true), (4, "2026_Fantom", true)];
        let selected = HashSet::from([u64::MAX - 1]);
        let rows = filtered_rows(items.into_iter(), "FANTOM", &selected);
        assert_eq!(rows.len(), 2);
        assert_eq!(rows[0].source_index, 1);
        assert_eq!(rows[0].name.as_str(), "Фантом");
        assert!(!rows[0].visible);
        assert!(rows[0].selected);
        assert_eq!(rows[0].object_id.as_str(), (u64::MAX - 1).to_string().as_str());
        assert!(!rows[1].selected);
        assert_eq!(rows[1].source_index, 3);
        assert!(rows[1].visible);
        assert_eq!(filtered_rows(items.into_iter(), "", &selected).len(), 4);
        assert!(filtered_rows(items.into_iter(), "absent", &selected).is_empty());
    }

    #[test]
    fn row_models_keep_original_indices_when_visibility_changes() {
        let model = VecModel::<DesktopObject>::default();
        publish_rows(&model, filtered_rows([(1, "A", true), (2, "B", false)].into_iter(), "B", &HashSet::new()));
        assert_eq!(model.row_count(), 1);
        assert_eq!(model.row_data(0).unwrap().source_index, 1);
        publish_rows(&model, filtered_rows([(1, "A", true), (2, "B", true)].into_iter(), "B", &HashSet::new()));
        let row = model.row_data(0).unwrap();
        assert_eq!(row.source_index, 1);
        assert!(row.visible);
        publish_rows(&model, filtered_rows([(1, "A", true), (2, "B", true)].into_iter(), "", &HashSet::new()));
        assert_eq!(model.row_count(), 2);
        assert_eq!(model.row_data(0).unwrap().source_index, 0);
    }

    #[test]
    fn selected_rows_update_without_changing_visibility_or_index() {
        let model = VecModel::<DesktopObject>::default();
        let items = [(10, "A", true), (u64::MAX - 1, "B", false)];
        publish_rows(&model, filtered_rows(items.into_iter(), "B", &HashSet::new()));
        publish_selected_rows(&model, &HashSet::from([u64::MAX - 1]));
        let row = model.row_data(0).unwrap();
        assert!(row.selected && !row.visible);
        assert_eq!(row.source_index, 1);
        publish_selected_rows(&model, &HashSet::from([10]));
        assert!(!model.row_data(0).unwrap().selected);
        // Filtering a selection out and back in does not change its ID.
        publish_rows(&model, filtered_rows(items.into_iter(), "", &HashSet::from([10])));
        assert!(model.row_data(0).unwrap().selected);
        assert!(!model.row_data(1).unwrap().selected);
    }

    #[test]
    fn sidebar_double_click_is_id_and_kind_bound() {
        let mut clicks = SidebarDoubleClick::default();
        let t = Instant::now();
        assert!(!clicks.click(true, u64::MAX, false, t));
        assert!(clicks.click(true, u64::MAX, false, t + Duration::from_millis(299)));
        assert!(!clicks.click(true, u64::MAX, false, t));
        assert!(!clicks.click(false, u64::MAX, false, t));
        assert!(!clicks.click(false, u64::MAX, false, t + Duration::from_millis(300)));
        assert!(!clicks.click(false, u64::MAX, true, t + Duration::from_millis(301)));
        assert!(!clicks.click(false, u64::MAX, false, t + Duration::from_millis(302)));
        clicks.reset();
        assert!(!clicks.click(false, u64::MAX, false, t + Duration::from_millis(303)));
    }

    #[test]
    fn focus_ignores_invalid_points_and_handles_antimeridian() {
        assert!(center_of([(f64::NAN,0.0),(90.0,0.0)]).is_none());
        let (x,y) = center_of([(0.0,179.0),(0.0,-179.0)]).unwrap();
        let camera = Camera::from_xyz(XyzView { x,y,zoom:13.0 }).unwrap();
        assert!((camera.lat_lon().1-179.0).abs()<1e-10);
    }

    #[test]
    fn invalid_preview_does_not_modify_the_file() {
        let temp = tempfile::tempdir().unwrap();
        let path = temp.path().join("broken.foxy");
        let bytes = b"not a session";
        std::fs::write(&path, bytes).unwrap();
        assert!(read_preview(&path).is_err());
        assert_eq!(std::fs::read(&path).unwrap(), bytes);
        assert!(read_preview(temp.path()).is_err());
    }

    #[test]
    fn options_require_explicit_paths() {
        assert_eq!(options([]).unwrap(), Options::default());
        let args = ["--cache", "some cache", "--session", "a file.foxy"].map(OsString::from);
        let opts = options(args).unwrap();
        assert_eq!(opts.cache, Some(PathBuf::from("some cache")));
        assert_eq!(opts.session, Some(PathBuf::from("a file.foxy")));
        assert!(options([OsString::from("--session")]).is_err());
        assert_eq!(options(["--simulate-kit", "a kit directory"].map(OsString::from)).unwrap().simulated_kit,
            Some(PathBuf::from("a kit directory")));
        for args in [&["--simulate-kit"][..], &["--simulate-kit", "--help"],
            &["--simulate-kit", "one", "--simulate-kit", "two"]] {
            assert!(options(args.iter().copied().map(OsString::from)).is_err());
        }
        assert!(options([OsString::from("--online")]).is_err());
        for arg in ["-V", "--version"] {
            assert!(options([OsString::from(arg)]).unwrap().version);
        }
        assert!(options([OsString::from("--img-perf")]).unwrap().img_perf);
        assert!(options([OsString::from("--autosave-test")]).unwrap().autosave_test);
    }

    #[test]
    fn tracklist_benchmark_requires_explicit_count_and_isolated_options() {
        let parse = |args: &[&str]| options(args.iter().copied().map(OsString::from));
        let opts = parse(&["--tracklist-bench", "30000", "--tracklist-fixture", "new dir"]).unwrap();
        assert_eq!(opts.tracklist_bench, Some(30_000));
        assert_eq!(opts.tracklist_fixture, Some(PathBuf::from("new dir")));
        for args in [
            &["--tracklist-bench"][..], &["--tracklist-bench", "0"],
            &["--tracklist-bench", "1000001"], &["--tracklist-fixture", "dir"],
            &["--tracklist-bench", "1000", "--session", "existing.foxy"],
            &["--tracklist-bench", "1000", "--simulate-kit", "kit"],
            &["--tracklist-bench", "1000", "--tracklist-bench", "1001"],
        ] { assert!(parse(args).is_err(), "{args:?}"); }
    }

    #[test]
    fn img_camera_events_are_default_and_timer_is_opt_in() {
        assert!(!options([]).unwrap().img_timer_camera);
        let event = options(["--img-perf", "--img-event-camera"].map(OsString::from)).unwrap();
        assert!(event.img_perf && !event.img_timer_camera);
        let timer = options(["--img-perf", "--img-timer-camera"].map(OsString::from)).unwrap();
        assert!(timer.img_perf && timer.img_timer_camera);
        // Explicit camera flags are processed in argument order.
        assert!(!options(["--img-timer-camera", "--img-event-camera"].map(OsString::from)).unwrap().img_timer_camera);
        assert!(options(["--img-event-camera", "--img-timer-camera"].map(OsString::from)).unwrap().img_timer_camera);
    }
}
