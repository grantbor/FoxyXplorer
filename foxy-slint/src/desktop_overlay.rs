//! D3.2a: adapt the existing A4 background cache to the desktop window.
//! No session writes, no map-cache writes, no UI objects on the worker.
use crate::{DesktopTile, DesktopWindow, geometry::{self, DrawStats, Geometry, MarkerKey, MarkerSprites, Raster},
    geometry_tiles::{self, background::Background}, map::{Camera, Viewport}};
use slint::{Image, Model, Rgba8Pixel, SharedPixelBuffer, VecModel};
use std::{collections::HashMap, rc::Rc, sync::Arc};

fn publish<K: PartialEq>(model: &VecModel<DesktopTile>, previous: &mut Vec<K>, keys: Vec<K>, rows: Vec<DesktopTile>) {
    debug_assert_eq!(keys.len(), rows.len());
    if *previous == keys && model.row_count() == rows.len() {
        for (i, row) in rows.into_iter().enumerate() { model.set_row_data(i, row); }
    } else {
        model.set_vec(rows);
        *previous = keys;
    }
}

pub(crate) struct Overlay {
    geometry: Arc<Geometry>,
    background: Option<Background>,
    tiles: Rc<VecModel<DesktopTile>>,
    markers: Rc<VecModel<DesktopTile>>,
    tile_ids: Vec<geometry_tiles::Id>,
    marker_ids: Vec<usize>,
    sprite_dpi: Option<u32>,
    sprites: HashMap<MarkerKey, Image>,
    raster_sprites: MarkerSprites,
    previous: Option<(Viewport, Camera)>,
}

impl Overlay {
    pub(crate) fn new(ui: &DesktopWindow, geometry: Geometry) -> Self {
        let geometry = Arc::new(geometry);
        let background = if !geometry.available() { None }
            else if let Some(reason) = geometry.native_markers_blocker(true) {
                eprintln!("[desktop] geometry raster fallback: {reason}");
                None
            } else {
                match Background::new(geometry.clone()) {
                    Ok(worker) => Some(worker),
                    Err(e) => { eprintln!("[desktop] cannot start geometry worker: {e}"); None }
                }
            };
        let tiles = Rc::new(VecModel::default());
        let markers = Rc::new(VecModel::default());
        ui.set_geometry_tiles(tiles.clone().into());
        ui.set_waypoint_images(markers.clone().into());
        ui.set_geometry_info("".into());
        ui.set_geometry_waiting(false);
        ui.set_geometry_raster(false);
        Self { geometry, background, tiles, markers, tile_ids: Vec::new(), marker_ids: Vec::new(),
            sprite_dpi: None, sprites: HashMap::new(), raster_sprites: MarkerSprites::default(), previous: None }
    }

    /// Immediately remove old visibility data. A retired worker is polled
    /// without publishing results until its one outstanding job has ended.
    pub(crate) fn retire(&mut self) {
        self.tiles.set_vec(Vec::new());
        self.markers.set_vec(Vec::new());
        self.sprites.clear();
        self.raster_sprites = MarkerSprites::default();
        if let Some(worker) = self.background.as_mut() { worker.reset(); }
    }

    pub(crate) fn retired(&mut self) -> bool {
        if let Some(worker) = self.background.as_mut() {
            worker.discard_finished();
            !worker.job_pending()
        } else { true }
    }

    fn marker_rows(&mut self, v: Viewport, c: Camera, r: Raster) -> Option<(Vec<usize>, Vec<DesktopTile>)> {
        let dpi = r.sprite_dpi();
        if self.sprite_dpi != Some(dpi.to_bits()) {
            self.sprites.clear();
            self.sprite_dpi = Some(dpi.to_bits());
        }
        let markers = self.geometry.native_markers_filtered(v, c, r, &mut DrawStats::default(), true);
        let mut keys = Vec::with_capacity(markers.len());
        let mut rows = Vec::with_capacity(markers.len());
        for marker in markers {
            let picture = if let Some(image) = self.sprites.get(&marker.key) { image.clone() }
                else {
                    let sprite = geometry::marker_sprite(marker.key, dpi)?;
                    let mut pixels = SharedPixelBuffer::<Rgba8Pixel>::new(sprite.width(), sprite.height());
                    pixels.make_mut_bytes().copy_from_slice(sprite.data());
                    let image = Image::from_rgba8_premultiplied(pixels);
                    self.sprites.insert(marker.key, image.clone());
                    image
                };
            keys.push(marker.id);
            rows.push(DesktopTile { left: marker.left, top: marker.top,
                tile_width: marker.width, tile_height: marker.height, picture });
        }
        Some((keys, rows))
    }

    pub(crate) fn update(&mut self, ui: &DesktopWindow, v: Viewport, c: Camera) {
        if !self.geometry.available() { return; }
        let unchanged = self.previous == Some((v,c));
        if unchanged && !self.background.as_ref().is_some_and(Background::job_pending) { return; }
        self.previous = Some((v,c));
        let r = Raster::new(v);
        // Unlike Android's 2.5 cap, desktop uses the actual display DPI.
        // A pending worker must be polled even when the map itself is idle.
        if let Some(worker) = self.background.as_mut() {
            match worker.frame(v, c, 128, None) {
                Ok((keys, rows, sample, stats)) => {
                    if unchanged && sample.is_none() { return; }
                    if let Some((marker_keys, marker_rows)) = self.marker_rows(v,c,r) {
                        let info = format!("{} / {} · {:.1} MiB", rows.len(), marker_rows.len(), stats.cache_bytes as f64 / 1048576.0);
                        let rows = rows.into_iter().map(|t| DesktopTile { left: t.left, top: t.top,
                            tile_width: t.tile_width, tile_height: t.tile_height, picture: t.picture }).collect();
                        publish(&self.tiles, &mut self.tile_ids, keys, rows);
                        publish(&self.markers, &mut self.marker_ids, marker_keys, marker_rows);
                        ui.set_geometry_raster(false);
                        ui.set_geometry_waiting(stats.waiting);
                        ui.set_geometry_info(info.into());
                        return;
                    }
                    eprintln!("[desktop] geometry raster fallback: marker sprite allocation failed");
                }
                Err(reason) => eprintln!("[desktop] geometry raster fallback: {reason}"),
            }
            // Permanent fallback for this session; no stalled worker poll or
            // repeated failed requests. Opening a new session starts afresh.
            self.background = None;
            self.sprites.clear();
        }
        let mut pixels = SharedPixelBuffer::<Rgba8Pixel>::new(r.width, r.height);
        self.geometry.draw(pixels.make_mut_bytes(), r, v, c, Some(&mut self.raster_sprites), true, false, false);
        self.tiles.set_vec(vec![DesktopTile { left: 0.0, top: 0.0, tile_width: v.w as f32,
            tile_height: v.h as f32, picture: Image::from_rgba8_premultiplied(pixels) }]);
        self.markers.set_vec(Vec::new());
        self.tile_ids.clear(); self.marker_ids.clear();
        ui.set_geometry_raster(true);
        ui.set_geometry_waiting(false);
        ui.set_geometry_info(format!("{}×{}",r.width,r.height).into());
    }
}
