//! D3.2a desktop shell. Read-only map cache/session preview; separate UI preferences.

// Keep the existing, offline-capable experiment reader unchanged until D4.
#[allow(dead_code)]
#[path = "../tile_cache.rs"]
mod tile_cache;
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

use foxy_core::{map::{MercatorView, XyzView, xyz::{Camera, TileId, Viewport, visible}}, session::load_session_from};
use slint::{CloseRequestResponse, ComponentHandle, LogicalSize, Model, Timer, TimerMode, VecModel};
use std::{cell::{Cell, RefCell}, ffi::OsString, io::{self, Write}, path::{Path, PathBuf}, rc::Rc, time::Duration};
use tile_cache::{Cache, Source};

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
}

fn options(args: impl IntoIterator<Item = OsString>) -> Result<Options, String> {
    let mut args = args.into_iter();
    let mut opts = Options::default();
    while let Some(arg) = args.next() {
        match arg.to_str() {
            Some("--help" | "-h") => opts.help = true,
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
    camera: Option<Camera>,
    name: String,
    tracks: Vec<DesktopObject>,
    waypoints: Vec<DesktopObject>,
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

#[derive(Default)]
struct PreviewState {
    overlay: Option<desktop_overlay::Overlay>,
    track_centers: Vec<Option<(f64, f64)>>,
    waypoint_centers: Vec<Option<(f64, f64)>>,
}

impl PreviewState {
    fn center(&self, track: bool, index: i32, current: Camera) -> Option<Camera> {
        let rows = if track { &self.track_centers } else { &self.waypoint_centers };
        let (x,y) = rows.get(usize::try_from(index).ok()?).copied().flatten()?;
        Camera::from_xyz(XyzView { x,y,zoom:current.zoom })
    }
}

fn read_preview(path: &Path) -> io::Result<SessionPreview> {
    if !path.is_file() { return Err(io::Error::other("not a regular file")); }
    let session = load_session_from(path).ok_or_else(|| io::Error::other("cannot read session (unsupported or damaged file)"))?;
    Ok(SessionPreview {
        camera: Camera::from_mercator(MercatorView {
            cx: session.view.cx, cy: session.view.cy, scale: session.view.scale,
        }),
        name: path.file_name().unwrap_or(path.as_os_str()).to_string_lossy().into_owned(),
        tracks: session.tracks.iter().map(|t| DesktopObject { name: t.name.as_str().into(), visible: t.visible }).collect(),
        waypoints: session.waypoints.iter().map(|w| DesktopObject { name: w.name.as_str().into(), visible: w.visible }).collect(),
        track_centers: session.tracks.iter().map(|t| center_of(t.segments.iter()
            .flat_map(|seg| seg.points.iter()).map(|p| (p.lat,p.lon)))).collect(),
        waypoint_centers: session.waypoints.iter().map(|w| center_of([(w.lat,w.lon)])).collect(),
        geometry: geometry::Geometry::from_session_objects(&session.tracks,&session.waypoints),
    })
}

fn install_preview(ui: &DesktopWindow, preview: SessionPreview, state: &mut PreviewState) -> Camera {
    ui.set_session_camera(preview.camera.is_some());
    ui.set_session_name(preview.name.as_str().into());
    ui.set_tracks(Rc::new(VecModel::from(preview.tracks)).into());
    ui.set_waypoints(Rc::new(VecModel::from(preview.waypoints)).into());
    ui.set_session_error("".into());
    // Drop the previous worker and rows before publishing the new session.
    // The old worker may finish its current job, but cannot publish to us.
    state.overlay = None;
    state.track_centers = preview.track_centers;
    state.waypoint_centers = preview.waypoint_centers;
    match preview.geometry {
        Ok(g) => state.overlay = Some(desktop_overlay::Overlay::new(ui,g)),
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
    preview.camera.unwrap_or_else(default_camera)
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let opts = options(std::env::args_os().skip(1)).map_err(io::Error::other)?;
    if opts.help {
        println!("FoxyXplorer Desktop D3.2a\n--cache DIR    read-only XYZ cache (default: system cache/foxy)\n--session FILE read-only .foxy session geometry, lists and initial camera\nNo network, session writes, or editing.");
        return Ok(());
    }
    let profile = dirs::config_dir().ok_or_else(|| io::Error::other("no system config directory"))?.join("foxy-slint-dev");
    let system_cache = dirs::cache_dir().ok_or_else(|| io::Error::other("no system cache directory"))?;
    let root = opts.cache.unwrap_or_else(|| system_cache.join("foxy"));
    let extra = system_cache.join("foxy-slint");
    let prefs = Preferences::load(&profile);
    let ui = DesktopWindow::new()?;
    ui.set_english(prefs.english);
    ui.set_dark_mode(prefs.dark);
    ui.set_sidebar_visible(prefs.sidebar_visible);
    ui.set_sidebar_width(prefs.sidebar_width);
    ui.window().set_size(LogicalSize::new(prefs.window_width, prefs.window_height));
    ui.window().set_maximized(prefs.maximized);

    // Do not call SessionPaths::load_session(), which has startup migration/
    // recovery semantics. Do not read paths embedded in the preview session.
    let preview_state = Rc::new(RefCell::new(PreviewState::default()));
    let initial = match opts.session.as_deref() {
        Some(path) => install_preview(&ui, read_preview(path)?, &mut preview_state.borrow_mut()),
        None => default_camera(),
    };
    let initial = Rc::new(Cell::new(initial));
    println!("[desktop] D3.2a profile={} cache={} (read-only, offline)", profile.display(), root.display());
    let source = Source::Osm;
    let mut cache = Cache::new(root, extra, source, false)?;
    ui.set_attribution(source.attribution().into());
    let (min_z, max_z) = source.zoom_bounds();
    let camera = Rc::new(Cell::new(initial.get()));
    let refresh = Rc::new(Cell::new(false));
    let rows = Rc::new(VecModel::<DesktopTile>::default());
    ui.set_tiles(rows.clone().into());
    {
        let camera = camera.clone();
        ui.on_pan_by(move |dx, dy| {
            let mut c = camera.get();
            c.pan_by(f64::from(dx), f64::from(dy));
            camera.set(c);
        });
    }
    {
        let camera = camera.clone();
        let weak = ui.as_weak();
        ui.on_zoom_at(move |x, y, delta| {
            let Some(ui) = weak.upgrade() else { return };
            let Some(v) = viewport(&ui) else { return };
            let mut c = camera.get();
            c.zoom_at(v, f64::from(x), f64::from(y), f64::from(delta));
            camera.set(c);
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
        let last_dir = RefCell::new(opts.session.as_deref().and_then(Path::parent).map(Path::to_path_buf));
        ui.on_open_session(move || {
            let Some(ui) = weak.upgrade() else { return };
            let parent = ui.window().window_handle();
            let mut dialog = rfd::FileDialog::new()
                .set_parent(&parent)
                .set_title(if ui.get_english() { "Open session (read-only)" } else { "Открыть сессию (только чтение)" })
                .add_filter("FoxyXplorer (.foxy)", &["foxy"]);
            if let Some(dir) = last_dir.borrow().as_ref() { dialog = dialog.set_directory(dir); }
            let Some(path) = dialog.pick_file() else { return };
            match read_preview(&path) {
                Ok(preview) => {
                    let next = install_preview(&ui, preview, &mut preview_state.borrow_mut());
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
        let preview_state = preview_state.clone();
        ui.on_center_object(move |track,index| {
            if let Some(next) = preview_state.borrow().center(track,index,camera.get()) { camera.set(next); }
        });
    }
    ui.on_refresh_tiles({ let refresh = refresh.clone(); move || refresh.set(true) });

    // Save the real geometry while the window still exists, not after hide().
    let normal_size = Rc::new(Cell::new((prefs.window_width, prefs.window_height)));
    let closing = Rc::new(Cell::new(None::<Preferences>));
    {
        let weak = ui.as_weak();
        let normal_size = normal_size.clone();
        let closing = closing.clone();
        ui.window().on_close_requested(move || {
            if let Some(ui) = weak.upgrade() {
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
        let Some(ui) = weak.upgrade() else { return };
        remember_normal_size(&ui, &sampled_size);
        let Some(v) = viewport(&ui) else { return };
        let c = camera.get();
        let key = (v, c);
        if let Some(overlay) = preview_state.borrow_mut().overlay.as_mut() { overlay.update(&ui,v,c); }
        let changed = cache.poll();
        let reload = refresh.replace(false);
        if reload { cache.forget_missing(); }
        if previous == Some(key) && !changed && !reload { return; }
        previous = Some(key);
        let (z, tiles) = visible(c, v, min_z, max_z);
        let ids: Vec<_> = tiles.iter().map(|p| p.id).collect();
        // Network disabled in both constructor and update.
        cache.update(&ids, false);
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
        ui.set_tile_pending(cache.pending() as i32);
        ui.set_cache_error(cache.disconnected);
        if keys == next_keys {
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
                show_wiki: true, show_area_labels: true, show_dem: false,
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
        let state = PreviewState { track_centers: preview.track_centers,
            waypoint_centers: preview.waypoint_centers, ..Default::default() };
        let center = state.center(false,0,default_camera()).unwrap();
        let (lat,lon) = center.lat_lon();
        assert!((lat-55.0).abs()<1e-10 && (lon-59.0).abs()<1e-10);
        assert_eq!(center.zoom, default_camera().zoom);
        assert!(state.center(true,-1,default_camera()).is_none());
        assert!(state.center(true,0,default_camera()).is_none());
        assert!(state.center(true,1,default_camera()).is_some());
        let restored = preview.camera.unwrap().to_mercator().unwrap();
        assert!((restored.cx - view.cx).abs() < 1e-7);
        assert!((restored.cy - view.cy).abs() < 1e-7);
        assert!((restored.scale - view.scale).abs() < 1e-9);
        assert_eq!(std::fs::read(&path).unwrap(), original);
        assert!(!temp.path().join("absent-kit").exists());
        assert!(!temp.path().join("absent.wpt").exists());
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
    }
}
