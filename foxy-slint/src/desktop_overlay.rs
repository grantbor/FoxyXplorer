//! D3.2a: adapt the existing A4 background cache to the desktop window.
//! No session writes, no map-cache writes, no UI objects on the worker.
use crate::{DesktopTile, DesktopWindow, geometry::{self, DrawStats, Geometry, MarkerKey, MarkerSprites, Raster},
    geometry_tiles::{self, background::Background}, map::{Camera, Viewport}};
use slint::{Image, Model, Rgba8Pixel, SharedPixelBuffer, VecModel};
use crate::desktop_view::{ViewRows, replace_rows};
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
    ready: bool,
    retiring: bool,
    held: Option<(ViewRows, ViewRows)>,
}

impl Overlay {
    pub(crate) fn new(geometry: Geometry) -> Self {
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
        Self { geometry, background, tiles, markers, tile_ids: Vec::new(), marker_ids: Vec::new(),
            sprite_dpi: None, sprites: HashMap::new(), raster_sprites: MarkerSprites::default(), previous: None,
            ready: false, retiring: false, held: None }
    }

    pub(crate) fn attach(&self, ui: &DesktopWindow) {
        ui.set_geometry_tiles(self.tiles.clone().into());
        ui.set_waypoint_images(self.markers.clone().into());
    }

    /// Retire the worker, not the displayed models. Capture the old view
    /// once so rapid visibility clicks cannot move its geographic anchor.
    pub(crate) fn retire(&mut self) {
        if self.retiring { return; }
        self.retiring = true;
        self.held = self.previous.map(|(v,c)| (
            ViewRows::from_model(v,c,&self.tiles),
            ViewRows::from_model(v,c,&self.markers),
        ));
        self.sprites.clear();
        self.raster_sprites = MarkerSprites::default();
        if let Some(worker) = self.background.as_mut() { worker.reset(); }
    }

    pub(crate) fn reproject_held(&mut self, v: Viewport, c: Camera) {
        if self.previous == Some((v,c)) { return; }
        self.previous = Some((v,c));
        if let Some((tiles,markers)) = self.held.as_ref() {
            replace_rows(&self.tiles, tiles.reproject(v,c,false));
            replace_rows(&self.markers, markers.reproject(v,c,true));
        }
    }

    pub(crate) fn retired(&mut self) -> bool {
        if let Some(worker) = self.background.as_mut() {
            worker.discard_finished();
            if worker.job_pending() { return false; }
            self.background = None;
        }
        true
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

    /// A detached replacement reports readiness only for complete coverage
    /// in the requested band (or a synchronous fallback). It can fill its
    /// private models without changing the displayed layer.
    pub(crate) fn update(&mut self, ui: &DesktopWindow, v: Viewport, c: Camera, displayed: bool) -> bool {
        debug_assert!(!self.retiring);
        let unchanged = self.previous == Some((v,c));
        if unchanged && !self.background.as_ref().is_some_and(Background::job_pending) { return self.ready; }
        self.previous = Some((v,c));
        if !self.geometry.available() {
            self.ready = true;
            ui.set_geometry_raster(false);
            ui.set_geometry_waiting(false);
            ui.set_geometry_info("0 / 0".into());
            return true;
        }
        let r = Raster::new(v);
        // Unlike Android's 2.5 cap, desktop uses the actual display DPI.
        // A pending worker must be polled even when the map itself is idle.
        if let Some(worker) = self.background.as_mut() {
            match worker.frame(v, c, 128, None) {
                Ok((keys, rows, sample, stats)) => {
                    if unchanged && sample.is_none() { return self.ready; }
                    if let Some((marker_keys, marker_rows)) = self.marker_rows(v,c,r) {
                        let info = format!("{} / {} · {:.1} MiB", rows.len(), marker_rows.len(), stats.cache_bytes as f64 / 1048576.0);
                        let rows = rows.into_iter().map(|t| DesktopTile { left: t.left, top: t.top,
                            tile_width: t.tile_width, tile_height: t.tile_height, picture: t.picture }).collect();
                        publish(&self.tiles, &mut self.tile_ids, keys, rows);
                        publish(&self.markers, &mut self.marker_ids, marker_keys, marker_rows);
                        self.ready = !stats.waiting && !stats.incomplete && !stats.no_snapshot;
                        if displayed || self.ready {
                            ui.set_geometry_raster(false);
                            ui.set_geometry_waiting(stats.waiting);
                            ui.set_geometry_info(info.into());
                        }
                        return self.ready;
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
        self.ready = true;
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn retiring_keeps_displayed_models_and_original_anchor() {
        let v=Viewport::new(800.0,600.0,1.0).unwrap();
        let c=Camera::from_lat_lon(55.0,59.0,13.0).unwrap();
        let mut overlay=Overlay::new(Geometry::default());
        let row=DesktopTile { left:350.0,top:250.0,tile_width:100.0,tile_height:100.0,picture:Image::default() };
        overlay.tiles.set_vec(vec![row.clone()]);
        overlay.markers.set_vec(vec![row]);
        overlay.previous=Some((v,c));
        overlay.retire();
        assert!(overlay.retired());
        assert_eq!(overlay.tiles.row_count(),1);
        assert_eq!(overlay.markers.row_count(),1);
        let mut zoom=c;
        zoom.zoom+=1.0;
        overlay.reproject_held(v,zoom);
        assert_eq!(overlay.tiles.row_data(0).unwrap().tile_width,200.0);
        assert_eq!(overlay.markers.row_data(0).unwrap().tile_width,100.0);
        overlay.retire(); // a second click must not capture the scaled view
        overlay.reproject_held(v,c);
        assert_eq!(overlay.tiles.row_data(0).unwrap().left,350.0);
        assert_eq!(overlay.tiles.row_data(0).unwrap().tile_width,100.0);
    }
}
