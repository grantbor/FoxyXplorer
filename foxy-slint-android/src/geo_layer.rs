//! Mobile presentation of explicitly imported, already decoded geodata.
//! Reuse the production transparent geometry tiles and projection; never
//! open a source file from a render callback.
use crate::{
    AndroidWindow, GeoLabel, TileView,
    desktop_selection_layer::SelectionLayer,
    geodata::{Dataset, Prepared},
    mobile_export::ObjectId,
    geometry::{self, DrawStats, Geometry, MarkerKey, MarkerSprites, Raster},
    geometry_tiles::{Id, background::Background},
    map::{Camera, Viewport},
    mobile_area_labels,
};
use foxy_render::layers::WaypointAnchor;
use foxy_services::track_display::{self, Mode as TrackDisplay};
use slint::{Color, Image, Model, Rgba8Pixel, SharedPixelBuffer, SharedString, VecModel};
use std::{
    collections::{HashMap, HashSet},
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
    azimuth: Option<u16>,
}

fn color([r, g, b]: [u8; 3]) -> Color {
    Color::from_rgb_u8(r, g, b)
}

pub struct GeoLayer {
    data: Dataset,
    search_revision: u64,
    track_display: TrackDisplay,
    display_colors: HashMap<u64, [u8; 3]>,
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
    label_rows: Rc<VecModel<GeoLabel>>,
    label_keys: Vec<u64>,
    selected_waypoints: HashSet<u64>,
    selected_tracks: HashSet<u64>,
    selection: SelectionLayer,
    selection_ids: Vec<ObjectId>,
    selection_dirty: bool,
    area_labels: mobile_area_labels::Layer,
}

impl GeoLayer {
    pub fn new(ui: &AndroidWindow) -> Self {
        let tiles = Rc::new(VecModel::default());
        let markers = Rc::new(VecModel::default());
        let label_rows = Rc::new(VecModel::default());
        let selection = SelectionLayer::default();
        selection.attach(ui);
        ui.set_geo_labels(label_rows.clone().into());
        ui.set_geo_tiles(tiles.clone().into());
        ui.set_geo_markers(markers.clone().into());
        ui.set_track_display_mode(0);
        Self {
            data: Dataset::default(),
            search_revision: 0,
            track_display: TrackDisplay::default(),
            display_colors: HashMap::new(),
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
            label_rows,
            label_keys: Vec::new(),
            selected_waypoints: HashSet::new(),
            selected_tracks: HashSet::new(),
            selection,
            selection_ids: Vec::new(),
            selection_dirty: true,
            area_labels: mobile_area_labels::Layer::new(ui),
        }
    }

    pub fn data(&self) -> &Dataset {
        &self.data
    }

    pub fn search_revision(&self) -> u64 { self.search_revision }

    pub fn track_display(&self) -> TrackDisplay {
        self.track_display
    }

    pub fn display_colors(&self) -> &HashMap<u64, [u8; 3]> {
        &self.display_colors
    }

    // List gestures can change visibility but never the display palette.
    pub fn list_data_mut(&mut self) -> (&mut Dataset, &HashMap<u64, [u8; 3]>) {
        (&mut self.data, &self.display_colors)
    }

    fn refresh_display_colors(&mut self, ui: &AndroidWindow) -> bool {
        ui.set_track_display_mode(match &self.track_display {
            TrackDisplay::Properties => 0,
            TrackDisplay::Rainbow(_) => 1,
            TrackDisplay::Chronology => 2,
        });
        let colors = if matches!(&self.track_display, TrackDisplay::Properties) {
            HashMap::new()
        } else {
            // Include even hidden and geometry-edited tracks; the palette is
            // calculated from the original dataset, not the current view.
            let tracks = self.data.tracks().cloned().map(Arc::new).collect::<Vec<_>>();
            self.track_display.colors(&tracks)
        };
        let changed = self.display_colors != colors;
        self.display_colors = colors;
        changed
    }

    pub fn set_track_display(&mut self, ui: &AndroidWindow, mode: TrackDisplay) -> bool {
        if self.track_display == mode {
            return false;
        }
        self.track_display = mode;
        if self.refresh_display_colors(ui) {
            self.invalidate_track_geometry(ui);
        }
        true
    }

    pub fn cycle_track_display(&mut self, ui: &AndroidWindow) {
        let mode = self.track_display.next();
        self.set_track_display(ui, mode);
    }

    pub fn clear(&mut self, ui: &AndroidWindow) {
        let revision = self.search_revision.wrapping_add(1);
        self.selection.clear();
        *self = Self::new(ui);
        self.search_revision = revision;
        ui.set_geo_raster_active(false);
        ui.set_geo_raster(Image::default());
    }

    pub fn replace(&mut self, ui: &AndroidWindow, prepared: Prepared) {
        // Imports/edits in the same session keep the display mode and the
        // rainbow seed. The new source data may change the palette.
        let mode = std::mem::take(&mut self.track_display);
        self.replace_with_display(ui, prepared, mode);
    }

    pub fn replace_session(&mut self, ui: &AndroidWindow, prepared: Prepared, mode: TrackDisplay) {
        self.replace_with_display(ui, prepared, mode);
    }

    fn replace_with_display(&mut self, ui: &AndroidWindow, prepared: Prepared, mode: TrackDisplay) {
        self.clear(ui);
        self.data = prepared.data;
        self.track_display = mode;
        self.refresh_display_colors(ui);
        self.refresh_labels();
        if self.display_colors.is_empty() {
            self.geometry = prepared.geometry;
            self.start_tiles();
        } else {
            // Prepared is always in the original colors. Do not publish it
            // under an active override: rebuild the display-only geometry.
            self.geometry_stale = true;
        }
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
                    azimuth: w.azimuth,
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
        self.search_revision = self.search_revision.wrapping_add(1);
        self.selection_dirty = true;
        self.previous = None;
        if !tracks {
            self.refresh_labels();
            if self.labels.is_empty() {
                self.label_keys.clear();
                self.label_rows.set_vec(Vec::new());
            }
            return;
        }
        self.area_labels.invalidate();
        self.invalidate_track_geometry(ui);
    }

    // Palette changes retire only render geometry, not area measurements or
    // session data. The existing worker coalesces rapid mode switches.
    fn invalidate_track_geometry(&mut self, ui: &AndroidWindow) {
        self.selection_dirty = true;
        self.previous = None;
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
            if !self.display_colors.is_empty() {
                tracks = tracks.iter().map(|t| track_display::render_track(t, &self.display_colors)).collect();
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

    /// The floating lists and map picker are the same selection owner.
    /// Reconcile by ID only on selection, visibility, palette or data
    /// changes. Ordinary camera ticks never clone track/vertex geometry.
    fn sync_selection(&mut self, selected: &[ObjectId]) {
        if !self.selection_dirty && self.selection_ids.as_slice() == selected { return; }
        let dirty = std::mem::take(&mut self.selection_dirty);
        self.selection_ids.clear();
        self.selection_ids.extend_from_slice(selected);
        let mut track_ids = HashSet::new();
        let mut waypoint_ids = HashSet::new();
        for &id in selected {
            match id {
                ObjectId::Track(id) => { track_ids.insert(id); }
                ObjectId::Waypoint(id) => { waypoint_ids.insert(id); }
            }
        }
        // Toggling only a WPT should not even reconcile the track worker.
        if dirty || self.selected_tracks != track_ids {
            let tracks = self.data.tracks()
                .filter(|t| t.visible && self.edit_excluded != Some(t.id) && track_ids.contains(&t.id))
                .map(|t| track_display::render_track(&Arc::new(t.clone()), &self.display_colors))
                .collect::<Vec<_>>();
            self.selection.sync(&track_ids, &tracks, None);
            self.selected_tracks = track_ids;
        }
        if self.selected_waypoints != waypoint_ids {
            self.selected_waypoints = waypoint_ids;
            // Do not invalidate the line raster or reproject text for a tap.
            for (i,id) in self.label_keys.iter().enumerate() {
                if let Some(mut row) = self.label_rows.row_data(i) {
                    let selected = self.selected_waypoints.contains(id);
                    if row.selected != selected {
                        row.selected = selected;
                        self.label_rows.set_row_data(i, row);
                    }
                }
            }
        }
    }

    pub fn update(&mut self, ui: &AndroidWindow, v: Viewport, c: Camera, selected: &[ObjectId]) {
        self.sync_selection(selected);
        // Poll selection tiles even when the ordinary geometry is idle.
        self.selection.update(v, c);
        // Visibility of plaques is independent of geometry/tile updates;
        // it must work even when the camera and tile worker are idle.
        self.area_labels.update(ui, self.data.tracks(), self.edit_excluded, v, c);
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
            let (c_lat, c_lon) = c.lat_lon();
            let (c_year, c_ordinal) = foxy_services::calendar::local_today();
            let declination = declination::declination_deg(c_lat, c_lon, c_year, c_ordinal)
                .ok().filter(|d| d.is_finite());
            let projection = c.projection(v);
            let mut keys = Vec::new();
            let labels = self.labels.iter().filter_map(|label| {
                let (x, y) = label.anchor.screen(projection, v)?;
                keys.push(label.anchor.id);
                Some(GeoLabel {
                    anchor_x: x as f32,
                    anchor_y: y as f32,
                    name: label.name.clone(),
                    background: label.background,
                    foreground: label.foreground,
                    selected: self.selected_waypoints.contains(&label.anchor.id),
                    arrow_angle: label.azimuth.map_or(-1.0, |a| {
                        (a as f64 + declination.unwrap_or(0.0)).rem_euclid(360.0) as f32
                    }),
                })
            }).collect::<Vec<_>>();
            self.label_keys = keys;
            self.label_rows.set_vec(labels);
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
