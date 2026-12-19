//! Mobile IMG controller. The platform supplies an open File and a display name.
//! Only the UI thread constructs Slint images. Rendering uses the shared service.
use crate::{
    AndroidWindow, TileView,
    map::{Camera, Viewport},
};
use foxy_core::map::{MercatorView, xyz::MAX_CAMERA_ZOOM};
use foxy_services::garmin_render::{self as service, Frame, FrameInfo, Map, Viewport as View};
use slint::{Image, Rgba8Pixel, SharedPixelBuffer};
use std::{
    cell::Cell,
    fs::File,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
        mpsc::{self, Receiver, TryRecvError},
    },
    thread,
    time::{Duration, Instant},
};

fn fit(map: &Map, v: Viewport) -> Option<Camera> {
    let (cx, cy, scale) = map.fit(v.w, v.h);
    Camera::from_xyz_clamped_zoom(MercatorView { cx, cy, scale }.to_xyz()?)
}

fn view(c: Camera, v: Viewport) -> Option<View> {
    let m = c.to_mercator()?;
    View::new(m.cx, m.cy, m.scale, v.w, v.h)
}

enum Source {
    Open(File, String),
    Redraw(Map, Camera),
}
struct Reply {
    map: Map,
    camera: Camera,
    frame: Option<Frame>,
}
struct Job {
    opening: bool,
    viewport: Viewport,
    cancel: Arc<AtomicBool>,
    rx: Receiver<Result<Reply, String>>,
}
impl Drop for Job {
    fn drop(&mut self) {
        self.cancel.store(true, Ordering::Relaxed);
    }
}
impl Job {
    fn start(source: Source, v: Viewport) -> Result<Self, String> {
        let opening = matches!(&source, Source::Open(..));
        let cancel = Arc::new(AtomicBool::new(false));
        let flag = cancel.clone();
        let (tx, rx) = mpsc::channel();
        thread::Builder::new()
            .name("foxy-mobile-img".into())
            .spawn(move || {
                let work = || {
                    let (map, camera) = match source {
                        Source::Open(file, name) => {
                            let map = Map::from_file(file, &name, &flag)?;
                            let c = fit(&map, v).ok_or("Некорректные границы карты")?;
                            (map, c)
                        }
                        Source::Redraw(map, c) => (map, c),
                    };
                    let area = view(camera, v).ok_or("Некорректное окно карты")?;
                    let frame = service::render(map.clone(), area, &flag)?;
                    if opening && frame.is_none() {
                        return Err("Нет данных в границах карты".into());
                    }
                    Ok(Reply { map, camera, frame })
                };
                let _ = tx.send(work());
            })
            .map_err(|e| e.to_string())?;
        Ok(Self {
            opening,
            viewport: v,
            cancel,
            rx,
        })
    }
}

#[derive(Default)]
pub struct Viewer {
    map: Option<Map>,
    xyz: Option<Camera>,
    job: Option<Job>,
    shown: Option<(FrameInfo, Image)>,
    frame_status: slint::SharedString,
    previous: Option<(Camera, Viewport)>,
    redraw: Option<Instant>,
}

fn image(frame: Frame) -> Result<(FrameInfo, Image), String> {
    let (w, h) = frame.info.pixel_size;
    let size = (w as usize)
        .checked_mul(h as usize)
        .and_then(|n| n.checked_mul(4));
    if w == 0 || h == 0 || size != Some(frame.rgba.len()) {
        return Err("Некорректный кадр IMG".into());
    }
    let mut pixels = SharedPixelBuffer::<Rgba8Pixel>::new(w, h);
    pixels.make_mut_bytes().copy_from_slice(&frame.rgba);
    Ok((frame.info, Image::from_rgba8(pixels)))
}

pub fn error(ui: &AndroidWindow, reason: String) {
    eprintln!("[android-img] {reason}");
    ui.set_img_status(format!("Ошибка IMG · {reason}").into());
    ui.set_img_busy(false);
}

impl Viewer {
    pub fn open(&mut self, ui: &AndroidWindow, file: File, name: String, v: Viewport) {
        ui.set_img_status(format!("Открываю {name}…").into());
        self.job = None;
        match Job::start(Source::Open(file, name), v) {
            Ok(job) => self.job = Some(job),
            Err(e) => error(ui, e),
        }
    }

    pub fn close(&mut self, ui: &AndroidWindow, camera: &Cell<Camera>) {
        if let Some(c) = self.xyz {
            camera.set(c);
        }
        *self = Self::default();
        ui.set_img_tile(TileView::default());
        ui.set_img_active(false);
        ui.set_img_busy(false);
        ui.set_img_status("".into());
    }

    pub fn reset(&mut self, v: Viewport, camera: &Cell<Camera>) {
        if let Some(c) = self.map.as_ref().and_then(|map| fit(map, v)) {
            camera.set(c);
        }
        self.previous = None;
    }

    fn receive(
        &mut self,
        ui: &AndroidWindow,
        v: Viewport,
        camera: &Cell<Camera>,
    ) -> Result<(), String> {
        let Some(job) = self.job.as_ref() else {
            return Ok(());
        };
        let result = match job.rx.try_recv() {
            Err(TryRecvError::Empty) => return Ok(()),
            Err(TryRecvError::Disconnected) => Err("Поток отрисовки остановлен".into()),
            Ok(r) => r,
        };
        let opening = job.opening;
        let old_v = job.viewport;
        self.job = None;
        if opening {
            ui.set_img_busy(false);
        }
        let reply = result?;
        if !opening && (reply.camera != camera.get() || old_v != v) {
            return Ok(());
        }
        let display = reply.frame.map(image).transpose()?;
        // Do not replace a working map if opening or rendering its successor failed.
        if opening {
            self.xyz.get_or_insert(camera.get());
            camera.set(fit(&reply.map, v).unwrap_or(reply.camera));
            ui.set_img_active(true);
            ui.set_img_name(reply.map.name().into());
            ui.set_img_osm(reply.map.osm_credit);
            self.map = Some(reply.map);
        }
        let status = match &display {
            Some((info, _)) => format!(
                "Объектов {} · подписей {} · {} мс",
                info.features,
                info.labels,
                info.timings.total.as_millis()
            ),
            None => "За границами карты · нажмите «Сброс»".into(),
        };
        println!("[android-img] {status}");
        self.frame_status = status.into();
        if !ui.get_img_busy() {
            ui.set_img_status(self.frame_status.clone());
        }
        self.shown = display;
        self.previous = None;
        self.redraw = None;
        Ok(())
    }

    pub fn tick(&mut self, ui: &AndroidWindow, v: Viewport, camera: &Cell<Camera>) {
        if let Err(e) = self.receive(ui, v, camera) {
            error(ui, e);
        }
        let Some(map) = self.map.as_ref() else {
            return;
        };
        let c = camera.get();
        if self.previous != Some((c, v)) {
            let Some(area) = view(c, v) else {
                return;
            };
            self.previous = Some((c, v));
            let (lat, lon) = c.lat_lon();
            ui.set_camera_info(format!("{lat:.5}, {lon:.5}  ·  zoom {:.2} (IMG)", c.zoom).into());
            ui.set_can_zoom_in(c.zoom < MAX_CAMERA_ZOOM);
            ui.set_can_zoom_out(c.zoom > 0.0);
            let tile = self.shown.as_ref().and_then(|(info, picture)| {
                let [left, top, tile_width, tile_height] = info.rect(area)?;
                Some(TileView {
                    left,
                    top,
                    tile_width,
                    tile_height,
                    picture: picture.clone(),
                })
            });
            ui.set_img_tile(tile.unwrap_or_default());
            // Reposition a buffered frame during a gesture. A new job is only
            // needed when the view changes beyond the available margin.
            let covered = self
                .shown
                .as_ref()
                .is_some_and(|(info, _)| info.covers(area) || info.viewport == area);
            let inside = area.rectangle(map.bounds).is_some();
            self.redraw = (!covered && inside).then(|| Instant::now() + Duration::from_millis(100));
            if !ui.get_img_busy() {
                ui.set_img_status(if !inside {
                    "За границами карты · нажмите «Сброс»".into()
                } else if covered {
                    self.frame_status.clone()
                } else {
                    "Отрисовка IMG…".into()
                });
            }
        }
        if self.job.is_none()
            && !ui.get_img_busy()
            && self.redraw.is_some_and(|t| Instant::now() >= t)
        {
            self.redraw = None;
            match Job::start(Source::Redraw(map.clone(), c), v) {
                Ok(job) => self.job = Some(job),
                Err(e) => error(ui, e),
            }
        }
    }
}
