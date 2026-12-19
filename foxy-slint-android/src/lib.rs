//! A5: local Garmin IMG alongside the A4 XYZ and tiled geometry prototype.
#![cfg(target_os = "android")]

// Keep one implementation of camera math, tile placement, disk decode and
// bounded asynchronous cache. Only the UI/controller is Android-specific.
#[allow(dead_code)]
#[path = "../../foxy-slint/src/map.rs"]
mod map;
#[allow(dead_code)]
#[path = "../../foxy-slint/src/tile_cache.rs"]
mod tile_cache;
#[allow(dead_code)]
#[path = "../../foxy-slint/src/geometry.rs"]
mod geometry;
#[allow(dead_code)]
#[path = "../../foxy-slint/src/geometry_tiles.rs"]
mod geometry_tiles;
mod document;
mod img_view;
mod overlay;
mod geodata;
mod benchmark;
use benchmark::{Command, Frames, Motion, Preparation, Run};

use map::{Camera, TileId, Viewport};
use slint::{ComponentHandle, Model, Timer, TimerMode, VecModel};
use std::{cell::{Cell, RefCell}, rc::Rc, time::{Duration, Instant}};
use tile_cache::{Cache, Source};

const START_LAT: f64 = 55.518843;
const START_LON: f64 = 59.587983;
const MIN_ZOOM: f64 = 13.0;
const MAX_ZOOM: f64 = 14.0;

fn zoom_limits(img: bool) -> (f64, f64) {
    if img { (0.0, foxy_core::map::xyz::MAX_CAMERA_ZOOM) } else { (MIN_ZOOM, MAX_ZOOM) }
}

slint::slint! {
    #[edition = "1.19"]
    import { Button } from "std-widgets.slint";

    export struct TileView {
        left: float,
        top: float,
        tile-width: float,
        tile-height: float,
        picture: image,
    }

    export component AndroidWindow inherits Window {
        title: "FoxyXplorer - Android A5.1";
        in property <bool> img-active;
        in property <bool> img-busy;
        in property <bool> img-osm;
        in property <string> img-name;
        in property <string> img-status;
        in property <TileView> img-tile;
        callback choose-img();
        callback close-img();
        in property <string> dataset-info: "Загрузка…";
        in property <[TileView]> geometry-tiles;
        in property <[TileView]> waypoint-images;
        in property <image> geometry-raster;
        in property <bool> geometry-raster-active: false;
        in-out property <bool> geometry-enabled: true;
        in property <string> geometry-info: "Гео: загрузка…";
        in property <[TileView]> tiles;
        in property <string> display-info: "Загрузка карты…";
        in property <string> camera-info: "";
        in property <string> network-info: "Сеть: выкл";
        in property <bool> fetching: false;
        in property <bool> can-zoom-in: true;
        in property <bool> can-zoom-out: false;
        out property <float> viewport-width: viewport.width / 1px;
        out property <float> viewport-height: viewport.height / 1px;
        callback pan-by(float, float);
        callback pinch-start(float, float, float);
        callback pinch-move(float, float, float);
        callback pinch-end(bool);
        callback zoom-by(float);
        callback reset-view();
        callback fetch-visible();
        in-out property <bool> small-cache: false;
        in-out property <bool> reduced-geometry-dpi: true;
        in-out property <bool> background-geometry: true;
        in property <bool> replay-running: false;
        in property <string> replay-info: "Автотест готов";
        callback run-replay(bool);
        callback cancel-replay();

        VerticalLayout {
            padding-top: 6px + root.safe-area-insets.top;
            padding-bottom: 6px + root.safe-area-insets.bottom;
            padding-left: 6px + root.safe-area-insets.left;
            padding-right: 6px + root.safe-area-insets.right;
            spacing: 5px;
            HorizontalLayout {
                spacing: 5px;
                Text {
                    horizontal-stretch: 1;
                    min-width: 0px;
                    text: root.img-active ? root.img-name : "FoxyXplorer · A5.1 · " + root.dataset-info;
                    font-size: 15px;
                    font-weight: 600;
                    overflow: elide;
                }
                Button {
                    text: "Открыть IMG";
                    enabled: !root.img-busy && !root.replay-running;
                    clicked => { root.choose-img(); }
                }
            }
            HorizontalLayout {
                spacing: 5px;
                Button {
                    text: "−";
                    enabled: root.can-zoom-out && !root.replay-running;
                    clicked => { root.zoom-by(-0.5); }
                }
                Button {
                    text: "+";
                    enabled: root.can-zoom-in && !root.replay-running;
                    clicked => { root.zoom-by(0.5); }
                }
                Button {
                    text: "Сброс";
                    enabled: !root.replay-running;
                    clicked => { root.reset-view(); }
                }
                if !root.img-active : Button {
                    text: root.fetching ? "Стоп" : "Загрузить";
                    enabled: !root.replay-running;
                    clicked => { root.fetch-visible(); }
                }
                if root.img-active : Button {
                    text: "К XYZ";
                    enabled: !root.img-busy;
                    clicked => { root.close-img(); }
                }
            }
            if root.img-status != "" : Text {
                text: root.img-status;
                font-size: 12px;
                wrap: word-wrap;
                overflow: elide;
                height: 34px;
            }
            if !root.img-active : HorizontalLayout {
                spacing: 5px;
                Button {
                    text: root.geometry-enabled ? "Гео: вкл" : "Гео: выкл";
                    enabled: !root.replay-running;
                    clicked => { root.geometry-enabled = !root.geometry-enabled; }
                }
                Button {
                    text: root.background-geometry ? "Фон" : "Синхр";
                    enabled: !root.replay-running;
                    clicked => { root.background-geometry = !root.background-geometry; }
                }
                Text {
                    text: root.geometry-info;
                    font-size: 11px;
                    vertical-alignment: center;
                    overflow: elide;
                    horizontal-stretch: 1;
                }
            }
            if !root.img-active : HorizontalLayout {
                spacing: 5px;
                Button {
                    enabled: !root.img-busy;
                    text: root.replay-running ? "Отмена" : "Тест";
                    clicked => { if (root.replay-running) { root.cancel-replay(); } else { root.run-replay(false); } }
                }
                Button {
                    text: "Зум-тест";
                    enabled: !root.img-busy && !root.replay-running && root.geometry-enabled;
                    clicked => { root.run-replay(true); }
                }
                Button {
                    text: root.small-cache ? "Кеш 64" : "Кеш 128";
                    enabled: !root.replay-running;
                    clicked => { root.small-cache = !root.small-cache; }
                }
                Button {
                    text: root.reduced-geometry-dpi ? "2.5×" : "HD";
                    enabled: !root.replay-running;
                    clicked => { root.reduced-geometry-dpi = !root.reduced-geometry-dpi; }
                }
            }
            if !root.img-active && root.img-status == "" : Text {
                text: root.replay-info;
                font-size: 11px;
                overflow: elide;
                height: 16px;
            }
            viewport := Rectangle {
                background: #d7d9d7;
                min-height: 48px;
                min-width: 48px;
                horizontal-stretch: 1;
                vertical-stretch: 1;
                clip: true;
                if root.img-active : Image {
                    x: root.img-tile.left * 1px;
                    y: root.img-tile.top * 1px;
                    width: root.img-tile.tile-width * 1px;
                    height: root.img-tile.tile-height * 1px;
                    image-fit: fill;
                    source: root.img-tile.picture;
                }
                for tile in root.tiles : Image {
                    x: tile.left * 1px;
                    y: tile.top * 1px;
                    width: tile.tile-width * 1px;
                    height: tile.tile-height * 1px;
                    image-fit: fill;
                    source: tile.picture;
                }
                // Keep static geometry above the map, then the independent
                // waypoints; a full raster is used only if tile mode fails.
                for tile in root.geometry-tiles : Image {
                    x: tile.left * 1px;
                    y: tile.top * 1px;
                    width: tile.tile-width * 1px;
                    height: tile.tile-height * 1px;
                    image-fit: fill;
                    source: tile.picture;
                    visible: root.geometry-enabled && !root.geometry-raster-active;
                }
                for marker in root.waypoint-images : Image {
                    x: marker.left * 1px;
                    y: marker.top * 1px;
                    width: marker.tile-width * 1px;
                    height: marker.tile-height * 1px;
                    image-fit: fill;
                    source: marker.picture;
                    visible: root.geometry-enabled && !root.geometry-raster-active;
                }
                if root.geometry-enabled && root.geometry-raster-active : Image {
                    x: 0px;
                    y: 0px;
                    width: parent.width;
                    height: parent.height;
                    image-fit: fill;
                    source: root.geometry-raster;
                }
                gesture := ScaleRotateGestureHandler {
                    x: 0px;
                    y: 0px;
                    width: parent.width;
                    height: parent.height;
                    started => {
                        drag.ready = false;
                        if (!root.replay-running) { root.pinch-start(self.center.x / 1px, self.center.y / 1px, self.scale); }
                    }
                    updated => {
                        if (!root.replay-running) { root.pinch-move(self.center.x / 1px, self.center.y / 1px, self.scale); }
                    }
                    ended => {
                        drag.ready = false;
                        root.pinch-end(false);
                    }
                    cancelled => {
                        drag.ready = false;
                        root.pinch-end(true);
                    }
                    // The recognizer is the parent of the one-finger area so
                    // it can intercept a gesture that starts as an ordinary drag.
                    drag := TouchArea {
                        x: 0px;
                        y: 0px;
                        width: parent.width;
                        height: parent.height;
                        property <bool> ready: false;
                        property <float> last-x;
                        property <float> last-y;
                        pointer-event(event) => {
                            if (event.kind == PointerEventKind.down && event.button == PointerEventButton.left) {
                                self.ready = !gesture.active && !root.replay-running;
                                self.last-x = self.mouse-x / 1px;
                                self.last-y = self.mouse-y / 1px;
                            } else if (event.kind == PointerEventKind.up || event.kind == PointerEventKind.cancel) {
                                self.ready = false;
                            }
                        }
                        moved => {
                            if (self.pressed && self.ready && !gesture.active && !root.replay-running) {
                                root.pan-by(self.mouse-x / 1px - self.last-x, self.mouse-y / 1px - self.last-y);
                                self.last-x = self.mouse-x / 1px;
                                self.last-y = self.mouse-y / 1px;
                            }
                        }
                    }
                }
            }
            Text {
                text: root.camera-info;
                font-size: 11px;
                overflow: elide;
            }
            if !root.img-active : Text {
                text: root.display-info;
                font-size: 11px;
                wrap: word-wrap;
            }
            if !root.img-active : Text {
                text: root.network-info;
                font-size: 11px;
                overflow: elide;
            }
            if !root.img-active || root.img-osm : Text {
                text: root.img-active ? "© OpenStreetMap contributors · openstreetmap.org/copyright"
                    : "© OpenStreetMap contributors · HOT / OpenStreetMap France\nopenstreetmap.org/copyright";
                font-size: 10px;
                wrap: word-wrap;
            }
        }
    }
}

fn current_viewport(ui: &AndroidWindow) -> Option<Viewport> {
    Viewport::new(f64::from(ui.get_viewport_width()),
        f64::from(ui.get_viewport_height()), f64::from(ui.window().scale_factor()))
}

#[derive(Clone, Copy)]
struct PinchSample {
    viewport: Viewport,
    center: (f64, f64),
    scale: f64,
}

impl PinchSample {
    fn new(ui: &AndroidWindow, x: f32, y: f32, scale: f32) -> Option<Self> {
        if !x.is_finite() || !y.is_finite() || !scale.is_finite() || scale <= 0.0 { return None; }
        Some(Self { viewport: current_viewport(ui)?, center: (f64::from(x), f64::from(y)), scale: f64::from(scale) })
    }
}

#[unsafe(no_mangle)]
fn android_main(app: slint::android::AndroidApp) {
    // NativeActivity provides the app-specific files directory. No shared
    // storage permission or hard-coded Android user ID is needed.
    let files = app.internal_data_path().expect("Android private files directory");
    let root = files.join("foxy");
    let extra = files.join("foxy-slint");
    println!("[android-a2.2] primary={root:?} supplemental={extra:?} network=on-demand");
    slint::android::init(app.clone()).expect("initialize Slint Android backend");
    let ui = AndroidWindow::new().expect("create Android window");
    let probe=Rc::new(RefCell::new(None::<Frames>));
    let frame_probe_enabled={
        let observer=probe.clone();
        match ui.window().set_rendering_notifier(move |state,_api| {
            if let Some(frames)=observer.borrow_mut().as_mut() { frames.event(state); }
        }) {
            Ok(())=>true,
            Err(err)=>{ eprintln!("[android-a4] frame probe unavailable: {err:?}"); false }
        }
    };
    let initial = Camera::from_lat_lon(START_LAT, START_LON, MIN_ZOOM).unwrap();
    let mut overlay = overlay::Overlay::new(&ui, initial, &files).expect("create A3.1 geometry");
    let camera = Rc::new(Cell::new(initial));
    let pinch = Rc::new(Cell::new(None::<PinchSample>));
    let pan_camera = camera.clone();
    let pan_pinch = pinch.clone();
    ui.on_pan_by(move |dx, dy| {
        if pan_pinch.get().is_some() { return; }
        let mut c = pan_camera.get();
        c.pan_by(f64::from(dx), f64::from(dy));
        pan_camera.set(c);
    });
    let start_pinch = pinch.clone();
    let start_ui = ui.as_weak();
    ui.on_pinch_start(move |x, y, scale| {
        start_pinch.set(start_ui.upgrade().and_then(|ui| PinchSample::new(&ui, x, y, scale)));
    });
    let move_pinch = pinch.clone();
    let move_camera = camera.clone();
    let move_ui = ui.as_weak();
    ui.on_pinch_move(move |x, y, scale| {
        let Some(ui) = move_ui.upgrade() else { return; };
        let Some(next) = PinchSample::new(&ui, x, y, scale) else {
            move_pinch.set(None);
            return;
        };
        // The Slint factor is cumulative. Use successive ratios, so reversing
        // at a zoom limit responds immediately instead of consuming overshoot.
        // Rebase without a jump if the viewport changes (e.g. rotation).
        let Some(prev) = move_pinch.replace(Some(next)) else { return; };
        if prev.viewport != next.viewport { return; }
        let mut c = move_camera.get();
        let (min, max) = zoom_limits(ui.get_img_active());
        let zoom = (c.zoom + (next.scale / prev.scale).log2()).clamp(min, max);
        c.zoom_to_between(next.viewport, prev.center, next.center, zoom);
        move_camera.set(c);
    });
    let end_pinch = pinch.clone();
    let end_camera = camera.clone();
    ui.on_pinch_end(move |cancelled| {
        if end_pinch.replace(None).is_some() {
            println!("[android-a2.1] pinch_end cancelled={cancelled} zoom={:.3}", end_camera.get().zoom);
        }
    });
    let zoom_camera = camera.clone();
    let zoom_pinch = pinch.clone();
    let zoom_ui = ui.as_weak();
    ui.on_zoom_by(move |delta| {
        let Some(ui) = zoom_ui.upgrade() else { return; };
        let (min, max) = zoom_limits(ui.get_img_active());
        if !delta.is_finite() || zoom_pinch.get().is_some() { return; }
        let mut c = zoom_camera.get();
        c.zoom = (c.zoom + f64::from(delta)).clamp(min, max);
        zoom_camera.set(c);
    });
    let reset = Rc::new(Cell::new(false));
    let button = reset.clone();
    ui.on_reset_view(move || button.set(true));
    let choose = Rc::new(Cell::new(false));
    let button = choose.clone();
    ui.on_choose_img(move || button.set(true));
    let close = Rc::new(Cell::new(false));
    let button = close.clone();
    ui.on_close_img(move || button.set(true));
    let mut img = img_view::Viewer::default();
    let mut poll_at = None::<Instant>;
    let mut saved_status = slint::SharedString::default();
    // A click starts a finite request for this view, or cancels that request.
    // Merely opening, dragging or zooming the map never starts HTTP work.
    let fetch_request = Rc::new(Cell::new(false));
    let fetch_button = fetch_request.clone();
    ui.on_fetch_visible(move || fetch_button.set(true));

    let request=Rc::new(Cell::new(None::<Command>));
    let start_request=request.clone();
    ui.on_run_replay(move |wide| start_request.set(Some(Command::Start(if wide { Motion::Wide } else { Motion::Standard }))));
    let cancel_request=request.clone();
    ui.on_cancel_replay(move || cancel_request.set(Some(Command::Cancel)));
    let mut preparing=None::<Preparation>;
    let mut replay=None::<Run>;
    let model = Rc::new(VecModel::<TileView>::default());
    ui.set_tiles(model.clone().into());
    let mut cache = Cache::new(root, extra, Source::Osm, true).expect("start tile reader");
    let mut fetching = false;
    let mut previous_network_info = String::new();
    let mut shown_ids = Vec::<TileId>::new();
    let mut previous = None::<(Camera, Viewport)>;
    let mut previous_camera_info = String::new();
    let mut previous_display_info = String::new();
    let weak = ui.as_weak();
    let timer = Timer::default();
    timer.start(TimerMode::Repeated, Duration::from_millis(16), move || {
        let Some(ui) = weak.upgrade() else { return; };
        let changed_tiles = cache.poll();
        let clicked = fetch_request.replace(false);
        let Some(v) = current_viewport(&ui) else {
            if let Some(r)=replay.take() { camera.set(r.prep.original); }
            if let Some(p)=preparing.take() { camera.set(p.original); }
            probe.borrow_mut().take();
            ui.set_replay_running(false);
            ui.set_replay_info("Тест отменён: размер окна".into());
            fetching = false;
            cache.update(&[], false);
            ui.set_fetching(false);
            previous = None;
            overlay.invalidate(&ui);
            return;
        };
        let command=request.replace(None);
        if reset.replace(false) {
            pinch.set(None);
            if ui.get_img_active() { img.reset(v, &camera); } else { camera.set(initial); }
        }
        if close.replace(false) {
            pinch.set(None);
            img.close(&ui, &camera);
            previous_camera_info.clear();
            previous = None;
        }
        let start = choose.replace(false) && !ui.get_img_busy()
            && command.is_none() && preparing.is_none() && replay.is_none();
        if start || poll_at.is_some_and(|t| Instant::now() >= t) {
            if start {
                pinch.set(None);
                saved_status = ui.get_img_status();
                ui.set_img_busy(true);
                ui.set_img_status("Выберите локальную карту Garmin IMG".into());
            }
            poll_at = None;
            match document::picker(&app, start) {
                document::Selection::Pending => poll_at = Some(Instant::now() + Duration::from_millis(100)),
                document::Selection::Cancelled => {
                    ui.set_img_busy(false);
                    ui.set_img_status(saved_status.clone());
                }
                document::Selection::Failed(reason) => img_view::error(&ui, reason),
                document::Selection::File(file, name) => img.open(&ui, file, name, v),
            }
        }
        let was_img = ui.get_img_active();
        img.tick(&ui, v, &camera);
        if ui.get_img_active() {
            if !was_img {
                // The XYZ benchmark controls have just collapsed. Fit again
                // once Slint reports the full map viewport on the next tick.
                reset.set(true);
                pinch.set(None);
                fetching = false;
                ui.set_fetching(false);
                cache.update(&[], false);
                overlay.invalidate(&ui);
                shown_ids.clear();
                model.set_vec(Vec::new());
            }
            return;
        }
        let interrupted=probe.borrow().as_ref().is_some_and(|f| f.interrupted);
        let cancel=matches!(command,Some(Command::Cancel)) || interrupted
            || preparing.as_ref().is_some_and(|p|p.viewport!=v)
            || replay.as_ref().is_some_and(|r|r.prep.viewport!=v || r.last_tick.elapsed()>Duration::from_secs(1));
        if cancel {
            if let Some(r)=replay.take() { camera.set(r.prep.original); }
            if let Some(p)=preparing.take() { camera.set(p.original); }
            probe.borrow_mut().take();
            previous=None;
            ui.set_replay_running(false);
            ui.set_replay_info("Тест отменён".into());
            println!("[android-a4] cancelled");
            return;
        }
        let target_mib = if ui.get_small_cache() { 64 } else { 128 };
        let raster_dpi_cap = if ui.get_reduced_geometry_dpi() { Some(2.5) } else { None };
        if preparing.is_none() && replay.is_none() {
            overlay.set_cache_policy(&ui,target_mib,raster_dpi_cap,ui.get_background_geometry());
        }
        if let Some(Command::Start(motion))=command {
            if preparing.is_none() && replay.is_none() {
                let base=motion.base(initial);
                let ids=motion.coverage(base,v);
                if ids.len()>tile_cache::MAX_ENTRIES {
                    ui.set_replay_info("Тест: слишком много тайлов".into());
                    return;
                }
                fetching=false;
                cache.update(&[],false);
                cache.forget_missing();
                ui.set_fetching(false);
                pinch.set(None);
                ui.set_replay_running(true);
                ui.set_replay_info("Подготовка подложки…".into());
                preparing=Some(Preparation { motion,base,original:camera.get(),viewport:v,ids,started:Instant::now(),geometry:ui.get_geometry_enabled(),target_mib,raster_dpi_cap,background:ui.get_background_geometry() && motion==Motion::Wide && ui.get_geometry_enabled() });
            }
        }
        if let Some(p)=&preparing {
            cache.update(&p.ids,false);
            let ready=p.ids.iter().filter(|&&id|cache.ready(id)).count();
            let checked=p.ids.iter().filter(|&&id|cache.known(id)).count();
            if !cache.disconnected && p.started.elapsed()<Duration::from_secs(20)
                && (checked<p.ids.len() || cache.pending()!=0) { return; }
            let p=preparing.take().expect("active preparation");
            if ready!=p.ids.len() || cache.disconnected || cache.pending()!=0 {
                let missing=p.ids.len()-ready;
                // Show an actual missing view; never download automatically.
                camera.set(p.motion.gap_view(p.base,v,|id|!cache.ready(id)));
                previous=None;
                ui.set_replay_running(false);
                ui.set_replay_info(format!("Тест: пробелы {missing}, загрузите").into());
                println!("[android-a4] coverage missing={missing} required={} disconnected={}",p.ids.len(),cache.disconnected);
                return;
            }
            let warm_started=Instant::now();
            if p.geometry {
                if let Err(reason)=overlay.prepare_benchmark(v,p.base,p.motion==Motion::Standard) {
                    camera.set(p.original);
                    previous=None;
                    ui.set_replay_running(false);
                    ui.set_replay_info("Ошибка подготовки геометрии".into());
                    eprintln!("[android-a4] geometry preparation failed: {reason}");
                    return;
                }
            }
            let warm_ms=warm_started.elapsed().as_secs_f64()*1000.0;
            ui.set_replay_info("Автотест выполняется…".into());
            previous=None;
            if frame_probe_enabled { *probe.borrow_mut()=Some(Frames::new()); }
            replay=Some(Run::new(p,cache.stats,warm_ms));
        }
        let measured_start=Instant::now();
        if let Some(r)=replay.as_mut() {
            r.step+=1;
            camera.set(r.prep.motion.camera(r.prep.base,v,r.step));
        }
        let c = camera.get();
        let view_changed = previous != Some((c, v));
        // Stop dispatching HTTP requests for an abandoned view. The shared
        // worker rechecks network_visible just before each request; an already
        // in-flight request may still complete and be saved to the disk cache.
        if clicked && replay.is_none() {
            fetching = !fetching;
            if fetching {
                cache.forget_missing();
                println!("[android-a2.2] fetch_begin zoom={:.3}", c.zoom);
            }
        } else if view_changed && fetching {
            fetching = false;
            println!("[android-a2.2] fetch_cancel view_changed");
        }
        // The overlay has its own view/visibility key. A change to its
        // visibility must be processed even with a stationary camera, while
        // a background map tile arriving must not rebuild the geometry.
        let overlay_start=Instant::now();
        overlay.update(&ui, v, c,replay.is_some());
        let overlay_ms=overlay_start.elapsed().as_secs_f64()*1000.0;
        if !view_changed && !changed_tiles && !clicked && replay.is_none() { return; }
        if replay.is_none() && previous.is_none_or(|(_, old_v)| old_v != v) {
            println!("[android-a2] viewport={:.1}x{:.1} dpi={:.2} physical={:.0}x{:.0}",
                v.w, v.h, v.dpi, v.w * v.dpi, v.h * v.dpi);
        }
        previous = Some((c, v));
        let (z, tiles) = map::visible(c, v, MIN_ZOOM as u8, MAX_ZOOM as u8);
        // Request the centre first; preserve the row-major order of display.
        let mut wanted: Vec<_> = tiles.iter().collect();
        wanted.sort_by(|a,b| {
            let distance = |p: &map::Placement| {
                (f64::from(p.x + p.w / 2.0) - v.w / 2.0).powi(2)
                    + (f64::from(p.y + p.h / 2.0) - v.h / 2.0).powi(2)
            };
            distance(a).total_cmp(&distance(b)).then(a.id.cmp(&b.id))
        });
        let ids: Vec<_> = wanted.into_iter().map(|p| p.id).collect();
        cache.update(&ids, fetching);
        if fetching && cache.pending() == 0 {
            fetching = false;
            cache.update(&ids, false);
            println!("[android-a2.2] fetch_end attempts={} downloaded={}", cache.stats.net_attempts, cache.stats.net_loaded);
        }
        ui.set_fetching(fetching);
        let mut rows = Vec::new();
        let mut keys = Vec::new();
        let mut missing = 0;
        for p in &tiles {
            if let Some(picture) = cache.image(p.id) {
                rows.push(TileView { left:p.x, top:p.y, tile_width:p.w, tile_height:p.h, picture });
                keys.push(p.id);
            } else if cache.known(p.id) && !cache.is_pending(p.id) { missing += 1; }
        }
        let loaded = rows.len();
        let waiting = tiles.len().saturating_sub(loaded + missing);
        if keys == shown_ids {
            for (i,row) in rows.into_iter().enumerate() { model.set_row_data(i,row); }
        } else {
            model.set_vec(rows);
            shown_ids = keys;
        }
        let (lat,lon) = c.lat_lon();
        let camera_info = format!("{lat:.5}, {lon:.5}  ·  zoom {:.2} (XYZ {z})", c.zoom);
        if camera_info != previous_camera_info {
            ui.set_camera_info(camera_info.clone().into());
            previous_camera_info = camera_info;
        }
        ui.set_can_zoom_in(c.zoom < MAX_ZOOM);
        ui.set_can_zoom_out(c.zoom > MIN_ZOOM);
        let display_info = if cache.disconnected { "Ошибка фонового чтения".to_string() }
            else { format!("Тайлы {loaded}/{} · нет {missing} · ждём {waiting}", tiles.len()) };
        let network_info = format!("Сеть: {} · HTTP {}/{}",
            if fetching { "загрузка" } else { "выкл" }, cache.stats.net_loaded, cache.stats.net_attempts);
        if network_info != previous_network_info {
            ui.set_network_info(network_info.clone().into());
            previous_network_info = network_info;
        }
        if display_info != previous_display_info {
            ui.set_display_info(display_info.clone().into());
            previous_display_info = display_info;
            if replay.is_none() { println!("[android-a2.2] z={z} visible={} loaded={loaded} missing={missing} waiting={waiting} disk_loaded={} disk_invalid={} net_attempts={} net_loaded={} fetching={fetching} cache_mib={:.2}",
                tiles.len(), cache.stats.loaded, cache.stats.invalid, cache.stats.net_attempts, cache.stats.net_loaded, cache.pixel_bytes() as f64 / 1048576.0); }
        }
        if let Some(r)=replay.as_mut() {
            if let Some(f)=probe.borrow_mut().as_mut() { f.published=r.step; }
            r.record(measured_start.elapsed().as_secs_f64()*1000.0,overlay_ms,
                overlay.last_frame(),overlay.last_background(),overlay.raster_active(),loaded!=tiles.len());
            if r.step>=map::REPLAY_STEPS {
                let r=replay.take().expect("active replay");
                let frames=probe.borrow_mut().take();
                camera.set(r.prep.original);
                println!("{}",r.summary(cache.stats,frames,cache.pixel_bytes(),overlay.dataset()));
                previous=None;
                ui.set_replay_running(false);
                ui.set_replay_info("Тест завершён · см. журнал".into());
            }
        }
    });
    ui.run().expect("run A3 map");
    drop(timer);
}
