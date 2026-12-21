//! Mobile presentation of explicitly imported, already decoded geodata.
//! Reuse the production transparent geometry tiles and projection; never
//! open a source file from a render callback.
use crate::{
    AndroidWindow, GeoLabel, TileView,
    geodata::{Dataset, Prepared},
    geometry::{self, DrawStats, Geometry, MarkerKey, MarkerSprites, Raster},
    geometry_tiles::{Id, background::Background},
    map::{Camera, Viewport},
};
use foxy_render::layers::WaypointAnchor;
use slint::{Color, Image, Model, Rgba8Pixel, SharedPixelBuffer, SharedString, VecModel};
use std::{
    collections::HashMap,
    rc::Rc,
    sync::{
        Arc,
        mpsc::{self, Receiver, TryRecvError},
    },
    thread,
};

struct Label {
    anchor: WaypointAnchor,
    name: SharedString,
    background: Color,
    foreground: Color,
}

fn color([r, g, b]: [u8; 3]) -> Color {
    Color::from_rgb_u8(r, g, b)
}

pub struct GeoLayer {
    data: Dataset,
    geometry: Arc<Geometry>,
    background: Option<Background>,
    preparing: Option<Receiver<Result<Arc<Geometry>, String>>>,
    geometry_stale: bool,
    edit_excluded: Option<u64>,
    previous: Option<(Viewport, Camera)>,
    tiles: Rc<VecModel<TileView>>,
    tile_ids: Vec<Id>,
    markers: Rc<VecModel<TileView>>,
    sprites: HashMap<MarkerKey, Image>,
    dpi: Option<u32>,
    raster: bool,
    fallback_sprites: MarkerSprites,
    labels: Vec<Label>,
}

impl GeoLayer {
    pub fn new(ui: &AndroidWindow) -> Self {
        let tiles = Rc::new(VecModel::default());
        let markers = Rc::new(VecModel::default());
        ui.set_geo_tiles(tiles.clone().into());
        ui.set_geo_markers(markers.clone().into());
        Self {
            data: Dataset::default(),
            geometry: Arc::new(Geometry::default()),
            background: None,
            preparing: None,
            geometry_stale: false,
            edit_excluded: None,
            previous: None,
            tiles,
            tile_ids: Vec::new(),
            markers,
            sprites: HashMap::new(),
            dpi: None,
            raster: false,
            fallback_sprites: MarkerSprites::default(),
            labels: Vec::new(),
        }
    }

    pub fn data(&self) -> &Dataset {
        &self.data
    }

    pub fn data_mut(&mut self) -> &mut Dataset {
        &mut self.data
    }

    pub fn clear(&mut self, ui: &AndroidWindow) {
        *self = Self::new(ui);
        ui.set_geo_labels(Rc::new(VecModel::<GeoLabel>::default()).into());
        ui.set_geo_raster_active(false);
        ui.set_geo_raster(Image::default());
    }

    pub fn replace(&mut self, ui: &AndroidWindow, prepared: Prepared) {
        self.clear(ui);
        self.data = prepared.data;
        self.geometry = prepared.geometry;
        self.refresh_labels();
        self.start_tiles();
    }

    fn refresh_labels(&mut self) {
        self.labels = self
            .data
            .waypoints()
            .filter_map(|w| {
                Some(Label {
                    anchor: WaypointAnchor::new(w)?,
                    name: w.name.as_str().into(),
                    background: color(w.bg_color),
                    foreground: color(w.text_color),
                })
            })
            .collect();
    }

    fn start_tiles(&mut self) {
        if self.geometry.available() {
            match Background::new(self.geometry.clone()) {
                Ok(worker) => self.background = Some(worker),
                Err(e) => eprintln!("[android-geodata] tile worker: {e}"),
            }
        }
        self.previous = None;
    }

    /// Keep the data and the list in sync immediately. Only track eyes
    /// invalidate the expensive line geometry; waypoint eyes are native
    /// labels. Dropping the old worker also discards its late tile results.
    pub fn visibility_changed(&mut self, ui: &AndroidWindow, tracks: bool) {
        self.previous = None;
        if !tracks {
            self.refresh_labels();
            if self.labels.is_empty() {
                ui.set_geo_labels(Rc::new(VecModel::<GeoLabel>::default()).into());
            }
            return;
        }
        self.background = None;
        self.geometry = Arc::new(Geometry::default());
        self.tile_ids.clear();
        self.tiles.set_vec(Vec::new());
        self.markers.set_vec(Vec::new());
        self.raster = false;
        ui.set_geo_raster_active(false);
        ui.set_geo_raster(Image::default());
        self.geometry_stale = true;
    }

    /// Suppress only the original render layer of the edited object. Its
    /// stored visibility and all other session data remain unchanged.
    pub fn edit_exclude(&mut self, ui: &AndroidWindow, id: Option<u64>) {
        if self.edit_excluded != id {
            self.edit_excluded = id;
            self.visibility_changed(ui, true);
        }
    }

    fn install_geometry(&mut self, ui: &AndroidWindow, result: Result<Arc<Geometry>, String>) {
        match result {
            Ok(geometry) => {
                self.geometry = geometry;
                self.start_tiles();
            }
            Err(e) => {
                eprintln!("[android-geodata] geometry: {e}");
                ui.set_operation_status(format!("Ошибка отрисовки треков: {e}").into());
            }
        }
    }

    /// At most one geometry preparation per active layer. Rapid taps are
    /// coalesced; an old visibility revision is never drawn or installed.
    fn update_geometry(&mut self, ui: &AndroidWindow) {
        if let Some(rx) = self.preparing.take() {
            match rx.try_recv() {
                Err(TryRecvError::Empty) => {
                    self.preparing = Some(rx);
                    return;
                }
                Ok(result) => {
                    if !self.geometry_stale {
                        self.install_geometry(ui, result);
                    }
                }
                Err(TryRecvError::Disconnected) => {
                    if !self.geometry_stale {
                        self.install_geometry(ui, Err("Поток подготовки остановлен".into()));
                    }
                }
            }
        }
        if std::mem::take(&mut self.geometry_stale) {
            let mut tracks = self.data.visible_tracks();
            if let Some(id) = self.edit_excluded { tracks.retain(|t| t.id != id); }
            if tracks.is_empty() {
                return;
            }
            let (tx, rx) = mpsc::channel();
            match thread::Builder::new()
                .name("foxy-visible-tracks".into())
                .spawn(move || {
                    let _ = tx.send(Dataset::track_geometry(&tracks));
                }) {
                Ok(_) => self.preparing = Some(rx),
                Err(e) => self.install_geometry(ui, Err(e.to_string())),
            }
        }
    }

    fn marker_rows(&mut self, v: Viewport, c: Camera, r: Raster) -> Option<Vec<TileView>> {
        let dpi = r.sprite_dpi();
        if self.dpi != Some(dpi.to_bits()) {
            self.sprites.clear();
            self.dpi = Some(dpi.to_bits());
        }
        let mut rows = Vec::new();
        for m in self
            .geometry
            .native_markers(v, c, r, &mut DrawStats::default())
        {
            let picture = if let Some(image) = self.sprites.get(&m.key) {
                image.clone()
            } else {
                let sprite = geometry::marker_sprite(m.key, dpi)?;
                let mut pixels =
                    SharedPixelBuffer::<Rgba8Pixel>::new(sprite.width(), sprite.height());
                pixels.make_mut_bytes().copy_from_slice(sprite.data());
                let image = Image::from_rgba8_premultiplied(pixels);
                self.sprites.insert(m.key, image.clone());
                image
            };
            rows.push(TileView {
                left: m.left,
                top: m.top,
                tile_width: m.width,
                tile_height: m.height,
                picture,
            });
        }
        Some(rows)
    }

    pub fn update(&mut self, ui: &AndroidWindow, v: Viewport, c: Camera) {
        self.update_geometry(ui);
        let changed = self.previous != Some((v, c));
        if !changed
            && (self.raster
                || !self
                    .background
                    .as_ref()
                    .is_some_and(Background::job_pending))
        {
            return;
        }
        self.previous = Some((v, c));
        if changed {
            if !self.labels.is_empty() {
                let projection = c.projection(v);
                let labels = self
                    .labels
                    .iter()
                    .filter_map(|label| {
                        let (x, y) = label.anchor.screen(projection, v)?;
                        Some(GeoLabel {
                            anchor_x: x as f32,
                            anchor_y: y as f32,
                            name: label.name.clone(),
                            background: label.background,
                            foreground: label.foreground,
                        })
                    })
                    .collect::<Vec<_>>();
                ui.set_geo_labels(Rc::new(VecModel::from(labels)).into());
            }
        }
        if !self.geometry.available() {
            return;
        }
        let r = Raster::new(v);
        let result = if let Some(reason) = self.geometry.native_markers_blocker(true) {
            Err(reason)
        } else if let Some(worker) = &mut self.background {
            worker.frame(v, c, 64, Some(2.5))
        } else {
            Err("tile worker unavailable")
        };
        if !changed
            && result
                .as_ref()
                .is_ok_and(|(_, _, sample, _)| sample.is_none())
        {
            return;
        }
        let result = result.and_then(|(keys, rows, _, _)| {
            if changed || self.raster {
                let markers = self
                    .marker_rows(v, c, r)
                    .ok_or("marker allocation failed")?;
                self.markers.set_vec(markers);
            }
            Ok((keys, rows))
        });
        match result {
            Ok((keys, rows)) => {
                if self.tile_ids == keys {
                    for (i, row) in rows.into_iter().enumerate() {
                        self.tiles.set_row_data(i, row);
                    }
                } else {
                    self.tiles.set_vec(rows);
                    self.tile_ids = keys;
                }
                if self.raster {
                    self.raster = false;
                    ui.set_geo_raster_active(false);
                    ui.set_geo_raster(Image::default());
                }
            }
            Err(reason) => {
                self.tiles.set_vec(Vec::new());
                self.tile_ids.clear();
                self.markers.set_vec(Vec::new());
                let mut pixels = SharedPixelBuffer::<Rgba8Pixel>::new(r.width, r.height);
                self.geometry.draw(
                    pixels.make_mut_bytes(),
                    r,
                    v,
                    c,
                    Some(&mut self.fallback_sprites),
                    true,
                    false,
                    false,
                );
                ui.set_geo_raster(Image::from_rgba8_premultiplied(pixels));
                ui.set_geo_raster_active(true);
                if !self.raster {
                    eprintln!("[android-geodata] fallback: {reason}");
                }
                self.raster = true;
            }
        }
    }
}
