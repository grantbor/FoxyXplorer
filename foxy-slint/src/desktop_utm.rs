//! Shared Slint UTM overlay adapter. Geometry, step selection and labels
//! are provided by foxy-core; both clients draw the same vector paths.
use crate::{DesktopGridLabel, DesktopWindow};
use foxy_core::map::{MercatorView, utm::{self, LabelLayout, LabelRect}, xyz::{Camera, Viewport}};
use slint::{Color, Model, VecModel};
use std::{fmt::Write as _, rc::Rc};

fn utm_paths(v: Viewport, view: MercatorView, english: bool, left_edge_override: Option<(f64, f64)>) -> (String,String,Vec<DesktopGridLabel>) {
    let overlay=utm::build_overlay(view,(v.w as f32,v.h as f32),LabelLayout { left_edge_override, ..LabelLayout::default() },
        if english { "UTM — zoom in" } else { "UTM — увеличьте масштаб" },
        if english { "Outside UTM coverage" } else { "Вне зоны покрытия UTM" });
    let (mut normal,mut boundary)=(String::new(),String::new());
    for stroke in overlay.strokes {
        let path=if stroke.width>1.0 { &mut boundary } else { &mut normal };
        for subpath in stroke.subpaths {
            if let Some((&(x,y),rest))=subpath.split_first() {
                let _=write!(path,"M{x:.2} {y:.2}");
                for &(x,y) in rest { let _=write!(path,"L{x:.2} {y:.2}"); }
            }
        }
    }
    let labels=overlay.labels.into_iter().map(|l| {
        let LabelRect { x,y,width,height }=l.rect;
        DesktopGridLabel { left:x,top:y,label_width:width,label_height:height,text:l.text.into() }
    }).collect();
    (normal,boundary,labels)
}

pub(crate) fn publish_labels(model: &VecModel<DesktopGridLabel>, rows: Vec<DesktopGridLabel>) {
    // Keep repeated items when the same visible names move with the camera.
    if model.row_count()==rows.len() && rows.iter().enumerate().all(|(i,row)|
        model.row_data(i).is_some_and(|old| old.text==row.text)) {
        for (i,row) in rows.into_iter().enumerate() { model.set_row_data(i,row); }
    } else { model.set_vec(rows); }
}

#[derive(Default)]
pub(crate) struct UtmDisplay {
    key: Option<(Option<(Viewport, Camera)>, bool, Option<(f64, f64)>)>,
    labels: Rc<VecModel<DesktopGridLabel>>,
    color: Option<[u8; 3]>,
}

impl UtmDisplay {
    pub(crate) fn attach(&self, ui: &DesktopWindow) {
        ui.set_utm_labels(self.labels.clone().into());
    }

    /// The mobile shell overlays its controls on the map, so its left-edge
    /// labels use a larger inset near the controls. Desktop uses None.
    pub(crate) fn update(&mut self, ui: &DesktopWindow, v: Viewport, c: Camera,
        english: bool, color: [u8; 3], left_edge_override: Option<(f64, f64)>) {
        if self.color != Some(color) {
            self.color = Some(color);
            let [r, g, b] = color;
            ui.set_utm_color(Color::from_argb_u8(217, r, g, b));
        }
        let visible = ui.get_show_utm_grid();
        let key = (visible.then_some((v, c)), visible && english,
            if visible { left_edge_override } else { None });
        if self.key == Some(key) { return; }
        if visible {
            let Some(view) = c.to_mercator() else { return; };
            let (lines, boundaries, labels) = utm_paths(v, view, english, left_edge_override);
            ui.set_utm_lines(lines.into());
            ui.set_utm_boundaries(boundaries.into());
            publish_labels(&self.labels, labels);
        } else if !ui.get_utm_lines().is_empty() || !ui.get_utm_boundaries().is_empty()
            || self.labels.row_count() > 0 {
            ui.set_utm_lines("".into());
            ui.set_utm_boundaries("".into());
            self.labels.set_vec(Vec::<DesktopGridLabel>::new());
        }
        self.key = Some(key);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn utm_uses_shared_geometry_and_localized_zoom_hint() {
        let v=Viewport::new(800.0,600.0,1.25).unwrap();
        let view=Camera::from_lat_lon(55.0,83.0,14.0).unwrap().to_mercator().unwrap();
        let (lines,_,labels)=utm_paths(v,view,true,None);
        assert!(!lines.is_empty());
        assert!(labels.iter().any(|label| label.text.as_str()=="UTM 44N"));
        let wide=Camera::from_lat_lon(55.0,83.0,1.0).unwrap().to_mercator().unwrap();
        let (lines,borders,labels)=utm_paths(v,wide,false,None);
        assert!(lines.is_empty() && borders.is_empty());
        assert!(labels.iter().any(|label| label.text.as_str()=="UTM — увеличьте масштаб"));
    }

    #[test]
    fn mobile_inset_keeps_grid_paths_and_zone_labels() {
        let v = Viewport::new(360.0, 640.0, 2.0).unwrap();
        let view = Camera::from_lat_lon(55.0, 83.0, 14.0).unwrap().to_mercator().unwrap();
        let (lines, boundaries, _) = utm_paths(v, view, false, None);
        let (mobile_lines, mobile_boundaries, labels) =
            utm_paths(v, view, false, Some((176.0, 82.0)));
        assert!(!lines.is_empty());
        assert_eq!(lines, mobile_lines);
        assert_eq!(boundaries, mobile_boundaries);
        assert!(labels.iter().any(|label| label.text.as_str() == "UTM 44N"));
    }
}
