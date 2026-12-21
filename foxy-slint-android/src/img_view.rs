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
    Open(File, String, Option<Camera>, bool),
    Redraw(Map, Camera),
}
struct Reply {
    map: Map,
    camera: Camera,
    frame: Option<Frame>,
    index_file: Option<File>,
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
                    let (map, camera, index_file) = match source {
                        Source::Open(file, name, target, fit_outside) => {
                            let index_file = file.try_clone().ok();
                            let map = Map::from_file(file, &name, &flag)?;
                            let c = target
                                .filter(|&c| {
                                    !fit_outside
                                        || view(c, v)
                                            .and_then(|area| area.rectangle(map.bounds))
                                            .is_some()
                                })
                                .or_else(|| fit(&map, v))
                                .ok_or("Некорректные границы карты")?;
                            (map, c, index_file)
                        }
                        Source::Redraw(map, c) => (map, c, None),
                    };
                    let area = view(camera, v).ok_or("Некорректное окно карты")?;
                    let frame = service::render(map.clone(), area, &flag)?;
                    Ok(Reply { map, camera, frame, index_file })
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
    index_file: Option<File>,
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

impl Viewer {
    pub fn clear(&mut self, ui: &AndroidWindow) {
        *self = Self::default();
        ui.set_img_name("".into());
        ui.set_img_osm(false);
        ui.set_img_problem("".into());
        ui.set_img_tile(TileView::default());
    }

    pub fn available(&self) -> bool {
        self.map.is_some()
    }
    pub fn index_source(&self) -> Option<(File, foxy_services::garmin_index::IndexOptions)> {
        Some((self.index_file.as_ref()?.try_clone().ok()?, self.map.as_ref()?.index_options()))
    }

    pub fn fit(&self, v: Viewport) -> Option<Camera> {
        fit(self.map.as_ref()?, v)
    }

    pub fn open(
        &mut self,
        file: File,
        name: String,
        v: Viewport,
        target: Option<Camera>,
        fit_outside: bool,
    ) -> Result<(), String> {
        self.job = None;
        self.job = Some(Job::start(
            Source::Open(file, name, target, fit_outside),
            v,
        )?);
        Ok(())
    }

    pub fn suspend(&mut self) {
        if self.job.as_ref().is_some_and(|job| !job.opening) {
            self.job = None;
        }
        self.previous = None;
        self.redraw = None;
    }

    fn receive(
        &mut self,
        ui: &AndroidWindow,
        v: Viewport,
        camera: &Cell<Camera>,
    ) -> Result<bool, String> {
        let Some(job) = self.job.as_ref() else {
            return Ok(false);
        };
        let result = match job.rx.try_recv() {
            Err(TryRecvError::Empty) => return Ok(false),
            Err(TryRecvError::Disconnected) => Err("Поток отрисовки остановлен".into()),
            Ok(r) => r,
        };
        let opening = job.opening;
        let old_v = job.viewport;
        self.job = None;
        let reply = result?;
        if !opening && (reply.camera != camera.get() || old_v != v) {
            return Ok(false);
        }
        let display = reply.frame.map(image).transpose()?;
        // Do not replace a working map if opening or rendering its successor failed.
        if opening {
            camera.set(reply.camera);
            ui.set_img_name(reply.map.name().into());
            ui.set_img_osm(reply.map.osm_credit);
            self.index_file = reply.index_file;
            self.map = Some(reply.map);
        }
        let status = match &display {
            Some((info, _)) => format!(
                "Объектов {} · подписей {} · {} мс",
                info.features,
                info.labels,
                info.timings.total.as_millis()
            ),
            None => "За границами IMG".into(),
        };
        println!("[android-img] {status}");
        self.frame_status = status.into();
        if !ui.get_img_busy() {
            ui.set_img_status(self.frame_status.clone());
        }
        self.shown = display;
        self.previous = None;
        self.redraw = None;
        Ok(opening)
    }

    pub fn tick(
        &mut self,
        ui: &AndroidWindow,
        v: Viewport,
        camera: &Cell<Camera>,
        active: bool,
    ) -> Option<Result<(), String>> {
        let opening = self.job.as_ref().is_some_and(|job| job.opening);
        match self.receive(ui, v, camera) {
            Ok(true) => return Some(Ok(())),
            Ok(false) => {}
            Err(e) if opening => return Some(Err(e)),
            Err(e) => {
                eprintln!("[android-img] {e}");
                ui.set_img_problem(format!("Ошибка IMG · {e}").into());
            }
        }
        if !active {
            return None;
        }
        let Some(map) = self.map.as_ref() else {
            return None;
        };
        let c = camera.get();
        if self.previous != Some((c, v)) {
            let Some(area) = view(c, v) else {
                return None;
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
            ui.set_img_problem(if !inside {
                "За границами IMG".into()
            } else {
                "".into()
            });
            if !ui.get_img_busy() {
                ui.set_img_status(if !inside {
                    "За границами IMG".into()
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
                Err(e) => ui.set_img_problem(format!("Ошибка IMG · {e}").into()),
            }
        }
        None
    }
}
