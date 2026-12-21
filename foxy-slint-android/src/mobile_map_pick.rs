//! Map picking shares the desktop source-geometry index. The menu captures a
//! position and stable IDs, never a row index into a mutable Dataset.
use crate::{
    AndroidWindow, MapPickRow, geodata::Dataset, kit::Kit,
    map::{Camera, Viewport}, mobile_drawing, mobile_export::ObjectId,
};
use foxy_core::{
    map::{hit::TrackLineIndex, xyz::project_world},
    session::WikiPoint, waypoint_label,
};
use slint::{Color, Model, VecModel};
use std::{collections::{HashMap, HashSet}, rc::Rc, sync::Arc};

#[derive(Clone, Debug)]
pub enum Target {
    Copy((f64, f64)), // longitude, latitude
    Create((f64, f64)),
    Object(ObjectId),
    Reference(WikiPoint),
    Wikimapia(u64, String),
}

#[derive(Default)]
pub struct Picker {
    index: TrackLineIndex,
    entries: Vec<Target>,
    rows: Rc<VecModel<MapPickRow>>,
    token: i32,
    revision: u64,
    view: Option<(Viewport, Camera)>,
    reference: Option<WikiPoint>,
}

fn color(rgb: [u8; 3]) -> Color { Color::from_rgb_u8(rgb[0], rgb[1], rgb[2]) }

// Touch-specific slop in viewport-local logical pixels, independent of
// tile raster scale, zoom and the desktop mouse hit radius.
const POINT_PICK_RADIUS_PX: f64 = 28.0;

fn label_hit(ui: &AndroidWindow, v: Viewport, pointer: (f64,f64), anchor: (f64,f64),
    name: &str, user: bool) -> bool {
    let dx = pointer.0 - anchor.0;
    let dy = pointer.1 - anchor.1;
    // The dot is the geographic position, not the centre of its plaque.
    // Give a finger a larger target than the desktop mouse, independently
    // of the size and visibility of the text box.
    if anchor.0 >= -5.0 && anchor.0 <= v.w + 5.0 &&
        anchor.1 >= -5.0 && anchor.1 <= v.h + 5.0 &&
        dx.hypot(dy) <= POINT_PICK_RADIUS_PX { return true; }
    if !waypoint_label::candidate_in_view(anchor, (v.w, v.h), name.chars().count()) { return false; }
    // Same 13px font and dimensions as the native labels. Only measure
    // plausible candidates in the label's vertical band.
    if name.is_empty() || !(-40.0..=-16.0).contains(&dy) { return false; }
    let max_width = if user { 240.0 } else { f64::INFINITY };
    let width = (f64::from(ui.invoke_measure_map_label(name.into())) + 16.0).clamp(40.0, max_width);
    dx.abs() <= width / 2.0
}

impl Picker {
    pub fn invalidate(&mut self, ui: &AndroidWindow) {
        // Only dismiss an object strip that belongs to this picker, not
        // a strip independently opened from one of the floating lists.
        if ui.get_map_pick_open() { ui.set_object_menu(0); }
        self.entries.clear();
        self.view = None;
        self.reference = None;
        ui.set_map_pick_open(false);
        ui.set_map_reference_open(false);
    }

    pub fn prune(&mut self, ui: &AndroidWindow, revision: u64, v: Viewport, c: Camera) {
        if self.revision != revision {
            self.invalidate(ui);
            self.index.clear();
            self.revision = revision;
        } else if self.view.is_some_and(|view| view != (v,c)) {
            self.invalidate(ui);
        }
    }

    pub fn open(&mut self, ui: &AndroidWindow, data: &Dataset, colors: &HashMap<u64,[u8;3]>,
        kit: Option<&Kit>, v: Viewport, camera: Camera, pointer: (f64,f64),
        selected: &[ObjectId], revision: u64, place: Option<(u64,String)>) {
        self.invalidate(ui);
        let Some(coords) = mobile_drawing::coordinates(v, camera, pointer) else { return; };
        let projection = camera.projection(v);
        self.revision = revision;
        self.view = Some((v,camera));
        self.token = self.token.wrapping_add(1);
        let mut rows = Vec::new();
        let entries = &mut self.entries;
        let mut push = |target: Target, name: String, kind: i32, marker: Color| {
            let selected = matches!(&target, Target::Object(id) if selected.contains(id));
            entries.push(target);
            rows.push(MapPickRow { name: name.into(), kind, marker, selected });
        };
        let neutral = color([190,190,190]);
        push(Target::Copy(coords), "Скопировать координаты".into(), 0, neutral);
        push(Target::Create(coords), "Создать WPT здесь".into(), 1, neutral);
        let tracks = data.tracks().cloned().map(Arc::new).collect::<Vec<_>>();
        let ids: HashSet<_> = self.index.hits_at(&tracks, projection, pointer).into_iter().collect();
        for t in tracks.iter().filter(|t| ids.contains(&t.id)) {
            push(Target::Object(ObjectId::Track(t.id)), t.name.clone(), 2,
                color(colors.get(&t.id).copied().unwrap_or(t.props.line_color)));
        }
        for w in data.waypoints().filter(|w| w.visible) {
            let Some(world) = project_world(w.lat,w.lon) else { continue; };
            if label_hit(ui,v,pointer,projection.world_to_screen(world),&w.name,true) {
                push(Target::Object(ObjectId::Waypoint(w.id)), w.name.clone(), 3, color(w.bg_color));
            }
        }
        if let Some(kit) = kit {
            if ui.get_show_wiki() {
                for w in kit.wiki_points() {
                    let Some(world) = project_world(w.lat,w.lon) else { continue; };
                    if label_hit(ui,v,pointer,projection.world_to_screen(world),&w.name,false) {
                        push(Target::Reference(w.clone()), w.name.clone(), 4, neutral);
                    }
                }
            }
            if ui.get_show_grid() {
                if let Some(grid) = kit.display_grid() {
                    for node in &grid.nodes {
                        let Some(world) = project_world(node.lat,node.lon) else { continue; };
                        let (x,y) = projection.world_to_screen(world);
                        let marker_hit = x >= -2.0 && x <= v.w+2.0 && y >= -2.0 && y <= v.h+2.0
                            && (pointer.0-x).hypot(pointer.1-y) <= 10.0;
                        let bounds = crate::map_grid::grid_label_bounds((x,y), &node.name);
                        let label_hit = ui.get_show_grid_labels() && !node.name.is_empty()
                            && pointer.0 >= bounds.left && pointer.0 <= bounds.right
                            && pointer.1 >= bounds.top && pointer.1 <= bounds.bottom;
                        if marker_hit || label_hit {
                            push(Target::Reference(WikiPoint { name: node.name.clone(), lat: node.lat, lon: node.lon }),
                                node.name.clone(), 5, neutral);
                        }
                    }
                }
            }
        }
        // Preserve the existing Wikimapia polygon information action.
        if let Some((id,name)) = place {
            push(Target::Wikimapia(id,name.clone()), name, 6, neutral);
        }
        self.rows.set_vec(rows);
        ui.set_map_pick_rows(self.rows.clone().into());
        ui.set_map_pick_token(self.token);
        ui.set_map_pick_x(pointer.0 as f32);
        ui.set_map_pick_y(pointer.1 as f32);
        ui.set_map_pick_open(true);
    }

    pub fn target(&self, ui: &AndroidWindow, token: i32, row: i32, revision: u64) -> Option<Target> {
        (ui.get_map_pick_open() && token == self.token && revision == self.revision)
            .then(|| usize::try_from(row).ok().and_then(|i| self.entries.get(i).cloned())).flatten()
    }

    // Only the marker state changes; keep the list and its scroll position.
    pub fn refresh_selection(&self, selected: &[ObjectId]) {
        for (i,target) in self.entries.iter().enumerate() {
            if let Some(mut row) = self.rows.row_data(i) {
                let value = matches!(target, Target::Object(id) if selected.contains(id));
                if row.selected != value { row.selected = value; self.rows.set_row_data(i,row); }
            }
        }
    }

    pub fn show_reference(&mut self, ui: &AndroidWindow, point: WikiPoint, x: f32, y: f32) {
        ui.set_object_menu(0);
        ui.set_map_reference_text(foxy_core::coordinates::format_decimal_pair(point.lat,point.lon).into());
        self.reference = Some(point);
        ui.set_context_x(x);
        ui.set_context_y(y);
        ui.set_map_reference_open(true);
    }

    pub fn reference(&self, ui: &AndroidWindow, revision: u64) -> Option<&WikiPoint> {
        if !ui.get_map_reference_open() || self.revision != revision { return None; }
        self.reference.as_ref()
    }
}
