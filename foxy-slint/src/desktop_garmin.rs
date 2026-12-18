//! Desktop adapter for the shared Garmin IMG renderer. One cancellable CPU job
//! at a time; no Slint objects cross threads. Publish complete opaque frames.
use crate::{DesktopTile, DesktopWindow, desktop_view::replace_rows};
use foxy_core::map::{MercatorView, xyz::{Camera, Viewport}};
use foxy_services::garmin_render::{self as service, Frame, FrameInfo, Map, Viewport as RenderView};
use foxy_services::garmin_index::{self, Ready, State as IndexState};
use slint::{Image, Rgba8Pixel, SharedPixelBuffer, VecModel};
use std::{io, path::{Path, PathBuf}, sync::{Arc, atomic::{AtomicBool, Ordering}, mpsc::{self, Receiver, TryRecvError}}, thread, time::Instant};

fn logical_view(v: Viewport, c: Camera) -> Option<RenderView> {
    let m = c.to_mercator()?;
    RenderView::new(m.cx, m.cy, m.scale, v.w, v.h)
}

// Like Iced, render in logical pixels (not physical HiDPI pixels). For very
// large windows, preserve the entire geographic extent at a lower density.
fn bounded_view(view: RenderView) -> RenderView {
    let factor = (view.width.max(view.height) / f64::from(service::MAX_RENDER_SIDE - 2)).max(1.0);
    RenderView { width: view.width / factor, height: view.height / factor,
        scale: view.scale * factor, ..view }
}

fn fit_camera(map: &Map, v: Viewport) -> Option<Camera> {
    let (cx, cy, scale) = map.fit(v.w, v.h);
    let xyz = MercatorView { cx, cy, scale }.to_xyz()?;
    Camera::from_xyz_clamped_zoom(xyz)
}

#[derive(Clone, Copy)]
enum Kind { Open, Render(RenderView) }
enum Reply { Open(Result<Map, String>), Render(Result<Option<Frame>, String>) }
struct Job { kind: Kind, cancel: Arc<AtomicBool>, rx: Receiver<Reply> }
impl Job {
    fn start(kind: Kind, work: impl FnOnce(&AtomicBool) -> Reply + Send + 'static) -> io::Result<Self> {
        let cancel = Arc::new(AtomicBool::new(false));
        let flag = cancel.clone();
        let (tx, rx) = mpsc::channel();
        thread::Builder::new().name("foxy-desktop-img".into()).spawn(move || {
            let reply = work(&flag);
            let _ = tx.send(reply);
        })?;
        Ok(Self { kind, cancel, rx })
    }
    fn cancelled(&self) -> bool { self.cancel.load(Ordering::Relaxed) }
    fn cancel(&self) { self.cancel.store(true, Ordering::Relaxed); }
}

struct DisplayFrame { info: FrameInfo, image: Image }
impl DisplayFrame {
    fn from_frame(Frame { info, rgba }: Frame) -> Result<Self, String> {
        let (w,h) = info.pixel_size;
        let len = (w as usize).checked_mul(h as usize).and_then(|n| n.checked_mul(4));
        if w == 0 || h == 0 || len != Some(rgba.len()) { return Err("invalid IMG frame buffer".into()); }
        let mut pixels = SharedPixelBuffer::<Rgba8Pixel>::new(w,h);
        pixels.make_mut_bytes().copy_from_slice(&rgba);
        Ok(Self { info, image: Image::from_rgba8(pixels) })
    }
    fn rect(&self, logical: RenderView, render: RenderView) -> Option<[f32;4]> {
        let ratio = self.info.scale() / render.scale;
        if !(0.125..=8.0).contains(&ratio) { return None; }
        logical.rectangle(self.info.bounds)
    }
    fn row(&self, logical: RenderView, render: RenderView) -> Option<DesktopTile> {
        let [left,top,tile_width,tile_height] = self.rect(logical,render)?;
        Some(DesktopTile { left,top,tile_width,tile_height,picture:self.image.clone() })
    }
    fn hit(&self, logical: RenderView, render: RenderView, point: (f64,f64)) -> Option<&str> {
        // Never query labels from a different render scale. The displayed
        // rectangle, not the current camera's old origin, locates features.
        if self.info.scale() != render.scale { return None; }
        let [x,y,w,h] = self.rect(logical,render)?.map(f64::from);
        if point.0 < x || point.1 < y || point.0 >= x+w || point.1 >= y+h { return None; }
        let hover = self.info.hover.as_ref()?;
        let (sx,sy) = (hover.width/w,hover.height/h);
        hover.hit((point.0-x)*sx,(point.1-y)*sy,8.0*sx.max(sy))
    }
    fn contains(&self, logical: RenderView, render: RenderView, point: (f64,f64)) -> bool {
        self.rect(logical,render).is_some_and(|r| {
            let [x,y,w,h] = r.map(f64::from);
            point.0 >= x && point.1 >= y && point.0 < x+w && point.1 < y+h
        })
    }
}

#[derive(Default)]
pub(crate) struct GarminCache {
    map: Option<Map>,
    pub(crate) search: IndexState,
    index_worker: Option<(u64, Receiver<Result<Arc<Ready>, String>>)>,
    pending_open: Option<PathBuf>,
    requested_path: Option<PathBuf>,
    job: Option<Job>,
    active: bool,
    frame: Option<DisplayFrame>,
    previous: Option<DisplayFrame>,
    attempted: Option<RenderView>,
    candidate: Option<RenderView>,
    force_render: bool,
    dirty: bool,
    last_view: Option<(RenderView,f64)>,
    last_hover: Option<(f64,f64)>,
    open_error: String,
    render_error: String,
}

impl Drop for GarminCache {
    fn drop(&mut self) { if let Some(job) = &self.job { job.cancel(); } }
}

impl GarminCache {
    pub(crate) fn clear(&mut self) {
        // Keep the worker slot until cancellation is acknowledged. Its reply
        // must never reinstall the old reader after clearing the path.
        if let Some(job) = &self.job { job.cancel(); }
        self.search.clear();
        self.pending_open = None;
        self.requested_path = None;
        self.map = None;
        self.open_error.clear();
        self.render_error.clear();
        self.clear_frames();
    }

    pub(crate) fn request_open(&mut self, path: PathBuf) {
        if let Some(job) = &self.job { job.cancel(); }
        self.search.clear();
        self.requested_path = Some(path.clone());
        self.pending_open = Some(path);
        self.open_error.clear();
        self.render_error.clear();
        self.clear_frames();
        // Keep the previous reader until a successful open; a bad file must
        // not discard a valid map. Do not start new renders while opening.
    }

    /// Poll independently of the visible basemap and of the rendering job.
    pub(crate) fn update_index(&mut self) {
        if let Some((generation, rx)) = &self.index_worker {
            let result = match rx.try_recv() {
                Ok(result) => Some(result),
                Err(TryRecvError::Disconnected) => Some(Err("IMG index worker stopped".into())),
                Err(TryRecvError::Empty) => None,
            };
            if let Some(result) = result {
                self.search.finish(*generation, result);
                self.index_worker = None;
            }
        }
        if let Some((generation, request, cancel)) = self.search.begin() {
            let (tx, rx) = mpsc::channel();
            match thread::Builder::new().name("desktop-img-index".into()).spawn(move || {
                let _ = tx.send(garmin_index::prepare(request, &cancel));
            }) {
                Ok(_) => self.index_worker = Some((generation, rx)),
                Err(error) => { self.search.finish(generation, Err(error.to_string())); }
            }
        }
    }

    // Keep the last successfully opened reader on a failed replacement.
    // With no reader, remember the requested file for a later startup retry.
    pub(crate) fn preferred_path(&self) -> Option<&Path> {
        self.map.as_ref().map(|map| map.path.as_path()).or(self.requested_path.as_deref())
    }

    pub(crate) fn unavailable(&self) -> bool {
        self.map.is_none() && !self.opening() && !self.open_error.is_empty()
    }

    pub(crate) fn fit_camera(&self, v: Viewport) -> Option<Camera> {
        fit_camera(self.map.as_ref()?,v)
    }

    fn clear_frames(&mut self) {
        self.frame = None;
        self.previous = None;
        self.attempted = None;
        self.candidate = None;
        self.force_render = false;
        self.dirty = true;
    }

    fn opening(&self) -> bool {
        self.pending_open.is_some() || self.job.as_ref().is_some_and(|j| matches!(j.kind,Kind::Open) && !j.cancelled())
    }

    fn cancel_render(&self) {
        if let Some(job) = &self.job {
            if matches!(job.kind,Kind::Render(_)) { job.cancel(); }
        }
    }

    fn failed(&mut self, kind: Kind, error: String) {
        eprintln!("[desktop-img] {error}");
        match kind {
            Kind::Open => {
                self.open_error = error;
                // The old reader is still valid after a failed replacement.
                if let Some(map) = &self.map { self.search.request(map.path.clone(), map.index_options()); }
            }
            Kind::Render(_) => self.render_error = error,
        }
        self.dirty = true;
    }

    fn poll(&mut self, logical: RenderView, render: RenderView) {
        let Some(job) = &self.job else { return };
        let reply = match job.rx.try_recv() {
            Ok(reply) => Some(reply),
            Err(TryRecvError::Disconnected) => None,
            Err(TryRecvError::Empty) => return,
        };
        let job = self.job.take().expect("job just polled");
        // A cancelled job keeps its slot until its reply or disconnection;
        // neither old files nor old layer results can be installed afterwards.
        if job.cancelled() { return; }
        match reply {
            Some(Reply::Open(Ok(map))) => {
                println!("[desktop-img] opened {}",map.path.display());
                self.search.request(map.path.clone(), map.index_options());
                self.map = Some(map);
                self.clear_frames();
                self.open_error.clear();
                self.render_error.clear();
            }
            Some(Reply::Render(Ok(Some(frame)))) if self.active => {
                self.render_error.clear();
                // A completed older view is useful only if it overlaps the
                // latest camera. Keep a better same-scale frame if we zoomed
                // back while a different scale was being built.
                let useful = logical.rectangle(frame.info.bounds).is_some()
                    && (0.125..=8.0).contains(&(frame.info.scale()/render.scale))
                    && self.frame.as_ref().is_none_or(|old| old.info.scale()!=render.scale || frame.info.scale()==render.scale);
                if useful {
                    let started = Instant::now();
                    match DisplayFrame::from_frame(frame) {
                        Ok(next) => {
                            let prepare_ms = started.elapsed().as_secs_f64()*1000.0;
                            println!("[desktop-img] frame={}x{} features={} labels={} render_ms={:.1} prepare_ms={:.2}",
                                next.info.pixel_size.0,next.info.pixel_size.1,next.info.features,next.info.labels,
                                next.info.timings.total.as_secs_f64()*1000.0,prepare_ms);
                            let scale = next.info.scale();
                            self.previous = self.frame.replace(next).filter(|old|old.info.scale()==scale);
                            self.dirty = true;
                        }
                        Err(error) => self.failed(job.kind,error),
                    }
                } else if matches!(job.kind,Kind::Render(view) if view!=render) {
                    self.attempted=None;
                }
            }
            Some(Reply::Render(Ok(None))) if self.active => {
                self.render_error.clear();
                if matches!(job.kind,Kind::Render(view) if view==render) {
                    self.frame=None; self.previous=None; self.dirty=true;
                } else { self.attempted=None; }
            }
            Some(Reply::Open(Err(error))) | Some(Reply::Render(Err(error))) => self.failed(job.kind,error),
            None => self.failed(job.kind,"IMG worker stopped".into()),
            _ => {}
        }
    }

    fn start_open(&mut self) {
        if self.job.is_some() { return; }
        let Some(path)=self.pending_open.take() else { return };
        match Job::start(Kind::Open,move |cancel| Reply::Open(Map::open(path,cancel))) {
            Ok(job) => self.job=Some(job),
            Err(error) => self.failed(Kind::Open,error.to_string()),
        }
    }

    fn start_render(&mut self, view: RenderView) {
        if self.job.is_some() || self.pending_open.is_some() { return; }
        let Some(map)=self.map.as_ref() else { return };
        if self.attempted==Some(view) || (!self.force_render && self.frame.as_ref().is_some_and(|f| f.info.covers(view))) {
            self.candidate=None;
            return;
        }
        // Same policy as Iced: pan immediately, wait one short tick for a
        // changing zoom. There is no queue of obsolete camera positions.
        if !self.force_render && self.frame.as_ref().is_some_and(|f|f.info.scale()!=view.scale) && self.candidate!=Some(view) {
            self.candidate=Some(view);
            return;
        }
        self.candidate=None;
        self.attempted=Some(view);
        self.force_render=false;
        self.render_error.clear();
        let map=map.clone();
        match Job::start(Kind::Render(view),move |cancel| Reply::Render(service::render(map,view,cancel))) {
            Ok(job) => self.job=Some(job),
            Err(error) => self.failed(Kind::Render(view),error.to_string()),
        }
    }

    fn underlay(&self, view: RenderView) -> Option<&DisplayFrame> {
        let frame=self.frame.as_ref()?;
        if frame.info.scale()!=view.scale || frame.info.fully_covers(view) { return None; }
        self.previous.as_ref().filter(|old|old.info.scale()==view.scale)
    }

    fn hover(&self, logical: RenderView, render: RenderView, point: (f64,f64)) -> Option<&str> {
        if let Some(frame)=self.frame.as_ref() {
            // Newest opaque image occludes the old frame even when no
            // named feature is found at this point.
            if frame.contains(logical,render,point) { return frame.hit(logical,render,point); }
        }
        self.underlay(render)?.hit(logical,render,point)
    }

    fn publish_view(&mut self, ui: &DesktopWindow, rows: &VecModel<DesktopTile>,
                    v: Viewport, c: Camera, logical: RenderView, render: RenderView) {
        let mut images=Vec::new();
        if let Some(row)=self.underlay(render).and_then(|f|f.row(logical,render)) { images.push(row); }
        if let Some(row)=self.frame.as_ref().and_then(|f|f.row(logical,render)) { images.push(row); }
        let ready=if images.is_empty() { 0 } else { 1 };
        replace_rows(rows,images);
        ui.set_tile_ready(ready);
        self.last_view=Some((logical,v.dpi));
        let (lat,lon)=c.lat_lon();
        ui.set_camera_info(format!("{lat:.6}, {lon:.6} · z {:.2} (IMG) · DPI {:.2}×",c.zoom,v.dpi).into());
    }

    /// Fast input path: only reposition already published images. Leave
    /// opening, cancellation, pixel copies, metadata and jobs to update().
    pub(crate) fn present_camera(&mut self, ui: &DesktopWindow, rows: &VecModel<DesktopTile>,
                                 v: Viewport, c: Camera) -> bool {
        if !ui.get_garmin_active() || !self.active || self.dirty || self.frame.is_none() {
            return false;
        }
        let Some(logical)=logical_view(v,c) else { return false; };
        if self.last_view==Some((logical,v.dpi)) { return false; }
        self.publish_view(ui,rows,v,c,logical,bounded_view(logical));
        // Re-evaluate the hover against the new camera on the next timer
        // tick. Don't show the old hit while a wheel event moves the map.
        self.last_hover=None;
        if !ui.get_garmin_hover_text().as_str().is_empty() { ui.set_garmin_hover_text("".into()); }
        true
    }

    pub(crate) fn update(&mut self, ui: &DesktopWindow, rows: &VecModel<DesktopTile>, v: Viewport, c: Camera, reload: bool) {
        let active=ui.get_garmin_active();
        if !active && !self.active && self.job.is_none() && self.pending_open.is_none() { return; }
        let Some(logical)=logical_view(v,c) else { return };
        let render=bounded_view(logical);
        if self.active!=active {
            if !active {
                self.cancel_render();
                if let Some(map)=self.map.as_mut() { map.release_render_caches(); }
                self.clear_frames();
                self.render_error.clear();
                ui.set_garmin_hover_text("".into());
            } else { self.dirty=true; }
            self.active=active;
        }
        if active && reload {
            self.cancel_render();
            if let Some(map)=self.map.as_mut() { map.release_render_caches(); }
            self.attempted=None; self.candidate=None; self.force_render=true;
            self.render_error.clear();
        }
        self.poll(logical,render);
        self.start_open();
        let opening = self.opening();
        if ui.get_garmin_opening() != opening { ui.set_garmin_opening(opening); }
        if self.dirty {
            ui.set_garmin_name(self.map.as_ref().map(Map::name).unwrap_or_default().into());
        }
        if !active {
            ui.set_garmin_error(self.open_error.as_str().into());
            return;
        }
        if !self.opening() { self.start_render(render); }
        let error=if self.render_error.is_empty() { &self.open_error } else { &self.render_error };
        if ui.get_garmin_error().as_str() != error.as_str() { ui.set_garmin_error(error.as_str().into()); }
        let failed=!error.is_empty();
        let moved=self.last_view!=Some((logical,v.dpi));
        if moved || self.dirty {
            self.publish_view(ui,rows,v,c,logical,render);
        }
        let point=ui.get_map_hover().then(||(f64::from(ui.get_map_mouse_x()),f64::from(ui.get_map_mouse_y())));
        if moved || self.dirty || point!=self.last_hover {
            let text = point.and_then(|p|self.hover(logical,render,p)).unwrap_or("");
            if ui.get_garmin_hover_text().as_str() != text {
                ui.set_garmin_hover_text(text.into());
            }
            self.last_hover=point;
        }
        let pending = if opening || self.job.as_ref().is_some_and(|j| !j.cancelled()) { 1 } else { 0 };
        let failed = if failed { 1 } else { 0 };
        if ui.get_tile_total() != 1 { ui.set_tile_total(1); }
        if ui.get_tile_pending() != pending { ui.set_tile_pending(pending); }
        if ui.get_tile_failed() != failed { ui.set_tile_failed(failed); }
        if self.dirty {
            if let Some(map)=self.map.as_ref() {
                let mut credit=map.name();
                if map.osm_credit { credit.push_str(" · © OpenStreetMap contributors · openstreetmap.org/copyright"); }
                if map.liza_style { credit.push_str(" · Style: © Sergey Lvov — LizaAlert / Foxy Search"); }
                ui.set_attribution(credit.into());
            } else { ui.set_attribution("Garmin IMG".into()); }
        }
        self.dirty=false;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn render_limit_preserves_geographic_extent() {
        let logical=RenderView::new(1000.0,2000.0,4.0,5000.0,3000.0).unwrap();
        let bounded=bounded_view(logical);
        assert!(bounded.width <= f64::from(service::MAX_RENDER_SIDE - 2) + 1e-8);
        for (a,b) in logical.bounds().into_iter().zip(bounded.bounds()) { assert!((a-b).abs()<1e-8); }
        assert_eq!(bounded_view(RenderView { width:800.0,height:600.0,..logical }).scale,4.0);
    }

    #[test]
    fn xyz_camera_matches_img_mercator_rectangle() {
        let c=Camera::from_lat_lon(55.518843,59.587983,13.0).unwrap();
        let v=Viewport::new(1000.0,600.0,2.0).unwrap();
        let logical=logical_view(v,c).unwrap();
        let original=logical.rectangle(logical.bounds()).unwrap();
        for (a,b) in original.into_iter().zip([0.0,0.0,1000.0,600.0]) { assert!((a-b).abs()<1e-4); }
        let mut panned=c;
        panned.pan_by(20.0,-10.0);
        let rect=logical_view(v,panned).unwrap().rectangle(logical.bounds()).unwrap();
        assert!((rect[0]-20.0).abs()<1e-4 && (rect[1]+10.0).abs()<1e-4);
        assert!((rect[2]-1000.0).abs()<1e-4 && (rect[3]-600.0).abs()<1e-4);
    }

    #[test]
    fn cancelled_reply_is_discarded() {
        let (tx,rx)=mpsc::channel();
        let mut cache=GarminCache::default();
        let view=RenderView::new(0.0,0.0,1.0,800.0,600.0).unwrap();
        cache.job=Some(Job { kind:Kind::Render(view),cancel:Arc::new(AtomicBool::new(true)),rx });
        assert!(tx.send(Reply::Render(Err("old error".into()))).is_ok());
        cache.poll(view,view);
        assert!(cache.job.is_none());
        assert!(cache.render_error.is_empty());
    }

    #[test]
    fn missing_img_retains_requested_path_for_future_retry() {
        let mut cache = GarminCache::default();
        assert!(cache.preferred_path().is_none());
        assert!(!cache.unavailable());
        cache.request_open(PathBuf::from("missing.img"));
        assert_eq!(cache.preferred_path(), Some(Path::new("missing.img")));
        assert!(!cache.unavailable());
        cache.pending_open = None;
        cache.failed(Kind::Open, "missing file".into());
        assert!(cache.unavailable());
        assert_eq!(cache.preferred_path(), Some(Path::new("missing.img")));
    }

    #[test]
    fn replacement_cancels_index_and_discards_obsolete_completion() {
        let mut cache = GarminCache::default();
        cache.search.request("old.img".into(), Default::default());
        let (generation, _, cancel) = cache.search.begin().unwrap();
        let (tx, rx) = mpsc::channel();
        cache.index_worker = Some((generation, rx));
        cache.request_open("replacement.img".into());
        assert!(cancel.load(Ordering::Relaxed));
        assert_ne!(cache.search.generation(), generation);
        assert!(cache.search.begin().is_none());
        tx.send(Err("obsolete index".into())).unwrap();
        cache.update_index();
        assert!(cache.index_worker.is_none());
        assert!(cache.search.ready.is_none() && !cache.search.failed());
        assert!(cache.search.begin().is_none());
    }

    #[test]
    fn clearing_img_forgets_the_pending_path_and_search() {
        let mut cache = GarminCache::default();
        cache.request_open("regional.img".into());
        cache.clear();
        assert!(!cache.opening());
        assert!(cache.preferred_path().is_none() && cache.search.ready.is_none());
    }

    #[test]
    fn new_open_cancels_the_old_job_without_releasing_its_slot() {
        let (_tx,rx)=mpsc::channel();
        let flag=Arc::new(AtomicBool::new(false));
        let mut cache=GarminCache::default();
        cache.job=Some(Job { kind:Kind::Open,cancel:flag.clone(),rx });
        cache.request_open(PathBuf::from("replacement.img"));
        assert!(flag.load(Ordering::Relaxed));
        assert!(cache.opening());
        assert!(cache.job.is_some());
        cache.start_open();
        assert!(cache.pending_open.is_some());
    }
}
