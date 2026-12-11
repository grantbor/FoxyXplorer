//! D5.2 desktop shell: maps, batch geodata import and export.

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

use foxy_core::{
    commands::{VisibilityCommand, apply_track_visibility, apply_waypoint_visibility},
    domain::{Track, Waypoint},
    map::{MercatorView, XyzView, xyz::{Camera, TileId, Viewport, visible}},
    search_text::NameQuery,
    session::{KitOverlays, load_session_from},
};
use slint::{CloseRequestResponse, ComponentHandle, LogicalSize, Model, Timer, TimerMode, VecModel};
use std::{cell::{Cell, RefCell}, ffi::OsString, io::{self, Write}, path::{Path, PathBuf}, rc::Rc, sync::Arc, time::{Duration, Instant}};
use desktop_tiles::DesktopCache;
use foxy_services::{local_kit, online_tiles::BasemapSource};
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
}

impl Default for Preferences {
    fn default() -> Self {
        Self { english: false, dark: false, sidebar_visible: true, sidebar_width: 320.0,
            window_width: 1200.0, window_height: 800.0, maximized: false }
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
        writeln!(tmp, "language={}\ntheme={}\nsidebar={}\nsidebar_width={}\nwindow_width={}\nwindow_height={}\nmaximized={}",
            if self.english { "en" } else { "ru" },
            if self.dark { "dark" } else { "light" },
            if self.sidebar_visible { "shown" } else { "hidden" }, self.sidebar_width,
            self.window_width, self.window_height, self.maximized)?;
        tmp.as_file().sync_all()?;
        tmp.persist(profile.join("desktop-prefs.txt")).map_err(|e| e.error)?;
        Ok(())
    }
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
    }
}

#[derive(Default, Debug, PartialEq, Eq)]
struct Options {
    cache: Option<PathBuf>,
    session: Option<PathBuf>,
    help: bool,
    img_perf: bool,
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
            Some("--img-event-camera") => opts.img_timer_camera = false,
            Some("--img-timer-camera") => opts.img_timer_camera = true,
            Some("--cache") if opts.cache.is_none() => {
                opts.cache = Some(args.next().filter(|x| !x.is_empty()).ok_or("--cache requires a directory")?.into());
            }
            Some("--session") if opts.session.is_none() => {
                opts.session = Some(args.next().filter(|x| !x.is_empty()).ok_or("--session requires a file")?.into());
            }
            _ => return Err(format!("unknown or repeated argument: {}", arg.to_string_lossy())),
        }
    }
    Ok(opts)
}

fn default_camera() -> Camera {
    Camera::from_lat_lon(55.518843, 59.587983, 13.0).expect("valid default view")
}

fn viewport(ui: &DesktopWindow) -> Option<Viewport> {
    Viewport::new(f64::from(ui.get_viewport_width()), f64::from(ui.get_viewport_height()), f64::from(ui.window().scale_factor()))
}

// Both the CLI and the native chooser use the same read-only path. Decode
// completely before replacing any existing lists or the camera.
struct SessionPreview {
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
fn filtered_rows<'a>(items: impl Iterator<Item = (&'a str, bool)>, query: &str) -> Vec<DesktopObject> {
    let query = NameQuery::new(query);
    items.enumerate().filter_map(|(index, (name, visible))| {
        if !query.matches(name) { return None; }
        Some(DesktopObject { name: name.into(), visible, source_index: i32::try_from(index).ok()? })
    }).collect()
}

// Visibility clicks update rows in place, keeping the virtualized list and
// its scroll position. A different filter replaces the set of row indices.
fn publish_rows(model: &VecModel<DesktopObject>, rows: Vec<DesktopObject>) {
    let same_indices = model.row_count() == rows.len() && rows.iter().enumerate().all(|(i,row)|
        model.row_data(i).is_some_and(|old| old.source_index == row.source_index));
    if same_indices {
        for (i,row) in rows.into_iter().enumerate() {
            if model.row_data(i).is_none_or(|old| old.name != row.name || old.visible != row.visible) {
                model.set_row_data(i,row);
            }
        }
    } else { model.set_vec(rows); }
}

#[derive(Default)]
struct PreviewState {
    next_id: u64,
    overlay: Option<desktop_overlay::Overlay>,
    pending_overlay: Option<desktop_overlay::Overlay>,
    tracks: Vec<Arc<Track>>,
    waypoints: Vec<Arc<Waypoint>>,
    track_centers: Vec<Option<(f64, f64)>>,
    waypoint_centers: Vec<Option<(f64, f64)>>,
    tracks_query: String,
    waypoints_query: String,
    track_rows: Rc<VecModel<DesktopObject>>,
    waypoint_rows: Rc<VecModel<DesktopObject>>,
    rebuild_after: Option<Instant>,
}

impl PreviewState {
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
        batch.assign_ids(next);
        let stats = batch.apply(&mut self.tracks, &mut self.waypoints, &mut self.next_id, action);
        self.track_centers = self.tracks.iter().map(|t| center_of(t.segments.iter()
            .flat_map(|seg| seg.points.iter()).map(|p| (p.lat,p.lon)))).collect();
        self.waypoint_centers = self.waypoints.iter().map(|w| center_of([(w.lat,w.lon)])).collect();
        Ok(stats)
    }

    fn center(&self, track: bool, index: i32, current: Camera) -> Option<Camera> {
        let rows = if track { &self.track_centers } else { &self.waypoint_centers };
        let (x,y) = rows.get(usize::try_from(index).ok()?).copied().flatten()?;
        Camera::from_xyz(XyzView { x,y,zoom:current.zoom })
    }

    fn publish_list(&self, ui: &DesktopWindow, track: bool) {
        if track {
            let rows = filtered_rows(self.tracks.iter().map(|t| (t.name.as_str(), t.visible)), &self.tracks_query);
            ui.set_tracks_count(i32::try_from(self.tracks.len()).unwrap_or(i32::MAX));
            ui.set_tracks_all_visible(self.tracks.iter().all(|t| t.visible));
            publish_rows(&self.track_rows,rows);
        } else {
            let rows = filtered_rows(self.waypoints.iter().map(|w| (w.name.as_str(), w.visible)), &self.waypoints_query);
            ui.set_waypoints_count(i32::try_from(self.waypoints.len()).unwrap_or(i32::MAX));
            ui.set_waypoints_all_visible(self.waypoints.iter().all(|w| w.visible));
            publish_rows(&self.waypoint_rows,rows);
        }
    }

    fn filter(&mut self, ui: &DesktopWindow, track: bool, query: String) {
        if track { self.tracks_query = query; } else { self.waypoints_query = query; }
        self.publish_list(ui, track);
    }

    // Preview-only commands. The source session is not retained as a writable
    // path. -1 means all objects of this kind, including filtered-out rows.
    fn toggle(&mut self, track: bool, index: i32) -> bool {
        if track {
            let command = if index == -1 {
                if self.tracks.is_empty() { return false; }
                VisibilityCommand::ToggleAll
            } else {
                let Some(t) = usize::try_from(index).ok().and_then(|i| self.tracks.get(i)) else { return false; };
                VisibilityCommand::Set { id: t.id, visible: !t.visible }
            };
            apply_track_visibility(&mut self.tracks, command);
        } else {
            let command = if index == -1 {
                if self.waypoints.is_empty() { return false; }
                VisibilityCommand::ToggleAll
            } else {
                let Some(w) = usize::try_from(index).ok().and_then(|i| self.waypoints.get(i)) else { return false; };
                VisibilityCommand::Set { id: w.id, visible: !w.visible }
            };
            apply_waypoint_visibility(&mut self.waypoints, command);
        }
        true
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
        if self.rebuild_after.is_some() || self.pending_overlay.is_some() {
            if let Some(overlay) = self.overlay.as_mut() { overlay.reproject_held(v,c); }
            if let Some(deadline) = self.rebuild_after {
                let idle = self.overlay.as_mut().is_none_or(|overlay| overlay.retired());
                let pending_idle = self.pending_overlay.as_mut().is_none_or(|overlay| overlay.retired());
                if !idle || !pending_idle || Instant::now() < deadline { return; }
                self.rebuild_after = None;
                self.pending_overlay = None;
                match geometry::Geometry::from_session_objects(&self.tracks,&self.waypoints) {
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

fn read_preview(path: &Path) -> io::Result<SessionPreview> {
    if !path.is_file() { return Err(io::Error::other("not a regular file")); }
    let session = load_session_from(path).ok_or_else(|| io::Error::other("cannot read session (unsupported or damaged file)"))?;
    Ok(SessionPreview {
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
        kit_overlays: session.kit_overlays,
        track_centers: session.tracks.iter().map(|t| center_of(t.segments.iter()
            .flat_map(|seg| seg.points.iter()).map(|p| (p.lat,p.lon)))).collect(),
        waypoint_centers: session.waypoints.iter().map(|w| center_of([(w.lat,w.lon)])).collect(),
        geometry: geometry::Geometry::from_session_objects(&session.tracks,&session.waypoints),
        tracks: session.tracks,
        waypoints: session.waypoints,
    })
}

fn install_preview(ui: &DesktopWindow, preview: SessionPreview, state: &mut PreviewState, grids: &mut GridDisplay) -> Camera {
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
    ui.set_import_dirty(false);
    // Reset both filters only on a successful new session load. No edits to
    // the previous session or its in-flight result may reach the new one.
    state.next_id = preview.next_id;
    state.tracks = preview.tracks;
    state.waypoints = preview.waypoints;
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
        println!("FoxyXplorer Desktop D5.2\n--cache DIR    XYZ cache (default: system cache/foxy; writable only when online)\n--session FILE read-only .foxy session geometry, lists and initial camera\n--img-perf    observe Garmin GUI ticks, input events and completed render callbacks\n--img-event-camera    present the cached IMG and geometry on camera input (default)\n--img-timer-camera    use the previous timer-based presentation for comparison\nXYZ, DEM and Wikimapia network access are separately opt-in and off at startup. DEM and Wikimapia use their shared system caches. Geodata export is available. Session writes and editing are not yet available.");
        return Ok(());
    }
    let profile = dirs::config_dir().ok_or_else(|| io::Error::other("no system config directory"))?.join("foxy-slint-dev");
    let system_cache = dirs::cache_dir().ok_or_else(|| io::Error::other("no system cache directory"))?;
    let root = opts.cache.unwrap_or_else(|| system_cache.join("foxy"));
    let extra = system_cache.join("foxy-slint");
    let prefs = Preferences::load(&profile);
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
    ui.set_dark_mode(prefs.dark);
    ui.set_sidebar_visible(prefs.sidebar_visible);
    ui.set_sidebar_width(prefs.sidebar_width);
    ui.window().set_size(LogicalSize::new(prefs.window_width, prefs.window_height));
    ui.window().set_maximized(prefs.maximized);

    // Do not call SessionPaths::load_session(), which has startup migration/
    // recovery semantics. Do not read paths embedded in the preview session.
    let preview_state = Rc::new(RefCell::new(PreviewState::default()));
    let grids = Rc::new(RefCell::new(GridDisplay::default()));
    let importer = Rc::new(RefCell::new(ImportDisplay::default()));
    let exporter = Rc::new(RefCell::new(ExportDisplay::default()));
    let export_kit = Rc::new(RefCell::new(None::<PathBuf>));
    grids.borrow().attach(&ui);
    {
        let state = preview_state.borrow();
        ui.set_tracks(state.track_rows.clone().into());
        ui.set_waypoints(state.waypoint_rows.clone().into());
    }
    let initial = match opts.session.as_deref() {
        Some(path) => install_preview(&ui, read_preview(path)?, &mut preview_state.borrow_mut(), &mut grids.borrow_mut()),
        None => default_camera(),
    };
    let initial = Rc::new(Cell::new(initial));
    println!("[desktop] D5.2 profile={} cache={} (offline at startup; online mode writes this cache)", profile.display(), root.display());
    let mut cache = DesktopCache::new(root, extra)?;
    ui.set_attribution(desktop_tiles::attribution(BasemapSource::Osm).into());
    let camera = Rc::new(Cell::new(initial.get()));
    let refresh = Rc::new(Cell::new(false));
    let local_cache = Rc::new(RefCell::new(None::<LocalCache>));
    let garmin_cache = Rc::new(RefCell::new(GarminCache::default()));
    let dem = Rc::new(RefCell::new(DemDisplay::new(&ui)?));
    let wikimapia = Rc::new(RefCell::new(WikimapiaDisplay::new(&ui, Some(system_cache.join("foxy/wikimapia/v1")))?));
    let rows = Rc::new(VecModel::<DesktopTile>::default());
    ui.set_tiles(rows.clone().into());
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
        let last_dir = RefCell::new(opts.session.as_deref().and_then(Path::parent).map(Path::to_path_buf));
        ui.on_open_session(move || {
            let Some(ui) = weak.upgrade() else { return };
            if ui.get_import_stage() != 0 || ui.get_export_stage() != 0 { return; }
            let parent = ui.window().window_handle();
            let mut dialog = rfd::FileDialog::new()
                .set_parent(&parent)
                .set_title(if ui.get_english() { "Open session (read-only)" } else { "Открыть сессию (только чтение)" })
                .add_filter("FoxyXplorer (.foxy)", &["foxy"]);
            if let Some(dir) = last_dir.borrow().as_ref() { dialog = dialog.set_directory(dir); }
            let Some(path) = dialog.pick_file() else { return };
            match read_preview(&path) {
                Ok(preview) => {
                    if !desktop_import::confirm_discard(&ui) { return; }
                    let next = install_preview(&ui, preview, &mut preview_state.borrow_mut(), &mut grids.borrow_mut());
                    initial.set(next);
                    camera.set(next);
                    *last_dir.borrow_mut() = path.parent().map(Path::to_path_buf);
                    println!("[desktop] session preview opened: {}", path.display());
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
        let last_dir = RefCell::new(None::<PathBuf>);
        let export_kit = export_kit.clone();
        ui.on_open_kit(move || {
            let Some(ui) = weak.upgrade() else { return };
            if ui.get_import_stage() != 0 || ui.get_export_stage() != 0 { return; }
            let parent = ui.window().window_handle();
            let mut dialog = rfd::FileDialog::new().set_parent(&parent)
                .set_title(if ui.get_english() { "Open map kit (read-only)" } else { "Открыть комплект (только чтение)" });
            if let Some(dir) = last_dir.borrow().as_ref() { dialog = dialog.set_directory(dir); }
            let Some(path) = dialog.pick_folder() else { return };
            let name = path.file_name().unwrap_or(path.as_os_str()).to_string_lossy();
            if !local_kit::looks_like_map_kit(&path) {
                eprintln!("[desktop-ozf] not a map kit: {}",path.display());
                ui.set_kit_error(name.as_ref().into());
                return;
            }
            let kit = match local_kit::read_kit(&path) {
                Ok(kit) => kit,
                Err(error) => {
                    eprintln!("[desktop-ozf] cannot open {}: {error:?}",path.display());
                    ui.set_kit_error(name.as_ref().into());
                    return;
                }
            };
            for note in &kit.notes { eprintln!("[desktop-ozf] {note:?}"); }
            if let Some((grid,_)) = kit.grid.as_ref() {
                println!("[desktop-ozf] kit has {} grid nodes",grid.nodes.len());
            }
            let (next,names) = if kit.layers.is_empty() { (None,Vec::new()) } else {
                match LocalCache::new(kit.layers) {
                    Ok((cache,names)) => (Some(cache),names),
                    Err(e) => {
                        eprintln!("[desktop-ozf] cannot prepare {}: {e}",path.display());
                        ui.set_kit_error(name.as_ref().into());
                        return;
                    }
                }
            };
            // Commit only after the new kit has been fully validated. The
            // previous worker's replies cannot reach this replacement cache.
            let has_maps = next.is_some();
            let fit = next.as_ref().and_then(|cache| viewport(&ui).and_then(|v| cache.fit_camera(0,v)));
            *local_cache.borrow_mut() = next;
            let wiki=kit.grid_source.as_deref().map(|source|foxy_services::wiki::load_for_grid(source)
                .unwrap_or_else(|e|{eprintln!("[desktop-wiki] {e}");Vec::new()})).unwrap_or_default();
            grids.borrow_mut().set_kit(kit.grid,wiki);
            let map_rows = Rc::new(VecModel::<slint::SharedString>::default());
            map_rows.set_vec(names.iter().map(|name| name.as_str().into()).collect::<Vec<slint::SharedString>>());
            ui.set_local_maps(map_rows.into());
            ui.set_local_index(if has_maps { 0 } else { -1 });
            ui.set_local_active(has_maps);
            ui.set_garmin_active(false);
            ui.set_local_limited(false);
            ui.set_kit_name(name.as_ref().into());
            ui.set_kit_error("".into());
            if has_maps { ui.set_network_enabled(false); }
            if let Some(next) = fit { initial.set(next);camera.set(next); }
            *last_dir.borrow_mut() = path.parent().map(Path::to_path_buf);
            *export_kit.borrow_mut() = Some(path.clone());
            println!("[desktop-ozf] read-only kit opened: {}",path.display());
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
        let last_dir=RefCell::new(None::<PathBuf>);
        ui.on_open_garmin(move || {
            let Some(ui)=weak.upgrade() else { return };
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
        let weak = ui.as_weak();
        ui.on_filter_objects(move |track,query| {
            let Some(ui) = weak.upgrade() else { return };
            state.borrow_mut().filter(&ui, track, query.to_string());
        });
    }
    {
        let state = preview_state.clone();
        let weak = ui.as_weak();
        ui.on_toggle_object(move |track,index| {
            let Some(ui) = weak.upgrade() else { return };
            if ui.get_import_stage() != 0 || ui.get_export_stage() != 0 { return; }
            let mut state = state.borrow_mut();
            if state.toggle(track,index) {
                state.publish_list(&ui,track);
                state.invalidate_geometry(&ui);
            }
        });
    }
    {
        let importer = importer.clone();
        let grids = grids.clone();
        let weak = ui.as_weak();
        let last_dir = RefCell::new(None::<PathBuf>);
        ui.on_import_files(move || {
            let Some(ui) = weak.upgrade() else { return };
            if ui.get_import_stage() != 0 || ui.get_export_stage() != 0 { return; }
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
            if ui.get_import_stage() != 0 || ui.get_export_stage() != 0 { return; }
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
            match desktop_export::choose_destination(&ui, &plan, directory.as_deref()) {
                Ok(Some(path)) => exporter.borrow_mut().start(&ui, plan, path),
                Ok(None) => {},
                Err(error) => ui.set_export_error(error.into()),
            }
        });
    }
    {
        let wm=wikimapia.clone(); let camera=camera.clone(); let weak=ui.as_weak();
        ui.on_wm_select(move |x,y| {
            let Some(ui)=weak.upgrade() else {return;}; let Some(v)=viewport(&ui) else {return;};
            wm.borrow_mut().select(&ui,v,camera.get(),x,y);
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
        ui.window().on_close_requested(move || {
            if let Some(ui) = weak.upgrade() {
                if ui.get_import_stage() != 0 || ui.get_export_stage() != 0 { return CloseRequestResponse::KeepWindowShown; }
                if !desktop_import::confirm_discard(&ui) { return CloseRequestResponse::KeepWindowShown; }
                importer.borrow_mut().cancel();
                remember_normal_size(&ui, &normal_size);
                closing.set(Some(capture_preferences(&ui, normal_size.get(), ui.window().is_maximized())));
            }
            CloseRequestResponse::HideWindow
        });
    }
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
    ui.run()?;
    timer.stop();
    drop(timer);
    let next = closing.get().unwrap_or_else(|| capture_preferences(&ui, normal_size.get(), prefs.maximized));
    if next != prefs { next.save(&profile)?; }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn prefs_clamp_and_ignore_invalid_values() {
        let prefs = Preferences::parse("language=en\ntheme=dark\nsidebar=hidden\nsidebar_width=999\nsidebar_width=NaN\nwindow_width=100\nwindow_height=99999\nmaximized=true\nunknown=x");
        assert_eq!(prefs, Preferences { english: true, dark: true, sidebar_visible: false, sidebar_width: 999.0, window_width: 860.0, window_height: 8192.0, maximized: true });
        assert_eq!(Preferences::parse("theme=invalid\nsidebar_width=inf\nwindow_width=NaN\nwindow_height=inf"), Preferences::default());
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
        let prefs = Preferences { english: true, dark: true, sidebar_visible: false, sidebar_width: 950.0, window_width: 1536.0, window_height: 920.0, maximized: true };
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
        assert_eq!(preview.waypoints.len(), 2);
        assert_eq!(preview.waypoints[0].name.as_str(), "Точка");
        assert!(preview.waypoints[0].visible);
        let g = preview.geometry.unwrap();
        assert_eq!((g.tracks,g.polygons,g.vertices,g.waypoints), (1,1,5,1));
        assert!(g.has_polygon_parts());
        assert!(preview.track_centers[0].is_none());
        let mut state = PreviewState { track_centers: preview.track_centers,
            waypoint_centers: preview.waypoint_centers, tracks: preview.tracks,
            waypoints: preview.waypoints, ..Default::default() };
        let center = state.center(false,0,default_camera()).unwrap();
        let (lat,lon) = center.lat_lon();
        assert!((lat-55.0).abs()<1e-10 && (lon-59.0).abs()<1e-10);
        assert_eq!(center.zoom, default_camera().zoom);
        assert!(state.center(true,-1,default_camera()).is_none());
        assert!(state.center(true,0,default_camera()).is_none());
        assert!(state.center(true,1,default_camera()).is_some());
        // Toggle a hidden track and point, then all points (including those
        // filtered out). Read-only view changes never write the session.
        assert!(state.toggle(true, 2));
        assert!(state.tracks[2].visible);
        assert!(!state.tracks[0].visible);
        assert!(state.toggle(false, 1));
        let g = geometry::Geometry::from_session_objects(&state.tracks,&state.waypoints).unwrap();
        assert_eq!((g.tracks,g.polygons,g.vertices,g.waypoints), (2,1,7,2));
        assert!(state.toggle(false, -1));
        assert!(state.waypoints.iter().all(|w| !w.visible));
        assert!(state.toggle(false, -1));
        assert!(state.waypoints.iter().all(|w| w.visible));
        assert!(!state.toggle(true, -2));
        assert!(!state.toggle(true, 9));
        let restored = preview.camera.unwrap().to_mercator().unwrap();
        assert!((restored.cx - view.cx).abs() < 1e-7);
        assert!((restored.cy - view.cy).abs() < 1e-7);
        assert!((restored.scale - view.scale).abs() < 1e-9);
        assert_eq!(std::fs::read(&path).unwrap(), original);
        assert!(!temp.path().join("absent-kit").exists());
        assert!(!temp.path().join("absent.wpt").exists());
    }

    #[test]
    fn filtered_rows_preserve_source_indices_and_visibility() {
        let items = [("Other", true), ("Фантом", false), ("North", true), ("2026_Fantom", true)];
        let rows = filtered_rows(items.into_iter(), "FANTOM");
        assert_eq!(rows.len(), 2);
        assert_eq!(rows[0].source_index, 1);
        assert_eq!(rows[0].name.as_str(), "Фантом");
        assert!(!rows[0].visible);
        assert_eq!(rows[1].source_index, 3);
        assert!(rows[1].visible);
        assert_eq!(filtered_rows(items.into_iter(), "").len(), 4);
        assert!(filtered_rows(items.into_iter(), "absent").is_empty());
    }

    #[test]
    fn row_models_keep_original_indices_when_visibility_changes() {
        let model = VecModel::<DesktopObject>::default();
        publish_rows(&model, filtered_rows([("A", true), ("B", false)].into_iter(), "B"));
        assert_eq!(model.row_count(), 1);
        assert_eq!(model.row_data(0).unwrap().source_index, 1);
        publish_rows(&model, filtered_rows([("A", true), ("B", true)].into_iter(), "B"));
        let row = model.row_data(0).unwrap();
        assert_eq!(row.source_index, 1);
        assert!(row.visible);
        publish_rows(&model, filtered_rows([("A", true), ("B", true)].into_iter(), ""));
        assert_eq!(model.row_count(), 2);
        assert_eq!(model.row_data(0).unwrap().source_index, 0);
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
