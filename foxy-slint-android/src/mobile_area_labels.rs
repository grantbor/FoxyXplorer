//! Saved area measurements. Use the same geographic computations and
//! plaque layout as desktop, but cache summaries at mobile data revisions.
use crate::{AndroidWindow, DesktopAreaInfo, DrawMarker};
use foxy_core::{
    domain::{AreaKind, Track},
    map::{hit::area_vertices, xyz::{Camera, Viewport, project_world}},
};
use foxy_render::areas::{self, AreaLabel, PolygonMeasurement};
use slint::VecModel;
use std::rc::Rc;

enum Measurement {
    Circle { center: (f64, f64), radius_m: f64 },
    Polygon(PolygonMeasurement),
}

struct SavedArea {
    name: String,
    measurement: Measurement,
}

impl SavedArea {
    fn new(track: &Track) -> Option<Self> {
        let measurement = match track.area.as_ref()? {
            AreaKind::Circle { center_lon, center_lat, radius_m } => Measurement::Circle {
                center: (*center_lon, *center_lat),
                radius_m: *radius_m,
            },
            AreaKind::Polygon => Measurement::Polygon(
                PolygonMeasurement::new(&area_vertices(track), true)?,
            ),
        };
        Some(Self { name: track.name.clone(), measurement })
    }

    /// The plaque plus the on-screen center point for the circle marker.
    /// circle_label already rejects offscreen centers (allow_offscreen).
    fn label(&self, v: Viewport, c: Camera) -> Option<(AreaLabel, Option<(f64, f64)>)> {
        match &self.measurement {
            Measurement::Circle { center, radius_m } => {
                let label = areas::circle_label(&self.name, *center, *radius_m, v, c, false, false)?;
                let center_px = c.projection(v).world_to_screen(project_world(center.1, center.0)?);
                Some((label, Some(center_px)))
            }
            Measurement::Polygon(measurement) =>
                measurement.label(&self.name, v, c, false, false).map(|label| (label, None)),
        }
    }
}

fn saved_areas<'a>(tracks: impl Iterator<Item = &'a Track>, excluded: Option<u64>) -> Vec<SavedArea> {
    tracks.filter(|t| t.visible && Some(t.id) != excluded)
        .filter_map(SavedArea::new).collect()
}

pub(crate) struct Layer {
    areas: Vec<SavedArea>,
    needs_refresh: bool,
    previous: Option<(Viewport, Camera, bool)>,
    labels: Vec<AreaLabel>,
    rows: Rc<VecModel<DesktopAreaInfo>>,
    centers: Rc<VecModel<DrawMarker>>,
}

impl Layer {
    pub fn new(ui: &AndroidWindow) -> Self {
        let rows = Rc::new(VecModel::default());
        let centers = Rc::new(VecModel::default());
        ui.set_area_labels(rows.clone().into());
        ui.set_area_center_markers(centers.clone().into());
        Self {
            areas: Vec::new(), needs_refresh: true, previous: None,
            labels: Vec::new(), rows, centers,
        }
    }

    /// Data/visibility edits and geometry drafts invalidate only this
    /// overlay. Rebuild summaries once on demand, not on camera movement.
    pub fn invalidate(&mut self) {
        self.needs_refresh = true;
        self.previous = None;
        self.areas.clear();
        self.publish(Vec::new(), Vec::new());
    }

    fn publish(&mut self, labels: Vec<AreaLabel>, centers: Vec<DrawMarker>) {
        if labels == self.labels { return; }
        self.rows.set_vec(labels.iter().map(|label| DesktopAreaInfo {
            left: label.left as f32, top: label.top as f32,
            label_width: label.width as f32,
            name: label.name.as_str().into(),
            first: label.first.as_str().into(), second: label.second.as_str().into(),
            third: label.third.as_str().into(),
        }).collect::<Vec<_>>());
        self.centers.set_vec(centers);
        self.labels = labels;
    }

    pub fn update<'a>(&mut self, ui: &AndroidWindow, tracks: impl Iterator<Item = &'a Track>,
        excluded: Option<u64>, v: Viewport, c: Camera) {
        let enabled = ui.get_show_area_labels();
        let key = (v, c, enabled);
        if self.previous == Some(key) { return; }
        self.previous = Some(key);
        if !enabled {
            self.publish(Vec::new(), Vec::new());
            return;
        }
        if self.needs_refresh {
            self.areas = saved_areas(tracks, excluded);
            self.needs_refresh = false;
        }
        let items: Vec<_> = self.areas.iter().filter_map(|area| area.label(v, c)).collect();
        let centers = items.iter().filter_map(|(_, center)| *center)
            .map(|(x, y)| DrawMarker { x: x as f32, y: y as f32 }).collect::<Vec<_>>();
        let labels = items.into_iter().map(|(label, _)| label).collect();
        self.publish(labels, centers);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use foxy_core::{domain::new_area_track, map::hit::circle_ring};

    #[test]
    fn saved_areas_follow_visibility_and_editor_exclusion() {
        let circle = new_area_track(1, "Окружность".into(),
            AreaKind::Circle { center_lon: 0.0, center_lat: 0.0, radius_m: 100.0 },
            circle_ring(0.0, 0.0, 100.0));
        let ring = vec![(0.0,0.0),(0.01,0.0),(0.01,0.01),(0.0,0.0)];
        let mut polygon = new_area_track(2, "Полигон".into(), AreaKind::Polygon, ring);
        let mut line = polygon.clone();
        line.id = 3;
        line.area = None;
        let v = Viewport::new(800.0, 600.0, 1.0).unwrap();
        let c = Camera::from_lat_lon(0.0, 0.0, 13.0).unwrap();
        let items: Vec<_> = saved_areas([&circle, &polygon, &line].into_iter(), None)
            .iter().filter_map(|area| area.label(v,c)).collect();
        assert_eq!(items.len(), 2);
        assert_eq!(items[0].0.first, "Радиус: 100 м");
        assert_eq!(items[0].0.second, "Площадь: 31416 м²");
        assert_eq!(items[0].0.third, "Центр: 0.000000 0.000000");
        assert!(items[0].1.is_some());
        assert!(items[1].0.first.starts_with("Периметр:"));
        assert!(items[1].0.second.starts_with("Площадь:"));
        assert!(items[1].1.is_none());
        polygon.visible = false;
        let visible = saved_areas([&circle, &polygon, &line].into_iter(), None);
        assert_eq!(visible.len(), 1);
        assert!(saved_areas([&circle, &polygon, &line].into_iter(), Some(1)).is_empty());
        let far = Camera::from_lat_lon(0.0, 100.0, 13.0).unwrap();
        assert!(visible[0].label(v, far).is_none());
    }
}
