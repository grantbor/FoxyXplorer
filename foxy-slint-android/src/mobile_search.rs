//! Mobile shell of the shared coordinate/session/IMG search. Results belong to
//! revision-tagged snapshots; a late worker or a recycled delegate cannot
//! navigate to another object. No network geocoding or source file copies.
use crate::{AndroidWindow, DesktopSearchRow, geo_layer::GeoLayer, map::{Camera, Viewport},
    mobile_export::ObjectId, search_presentation::{coordinate_for, make_rows, result_camera}};
use foxy_core::{global_search::{MAX_CHARS, MARKER_TIME, sufficient, fit_projected,
    session_objects::{Kind, Snapshot}}, map::{merc_of, lonlat_of}};
use foxy_services::{garmin_index::{self, IndexOptions, Ready}, global_search::{self as search, Results, State}};
use slint::{Model, VecModel};
use std::{fs::File, path::PathBuf, rc::Rc,
    sync::{Arc, mpsc::{self, Receiver, TryRecvError}}, time::Instant};

struct IndexRequest {
    file: File,
    sidecar: PathBuf,
    options: IndexOptions,
}

pub struct Navigation {
    pub camera: Camera,
    pub object: Option<ObjectId>,
}

pub struct Search {
    sidecar: PathBuf,
    index: garmin_index::State<IndexRequest>,
    index_worker: Option<(u64, Receiver<Result<Arc<Ready>, String>>)>,
    index_unavailable: bool,
    state: State,
    worker: Option<(u64, Receiver<Result<Arc<Results>, String>>)>,
    snapshot: Snapshot,
    snapshot_revision: Option<u64>,
    published: Option<(u64, Arc<Results>, Option<usize>)>,
    marker_pixel: Option<(f32, f32)>,
}

impl Search {
    pub fn new(sidecar: PathBuf) -> Self {
        Self {
            sidecar, index: Default::default(), index_worker: None,
            index_unavailable: false, state: Default::default(), worker: None,
            snapshot: Default::default(), snapshot_revision: None,
            published: None, marker_pixel: None,
        }
    }

    pub fn close(&mut self, ui: &AndroidWindow) {
        self.state.focus(false, Instant::now());
        self.snapshot = Snapshot::default();
        self.snapshot_revision = None;
        ui.set_search_open(false);
        self.publish(ui);
    }

    pub fn reset_session(&mut self, ui: &AndroidWindow) {
        self.close(ui);
        self.state.marker = None;
        self.marker_pixel = None;
        ui.set_search_marker_visible(false);
    }

    pub fn set_img(&mut self, ui: &AndroidWindow, source: Option<(File, IndexOptions)>, configured: bool) {
        self.reset_session(ui);
        self.index_unavailable = configured && source.is_none();
        if let Some((file, options)) = source {
            self.index.request_job(IndexRequest { file, options, sidecar: self.sidecar.clone() });
        } else {
            self.index.clear();
        }
    }

    fn poll_index(&mut self, open: bool) {
        if let Some((generation, receiver)) = &self.index_worker {
            let result = match receiver.try_recv() {
                Ok(result) => Some(result),
                Err(TryRecvError::Disconnected) => Some(Err("IMG index worker disconnected".into())),
                Err(TryRecvError::Empty) => None,
            };
            if let Some(result) = result {
                self.index.finish(*generation, result);
                self.index_worker = None;
            }
        }
        // Large regional indexes are prepared on demand. A completed index
        // is usable regardless of the currently displayed basemap.
        if open {
            if let Some((generation, request, cancel)) = self.index.begin() {
                let (tx, rx) = mpsc::channel();
                match std::thread::Builder::new().name("mobile-img-index".into()).spawn(move || {
                    if let Some(dir) = request.sidecar.parent() {
                        // An unwritable cache still permits a memory-only index.
                        let _ = std::fs::create_dir_all(dir);
                    }
                    let _ = tx.send(garmin_index::prepare_file(request.file, request.sidecar,
                        request.options, &cancel));
                }) {
                    Ok(_) => self.index_worker = Some((generation, rx)),
                    Err(e) => { self.index.finish(generation, Err(e.to_string())); }
                }
            }
        }
    }

    fn sync_sources(&mut self, geo: &GeoLayer, now: Instant) {
        self.state.sync_source(self.index.generation(), self.index.ready.is_some(), now);
        if !self.state.open || !sufficient(&self.state.query) { return; }
        let revision = geo.search_revision();
        if self.snapshot_revision != Some(revision) {
            self.snapshot = Snapshot {
                tracks: geo.data().tracks().cloned().map(Arc::new).collect(),
                waypoints: geo.data().waypoints().cloned().map(Arc::new).collect(),
            };
            self.snapshot_revision = Some(revision);
        }
        self.state.sync_session(&self.snapshot.tracks, &self.snapshot.waypoints, now);
    }

    fn publish(&mut self, ui: &AndroidWindow) {
        let status = if !self.state.open || !sufficient(&self.state.query) { 0 }
            else if self.state.error { 3 }
            else if self.state.results.is_some() { 2 } else { 1 };
        if ui.get_search_status() != status { ui.set_search_status(status); }
        let total = self.state.results.as_ref().map_or(0, |r| i32::try_from(r.total).unwrap_or(i32::MAX));
        if ui.get_search_total() != total { ui.set_search_total(total); }
        match &self.state.results {
            Some(results) => {
                if self.published.as_ref().is_some_and(|(revision, old, expanded)|
                    *revision == self.state.revision && Arc::ptr_eq(old, results) && *expanded == self.state.expanded) { return; }
                let previous = usize::try_from(ui.get_search_active_row()).ok()
                    .and_then(|i| ui.get_search_rows().row_data(i));
                let rows = make_rows(results, self.state.revision, false, self.index.ready.as_deref(), self.state.expanded);
                let active = previous.and_then(|old: DesktopSearchRow| rows.iter().position(|row|
                    row.revision == old.revision && row.row == old.row && row.member == old.member))
                    .map_or(-1, |i| i as i32);
                ui.set_search_rows(Rc::new(VecModel::from(rows)).into());
                ui.set_search_active_row(active);
                self.published = Some((self.state.revision, results.clone(), self.state.expanded));
            }
            None if self.published.take().is_some() => {
                ui.set_search_rows(Default::default());
                ui.set_search_active_row(-1);
            }
            None => {}
        }
    }

    fn marker(&mut self, ui: &AndroidWindow, v: Viewport, camera: Camera, now: Instant) {
        if self.state.marker.is_some_and(|(_, _, expires)| now >= expires) { self.state.marker = None; }
        let pixel = self.state.marker.and_then(|(lon, lat, _)| {
            let (x,y) = camera.to_mercator()?.mercator_to_screen((v.w,v.h), merc_of(lon,lat));
            (x >= -25.0 && x <= v.w + 25.0 && y >= -25.0 && y <= v.h + 25.0).then_some((x as f32,y as f32))
        });
        if pixel != self.marker_pixel {
            self.marker_pixel = pixel;
            ui.set_search_marker_visible(pixel.is_some());
            if let Some((x,y)) = pixel { ui.set_search_marker_x(x); ui.set_search_marker_y(y); }
        }
    }

    pub fn tick(&mut self, ui: &AndroidWindow, geo: &GeoLayer, grid: Option<&grid::Grid>,
        camera: Camera, v: Viewport) {
        let now = Instant::now();
        let open = ui.get_search_open() && !ui.get_img_busy() && ui.get_active_tool() == 0
            && !ui.get_settings_open() && !ui.get_drop_open() && !ui.get_sync_open()
            && !ui.get_prop_open() && !ui.get_upload_open() && ui.get_point_dialog() == 0;
        if !open && (self.state.open || ui.get_search_open()) { self.close(ui); }
        self.poll_index(open);
        self.state.focus(open, now);
        if open {
            let query: String = ui.get_search_query().as_str().chars().take(MAX_CHARS).collect();
            if ui.get_search_query().as_str() != query.as_str() { ui.set_search_query(query.as_str().into()); }
            if self.state.query != query { self.state.change(query, now); }
        }
        self.sync_sources(geo, now);
        if let Some((revision, receiver)) = &self.worker {
            let result = match receiver.try_recv() {
                Ok(result) => Some(result),
                Err(TryRecvError::Disconnected) => Some(Err("search worker disconnected".into())),
                Err(TryRecvError::Empty) => None,
            };
            if let Some(result) = result {
                self.state.finish(*revision, result);
                self.worker = None;
            }
        }
        if let Some((revision, query, cancel)) = self.state.begin(now) {
            if let Some(hit) = coordinate_for(&query, grid, camera) {
                self.state.finish(revision, Ok(Arc::new(Results::for_coordinate(hit))));
            } else if let Some(view) = camera.to_mercator() {
                let ready = self.index.ready.clone();
                let session = Snapshot { tracks: self.snapshot.tracks.clone(), waypoints: self.snapshot.waypoints.clone() };
                let center = (view.cx,view.cy);
                let context = search::rank_context(view.cx,view.cy,view.scale,(v.w,v.h));
                let (tx,rx) = mpsc::channel();
                match std::thread::Builder::new().name("mobile-search".into()).spawn(move || {
                    let _ = tx.send(search::run(ready.as_deref(),session,&query,context,center,&cancel));
                }) {
                    Ok(_) => self.worker = Some((revision,rx)),
                    Err(e) => self.state.finish(revision,Err(e.to_string())),
                }
            } else { self.state.finish(revision,Err("invalid camera".into())); }
        }
        self.publish(ui);
        if open {
            let mut notices = Vec::new();
            if self.index_unavailable { notices.push("Индекс IMG недоступен"); }
            if let Some(key) = self.index.status_key() {
                notices.push(match key {
                    "garmin_index_preparing" => "Подготовка индекса IMG…",
                    "garmin_index_error" => "Ошибка индекса IMG",
                    _ => "Индекс IMG только в памяти",
                });
            }
            if let Some(results) = &self.state.results {
                if results.img_error { notices.push("Ошибка поиска IMG"); }
                if !results.grouped { notices.push("Широкий запрос: без группировки"); }
                if results.shown() < results.total { notices.push("Уточните запрос"); }
            }
            let notice = notices.join(" · ");
            if ui.get_search_img_status().as_str() != notice { ui.set_search_img_status(notice.into()); }
        }
        self.marker(ui,v,camera,now);
    }

    pub fn navigate(&mut self, ui: &AndroidWindow, geo: &GeoLayer, grid: Option<&grid::Grid>,
        camera: Camera, v: Viewport, revision: u64, row: usize, member: Option<usize>, fit: bool)
        -> Option<Navigation> {
        if !ui.get_search_open() || ui.get_img_busy() || ui.get_active_tool() != 0
            || ui.get_search_query().as_str() != self.state.query.as_str() { return None; }
        let now = Instant::now();
        self.sync_sources(geo,now);
        let view = camera.to_mercator()?;
        let (target,next,object) = if let Some(hit) = self.state.current_coordinate(revision,row) {
            if fit || member.is_some() { return None; }
            // Relative/grid/magnetic coordinate queries depend on the current context.
            if coordinate_for(&self.state.query,grid,camera).is_none_or(|current|
                (current.lat,current.lon) != (hit.lat,hit.lon)) {
                self.state.invalidate(now); self.publish(ui); return None;
            }
            let target = hit.target()?;
            (target,result_camera(target,view.scale)?,None)
        } else if let Some(hit) = self.state.current_session(revision,row) {
            if member.is_some() { return None; }
            let target=hit.target?;
            let next=if fit {
                let (x,y,scale)=fit_projected(hit.bounds?,(v.w,v.h))?;
                result_camera((x,y),scale)?
            } else { result_camera(target,view.scale)? };
            let id=if hit.kind==Kind::Waypoint {ObjectId::Waypoint(hit.id)} else {ObjectId::Track(hit.id)};
            (target,next,Some(id))
        } else {
            if !fit && member.is_none() && self.state.toggle_collection(revision,row) {
                self.publish(ui); return None;
            }
            let ready=self.index.ready.as_deref()?;
            let result=self.state.current_row(revision,row)?;
            if member.is_some() && (fit || self.state.expanded!=Some(row)) { return None; }
            let id=self.state.target(revision,row,member)?;
            let entry=ready.index.entries().get(id)?;
            let [lat,lon]=if member.is_some() {[entry.position.latitude(),entry.position.longitude()]}
                else {result.navigation.position};
            let target=merc_of(lon,lat.clamp(-85.05112878,85.05112878));
            let next=if fit {
                let (x,y,scale)=search::fit_object(result.group.bounds,(v.w,v.h))?;
                result_camera((x,y),scale)?
            } else {result_camera(target,view.scale)?};
            (target,next,None)
        };
        let (lon,lat)=lonlat_of(target.0,target.1);
        self.state.marker=Some((lon,lat,now+MARKER_TIME));
        // Unlike desktop, the result list stays open and keeps its ranking
        // snapshot while the user visits multiple objects.
        Some(Navigation {camera:next,object})
    }
}
