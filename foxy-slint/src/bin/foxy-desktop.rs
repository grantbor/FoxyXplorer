//! D5.3c desktop shell: portable sessions, recovery and local map restoration.

// Keep the read-only supplemental cache fallback from the experiment.
#[allow(dead_code)]
#[path = "../tile_cache.rs"]
mod tile_cache;
#[path = "../desktop_tiles.rs"]
mod desktop_tiles;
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
#[path = "../desktop_grid.rs"]
mod desktop_grid;
#[path = "../desktop_dem.rs"]
mod desktop_dem;
#[path = "../desktop_wiki.rs"]
mod desktop_wiki;
#[path = "../desktop_import.rs"]
mod desktop_import;
#[path = "../desktop_export.rs"]
mod desktop_export;
#[path = "../desktop_session.rs"]
mod desktop_session;
#[path = "../desktop_autosave.rs"]
mod desktop_autosave;
#[path = "../desktop_maps.rs"]
mod desktop_maps;
#[path = "../desktop_properties.rs"]
mod desktop_properties;
#[path = "../desktop_drawing.rs"]
mod desktop_drawing;
#[path = "../desktop_waypoint_properties.rs"]
mod desktop_waypoint_properties;
#[path = "../desktop_waypoint_labels.rs"]
mod desktop_waypoint_labels;
#[path = "../desktop_selection_layer.rs"]
mod desktop_selection_layer;
#[path = "../desktop_vertex_layer.rs"]
mod desktop_vertex_layer;
#[path = "../desktop_search.rs"]
mod desktop_search;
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
    tracklist::{TrackTable, TrackListEditCommand, TrackListEditError, prepare_tracklist_edit},
};
use slint::{CloseRequestResponse, ComponentHandle, LogicalSize, Model, Timer, TimerMode, VecModel};
use std::{cell::{Cell, RefCell}, collections::HashSet, ffi::OsString, io::{self, Write}, path::{Path, PathBuf}, rc::Rc, sync::Arc, time::{Duration, Instant}};
use desktop_tiles::DesktopCache;
use foxy_services::online_tiles::BasemapSource;
use desktop_maps::{MapPreferences, PreparedKit, restore_session_kit};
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
    sidebar_width: f32,
    window_width: f32,
    window_height: f32,
    maximized: bool,
    simplify_tolerance_m: f64,
}

impl Default for Preferences {
    fn default() -> Self {
        Self { english: false, dark: false, sidebar_visible: true, sidebar_width: 320.0,
            window_width: 1200.0, window_height: 800.0, maximized: false,
            simplify_tolerance_m: DEFAULT_TOLERANCE_M }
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
        writeln!(tmp, "language={}\ntheme={}\nsidebar={}\nsidebar_width={}\nwindow_width={}\nwindow_height={}\nmaximized={}\nsimplify_tolerance_m={:.1}",
            if self.english { "en" } else { "ru" },
            if self.dark { "dark" } else { "light" },
            if self.sidebar_visible { "shown" } else { "hidden" }, self.sidebar_width,
            self.window_width, self.window_height, self.maximized, self.simplify_tolerance_m)?;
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

fn capture_preferences(ui: &DesktopWindow, normal: (f32, f32), maximized: bool) -> Preferences {
    Preferences {
        english: ui.get_english(), dark: ui.get_dark_mode(),
        sidebar_visible: ui.get_sidebar_visible(), sidebar_width: ui.get_sidebar_width().clamp(180.0, 8192.0),
        window_width: normal.0, window_height: normal.1, maximized,
        simplify_tolerance_m: slider_simplify_tolerance(ui.get_simplify_tenths()),
    }
}

#[derive(Default, Debug, PartialEq, Eq)]
struct Options {
    cache: Option<PathBuf>,
    session: Option<PathBuf>,
    help: bool,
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
            _ => return Err(format!("unknown or repeated argument: {}", arg.to_string_lossy())),
        }
    }
    if opts.tracklist_fixture.is_some() && opts.tracklist_bench.is_none() {
        return Err("--tracklist-fixture requires --tracklist-bench".into());
    }
    if opts.tracklist_bench.is_some() && (opts.cache.is_some() || opts.session.is_some()
        || opts.img_perf || opts.img_timer_camera || opts.autosave_test || opts.cleanup_diagnostics) {
        return Err("--tracklist-bench cannot be combined with desktop/session options".into());
    }
    Ok(opts)
}

fn default_camera() -> Camera {
    Camera::from_lat_lon(55.518843, 59.587983, 13.0).expect("valid default view")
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
fn filtered_rows<'a>(items: impl Iterator<Item = (u64, &'a str, bool)>, query: &str,
    selected: &HashSet<u64>) -> Vec<DesktopObject> {
    let query = NameQuery::new(query);
    items.enumerate().filter_map(|(index, (id, name, visible))| {
        if !query.matches(name) { return None; }
        Some(DesktopObject { name: name.into(), visible, source_index: i32::try_from(index).ok()?,
            object_id: id.to_string().into(), selected: selected.contains(&id) })
    }).collect()
}

// Visibility clicks update rows in place, keeping the virtualized list and
// its scroll position. A different filter replaces the set of row indices.
fn publish_rows(model: &VecModel<DesktopObject>, rows: Vec<DesktopObject>) {
    let same_indices = model.row_count() == rows.len() && rows.iter().enumerate().all(|(i,row)|
        model.row_data(i).is_some_and(|old| old.source_index == row.source_index && old.object_id == row.object_id));
    if same_indices {
        for (i,row) in rows.into_iter().enumerate() {
            if model.row_data(i).is_none_or(|old| old.name != row.name || old.visible != row.visible || old.selected != row.selected) {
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
    // Keep metadata for fields not yet exposed by Slint, without retaining
    // stale copies of the live object vectors or embedded overlays.
    session_metadata: Option<Session>,
    cleanup_diagnostics: bool,
    session_path: Option<PathBuf>,
    next_id: u64,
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
    waypoint_labels: desktop_waypoint_labels::LabelLayer,
    selection_layer: desktop_selection_layer::SelectionLayer,
    vertex_layer: desktop_vertex_layer::VertexLayer,
}

impl PreviewState {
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

    fn history_step(&mut self, redo: bool) -> io::Result<Option<String>> {
        let (from, to) = if redo { (&mut self.redo_stack, &mut self.undo_stack) }
            else { (&mut self.undo_stack, &mut self.redo_stack) };
        let Some(label) = undo::transfer_step(from, to, &mut self.tracks,
            &mut self.waypoints, &mut self.next_id)? else { return Ok(None); };
        // A successful history restore retires any uncommitted geometry.
        self.drawing = None;
        self.track_centers = self.tracks.iter().map(|t| center_of(t.segments.iter()
            .flat_map(|seg| seg.points.iter()).map(|p| (p.lat, p.lon)))).collect();
        self.waypoint_centers = self.waypoints.iter().map(|w| center_of([(w.lat, w.lon)])).collect();
        self.selection.prune_after_history_restore(&self.tracks, &self.waypoints);
        self.tracklist.after_history_restore(&self.tracks, &mut self.selection);
        self.last_track_clicked = None;
        self.last_waypoint_clicked = None;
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
        let next = self.next_id.max(self.tracks.iter().map(|t| t.id)
            .chain(self.waypoints.iter().map(|w| w.id))
            .max().map_or(0, |id| id.saturating_add(1)));
        next.checked_add(count).ok_or("Object ID limit reached")?;
        let before = self.history_snapshot("import");
        batch.assign_ids(next);
        let stats = batch.apply(&mut self.tracks, &mut self.waypoints, &mut self.next_id, action);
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

    fn fit_track(&mut self, id: u64, v: Viewport) -> Option<Camera> {
        let track = self.tracks.iter().find(|t| t.id == id)?;
        // Use the shared fit policy and continuous camera zoom bounds.
        let points = track.segments.iter().flat_map(|seg| seg.points.iter())
            .filter(|p| Camera::from_lat_lon(p.lat, p.lon, 0.0).is_some())
            .map(|p| foxy_core::map::merc_of(p.lon, p.lat));
        let mut xyz = foxy_core::map::fit_mercator_points(points, (v.w, v.h))?.to_xyz()?;
        xyz.x = xyz.x.clamp(0.0, 1.0);
        xyz.y = xyz.y.clamp(0.0, 1.0);
        let camera = Camera::from_xyz_clamped_zoom(xyz)?;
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

    fn cleanup_allowed(&self, id: u64) -> bool {
        self.tracks.iter().any(|t| t.id == id && t.area.is_none() &&
            (self.cleanup_diagnostics || (!self.tracklist_slot_protected(id)
                && !matches!(&t.source, FileSource::Synced { .. }))))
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
            self.last_waypoint_clicked = None;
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
        self.last_waypoint_clicked = None;
        self.sidebar_double_click.reset();
    }

    fn publish_tracklist_edit_controls(&self, ui: &DesktopWindow) {
        let locked = self.tracklist.active_track_id().is_some_and(|id| self.tracklist_slot_protected(id));
        let busy = tracklist_busy(ui);
        self.tracklist.edit_controls(&self.tracks, locked, busy);
        let token = if busy { None } else { self.tracklist.map_token(&self.tracks) };
        let token: slint::SharedString = token.map(|r| r.to_string()).unwrap_or_default().into();
        if ui.get_tracklist_vertex_token() != token { ui.set_tracklist_vertex_token(token); }
    }

    fn sync_tracklist(&mut self, ui: &DesktopWindow) {
        self.tracklist.sync(&self.tracks, &mut self.selection, ui.get_english(), ui.get_dark_mode());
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

    /// Iced applies the filter to the selected tracks as a batch, excluding
    /// Areas. In Slint reject the entire batch if any source is stale or
    /// managed, rather than silently simplifying a subset.
    fn simplification_selection(&self) -> Result<(), TrackListEditError> {
        if self.selection.tracks.is_empty() { return Err(TrackListEditError::InvalidSelection); }
        if self.track_centers.len() != self.tracks.len() { return Err(TrackListEditError::StaleGeometry); }
        let mut found = 0;
        for track in &self.tracks {
            if !self.selection.tracks.contains(&track.id) { continue; }
            found += 1;
            if track.area.is_some() { return Err(TrackListEditError::RequiresLine); }
            if self.tracklist_slot_protected(track.id) || matches!(&track.source, FileSource::Synced { .. }) {
                return Err(TrackListEditError::ProtectedTrack);
            }
        }
        if found != self.selection.tracks.len() { return Err(TrackListEditError::StaleGeometry); }
        Ok(())
    }

    fn apply_simplification(&mut self, tolerance_m: f64) -> Result<(usize, usize, usize), TrackListEditError> {
        self.simplification_selection()?;
        let tolerance_m = normalize_simplify_tolerance(tolerance_m).ok_or(TrackListEditError::InvalidSelection)?;
        if self.drawing.is_some() { return Err(TrackListEditError::InvalidSelection); }
        // One history entry for the entire selection, even if the existing
        // filter only clears needs_simplification (matching Iced).
        let before = self.history_snapshot("track-simplify");
        let (mut original_count, mut retained_count) = (0usize, 0usize);
        for (index, track) in self.tracks.iter_mut().enumerate() {
            if !self.selection.tracks.contains(&track.id) { continue; }
            original_count += track.segments.iter().map(|s| s.points.len()).sum::<usize>();
            let track = Arc::make_mut(track);
            simplify::simplify_track(track, tolerance_m);
            retained_count += track.cached_points;
            self.track_centers[index] = center_of(track.segments.iter()
                .flat_map(|seg| seg.points.iter()).map(|p| (p.lat, p.lon)));
        }
        // Old source keys may now denote different fixes. Unrelated points
        // and object selections must not be changed by this command.
        self.selection.points.retain(|&(id, _, _)| !self.selection.tracks.contains(&id));
        if self.tracklist.active_track_id().is_some_and(|id| self.selection.tracks.contains(&id)) {
            self.tracklist.reset_anchor();
        }
        self.sidebar_double_click.reset();
        self.last_track_clicked = None;
        self.last_waypoint_clicked = None;
        self.record_history(before);
        Ok((self.selection.tracks.len(), original_count, retained_count))
    }

    fn single_selected_index(&self, track: bool) -> Option<usize> {
        if track { single_selected_index(self.tracks.iter().map(|t| t.id), &self.selection.tracks) }
        else { single_selected_index(self.waypoints.iter().map(|w| w.id), &self.selection.waypoints) }
    }

    fn publish_list_controls(&self, ui: &DesktopWindow, track: bool) {
        ui.set_objects_selected(!self.selection.tracks.is_empty() || !self.selection.waypoints.is_empty());
        let index = self.single_selected_index(track);
        if track {
            ui.set_tracks_selected_tracklist_available(index.is_some_and(|i| desktop_tracklist::available(&self.tracks[i])));
            ui.set_tracks_selected_cleanup_available(index.is_some_and(|i| self.cleanup_allowed(self.tracks[i].id)));
            ui.set_tracks_selected_simplify_available(self.simplification_selection().is_ok());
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
        }
    }

    fn publish_list(&self, ui: &DesktopWindow, track: bool) {
        self.publish_history(ui);
        self.publish_list_controls(ui, track);
        if track {
            let rows = filtered_rows(self.tracks.iter().map(|t| (t.id, t.name.as_str(), t.visible)), &self.tracks_query, &self.selection.tracks);
            ui.set_tracks_count(i32::try_from(self.tracks.len()).unwrap_or(i32::MAX));
            ui.set_tracks_all_visible(self.tracks.iter().all(|t| t.visible));
            publish_rows(&self.track_rows,rows);
        } else {
            let rows = filtered_rows(self.waypoints.iter().map(|w| (w.id, w.name.as_str(), w.visible)), &self.waypoints_query, &self.selection.waypoints);
            ui.set_waypoints_count(i32::try_from(self.waypoints.len()).unwrap_or(i32::MAX));
            ui.set_waypoints_all_visible(self.waypoints.iter().all(|w| w.visible));
            publish_rows(&self.waypoint_rows,rows);
        }
    }

    fn publish_selection(&mut self) {
        self.tracklist.reconcile(&self.tracks, &self.selection);
        self.publish_object_selection();
    }

    fn publish_object_selection(&mut self) {
        self.selection_layer.sync(&self.selection.tracks,&self.tracks,self.track_edit.as_ref());
        self.waypoint_labels.set_selected(&self.selection.waypoints);
        publish_selected_rows(&self.track_rows, &self.selection.tracks);
        publish_selected_rows(&self.waypoint_rows, &self.selection.waypoints);
    }

    fn select_object(&mut self, track: bool, id: u64, ctrl: bool, shift: bool) -> bool {
        let (query, anchor) = if track { (&self.tracks_query, self.last_track_clicked) }
            else { (&self.waypoints_query, self.last_waypoint_clicked) };
        if !select_sidebar_click(&mut self.selection, &self.tracks, &self.waypoints,
            !track, id, query, anchor, ctrl, shift) { return false; }
        if track { self.last_track_clicked = Some(id); }
        else { self.last_waypoint_clicked = Some(id); }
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
        self.publish_selection();
        Some((track, id, selected))
    }

    /// A valid vertex gesture is scoped to the current visible table, not
    /// to the sidebar selection. A stale token is never a genuine miss.
    fn tracklist_vertex_scope(&self, revision: &str) -> Option<u64> {
        if !self.tracklist.action_is_current(&self.tracks, revision)
            || self.tracklist.map_token(&self.tracks) != revision.parse::<u64>().ok() { return None; }
        self.tracklist.active_track_id()
    }

    /// Read-only hit query using the original geometry and strict logical
    /// pixel radius. Outer None means invalid, inner None means empty map.
    fn tracklist_vertex_hit(&mut self, v: Viewport, c: Camera, x: f64, y: f64,
        revision: &str) -> Option<Option<VertexHit>> {
        if !(x >= 0.0 && x < v.w && y >= 0.0 && y < v.h) { return None; }
        let id = self.tracklist_vertex_scope(revision)?;
        Some(self.map_hit_index.hit_vertex(&self.tracks, &HashSet::from([id]),
            c.projection(v), (x,y)).hit)
    }

    fn select_tracklist_vertex(&mut self, v: Viewport, c: Camera, x: f64, y: f64,
        revision: &str, ctrl: bool, shift: bool) -> bool {
        let Some(hit) = self.tracklist_vertex_hit(v,c,x,y,revision) else { return false; };
        let previous_count = self.selection.tracks.len();
        if !self.tracklist.map_click(&self.tracks, &mut self.selection, revision, hit.as_ref(), ctrl, shift) {
            return false;
        }
        self.finish_tracklist_map_selection(previous_count);
        true
    }

    /// Commit only on release. The rectangle result has source refs, not
    /// raster pixels or LOD indices. Query and apply in one controller borrow.
    fn select_tracklist_rect(&mut self, v: Viewport, c: Camera, start: (f64,f64), end: (f64,f64),
        revision: &str, append: bool, subtract: bool) -> bool {
        let Some(rect) = map_drag_rect(v,start,end) else { return false; };
        let Some(id) = self.tracklist_vertex_scope(revision) else { return false; };
        let hits = {
            let count = self.tracks.iter().find(|t| t.id == id).map_or(0, |t| t.cached_points);
            let _span = desktop_tracklist::GuiSpan::new("map_vertex_rect_query", if subtract { 2 } else if append { 1 } else { 0 }, count);
            self.map_hit_index.vertices_in_rect(&self.tracks, &HashSet::from([id]), c.projection(v), rect)
        };
        let previous_count = self.selection.tracks.len();
        if !self.tracklist.map_marquee(&self.tracks, &mut self.selection, revision, &hits.vertices, append, subtract) {
            return false;
        }
        self.finish_tracklist_map_selection(previous_count);
        true
    }

    fn finish_tracklist_map_selection(&mut self, previous_count: usize) {
        self.sidebar_double_click.reset();
        self.last_track_clicked = None;
        self.last_waypoint_clicked = None;
        if self.selection.tracks.len() != previous_count { self.publish_object_selection(); }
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
        self.last_waypoint_clicked = None;
        self.publish_selection();
        // A subtractive gesture never reveals a row. A filtered-out hit
        // must not redirect scrolling to an unrelated selected object.
        Some(if subtract { (None,None) } else {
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
                Menu::track(t,point,english,removable,self.cleanup_diagnostics)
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
            if command == desktop_context::Command::Delete {
                let (tracks,waypoints) = if *track { (HashSet::from([*id]),HashSet::new()) }
                    else { (HashSet::new(),HashSet::from([*id])) };
                if self.deletion_targets(&tracks,&waypoints).2 != 0 { return None; }
            }
        }
        Some((menu,command))
    }

    fn select_all_or_clear(&mut self, all: bool) {
        self.sidebar_double_click.reset();
        self.tracklist.reset_anchor();
        self.selection = if all { selection_for_visible_objects(&self.tracks, &self.waypoints) }
            else { Selection::default() };
        self.last_track_clicked = None;
        self.last_waypoint_clicked = None;
        self.publish_selection();
    }

    fn filter(&mut self, ui: &DesktopWindow, track: bool, query: String) {
        self.sidebar_double_click.reset();
        if track { self.tracks_query = query; } else { self.waypoints_query = query; }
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

    // Do not allocate an ID belonging to a managed slot, including an
    // absent object in legacy session metadata. Reserve only on commit.
    fn next_local_object_id(&self) -> Option<(u64,u64)> {
        let next = self.session_metadata.as_ref().and_then(|s|
            s.sync_track_slots.keys().chain(s.sync_waypoint_slots.keys()).copied().max())
            .map_or(self.next_id, |id| self.next_id.max(id.saturating_add(1)));
        next_object_id(next, &self.tracks, &self.waypoints)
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
        self.last_track_clicked=None; self.last_waypoint_clicked=None;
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
        self.last_track_clicked=None; self.last_waypoint_clicked=None;
        self.sidebar_double_click.reset();
        self.record_history(before);
        Ok((id,append,count))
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
            self.last_waypoint_clicked = Some(id);
            self.tracklist.reset_anchor();
            self.waypoints_query.clear();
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
        let (id, next) = next_object_id(self.next_id, &self.tracks, &self.waypoints)
            .ok_or(CopyTrackError::IdExhausted)?;
        let copy = independent_track_copy(original, id, name.clone());
        let before = self.history_snapshot("copy");
        self.next_id = next;
        self.tracks.push(Arc::new(copy));
        self.track_centers.push(center);
        self.selection = Selection::default();
        self.selection.tracks.insert(id);
        self.last_track_clicked = None;
        self.last_waypoint_clicked = None;
        self.sidebar_double_click.reset();
        self.tracks_query.clear();
        self.record_history(before);
        Ok(name)
    }

    // Until D7 there is no live FoxySync dismissal service in Slint. Do not
    // remove managed objects or change their stored slot/dismissal metadata.
    // Local objects in the same selection may still be removed.
    fn deletion_targets(&self, tracks: &HashSet<u64>, waypoints: &HashSet<u64>) -> (HashSet<u64>, HashSet<u64>, usize) {
        let mut blocked = 0;
        let mut local_tracks = HashSet::new();
        let mut local_waypoints = HashSet::new();
        for t in self.tracks.iter().filter(|t| tracks.contains(&t.id)) {
            if matches!(&t.source, FileSource::Synced { .. }) || self.session_metadata.as_ref().is_some_and(|s| s.sync_track_slots.contains_key(&t.id)) {
                blocked += 1;
            } else { local_tracks.insert(t.id); }
        }
        for w in self.waypoints.iter().filter(|w| waypoints.contains(&w.id)) {
            if matches!(&w.source, FileSource::Synced { .. }) || self.session_metadata.as_ref().is_some_and(|s| s.sync_waypoint_slots.contains_key(&w.id)) {
                blocked += 1;
            } else { local_waypoints.insert(w.id); }
        }
        (local_tracks, local_waypoints, blocked)
    }

    fn remove_local_objects(&mut self, tracks: &HashSet<u64>, waypoints: &HashSet<u64>) -> (usize, usize, usize) {
        let (tracks, waypoints, blocked) = self.deletion_targets(tracks, waypoints);
        if tracks.is_empty() && waypoints.is_empty() { return (0, 0, blocked); }
        let before = self.history_snapshot("remove");
        // Never reuse a removed high ID, even with a legacy stale next_id.
        self.next_id = self.next_id.max(self.tracks.iter().map(|t| t.id)
            .chain(self.waypoints.iter().map(|w| w.id)).max().map_or(0, |id| id.saturating_add(1)));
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
        if nw > 0 { self.last_waypoint_clicked = None; self.waypoint_labels.invalidate(); }
        self.sidebar_double_click.reset();
        if nt + nw > 0 { self.record_history(before); }
        (nt, nw, blocked)
    }

    fn replace_overlay(&mut self, ui: &DesktopWindow, geometry: io::Result<geometry::Geometry>) {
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
        // Retire changed/deleted source versions promptly, but keep the
        // scale-independent index for unchanged tracks (including hidden ones).
        if self.map_hit_index.cached_tracks() != 0 { self.map_hit_index.retain_current(&self.tracks); }
        self.selection_layer.sync(&self.selection.tracks,&self.tracks,self.track_edit.as_ref());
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
        // Labels follow the current camera even while line tiles are pending.
        self.waypoint_labels.update(&self.waypoints, self.waypoint_edit.as_ref(), v, c);
        self.selection_layer.update(v,c);
        self.vertex_layer.update(&self.tracklist,&self.tracks,v,c);
        // Never carry an append draft into a replaced/edited source track.
        let stale=self.drawing.as_ref().and_then(|d|d.target.as_ref()).is_some_and(|t|!self.drawing_target_current(t));
        let wrong_tool=self.drawing.as_ref().is_some_and(|d| if d.freehand {
            ui.get_map_tool()!=5 || !ui.get_freehand_pressed() || tracklist_busy(ui)
        } else {ui.get_map_tool()!=4});
        if stale || wrong_tool {
            self.drawing=None;
            if stale {ui.set_object_action_status(DrawError::Stale.text(ui.get_english()).into());}
        }
        if let Some(draft)=&self.drawing {
            let cursor=(!tracklist_busy(ui) && ui.get_draw_cursor_visible()).then(||(f64::from(ui.get_map_mouse_x()),f64::from(ui.get_map_mouse_y())));
            self.drawing_layer.update(ui,draft,v,c,cursor);
        } else if ui.get_draw_active() {self.drawing_layer.clear(ui);}
        if self.rebuild_after.is_some() || self.pending_overlay.is_some() {
            if let Some(overlay) = self.overlay.as_mut() { overlay.reproject_held(v,c); }
            if let Some(deadline) = self.rebuild_after {
                let idle = self.overlay.as_mut().is_none_or(|overlay| overlay.retired());
                let pending_idle = self.pending_overlay.as_mut().is_none_or(|overlay| overlay.retired());
                if !idle || !pending_idle || Instant::now() < deadline { return; }
                self.rebuild_after = None;
                self.pending_overlay = None;
                let geometry = if let Some(edit) = &self.track_edit {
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

struct NativeDialogGuard(std::marker::PhantomData<Rc<()>>);

impl NativeDialogGuard {
    fn enter() -> Option<Self> {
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

fn tracklist_busy(ui: &DesktopWindow) -> bool {
    NativeDialogGuard::active() || ui.get_import_stage() != 0 || ui.get_export_stage() != 0
        || ui.get_prop_active() || ui.get_prop_saving() || ui.get_wm_selected()
}

fn open_new_waypoint(ui: &DesktopWindow, state: &mut PreviewState, camera: Camera,
    lat: f64, lon: f64, from_context: bool) {
    if tracklist_busy(ui) || state.waypoint_edit.is_some() { return; }
    let english = ui.get_english();
    let Some(waypoint) = state.new_waypoint(lat,lon,|id| {
        // Preserve the two legacy Iced name formats, including spacing.
        let prefix = if english { "New waypoint" } else { "Новая точка" };
        format!("{prefix}{}{id}", if from_context { "" } else { " " })
    }) else {
        ui.set_object_action_status(creation_error(english).into()); return;
    };
    let (lat,lon) = camera.lat_lon();
    let (year,ordinal) = foxy_services::calendar::local_today();
    let declination = declination::declination_deg(lat,lon,year,ordinal).unwrap_or(f64::NAN);
    let edit = desktop_waypoint_properties::WaypointEdit::new_draft(waypoint,declination);
    edit.publish(ui);
    state.waypoint_edit = Some(edit);
    state.waypoint_labels.invalidate();
    ui.set_prop_waypoint(true);
    ui.set_prop_active(true);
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
        ("track-draw", true) => "Draw track", ("track-draw", false) => "Нарисовать трек",
        ("track-freehand", true) => "Freehand", ("track-freehand", false) => "Свободное рисование",
        ("track-simplify", true) => "Simplify tracks", ("track-simplify", false) => "Упрощение треков",
        ("waypoint-create", true) => "Create waypoint", ("waypoint-create", false) => "Создание точки",
        ("waypoint-project", true) => "Project waypoint", ("waypoint-project", false) => "Проекция WPT",
        ("waypoint-properties", true) => "Waypoint properties", ("waypoint-properties", false) => "Свойства точки",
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

fn read_preview(path: &Path) -> io::Result<SessionPreview> {
    if !path.is_file() { return Err(io::Error::other("not a regular file")); }
    let session = load_session_from(path).ok_or_else(|| io::Error::other("cannot read session (unsupported or damaged file)"))?;
    Ok(preview_from_session(&std::path::absolute(path)?, session))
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

fn delete_objects(ui: &DesktopWindow, state: &RefCell<PreviewState>, tracks: HashSet<u64>, waypoints: HashSet<u64>) {
    let Some(_dialog_guard) = NativeDialogGuard::enter() else { return; };
    let english = ui.get_english();
    let (local_tracks, local_waypoints, blocked) = state.borrow().deletion_targets(&tracks, &waypoints);
    let count = local_tracks.len() + local_waypoints.len();
    if count == 0 {
        if blocked > 0 { ui.set_object_action_status(if english { "FoxySync objects cannot be removed before sync support" } else { "Удаление объектов FoxySync недоступно до подключения синхронизации" }.into()); }
        return;
    }
    // Keep explicit confirmation for destructive commands; do not hold
    // a mutable borrow across the platform dialog.
    let parent = ui.window().window_handle();
    let description = if english {
        format!("Remove {count} object(s) from the session? Source files will not be deleted. FoxySync objects skipped: {blocked}.")
    } else {
        format!("Удалить из сессии объектов: {count}? Исходные файлы останутся на диске. Пропущено объектов FoxySync: {blocked}.")
    };
    let answer = rfd::MessageDialog::new().set_parent(&parent)
        .set_title(if english { "Remove objects?" } else { "Удалить объекты?" })
        .set_description(&description).set_level(rfd::MessageLevel::Warning)
        .set_buttons(rfd::MessageButtons::OkCancel).show();
    if answer != rfd::MessageDialogResult::Ok { return; }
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
}

fn install_preview(ui: &DesktopWindow, preview: SessionPreview, state: &mut PreviewState, grids: &mut GridDisplay) -> Camera {
    // IDs may repeat across sessions; never retain a table from the old one.
    state.tracklist.close();
    state.drawing=None;
    state.drawing_layer.clear(ui);
    if state.waypoint_edit.take().is_some() {
        ui.set_prop_active(false);
        ui.set_prop_waypoint(false);
    }
    if state.waypoint_projection.take().is_some() {
        ui.set_prop_active(false);
        ui.set_prop_projection(false);
    }
    grids.set_session(preview.kit_overlays);
    ui.set_show_grid(preview.show_grid);
    ui.set_show_utm_grid(preview.show_utm_grid);
    ui.set_show_grid_labels(preview.show_grid_labels);
    ui.set_show_dem(preview.show_dem);
    ui.set_show_wiki(preview.show_wiki);
    ui.set_session_camera(preview.camera.is_some());
    ui.set_session_name(preview.name.as_str().into());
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
    state.session_metadata = Some(preview.metadata);
    state.session_path = Some(preview.source_path);
    ui.set_session_save_status("".into());
    state.clear_history();
    state.next_id = preview.next_id;
    state.tracks = preview.tracks;
    state.waypoints = preview.waypoints;
    state.selection = Selection::default();
    state.map_hit_index.clear();
    state.map_context=None;
    ui.set_map_context_open(false);
    ui.set_map_tool(0);
    state.last_track_clicked = None;
    state.last_waypoint_clicked = None;
    state.sidebar_double_click.reset();
    state.waypoint_labels.clear();
    state.selection_layer.clear();
    state.vertex_layer.clear();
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
    preview.camera.unwrap_or_else(default_camera)
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let opts = options(std::env::args_os().skip(1)).map_err(io::Error::other)?;
    if opts.help {
        println!("FoxyXplorer Desktop D6.4d.2\n--cleanup    read-only expert inspection (experimental)\n--tracklist-bench N    headless TrackList benchmark (3..1000000 points)\n--tracklist-fixture DIR    optionally write a synthetic tracklist.foxy into a NEW directory; requires --tracklist-bench\n--cache DIR    XYZ cache (default: system cache/foxy; writable only when online)\n--session FILE open .foxy session geometry, lists and initial camera\n--img-perf    observe Garmin GUI ticks, input events and completed render callbacks\n--img-event-camera    present the cached IMG and geometry on camera input (default)\n--img-timer-camera    use the previous timer-based presentation for comparison\nXYZ, DEM and Wikimapia network access are separately opt-in and off at startup. DEM and Wikimapia use their shared system caches. Portable session saves and local autosave are available. --autosave-test uses 5 seconds instead of 300. Local kits are restored from sessions; global IMG and XYZ preferences are profile-local. TrackList supports source point/segment edits and global Undo/Redo; interactive map editing is not yet available.");
        return Ok(());
    }
    if let Some(count) = opts.tracklist_bench {
        desktop_tracklist::run_benchmark(count, opts.tracklist_fixture.as_deref())?;
        return Ok(());
    }
    let profile = dirs::config_dir().ok_or_else(|| io::Error::other("no system config directory"))?.join("foxy-slint-dev");
    let system_cache = dirs::cache_dir().ok_or_else(|| io::Error::other("no system cache directory"))?;
    let root = opts.cache.unwrap_or_else(|| system_cache.join("foxy"));
    let extra = system_cache.join("foxy-slint");
    let prefs = Preferences::load(&profile);
    // D6.3c.1: identify every native desktop window as the same application.
    // Slint 1.19.1 requires an existing platform context for set_xdg_app_id;
    // select the default backend before creating either Window. The selector
    // still honors SLINT_BACKEND. Keep the experiment distinct from Iced's
    // foxyxplorer.desktop until the production packaging switch.
    #[cfg(target_os = "linux")]
    {
        slint::BackendSelector::new().select()?;
        slint::set_xdg_app_id("foxy-desktop")?;
    }
    let ui = DesktopWindow::new()?;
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
    ui.set_cleanup_diagnostics(opts.cleanup_diagnostics);
    ui.set_dark_mode(prefs.dark);
    ui.set_sidebar_visible(prefs.sidebar_visible);
    ui.set_sidebar_width(prefs.sidebar_width);
    ui.set_simplify_tenths((prefs.simplify_tolerance_m * 10.0).round() as f32);
    ui.window().set_size(LogicalSize::new(prefs.window_width, prefs.window_height));
    ui.window().set_maximized(prefs.maximized);

    // The local checkpoint and global map preferences are separate from all
    // portable session files and from the Iced profile.
    let preview_state = Rc::new(RefCell::new(PreviewState { cleanup_diagnostics: opts.cleanup_diagnostics, ..Default::default() }));
    let inspection = Rc::new(RefCell::new(desktop_inspection::InspectionDisplay::default()));
    let grids = Rc::new(RefCell::new(GridDisplay::default()));
    let search_display = Rc::new(RefCell::new(desktop_search::SearchDisplay::default()));
    let importer = Rc::new(RefCell::new(ImportDisplay::default()));
    let exporter = Rc::new(RefCell::new(ExportDisplay::default()));
    let export_kit = Rc::new(RefCell::new(None::<PathBuf>));
    grids.borrow().attach(&ui);
    {
        let state = preview_state.borrow();
        ui.set_tracks(state.track_rows.clone().into());
        ui.set_waypoints(state.waypoint_rows.clone().into());
        state.waypoint_labels.attach(&ui);
        state.selection_layer.attach(&ui);
        state.vertex_layer.attach(&ui);
    }
    let (mut autosave, recovered, startup_notice) = desktop_autosave::DesktopAutosave::open(&profile, opts.autosave_test)?;
    let map_preferences = MapPreferences::load(&profile);
    if let Some(notice) = startup_notice {
        eprintln!("[desktop-autosave] {notice}");
        ui.set_autosave_notice(notice.into());
    }
    let explicit = opts.session.as_deref().filter(|path| !desktop_autosave::is_internal_session(&profile,path));
    let restore_global_selection = explicit.is_none();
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
        let dirty = previous.is_some() || saved.last_kit.is_some() || !saved.tracks.is_empty() || !saved.waypoints.is_empty();
        let fallback = profile.join("session.foxy");
        let preview = preview_from_session(previous.as_deref().unwrap_or(&fallback), saved);
        let next = install_preview(&ui, preview, &mut preview_state.borrow_mut(), &mut grids.borrow_mut());
        preview_state.borrow_mut().session_path = previous;
        if preview_state.borrow().session_path.is_none() {
            ui.set_session_name((if ui.get_english() { "Local session" } else { "Локальная сессия" }).into());
        }
        // The v3 codec has no dirty bit. Conservatively require confirmation
        // before discarding recovered objects; never mark a portable file saved.
        ui.set_import_dirty(dirty);
        ui.set_autosave_status((if ui.get_english() { "Local autosave restored" } else { "Локальная копия восстановлена" }).into());
        println!("[desktop-autosave] workspace restored: {}", fallback.display());
        next
    } else { default_camera() };
    let autosave = Rc::new(RefCell::new(autosave));
    let initial = Rc::new(Cell::new(initial));
    println!("[desktop] D5.4b.1 profile={} cache={} (offline at startup; online mode writes this cache)", profile.display(), root.display());
    let mut cache = DesktopCache::new(root, extra)?;
    ui.set_attribution(desktop_tiles::attribution(BasemapSource::Osm).into());
    let camera = Rc::new(Cell::new(initial.get()));
    let refresh = Rc::new(Cell::new(false));
    let local_cache = Rc::new(RefCell::new(None::<LocalCache>));
    let garmin_cache = Rc::new(RefCell::new(GarminCache::default()));
    // Load the kit for the already installed session, without fitting its
    // bounds or overwriting its embedded reference data. Global IMG/XYZ
    // selection belongs to this profile, not to an explicitly opened file.
    restore_session_kit(&ui, &preview_state.borrow(), &mut local_cache.borrow_mut(),
        &mut grids.borrow_mut(), &mut export_kit.borrow_mut());
    if restore_global_selection { ui.set_basemap_index(map_preferences.xyz_index); }
    map_preferences.reopen_garmin(&ui, &mut garmin_cache.borrow_mut(), restore_global_selection);
    let dem = Rc::new(RefCell::new(DemDisplay::new(&ui)?));
    let wikimapia = Rc::new(RefCell::new(WikimapiaDisplay::new(&ui, Some(system_cache.join("foxy/wikimapia/v1")))?));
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
        Rc::new(move |ui: &DesktopWindow, local: bool| -> io::Result<Session> {
            let active = local_cache.borrow().as_ref().map_or(0, |cache| {
                cache.session_layer(if ui.get_local_active() && !ui.get_garmin_active() { ui.get_local_index() } else { -1 })
            });
            let kit_path = export_kit.borrow();
            let state = state.borrow();
            let flags = desktop_session::ViewFlags::from_ui(ui);
            let overlays = grids.borrow().session_overlays();
            let kit = kit_path.as_deref().map(|path| (path, active));
            if local {
                desktop_session::local_snapshot(&state, camera.get(), flags, overlays, kit)
            } else {
                desktop_session::snapshot(&state, camera.get(), flags, overlays, kit)
            }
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
            let Some(v) = viewport(&ui) else { return };
            let mut c = camera.get();
            c.zoom_at(v, f64::from(x), f64::from(y), f64::from(delta));
            apply(&ui,c,false);
        });
    }
    {
        let camera = camera.clone();
        let initial = initial.clone();
        ui.on_reset_view(move || camera.set(initial.get()));
    }
    {
        let camera = camera.clone();
        let initial = initial.clone();
        let weak = ui.as_weak();
        // Retain the last directory for this process only, without modifying
        // production preferences.
        let preview_state = preview_state.clone();
        let grids = grids.clone();
        let last_dir = RefCell::new(preview_state.borrow().session_path.as_deref().and_then(Path::parent).map(Path::to_path_buf));
        let local_cache = local_cache.clone();
        let export_kit = export_kit.clone();
        let autosave = autosave.clone();
        let profile = profile.clone();
        let search = search_display.clone();
        ui.on_open_session(move || {
            let Some(ui) = weak.upgrade() else { return };
            if ui.get_import_stage() != 0 || ui.get_export_stage() != 0 || ui.get_prop_active() { return; }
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
            match read_preview(&path) {
                Ok(preview) => {
                    if !desktop_import::confirm_discard(&ui) { return; }
                    search.borrow_mut().reset_source(&ui);
                    let next = install_preview(&ui, preview, &mut preview_state.borrow_mut(), &mut grids.borrow_mut());
                    restore_session_kit(&ui, &preview_state.borrow(), &mut local_cache.borrow_mut(),
                        &mut grids.borrow_mut(), &mut export_kit.borrow_mut());
                    ui.set_basemap_index(BasemapSource::Osm.index() as i32);
                    initial.set(next);
                    camera.set(next);
                    *last_dir.borrow_mut() = path.parent().map(Path::to_path_buf);
                    autosave.borrow_mut().request_soon();
                    ui.set_autosave_status("".into());
                    println!("[desktop] session opened: {}", path.display());
                }
                Err(e) => {
                    eprintln!("[desktop] cannot open {}: {e}", path.display());
                    ui.set_session_error(path.file_name().unwrap_or(path.as_os_str()).to_string_lossy().as_ref().into());
                }
            }
        });
    }
    {
        let camera = camera.clone();
        let initial = initial.clone();
        let local_cache = local_cache.clone();
        let grids = grids.clone();
        let weak = ui.as_weak();
        let last_dir = RefCell::new(export_kit.borrow().as_deref().and_then(Path::parent).map(Path::to_path_buf));
        let export_kit = export_kit.clone();
        let search = search_display.clone();
        ui.on_open_kit(move || {
            let Some(ui) = weak.upgrade() else { return };
            if ui.get_import_stage() != 0 || ui.get_export_stage() != 0 || ui.get_prop_active() { return; }
            let Some(_dialog_guard) = NativeDialogGuard::enter() else { return; };
            let parent = ui.window().window_handle();
            let mut dialog = rfd::FileDialog::new().set_parent(&parent)
                .set_title(if ui.get_english() { "Open map kit (read-only)" } else { "Открыть комплект (только чтение)" });
            if let Some(dir) = last_dir.borrow().as_ref() { dialog = dialog.set_directory(dir); }
            let Some(path) = dialog.pick_folder() else { return };
            let name = path.file_name().unwrap_or(path.as_os_str()).to_string_lossy();
            let kit = match PreparedKit::read(&path) {
                Ok(kit) => kit,
                Err(error) => {
                    eprintln!("[desktop-ozf] cannot open {}: {error}", path.display());
                    ui.set_kit_error(name.as_ref().into());
                    return;
                }
            };
            // Manual opening keeps the old workflow: select and fit the first
            // local map, and apply the existing grid replacement rule.
            search.borrow_mut().reset_source(&ui);
            let fit = kit.install(&ui, &path, &mut local_cache.borrow_mut(), &mut grids.borrow_mut(), None);
            if let Some(next) = fit { initial.set(next); camera.set(next); }
            *last_dir.borrow_mut() = path.parent().map(Path::to_path_buf);
            *export_kit.borrow_mut() = Some(path.clone());
            ui.set_import_dirty(true);
            println!("[desktop-ozf] read-only kit opened: {}",path.display());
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
            if ui.get_import_stage() != 0 || ui.get_export_stage() != 0 || ui.get_prop_active() { return; }
            let Some(_dialog_guard) = NativeDialogGuard::enter() else { return; };
            let previous = state.borrow().session_path.clone();
            let kit_path = export_kit.borrow().clone();
            let result = (|| -> io::Result<Option<PathBuf>> {
                let Some(path) = desktop_session::choose_destination(&ui, previous.as_deref(), kit_path.as_deref())? else { return Ok(None); };
                if desktop_autosave::is_internal_session(&profile, &path) {
                    return Err(io::Error::other(if ui.get_english() { "Choose a portable file, not the internal autosave" } else { "Выберите отдельный файл, а не служебную копию" }));
                }
                let snapshot = capture_session(&ui, false)?;
                let path = std::path::absolute(path)?;
                write_session_to(&snapshot, &path)?;
                Ok(Some(path))
            })();
            match result {
                Ok(Some(path)) => {
                    state.borrow_mut().session_path = Some(path.clone());
                    ui.set_session_name(path.file_name().unwrap_or(path.as_os_str()).to_string_lossy().as_ref().into());
                    ui.set_session_camera(true);
                    ui.set_import_dirty(false);
                    autosave.borrow_mut().request_soon();
                    ui.set_session_error("".into());
                    ui.set_session_save_status((if ui.get_english() { "Session saved" } else { "Сессия сохранена" }).into());
                    println!("[desktop] session saved: {}", path.display());
                }
                Ok(None) => {},
                Err(error) => {
                    eprintln!("[desktop] session save failed: {error}");
                    ui.set_session_save_status(format!("{}: {error}", if ui.get_english() { "Session not saved" } else { "Сессия не сохранена" }).into());
                }
            }
        });
    }
    {
        let camera = camera.clone();
        let initial = initial.clone();
        let local_cache = local_cache.clone();
        let weak = ui.as_weak();
        ui.on_fit_local_map(move || {
            let Some(ui)=weak.upgrade() else { return };
            let Some(v)=viewport(&ui) else { return };
            let cache=local_cache.borrow();
            let Some(cache)=cache.as_ref() else { return };
            let Some(index)=cache.valid_index(ui.get_local_index()) else { return };
            if let Some(next)=cache.fit_camera(index,v) { initial.set(next);camera.set(next); }
        });
    }
    {
        let garmin_cache=garmin_cache.clone();
        let weak=ui.as_weak();
        let last_dir=RefCell::new(map_preferences.garmin_path.as_deref().and_then(Path::parent).map(Path::to_path_buf));
        ui.on_open_garmin(move || {
            let Some(ui)=weak.upgrade() else { return };
            let Some(_dialog_guard) = NativeDialogGuard::enter() else { return; };
            let parent=ui.window().window_handle();
            let mut dialog=rfd::FileDialog::new().set_parent(&parent)
                .set_title(if ui.get_english() { "Open Garmin IMG" } else { "Открыть карту Garmin IMG" })
                .add_filter("Garmin IMG",&["img","IMG"]);
            if let Some(dir)=last_dir.borrow().as_ref() { dialog=dialog.set_directory(dir); }
            let Some(path)=dialog.pick_file() else { return };
            *last_dir.borrow_mut()=path.parent().map(Path::to_path_buf);
            garmin_cache.borrow_mut().request_open(path);
            ui.set_garmin_error("".into());
            ui.set_garmin_opening(true);
            ui.set_garmin_active(true);
            ui.set_local_active(false);
            ui.set_network_enabled(false);
        });
    }
    {
        let camera=camera.clone();
        let initial=initial.clone();
        let garmin_cache=garmin_cache.clone();
        let weak=ui.as_weak();
        ui.on_fit_garmin_map(move || {
            let Some(ui)=weak.upgrade() else { return };
            let Some(v)=viewport(&ui) else { return };
            if let Some(next)=garmin_cache.borrow().fit_camera(v) { initial.set(next); camera.set(next); }
        });
    }
    {
        let camera = camera.clone();
        let preview_state = preview_state.clone();
        ui.on_center_object(move |track,index| {
            if let Some(next) = preview_state.borrow().center(track,index,camera.get()) { camera.set(next); }
        });
    }
    {
        let state = preview_state.clone();
        let camera = camera.clone();
        let weak = ui.as_weak();
        ui.on_map_select_at(move |x, y, ctrl, shift| {
            let Some(ui) = weak.upgrade() else { return -1; };
            if ui.get_map_tool() != 1 || ui.get_import_stage() != 0 || ui.get_export_stage() != 0
                || ui.get_prop_active() || ui.get_wm_selected() { return -1; }
            let Some(v) = viewport(&ui) else { return -1; };
            let (x,y) = (f64::from(x),f64::from(y));
            if !(x >= 0.0 && x < v.w && y >= 0.0 && y < v.h) { return -1; }
            let mut state = state.borrow_mut();
            let Some((track,id,selected)) = state.select_map_at(v,camera.get(),x,y,ctrl,shift)
                else { return 0; };
            state.publish_list_controls(&ui, true);
            state.publish_list_controls(&ui, false);
            if selected {
                // Reveal a currently listed row by stable ID, without clearing
                // the user's filter or changing the camera.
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
            if let Ok(mut state) = state.try_borrow_mut() { open_new_waypoint(&ui,&mut state,c,lat,lon,false); }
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
    // The press chooses between a vertex click and a marquee candidate,
    // without modifying selection. A press on a vertex is reserved for
    // later D6.7 geometry dragging; Alt bypasses that hit classification.
    let vertex_gesture = Rc::new(Cell::new(None::<VertexGesture>));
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
                if state.tracklist_vertex_scope(revision.as_str()).is_none() { return -1; }
                false
            } else {
                let Some(hit) = state.tracklist_vertex_hit(v,c,start.0,start.1,revision.as_str()) else { return -1; };
                hit.is_some()
            };
            capture.set(Some(VertexGesture { viewport:v, camera:c, start, revision:token }));
            if hit { 1 } else { 0 }
        });
    }
    {
        let state = preview_state.clone();
        let camera = camera.clone();
        let capture = vertex_gesture.clone();
        let weak = ui.as_weak();
        ui.on_map_vertex_click(move |revision, x, y, ctrl, shift| {
            let press = capture.take();
            let Some(ui) = weak.upgrade() else { return; };
            if ui.get_map_tool() != 2 || tracklist_busy(&ui) { return; }
            let Some(v) = viewport(&ui) else { return; };
            let Ok(token) = revision.as_str().parse::<u64>() else { return; };
            let c = camera.get();
            let start = (f64::from(x),f64::from(y));
            if press != Some(VertexGesture { viewport:v, camera:c, start, revision:token }) { return; }
            let Ok(mut state) = state.try_borrow_mut() else { return; };
            if state.select_tracklist_vertex(v, c, start.0, start.1, revision.as_str(), ctrl, shift) {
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
            if state.select_tracklist_rect(v,c,start,(f64::from(x1),f64::from(y1)),revision.as_str(),append,subtract) {
                state.publish_list_controls(&ui,true);
                state.publish_list_controls(&ui,false);
                state.publish_tracklist_edit_controls(&ui);
            }
        });
    }
    {
        let state = preview_state.clone();
        let camera = camera.clone();
        let weak = ui.as_weak();
        ui.on_map_select_rect(move |x0,y0,x1,y1,append,subtract| {
            let Some(ui) = weak.upgrade() else { return; };
            if ui.get_map_tool() != 1 || ui.get_import_stage() != 0 || ui.get_export_stage() != 0
                || ui.get_prop_active() || ui.get_wm_selected() { return; }
            let Some(v) = viewport(&ui) else { return; };
            let mut state = state.borrow_mut();
            let Some((track_row,waypoint_row)) = state.select_map_rect(v,camera.get(),
                (f64::from(x0),f64::from(y0)),(f64::from(x1),f64::from(y1)),append,subtract) else { return; };
            state.publish_list_controls(&ui,true);
            state.publish_list_controls(&ui,false);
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
            if state.drawing.is_some() { return; }
            let tolerance_m = slider_simplify_tolerance(ui.get_simplify_tenths());
            match state.apply_simplification(tolerance_m) {
                Ok((tracks, original, retained)) => {
                    state.sync_tracklist(&ui);
                    state.publish_selection();
                    state.publish_list(&ui, true);
                    state.publish_list(&ui, false);
                    state.invalidate_geometry(&ui);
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
        });
    }
    {
        let state = preview_state.clone();
        let weak = ui.as_weak();
        ui.on_select_object(move |track, object_id, ctrl, shift| {
            let Some(ui) = weak.upgrade() else { return; };
            if ui.get_import_stage() != 0 || ui.get_export_stage() != 0 || ui.get_prop_active() { return; }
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
                if tracklist_busy(&ui) { return; }
                let weak_state = Rc::downgrade(&state);
                let weak_parent = ui.as_weak();
                let mut state = state.borrow_mut();
                let Some(source) = state.tracklist_target(id) else { return; };
                let PreviewState { tracklist, tracks, selection, .. } = &mut *state;
                tracklist.sync(tracks, selection, ui.get_english(), ui.get_dark_mode());
                if let Err(error) = tracklist.open(&ui, source, selection, ui.get_english(), ui.get_dark_mode()) {
                    ui.set_object_action_status(format!("{}: {error}", if ui.get_english() { "Cannot open TrackList" } else { "Не удалось открыть TrackList" }).into());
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
                            state.last_waypoint_clicked = None;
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
                state.publish_tracklist_edit_controls(&ui);
            }
        };
        ui.on_object_menu_action(move |track, object_id, action| {
            let Some(ui) = weak.upgrade() else { return; };
            if track && action == 3 { eprintln!("Track copy: menu command received"); }
            if ui.get_import_stage() != 0 || ui.get_export_stage() != 0 || ui.get_prop_active() {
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
                            status.push_str(if ui.get_english() { " · Cannot open TrackList" } else { " · Не удалось открыть TrackList" });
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
                    delete_objects(&ui, state.as_ref(), tracks, waypoints);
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
        let state = preview_state.clone();
        ui.on_tracklist_available(move |id| id.as_str().parse::<u64>().ok()
            .is_some_and(|id| state.borrow().tracklist_target(id).is_some()));
        let state = preview_state.clone();
        ui.on_cleanup_available(move |id| id.as_str().parse::<u64>().ok()
            .is_some_and(|id| state.borrow().cleanup_allowed(id)));
    }
    {
        let state = preview_state.clone();
        let weak = ui.as_weak();
        ui.on_delete_selected_objects(move || {
            let Some(ui) = weak.upgrade() else { return; };
            if ui.get_import_stage() != 0 || ui.get_export_stage() != 0 || ui.get_prop_active() || ui.get_wm_selected() { return; }
            let (tracks, waypoints) = { let s = state.borrow(); (s.selection.tracks.clone(), s.selection.waypoints.clone()) };
            delete_objects(&ui, state.as_ref(), tracks, waypoints);
        });
    }
    {
        let state = preview_state.clone();
        let weak = ui.as_weak();
        ui.on_waypoint_coordinate_text(move |object_id, action| {
            let Some(ui) = weak.upgrade() else { return Default::default(); };
            if ui.get_import_stage() != 0 || ui.get_export_stage() != 0 || ui.get_prop_active() { return Default::default(); }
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
            if ui.get_import_stage() != 0 || ui.get_export_stage() != 0 || ui.get_prop_active() { return; }
            let mut state = state.borrow_mut();
            state.select_all_or_clear(all);
            state.publish_list_controls(&ui, true);
            state.publish_list_controls(&ui, false);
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
            if ui.get_import_stage() != 0 || ui.get_export_stage() != 0 || ui.get_prop_active() { return; }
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
            if ui.get_import_stage() != 0 || ui.get_export_stage() != 0 || ui.get_prop_active() { return; }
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
            if ui.get_import_stage() != 0 || ui.get_export_stage() != 0 || ui.get_prop_active() { return; }
            let (Ok(id), Ok(gap)) = (object_id.as_str().parse::<u64>(), usize::try_from(gap)) else { return; };
            let mut state = state.borrow_mut();
            if state.move_dragged(track, id, gap) {
                state.publish_list(&ui, track);
                if track { state.invalidate_geometry(&ui); }
                ui.set_import_dirty(true);
            }
        });
    }
    {
        let state = preview_state.clone();
        let weak = ui.as_weak();
        ui.on_open_track_properties(move |index| {
            let Some(ui) = weak.upgrade() else { return; };
            if ui.get_import_stage() != 0 || ui.get_export_stage() != 0 || ui.get_prop_active() { return; }
            let mut state = state.borrow_mut();
            let Some(track) = usize::try_from(index).ok().and_then(|i| state.tracks.get(i)).cloned() else { return; };
            let managed_slot=state.tracklist_slot_protected(track.id);
            let edit = desktop_properties::TrackEdit::new(track).with_managed_slot(managed_slot);
            edit.publish(&ui, None);
            ui.set_prop_waypoint(false);
            ui.set_prop_fill_page(false);
            ui.set_prop_saving(false);
            ui.set_prop_save_error("".into());
            ui.set_prop_error("".into());
            state.track_edit = Some(edit);
            ui.set_prop_active(true);
        });
    }
    {
        let state = preview_state.clone();
        let weak = ui.as_weak();
        ui.on_edit_track_property(move |field, value| {
            let Some(ui) = weak.upgrade() else { return; };
            if ui.get_prop_saving() { return; }
            ui.set_prop_save_error("".into());
            let mut state = state.borrow_mut();
            if state.track_edit.as_ref().is_some_and(|edit| state.tracklist_slot_protected(edit.id())) { return; }
            let Some(edit) = state.track_edit.as_mut() else { return; };
            let old_style = edit.render_style();
            let accepted = desktop_properties::input(field, value.as_str()).is_some_and(|input| edit.edit(input));
            if accepted {
                let redraw = old_style != edit.render_style();
                edit.publish(&ui, (field == 6).then_some(value.as_str()));
                ui.set_prop_error("".into());
                if redraw { state.invalidate_geometry(&ui); }
            } else {
                ui.set_prop_error((if ui.get_english() { "Invalid value; correct it or cancel." } else { "Недопустимое значение; исправьте его или отмените изменения." }).into());
            }
        });
    }
    {
        let state = preview_state.clone();
        let weak = ui.as_weak();
        let autosave = autosave.clone();
        ui.on_finish_track_properties(move |apply| {
            let Some(ui) = weak.upgrade() else { return; };
            if ui.get_prop_saving() { return; }
            if apply && !ui.get_prop_error().is_empty() { return; }
            let mut state = state.borrow_mut();
            let Some(edit) = state.track_edit.take() else { return; };
            let redraw_on_discard = edit.visual_change();
            let before = apply.then(|| state.history_snapshot("track-properties"));
            if apply && !state.tracklist_slot_protected(edit.id()) && edit.commit(&mut state.tracks) {
                if let Some(before) = before { state.record_history(before); }
                state.publish_list(&ui, true);
                ui.set_import_dirty(true);
                ui.set_session_save_status("".into());
                autosave.borrow_mut().request_soon();
                // The pending preview already represents the committed style.
            } else if redraw_on_discard {
                // Retire any obsolete preview render jobs on cancellation.
                state.invalidate_geometry(&ui);
            }
            ui.set_prop_active(false);
        });
    }
    {
        let state = preview_state.clone();
        let weak = ui.as_weak();
        let export_kit = export_kit.clone();
        ui.on_save_track_properties(move || {
            let Some(ui) = weak.upgrade() else { return; };
            if !ui.get_prop_active() || ui.get_prop_waypoint() || ui.get_prop_saving()
                || !ui.get_prop_error().is_empty() { return; }
            let snapshot = {
                let state = state.borrow();
                state.track_edit.as_ref().filter(|edit| !state.tracklist_slot_protected(edit.id()))
                    .and_then(|edit| edit.save_snapshot(&state.tracks))
            };
            let Some(snapshot) = snapshot else { return; };
            let directory = export_kit.borrow().as_ref().and_then(|kit| {
                let tracks = kit.join("10-Tracks");
                if tracks.is_dir() { Some(tracks) } else if kit.is_dir() { Some(kit.clone()) } else { None }
            });
            let Some(_dialog_guard) = NativeDialogGuard::enter() else { return; };
            ui.set_prop_save_error("".into());
            ui.set_prop_saving(true);
            // No RefCell borrow may survive a native modal dialog.
            let destination = desktop_export::choose_track_destination(&ui, &snapshot.props.description, directory.as_deref());
            match destination {
                Ok(Some(path)) => match desktop_export::start_track_save(snapshot, path) {
                    Ok(worker) => { state.borrow_mut().track_save = Some(worker); return; }
                    Err(error) => ui.set_prop_save_error(format!("{}: {error}",
                        if ui.get_english() { "Cannot start save" } else { "Не удалось запустить сохранение" }).into()),
                },
                Ok(None) => {},
                Err(error) => ui.set_prop_save_error(error.into()),
            }
            ui.set_prop_saving(false);
        });
    }
    {
        let state = preview_state.clone();
        let weak = ui.as_weak();
        let camera = camera.clone();
        ui.on_open_waypoint_properties(move |index| {
            let Some(ui) = weak.upgrade() else { return; };
            if ui.get_import_stage() != 0 || ui.get_export_stage() != 0 || ui.get_prop_active() { return; }
            let mut state = state.borrow_mut();
            let Some(waypoint) = usize::try_from(index).ok().and_then(|i| state.waypoints.get(i)).cloned() else { return; };
            // The desktop Iced editor uses the magnetic declination at the
            // map centre. Freeze it while the modal editor is open.
            let (lat, lon) = camera.get().lat_lon();
            let (year, ordinal) = foxy_services::calendar::local_today();
            let declination = declination::declination_deg(lat, lon, year, ordinal).unwrap_or(f64::NAN);
            let edit = desktop_waypoint_properties::WaypointEdit::new(waypoint, declination);
            edit.publish(&ui);
            state.waypoint_edit = Some(edit);
            ui.set_prop_waypoint(true);
            ui.set_prop_active(true);
        });
    }
    {
        let state = preview_state.clone();
        let weak = ui.as_weak();
        let grids = grids.clone();
        ui.on_edit_waypoint_property(move |field, value| {
            let Some(ui) = weak.upgrade() else { return; };
            let mut state = state.borrow_mut();
            let Some(edit) = state.waypoint_edit.as_mut() else { return; };
            let old = edit.render_style();
            let accepted = if field == 2 {
                edit.edit_coordinates(value.as_str(), grids.borrow().active_grid())
            } else { edit.edit(field, value.as_str()) };
            if accepted {
                let next = edit.render_style();
                if (old.0, old.1) != (next.0, next.1) { edit.publish_elevation(&ui); }
                edit.publish_colors(&ui);
                edit.publish_error(&ui);
                if old != next { state.waypoint_labels.invalidate(); }
            } else { edit.publish_error(&ui); }
        });
    }
    {
        let state = preview_state.clone();
        let weak = ui.as_weak();
        ui.on_edit_waypoint_category(move |index| {
            let Some(ui) = weak.upgrade() else { return; };
            let mut state = state.borrow_mut();
            let Some(edit) = state.waypoint_edit.as_mut() else { return; };
            let old = edit.render_style();
            if edit.category(index) {
                let redraw = old != edit.render_style();
                edit.publish_category(&ui);
                if redraw { state.waypoint_labels.invalidate(); }
            }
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
        });
    }
    {
        let state = preview_state.clone();
        let weak = ui.as_weak();
        let autosave = autosave.clone();
        ui.on_finish_waypoint_projection(move |apply, azimuth, distance| {
            let Some(ui) = weak.upgrade() else { return; };
            if !ui.get_prop_active() || !ui.get_prop_projection() || NativeDialogGuard::active()
                || ui.get_import_stage() != 0 || ui.get_export_stage() != 0 { return; }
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
        let state = preview_state.clone();
        let weak = ui.as_weak();
        let autosave = autosave.clone();
        ui.on_finish_waypoint_properties(move |apply| {
            let Some(ui) = weak.upgrade() else { return; };
            let mut state = state.borrow_mut();
            if apply && state.waypoint_edit.as_ref().is_some_and(|edit| !edit.valid()) { return; }
            let Some(edit) = state.waypoint_edit.take() else { return; };
            let is_new = edit.is_new();
            let redraw_on_discard = is_new || edit.visual_change();
            let changed = if is_new {
                let changed = apply && edit.into_new().is_some_and(|w| state.insert_new_waypoint(w,false));
                if apply && !changed { ui.set_object_action_status(creation_error(ui.get_english()).into()); }
                changed
            } else {
                let before = apply.then(|| state.history_snapshot("waypoint-properties"));
                if apply && edit.commit(&mut state.waypoints) {
                    if let Some(before) = before { state.record_history(before); }
                    state.waypoint_centers = state.waypoints.iter().map(|w| center_of([(w.lat, w.lon)])).collect();
                    true
                } else { false }
            };
            if changed {
                state.waypoint_labels.invalidate();
                state.publish_list(&ui, false);
                ui.set_import_dirty(true);
                ui.set_session_save_status("".into());
                autosave.borrow_mut().request_soon();
            } else if redraw_on_discard {
                state.waypoint_labels.invalidate();
            }
            ui.set_prop_active(false);
            ui.set_prop_waypoint(false);
        });
    }
    {
        let importer = importer.clone();
        let grids = grids.clone();
        let weak = ui.as_weak();
        let last_dir = RefCell::new(None::<PathBuf>);
        ui.on_import_files(move || {
            let Some(ui) = weak.upgrade() else { return };
            if ui.get_import_stage() != 0 || ui.get_export_stage() != 0 || ui.get_prop_active() { return; }
            let Some(_dialog_guard) = NativeDialogGuard::enter() else { return; };
            let parent = ui.window().window_handle();
            let mut dialog = rfd::FileDialog::new().set_parent(&parent)
                .set_title(if ui.get_english() { "Import geodata" } else { "Импорт геоданных" })
                .add_filter("GPX / PLT / WPT / KML / MS / FIT / TRK",
                    &["gpx", "plt", "wpt", "kml", "klm", "ms", "fit", "trk", "GPX", "PLT", "WPT", "KML", "KLM", "MS", "FIT", "TRK"]);
            if let Some(dir) = last_dir.borrow().as_ref() { dialog = dialog.set_directory(dir); }
            let Some(paths) = dialog.pick_files() else { return };
            if paths.is_empty() { return; }
            *last_dir.borrow_mut() = paths.first().and_then(|p| p.parent()).map(Path::to_path_buf);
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
        let exporter = exporter.clone();
        let state = preview_state.clone();
        let weak = ui.as_weak();
        ui.on_export_files(move || {
            let Some(ui) = weak.upgrade() else { return };
            if ui.get_import_stage() != 0 || ui.get_export_stage() != 0 || ui.get_prop_active() { return; }
            exporter.borrow_mut().open(&ui, &state.borrow());
        });
    }
    {
        let exporter = exporter.clone();
        let weak = ui.as_weak();
        ui.on_export_toggle(move |tracks, index| {
            if let Some(ui) = weak.upgrade().filter(|ui| ui.get_export_stage() == 1) {
                exporter.borrow().toggle(&ui, tracks, index);
            }
        });
    }
    {
        let exporter = exporter.clone();
        let weak = ui.as_weak();
        ui.on_export_group(move |tracks, mode| {
            if let Some(ui) = weak.upgrade().filter(|ui| ui.get_export_stage() == 1) {
                exporter.borrow().select_group(&ui, tracks, mode);
            }
        });
    }
    {
        let exporter = exporter.clone();
        let weak = ui.as_weak();
        ui.on_export_cancel(move || {
            if let Some(ui) = weak.upgrade().filter(|ui| ui.get_export_stage() == 1) {
                exporter.borrow_mut().cancel(&ui);
            }
        });
    }
    {
        let exporter = exporter.clone();
        let weak = ui.as_weak();
        ui.on_export_write(move || {
            let Some(ui) = weak.upgrade().filter(|ui| ui.get_export_stage() == 1) else { return };
            let Some(plan) = exporter.borrow().plan(ui.get_export_format()) else { return };
            // Prefer the kit's existing 10-Tracks directory, as in Iced.
            // Never create a directory or change kit data automatically.
            let directory = export_kit.borrow().as_ref().map(|kit| {
                let tracks = kit.join("10-Tracks");
                if tracks.is_dir() { tracks } else { kit.clone() }
            }).or_else(|| exporter.borrow().directory());
            // Do not hold an exporter borrow across a native modal dialog.
            let Some(_dialog_guard) = NativeDialogGuard::enter() else { return; };
            match desktop_export::choose_destination(&ui, &plan, directory.as_deref()) {
                Ok(Some(path)) => exporter.borrow_mut().start(&ui, plan, path),
                Ok(None) => {},
                Err(error) => ui.set_export_error(error.into()),
            }
        });
    }
    {
        let state=preview_state.clone(); let grids=grids.clone(); let wm=wikimapia.clone();
        let camera=camera.clone(); let weak=ui.as_weak();
        ui.on_map_context_at(move |x,y| {
            let Some(ui)=weak.upgrade() else { return false; };
            if ui.get_import_stage()!=0 || ui.get_export_stage()!=0 || ui.get_prop_active() { return false; }
            let Some(v)=viewport(&ui) else { return false; };
            let c=camera.get(); let pointer=(f64::from(x),f64::from(y));
            // Right click does not select or deselect session objects. Close
            // the old reference card before creating the next context.
            if ui.get_wm_selected() { wm.borrow_mut().close(&ui); }
            let mut s=state.borrow_mut();
            s.sidebar_double_click.reset();
            s.map_context=None;
            let grids=grids.borrow();
            let Some(menu)=s.context_at(v,c,pointer,ui.get_english(),
                || (ui.get_show_grid() && ui.get_grid_available()).then(||
                    grids.context_grid(v,c,pointer,ui.get_show_grid_labels())).flatten(),
                || (ui.get_show_wiki() && ui.get_wiki_available()).then(||
                    grids.context_wiki(v,c,pointer,|name|ui.invoke_measure_wiki_label(name.into()))).flatten(),
                || wm.borrow().context_place(&ui,v,c,pointer)) else { return false; };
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
        ui.on_map_context_action(move |action| {
            use desktop_context::{Command,Target};
            let Some(ui)=weak.upgrade() else {return Default::default();};
            if ui.get_import_stage()!=0 || ui.get_export_stage()!=0 || ui.get_prop_active() {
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
                    let mut state = state.borrow_mut();
                    if menu.target == Target::Reference {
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
                    } else { open_new_waypoint(&ui,&mut state,camera.get(),lat,lon,true); }
                }
                Command::ProjectWaypoint => {
                    if let Target::Object { track:false, id } = menu.target {
                        ui.invoke_object_menu_action(false,id.to_string().into(),7);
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
                // Pending commands are not dispatchable until their editor
                // stage enables them and supplies the actual action.
                _=>{}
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
    ui.on_refresh_tiles({ let refresh = refresh.clone(); move || refresh.set(true) });

    // Save the real geometry while the window still exists, not after hide().
    let normal_size = Rc::new(Cell::new((prefs.window_width, prefs.window_height)));
    let closing = Rc::new(Cell::new(None::<Preferences>));
    {
        let weak = ui.as_weak();
        let normal_size = normal_size.clone();
        let closing = closing.clone();
        let importer = importer.clone();
        let capture_session = capture_session.clone();
        let autosave = autosave.clone();
        let garmin_cache = garmin_cache.clone();
        let state = preview_state.clone();
        ui.window().on_close_requested(move || {
            if let Some(ui) = weak.upgrade() {
                if ui.get_import_stage() != 0 || ui.get_export_stage() != 0 || ui.get_prop_active() || ui.get_prop_saving() { return CloseRequestResponse::KeepWindowShown; }
                let Some(_dialog_guard) = NativeDialogGuard::enter() else { return CloseRequestResponse::KeepWindowShown; };
                let maps = MapPreferences::capture(&ui, &garmin_cache.borrow());
                let result = autosave.borrow_mut().flush(&ui, capture_session(&ui, true), maps);
                if let Err(error) = result {
                    let parent = ui.window().window_handle();
                    let english = ui.get_english();
                    let response = rfd::MessageDialog::new().set_parent(&parent)
                        .set_title(if english { "Autosave failed" } else { "Ошибка автосохранения" })
                        .set_description(&format!("{error}\n\n{}", if english { "Exit without saving the latest local changes? Cancel to keep working and save a separate file." } else { "Выйти без сохранения последних изменений в локальной копии? Отмена — остаться и сохранить отдельный файл." }))
                        .set_level(rfd::MessageLevel::Warning).set_buttons(rfd::MessageButtons::OkCancel).show();
                    if response != rfd::MessageDialogResult::Ok { return CloseRequestResponse::KeepWindowShown; }
                }
                importer.borrow_mut().cancel();
                state.borrow_mut().tracklist.close();
                remember_normal_size(&ui, &normal_size);
                closing.set(Some(capture_preferences(&ui, normal_size.get(), ui.window().is_maximized())));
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
    let timer = Timer::default();
    let weak = ui.as_weak();
    let sampled_size = normal_size.clone();
    let mut previous = None;
    let mut keys: Vec<TileId> = Vec::new();
    timer.start(TimerMode::Repeated, Duration::from_millis(16), move || {
        let tick_started = img_perf.is_some().then(Instant::now);
        let Some(ui) = weak.upgrade() else { return };
        remember_normal_size(&ui, &sampled_size);
        // Poll imports even when a basemap has its own early return or the
        // viewport has not yet been laid out. Only this GUI thread installs data.
        importer.borrow_mut().poll(&ui, &mut preview_state.borrow_mut());
        exporter.borrow_mut().poll(&ui);
        {
            use std::sync::mpsc::TryRecvError;
            let mut state = preview_state.borrow_mut();
            let result = state.track_save.as_ref().map(|worker| worker.try_recv());
            if let Some(result) = result.filter(|result| !matches!(result, Err(TryRecvError::Empty))) {
                state.track_save = None;
                ui.set_prop_saving(false);
                match result {
                    Ok(desktop_export::TrackSaveResult { path, result: Ok(()) }) => {
                        let before = state.history_snapshot("track-properties");
                        let committed = state.track_edit.take().is_some_and(|edit| {
                            !state.tracklist_slot_protected(edit.id()) && edit.commit_saved(&mut state.tracks)
                        });
                        if committed {
                            // commit_saved preserves Arc identity on a no-op save.
                            if before.tracks.iter().zip(&state.tracks).any(|(a, b)| !Arc::ptr_eq(a, b)) {
                                state.record_history(before);
                            }
                            state.publish_list(&ui, true);
                            ui.set_import_dirty(true);
                            ui.set_session_save_status("".into());
                            autosave.borrow_mut().request_soon();
                            ui.set_export_status(format!("{}: {}", if ui.get_english() { "Saved" } else { "Сохранено" }, path.display()).into());
                        } else {
                            // A stale completion must never replace a different object.
                            state.invalidate_geometry(&ui);
                            ui.set_export_status(format!("{}: {}", if ui.get_english() { "File saved, but track changed; session not updated" } else { "Файл сохранён, но объект изменился; сессия не обновлена" }, path.display()).into());
                        }
                        ui.set_prop_active(false);
                    }
                    Ok(desktop_export::TrackSaveResult { path, result: Err(error) }) => {
                        ui.set_prop_save_error(format!("{}: {}: {error}", if ui.get_english() { "Save failed" } else { "Ошибка сохранения" }, path.display()).into());
                    }
                    Err(_) => ui.set_prop_save_error((if ui.get_english() { "Save worker failed" } else { "Ошибка фоновой записи" }).into()),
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
        let source = usize::try_from(ui.get_basemap_index()).ok().and_then(BasemapSource::from_index).unwrap_or(BasemapSource::Osm);
        preview_state.borrow_mut().update_geometry(&ui,v,c);
        grids.borrow_mut().update(&ui,v,c,local_cache.borrow().as_ref());
        let reload = refresh.replace(false);
        // Independent terrain overlay: poll before the IMG/OZF early returns.
        dem.borrow_mut().update(&ui, v, c, reload);
        wikimapia.borrow_mut().update(&ui,v,c,local_cache.borrow().as_ref());
        // Garmin uses the same basemap image model, never a network overlay.
        // Poll file-open jobs even when another map has been selected.
        garmin_cache.borrow_mut().update(&ui,&rows,v,c,reload);
        if ui.get_garmin_active() && garmin_cache.borrow().unavailable() {
            // An inaccessible IMG must not strand the restored session on a
            // blank map or enable network requests. Keep the error visible.
            ui.set_garmin_active(false);
            ui.set_network_enabled(false);
            previous = None;
            keys.clear();
        }
        if ui.get_garmin_active() {
            if let Some(local)=local_cache.borrow_mut().as_mut() { local.suspend(); }
            cache.update(source,false,&[],false);
            ui.set_local_active(false);
            ui.set_local_limited(false);
            ui.set_network_enabled(false);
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
                    cache.update(source,false,&[],false);
                    ui.set_provider_pause(false);
                    ui.set_network_enabled(false);
                    previous=None;
                    keys.clear();
                    ui.set_attribution(ui.get_local_maps().row_data(index).unwrap_or_default());
                    local.update(&ui,&rows,index,v,c,reload);
                    return;
                }
            }
            // A transient invalid combo-box index must never retain stale rows.
            ui.set_local_active(false);
        }
        if let Some(local)=local_cache.borrow_mut().as_mut() { local.suspend(); }
        ui.set_local_limited(false);
        let online = ui.get_network_enabled();
        let key = (v, c, source, online);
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
        let changed = cache.update(source, online, &ids, reload);
        ui.set_tile_pending(cache.pending() as i32);
        ui.set_tile_failed(cache.failed() as i32);
        ui.set_provider_pause(cache.cooling_down());
        if previous == Some(key) && !changed && !reload { return; }
        let had_online_view = previous.is_some();
        if previous.is_none_or(|(_, _, old_source, _)| old_source != source) {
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
    let run_result = ui.run();
    timer.stop();
    shutdown_state.borrow_mut().tracklist.close();
    drop(timer);
    run_result?;
    let next = closing.get().unwrap_or_else(|| capture_preferences(&ui, normal_size.get(), prefs.maximized));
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
        let flags=desktop_session::ViewFlags {grid:true,utm:false,labels:true,wiki:true,dem:false,dark:false};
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
        let flags=desktop_session::ViewFlags {grid:true,utm:false,labels:true,wiki:true,dem:false,dark:false};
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
        let flags=desktop_session::ViewFlags {grid:true,utm:false,labels:true,wiki:true,dem:false,dark:false};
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
        let flags=desktop_session::ViewFlags {grid:true,utm:false,labels:true,wiki:true,dem:false,dark:false};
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
        let flags = desktop_session::ViewFlags { grid:true,utm:false,labels:true,wiki:true,dem:false,dark:false };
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
        let flags = desktop_session::ViewFlags { grid:true,utm:false,labels:true,wiki:true,dem:false,dark:false };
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
        let flags=desktop_session::ViewFlags {grid:true,utm:false,labels:true,wiki:true,dem:false,dark:false};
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
        let flags = desktop_session::ViewFlags { grid:true,utm:false,labels:true,wiki:true,dem:false,dark:false };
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
        let flags = desktop_session::ViewFlags { grid:true,utm:false,labels:true,wiki:true,dem:false,dark:false };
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
        let flags=desktop_session::ViewFlags { grid:true,utm:false,labels:true,wiki:true,dem:false,dark:false };
        let mut metadata=desktop_session::snapshot(&state,c,flags,None,None).unwrap();
        // A track which becomes managed after a menu was opened must still
        // be rejected. A waypoint already managed by its slot is disabled.
        let menu=state.context_at(v,c,(450.0,300.0),false,||None,||None,||None).unwrap();
        assert_eq!(menu.allowed(Command::Delete as i32),Some(Command::Delete));
        state.map_context=Some(menu);
        metadata.sync_track_slots.insert(1,1);
        metadata.sync_waypoint_slots.insert(8,2);
        state.session_metadata=Some(metadata);
        assert!(state.take_map_context(Command::Delete as i32).is_none());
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
    fn map_context_area_has_area_commands_instead_of_track_editor_commands() {
        use desktop_context::{Command,Menu};
        let (mut state,_,_)=map_selection_fixture();
        Arc::make_mut(&mut state.tracks[0]).area=Some(foxy_core::domain::AreaKind::Polygon);
        let menu=Menu::track(&state.tracks[0],Some((0.0,0.0)),true,true,false);
        let rows=menu.rows();
        assert!(rows.iter().any(|r|r.action==Command::EditArea as i32 && !r.available));
        assert!(rows.iter().any(|r|r.action==Command::AreaToTrack as i32 && !r.available));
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
        state.select_all_or_clear(false);
        assert!(state.selection.tracks.is_empty());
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
        assert!(press != VertexGesture { viewport:Viewport::new(800.0,600.0,2.0).unwrap(), ..press });
        assert!(press != VertexGesture { revision:6, ..press });
        assert!(press != VertexGesture { start:(401.0,300.0), ..press });
        let rect = map_drag_rect(v,start,(-100.0,900.0)).unwrap();
        assert_eq!(rect,QueryRect::from_corners(start,(0.0,600.0)).unwrap());
        assert!(map_drag_rect(v,(800.0,300.0),start).is_none());
        assert!(map_drag_rect(v,start,(f64::NAN,0.0)).is_none());
    }

    #[test]
    fn vertex_marquee_without_live_table_never_clears_selection_or_builds_index() {
        let (mut state,v,c) = map_selection_fixture();
        state.selection.points.insert((1,0,0));
        assert!(state.tracklist_vertex_hit(v,c,400.0,300.0,"0").is_none());
        assert!(!state.select_tracklist_rect(v,c,(10.0,10.0),(790.0,590.0),"0",false,false));
        assert!(state.selection.points.contains(&(1,0,0)));
        assert_eq!(state.map_hit_index.cached_tracks(),0);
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
    fn removal_never_touches_files_or_foxysync_slot_metadata() {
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
        let flags = desktop_session::ViewFlags { grid: true, utm: false, labels: true, wiki: true, dem: false, dark: false };
        let mut metadata = desktop_session::snapshot(&state, default_camera(), flags, None, None).unwrap();
        metadata.sync_waypoint_slots.insert(7, 1);
        state.session_metadata = Some(metadata);
        state.selection.waypoints.extend([5,7]);
        assert_eq!(state.remove_local_objects(&HashSet::new(), &HashSet::from([5,7])), (0,1,1));
        assert_eq!(state.waypoints[0].id, 7);
        assert_eq!(state.waypoint_centers, vec![Some((0.4,0.5))]);
        assert_eq!(state.selection.waypoints, HashSet::from([7]));
        assert_eq!(state.session_metadata.as_ref().unwrap().sync_waypoint_slots.get(&7), Some(&1));
        assert_eq!(std::fs::read(path).unwrap(), b"original recording");
        assert_eq!(state.next_id, 8);
    }

    #[test]
    fn prefs_clamp_and_ignore_invalid_values() {
        let prefs = Preferences::parse("language=en\ntheme=dark\nsidebar=hidden\nsidebar_width=999\nsidebar_width=NaN\nwindow_width=100\nwindow_height=99999\nmaximized=true\nunknown=x");
        assert_eq!(prefs, Preferences { english: true, dark: true, sidebar_visible: false, sidebar_width: 999.0, window_width: 860.0, window_height: 8192.0, maximized: true, simplify_tolerance_m: DEFAULT_TOLERANCE_M });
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
    fn old_preferences_keep_the_default_window_size() {
        let prefs = Preferences::parse("language=en\nsidebar_width=280");
        assert_eq!(prefs, Preferences { english: true, sidebar_width: 280.0, ..Preferences::default() });
    }

    #[test]
    fn prefs_round_trip_in_an_explicit_profile() {
        let temp = tempfile::tempdir().unwrap();
        let other = temp.path().join("iced");
        std::fs::create_dir(&other).unwrap();
        let sentinel = other.join("session.foxy");
        std::fs::write(&sentinel, b"untouched").unwrap();
        let profile = temp.path().join("foxy-slint-dev");
        let prefs = Preferences { english: true, dark: true, sidebar_visible: false, sidebar_width: 950.0, window_width: 1536.0, window_height: 920.0, maximized: true, simplify_tolerance_m: 6.7 };
        prefs.save(&profile).unwrap();
        assert_eq!(Preferences::load(&profile), prefs);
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
            foxydrop_folder: String::new(), kit_overlays: None,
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
        state.select_all_or_clear(true);
        assert_eq!(state.selection.tracks, state.tracks.iter().filter(|t| t.visible).map(|t| t.id).collect::<HashSet<_>>());
        assert_eq!(state.selection.waypoints, state.waypoints.iter().filter(|w| w.visible).map(|w| w.id).collect::<HashSet<_>>());
        assert_eq!((state.last_track_clicked, state.last_waypoint_clicked), (None, None));
        state.select_all_or_clear(false);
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
            wiki: true, dem: false, dark: false };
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
        assert!(options([OsString::from("--online")]).is_err());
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
