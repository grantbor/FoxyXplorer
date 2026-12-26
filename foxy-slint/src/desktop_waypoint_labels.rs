//! Native waypoint text/anchor layer. Independent of line raster workers.
use crate::{DesktopWaypointLabel, DesktopWindow, desktop_waypoint_properties::WaypointEdit};
use foxy_core::{domain::Waypoint, map::xyz::{Camera, Viewport}};
use foxy_render::layers::WaypointAnchor;
use slint::{Color, Model, SharedString, VecModel};
use std::{collections::HashSet, rc::Rc, sync::Arc};

struct PreparedLabel {
    anchor: WaypointAnchor,
    name: SharedString,
    background: Color,
    foreground: Color,
    azimuth: Option<u16>,
}

fn color([r,g,b]: [u8;3]) -> Color { Color::from_rgb_u8(r,g,b) }

fn prepare(waypoints: &[Arc<Waypoint>], edit: Option<&WaypointEdit>) -> Vec<PreparedLabel> {
    let new_draft = edit.filter(|e| e.is_new()).map(WaypointEdit::render_waypoint);
    waypoints.iter().chain(new_draft).filter_map(|original| {
        let w = match edit {
            Some(e) if e.id() == original.id => e.render_waypoint(),
            _ => original,
        };
        Some(PreparedLabel { anchor: WaypointAnchor::new(w)?, name: w.name.as_str().into(),
            background: color(w.bg_color), foreground: color(w.text_color), azimuth: w.azimuth })
    }).collect()
}

fn rows(labels: &[PreparedLabel], v: Viewport, c: Camera, declination: Option<f64>) -> (Vec<u64>, Vec<DesktopWaypointLabel>) {
    let projection = c.projection(v);
    let mut keys = Vec::new();
    let mut rows = Vec::new();
    for label in labels {
        let Some((x,y)) = label.anchor.screen(projection,v) else { continue; };
        keys.push(label.anchor.id);
        let arrow_angle = label.azimuth.map_or(-1.0, |a| {
            (a as f64 + declination.unwrap_or(0.0)).rem_euclid(360.0) as f32 });
        rows.push(DesktopWaypointLabel { anchor_x: x as f32, anchor_y: y as f32,
            name: label.name.clone(), background: label.background, foreground: label.foreground,
            selected: false, arrow_angle });
    }
    (keys, rows)
}

#[derive(Default)]
pub(crate) struct LabelLayer {
    prepared: Option<Vec<PreparedLabel>>,
    previous: Option<(Viewport,Camera,Option<f64>)>,
    keys: Vec<u64>,
    selected: HashSet<u64>,
    model: Rc<VecModel<DesktopWaypointLabel>>,
}

impl LabelLayer {
    pub(crate) fn attach(&self, ui: &DesktopWindow) {
        ui.set_waypoint_labels(self.model.clone().into());
    }

    pub(crate) fn invalidate(&mut self) {
        self.prepared = None;
        self.previous = None;
    }

    pub(crate) fn set_selected(&mut self, ids: &HashSet<u64>) {
        if &self.selected == ids { return; }
        self.selected.clone_from(ids);
        // Selection changes neither projection nor measured text.
        for (i,id) in self.keys.iter().enumerate() {
            if let Some(mut row) = self.model.row_data(i) {
                let selected = ids.contains(id);
                if row.selected != selected {
                    row.selected = selected;
                    self.model.set_row_data(i,row);
                }
            }
        }
    }

    pub(crate) fn clear(&mut self) {
        self.invalidate();
        self.selected.clear();
        self.keys.clear();
        self.model.set_vec(Vec::new());
    }

    pub(crate) fn update(&mut self, waypoints: &[Arc<Waypoint>], edit: Option<&WaypointEdit>, v: Viewport, c: Camera, declination: Option<f64>) {
        if self.previous == Some((v,c,declination)) { return; }
        let prepared = self.prepared.get_or_insert_with(|| prepare(waypoints,edit));
        let (keys, mut rows) = rows(prepared,v,c,declination);
        for (id,row) in keys.iter().zip(&mut rows) { row.selected = self.selected.contains(id); }
        if self.keys == keys && self.model.row_count() == rows.len() {
            for (i,row) in rows.into_iter().enumerate() {
                if self.model.row_data(i).is_none_or(|old| old.anchor_x != row.anchor_x || old.anchor_y != row.anchor_y
                    || old.name != row.name || old.background != row.background || old.foreground != row.foreground || old.selected != row.selected || old.arrow_angle != row.arrow_angle) {
                    self.model.set_row_data(i,row);
                }
            }
        } else {
            self.model.set_vec(rows);
            self.keys = keys;
        }
        self.previous = Some((v,c,declination));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use foxy_core::domain::FileSource;

    fn point(id: u64, name: &str, visible: bool) -> Arc<Waypoint> {
        Arc::new(Waypoint { id, name: name.into(), lat: 55.0, lon: 37.0,
            ele: None, time: None, symbol: None, description: None, visible,
            source: FileSource::New, text_color: [0,0,0], bg_color: [255,0,0],
            category_code: None, azimuth: None, timezone_id: None, utc_offset_minutes: None })
    }

    #[test]
    fn label_projection_preserves_order_visibility_and_logical_pixels() {
        let points = vec![point(8,"Точка",true),point(9,"hidden",false),point(10,"Second",true)];
        let prepared = prepare(&points,None);
        let c = Camera::from_lat_lon(55.0,37.0,13.0).unwrap();
        let v = Viewport::new(800.0,600.0,1.0).unwrap();
        let (keys, first) = rows(&prepared,v,c,None);
        assert_eq!(keys,vec![8,10]);
        assert_eq!(first[0].name.as_str(),"Точка");
        assert_eq!((first[0].anchor_x,first[0].anchor_y),(400.0,300.0));
        let v2 = Viewport::new(800.0,600.0,2.0).unwrap();
        let (_, retina) = rows(&prepared,v2,c,None);
        assert_eq!((retina[0].anchor_x,retina[0].anchor_y),(400.0,300.0));
        let mut next = c;
        next.pan_by(20.0,-10.0);
        let (_, moved) = rows(&prepared,v,next,None);
        assert_eq!((moved[0].anchor_x,moved[0].anchor_y),(420.0,290.0));
        let mut zoom = c;
        zoom.zoom += 1.0;
        let (_, zoomed) = rows(&prepared,v,zoom,None);
        assert_eq!((zoomed[0].anchor_x,zoomed[0].anchor_y),(400.0,300.0));
        next.pan_by(10000.0,0.0);
        assert!(rows(&prepared,v,next,None).1.is_empty());
    }

    #[test]
    fn selection_survives_reprojection_and_resets_on_clear() {
        let points = vec![point(8,"visible",true),point(9,"hidden",false)];
        let mut layer = LabelLayer::default();
        let v = Viewport::new(800.0,600.0,1.0).unwrap();
        let mut c = Camera::from_lat_lon(55.0,37.0,13.0).unwrap();
        layer.update(&points,None,v,c,None);
        layer.set_selected(&HashSet::from([8,9]));
        assert_eq!(layer.model.row_count(),1);
        assert!(layer.model.row_data(0).unwrap().selected);
        c.pan_by(20.0,0.0);
        layer.update(&points,None,v,c,None);
        assert!(layer.model.row_data(0).unwrap().selected);
        layer.set_selected(&HashSet::new());
        assert!(!layer.model.row_data(0).unwrap().selected);
        layer.set_selected(&HashSet::from([8]));
        layer.clear();
        layer.update(&points,None,v,c,None);
        assert!(!layer.model.row_data(0).unwrap().selected);
    }

    #[test]
    fn new_draft_label_is_visible_without_an_authoritative_waypoint() {
        let mut edit = WaypointEdit::new_draft(point(8,"draft",true),0.0);
        let mut layer = LabelLayer::default();
        let v = Viewport::new(800.0,600.0,1.0).unwrap();
        let c = Camera::from_lat_lon(55.0,37.0,13.0).unwrap();
        layer.update(&[],Some(&edit),v,c,None);
        assert_eq!(layer.model.row_count(),1);
        assert_eq!(layer.model.row_data(0).unwrap().name.as_str(),"draft");
        assert!(edit.edit(0,"renamed"));
        layer.invalidate();
        layer.update(&[],Some(&edit),v,c,None);
        assert_eq!(layer.model.row_data(0).unwrap().name.as_str(),"renamed");
        layer.invalidate();
        layer.update(&[],None,v,c,None);
        assert_eq!(layer.model.row_count(),0);
        let committed = edit.into_new().unwrap();
        layer.invalidate();
        layer.update(&[committed],None,v,c,None);
        assert_eq!(layer.model.row_count(),1);
    }

    #[test]
    fn draft_updates_label_without_mutating_original_or_leaking_on_cancel() {
        let points = vec![point(8,"original",true)];
        let mut edit = WaypointEdit::new(points[0].clone(),0.0);
        let mut layer = LabelLayer::default();
        let v = Viewport::new(800.0,600.0,1.0).unwrap();
        let c = Camera::from_lat_lon(55.0,37.0,13.0).unwrap();
        layer.update(&points,None,v,c,None);
        assert_eq!(layer.model.row_data(0).unwrap().name.as_str(),"original");
        assert!(edit.edit(0,"new"));
        assert!(edit.edit(6,"#123456"));
        assert!(edit.edit(7,"#FFFFFF"));
        assert!(edit.visual_change());
        layer.invalidate();
        layer.update(&points,Some(&edit),v,c,None);
        let row = layer.model.row_data(0).unwrap();
        assert_eq!(row.name.as_str(),"new");
        assert_eq!(row.background,color([18,52,86]));
        assert_eq!(row.foreground,color([255,255,255]));
        assert_eq!(points[0].name,"original");
        layer.invalidate();
        layer.update(&points,None,v,c,None);
        assert_eq!(layer.model.row_data(0).unwrap().name.as_str(),"original");
        layer.clear();
        assert_eq!(layer.model.row_count(),0);
        // Same camera after session replacement must not retain old labels.
        layer.update(&[point(8,"replacement",true)],None,v,c,None);
        assert_eq!(layer.model.row_data(0).unwrap().name.as_str(),"replacement");
    }

    #[test]
    fn arrow_angle_is_magnetic_azimuth_plus_declination() {
        let mut w = (*point(8,"az",true)).clone();
        w.azimuth = Some(90);
        let points = vec![Arc::new(w)];
        let prepared = prepare(&points,None);
        let c = Camera::from_lat_lon(55.0,37.0,13.0).unwrap();
        let v = Viewport::new(800.0,600.0,1.0).unwrap();
        let (_, with_dec) = rows(&prepared,v,c,Some(10.0));
        assert_eq!(with_dec[0].arrow_angle,100.0);
        let (_, no_dec) = rows(&prepared,v,c,None);
        assert_eq!(no_dec[0].arrow_angle,90.0);
        let plain = vec![point(9,"noaz",true)];
        let (_, none) = rows(&prepare(&plain,None),v,c,None);
        assert_eq!(none[0].arrow_angle,-1.0);
    }
}
