//! Android UI adapter only. Geometry, simplification, marker drawing and
//! transparent tile caching are the existing desktop implementations.
use crate::{AndroidWindow, TileView, geometry::{self, DrawStats, Geometry, MarkerKey, MarkerSprites, Raster},
    geometry_tiles::{self, LineTiles, TileSize, background::{Background, BackgroundStats}}, map::{Camera, Viewport}};
use slint::{Image, Model, Rgba8Pixel, SharedPixelBuffer, VecModel};
use std::{collections::HashMap, io, path::Path, rc::Rc, sync::Arc};

// The desktop marker math returns logical placements and small raster sprites.
// Share each style's Image across all waypoints, not a fresh texture per row.
#[derive(Default)]
struct WaypointImages {
    dpi_bits: Option<u32>,
    images: HashMap<MarkerKey, Image>,
}
impl WaypointImages {
    fn rows(&mut self, g: &Geometry, v: Viewport, c: Camera, r: Raster, stats: &mut DrawStats)
        -> Option<(Vec<usize>, Vec<TileView>)> {
        let dpi = r.sprite_dpi();
        if self.dpi_bits != Some(dpi.to_bits()) {
            self.images.clear();
            self.dpi_bits = Some(dpi.to_bits());
        }
        let markers = g.native_markers_filtered(v,c,r,stats,true);
        let mut keys = Vec::with_capacity(markers.len());
        let mut rows = Vec::with_capacity(markers.len());
        for marker in markers {
            let picture = if let Some(image) = self.images.get(&marker.key) { image.clone() }
                else {
                    let sprite = geometry::marker_sprite(marker.key,dpi)?;
                    let mut pixels = SharedPixelBuffer::<Rgba8Pixel>::new(sprite.width(),sprite.height());
                    pixels.make_mut_bytes().copy_from_slice(sprite.data());
                    let picture = Image::from_rgba8_premultiplied(pixels);
                    self.images.insert(marker.key,picture.clone());
                    picture
                };
            keys.push(marker.id);
            rows.push(TileView { left:marker.left, top:marker.top,
                tile_width:marker.width, tile_height:marker.height, picture });
        }
        Some((keys,rows))
    }
}

fn publish<K: PartialEq>(model: &VecModel<TileView>, shown: &mut Vec<K>, keys: Vec<K>, rows: Vec<TileView>) {
    debug_assert_eq!(keys.len(), rows.len());
    if *shown == keys {
        for (i,row) in rows.into_iter().enumerate() { model.set_row_data(i,row); }
    } else {
        model.set_vec(rows);
        *shown = keys;
    }
}

fn line_cache(target_mib: usize, raster_dpi_cap: Option<f64>) -> LineTiles {
    let cache = LineTiles::new(true,true,TileSize::S256).with_multi_band(true);
    let cache = if target_mib < 128 { cache.with_pixel_target(target_mib*1024*1024) } else { cache };
    if let Some(cap) = raster_dpi_cap { cache.with_raster_dpi_cap(cap) } else { cache }
}

pub(crate) struct Overlay {
    geometry: Arc<Geometry>,
    background: Background,
    background_enabled: bool,
    async_active: bool,
    sync_replay: bool,
    last_background: BackgroundStats,
    cache: LineTiles,
    target_mib: usize,
    raster_dpi_cap: Option<f64>,
    tiles: Rc<VecModel<TileView>>,
    markers: Rc<VecModel<TileView>>,
    tile_ids: Vec<geometry_tiles::Id>,
    marker_ids: Vec<usize>,
    waypoint_images: WaypointImages,
    fallback_sprites: MarkerSprites,
    previous: Option<(Camera, Viewport, bool)>,
    info: String,
    mode: &'static str,
    last_band: Option<f64>,
    dataset: &'static str,
    last_frame: Option<geometry_tiles::FrameStats>,
}
impl Overlay {
    pub(crate) fn new(ui: &AndroidWindow, initial: Camera, files: &Path) -> io::Result<Self> {
        let (geometry, source, label) = match crate::geodata::load(files, initial) {
            Ok((geometry, true)) => (geometry, "imported", "Файлы"),
            Ok((geometry, false)) => (geometry, "stress", "Тест"),
            Err(err) => {
                // Never silently substitute the fixture for a failed import.
                eprintln!("[android-a3.1] import_error={err}");
                (Geometry::default(), "error", "Ошибка импорта")
            }
        };
        ui.set_dataset_info(label.into());
        println!("[android-a3.1] dataset={source} files={} tracks={} vertices={} polygons={} grid_parts={} grid_nodes={} waypoints={}",
            geometry.files,geometry.tracks,geometry.vertices,geometry.polygons,geometry.grid_parts,geometry.grid_nodes,geometry.waypoints);
        geometry.report();
        let tiles = Rc::new(VecModel::default());
        let markers = Rc::new(VecModel::default());
        ui.set_geometry_tiles(tiles.clone().into());
        ui.set_waypoint_images(markers.clone().into());
        let geometry=Arc::new(geometry);
        let background=Background::new(geometry.clone())?;
        Ok(Self { geometry, background, background_enabled:true, async_active:true, sync_replay:false, last_background:BackgroundStats::default(),
            cache: line_cache(128,Some(2.5)), target_mib:128, raster_dpi_cap:Some(2.5),
            tiles, markers, tile_ids:Vec::new(), marker_ids:Vec::new(),
            waypoint_images:WaypointImages::default(), fallback_sprites:MarkerSprites::default(),
            previous:None, info:String::new(), mode:"initial", last_band:None, dataset:source, last_frame:None })
    }
    fn clear_rows(&mut self) {
        if !self.tile_ids.is_empty() { self.tiles.set_vec(Vec::new()); self.tile_ids.clear(); }
        if !self.marker_ids.is_empty() { self.markers.set_vec(Vec::new()); self.marker_ids.clear(); }
    }
    fn set_info(&mut self, ui: &AndroidWindow, info: String) {
        if self.info != info { ui.set_geometry_info(info.clone().into()); self.info=info; }
    }
    pub(crate) fn invalidate(&mut self, ui: &AndroidWindow) {
        if self.previous.take().is_none() { return; }
        self.background.reset();
        self.clear_rows();
        ui.set_geometry_raster_active(false);
        ui.set_geometry_raster(Image::default());
        self.mode="initial";
        self.last_band=None;
    }
    pub(crate) fn set_cache_policy(&mut self, ui: &AndroidWindow, target_mib: usize, raster_dpi_cap: Option<f64>, background_enabled: bool) {
        if self.target_mib == target_mib && self.raster_dpi_cap == raster_dpi_cap && self.background_enabled==background_enabled { return; }
        self.background_enabled=background_enabled;
        self.background.reset();
        self.target_mib=target_mib;
        self.raster_dpi_cap=raster_dpi_cap;
        self.cache=line_cache(target_mib,raster_dpi_cap);
        self.invalidate(ui);
        self.last_frame=None;
        println!("[android-a4.3] line_cache_target_mib={target_mib} line_dpi_cap={raster_dpi_cap:?} background={background_enabled}");
    }
    pub(crate) fn dataset(&self) -> &'static str { self.dataset }
    pub(crate) fn last_frame(&self) -> Option<geometry_tiles::FrameStats> { self.last_frame }
    pub(crate) fn last_background(&self) -> BackgroundStats { self.last_background }
    pub(crate) fn raster_active(&self) -> bool { self.mode == "raster" }
    pub(crate) fn prepare_benchmark(&mut self, v:Viewport, base:Camera, warm:bool) -> Result<(), &'static str> {
        self.background.reset();
        self.sync_replay=warm;
        self.async_active=self.background_enabled && !warm;
        self.cache=line_cache(self.target_mib,self.raster_dpi_cap);
        self.previous=None;
        self.last_band=None;
        self.last_frame=None;
        if warm { self.cache.warm_replay(&self.geometry,v,base,true)?; }
        Ok(())
    }
    pub(crate) fn update(&mut self, ui: &AndroidWindow, v: Viewport, c: Camera, quiet:bool) {
        self.last_frame=None;
        self.last_background=BackgroundStats::default();
        let use_async=self.background_enabled && !(quiet && self.sync_replay);
        if self.async_active!=use_async {
            self.async_active=use_async;
            self.previous=None;
            if use_async { self.cache=line_cache(self.target_mib,self.raster_dpi_cap); }
            else { self.background.reset(); }
        }
        let enabled = ui.get_geometry_enabled();
        if !use_async || !enabled { self.background.discard_finished(); }
        let unchanged=self.previous==Some((c,v,enabled));
        if unchanged && (!use_async || !enabled || self.mode=="raster" || self.mode=="empty") { return; }
        // A successful background frame either has full accepting coverage
        // or has a job in flight. Once the view is unchanged and that job
        // is finished, there is no need to rebuild rows on every idle tick.
        // Keep polling while a job is pending, including its completion.
        // During replays keep the existing sampling path unchanged.
        if unchanged && !quiet && use_async && self.mode=="tiles" && !self.background.job_pending() { return; }
        self.previous=Some((c,v,enabled));
        if !enabled {
            // Release displayed rows, retain the bounded cache for a quick
            // on/off comparison. No rendering work while geometry is hidden.
            self.clear_rows();
            ui.set_geometry_raster_active(false);
            ui.set_geometry_raster(Image::default());
            self.mode="hidden";
            self.last_band=None;
            self.set_info(ui,"Слой скрыт".into());
            return;
        }
        if !self.geometry.available() {
            self.clear_rows();
            ui.set_geometry_raster_active(false);
            ui.set_geometry_raster(Image::default());
            self.mode="empty";
            self.set_info(ui,"Нет геоданных".into());
            return;
        }
        let r = Raster::new(v);
        let mut stats = DrawStats::default();
        let tiles_result = if let Some(reason) = self.geometry.native_markers_blocker(true) { Err(reason) }
            else if use_async {
                self.background.frame(v,c,self.target_mib,self.raster_dpi_cap).map(|(keys,rows,sample,bg)| {
                    self.last_background=bg;
                    (keys,rows,sample)
                })
            } else {
                self.cache.frame(&self.geometry,v,c,true,&mut stats).map(|(keys,rows,sample)|(keys,rows,Some(sample)))
            };
        if unchanged && self.mode=="tiles" && use_async && tiles_result.as_ref().is_ok_and(|(_,_,sample)|sample.is_none()) {
            // Poll the worker but don't notify Slint of unchanged rows.
            return;
        }
        let result=tiles_result.and_then(|(keys,rows,sample)| {
                let (marker_keys,marker_rows) = self.waypoint_images.rows(&self.geometry,v,c,r,&mut stats)
                    .ok_or("waypoint sprite allocation failed")?;
                Ok((keys,rows,sample,marker_keys,marker_rows))
            });
        match result {
            Ok((keys,rows,sample,marker_keys,marker_rows)) => {
                self.last_frame=sample;
                let count = marker_rows.len();
                let row_count=rows.len();
                publish(&self.tiles,&mut self.tile_ids,keys,rows);
                publish(&self.markers,&mut self.marker_ids,marker_keys,marker_rows);
                if let Some(sample)=sample {
                    if self.mode != "tiles" || self.last_band != Some(sample.reference_zoom) {
                        if !quiet { println!("[android-a4.3] mode=tiles background={use_async} side={} zoom={:.3} reference={:.3} bands={} reused={} rows={} waypoint_images={count} builds={} prepare_ms={:.3} cache_mib={:.2}",
                            sample.side,c.zoom,sample.reference_zoom,sample.bands,sample.band_reused,
                            row_count,sample.builds,sample.prepare_ms,sample.total_bytes as f64/1048576.0); }
                        self.last_band=Some(sample.reference_zoom);
                    }
                }
                if self.mode != "tiles" {
                    ui.set_geometry_raster_active(false);
                    ui.set_geometry_raster(Image::default());
                    self.mode="tiles";
                }
                let bytes=if use_async { self.background.cache_bytes() } else { sample.map_or(0,|s|s.total_bytes) };
                let waiting=if use_async && self.last_background.waiting { " · …" } else { "" };
                self.set_info(ui,format!("{} тайл. · {} точ. · {:.1} МиБ{waiting}",row_count,count,bytes as f64/1048576.0));
            }
            Err(reason) => {
                // No partial layers: use the same full raster fallback as
                // desktop, including polygons and both kinds of markers.
                self.clear_rows();
                let mut pixels=SharedPixelBuffer::<Rgba8Pixel>::new(r.width,r.height);
                self.geometry.draw(pixels.make_mut_bytes(),r,v,c,Some(&mut self.fallback_sprites),true,false,false);
                ui.set_geometry_raster(Image::from_rgba8_premultiplied(pixels));
                ui.set_geometry_raster_active(true);
                if self.mode != "raster" { eprintln!("[android-a3] mode=raster reason={reason}"); }
                self.mode="raster";
                self.last_band=None;
                self.set_info(ui,"Резервный растр".into());
            }
        }
    }
}
