//! Transient, geographic drafts for the touch UI. Geometry creation and
//! preview rendering use the same domain and render functions as desktop.
//! A draft never enters the saved dataset until the snapshot worker commits it.
use crate::{AndroidWindow, DrawMarker, DrawLabel};
use foxy_core::{
    domain::{AreaKind, Track, TrackPoint, haversine_m, new_area_track, new_drawn_track},
    map::{XyzView, hit::{circle_ring, polygon_ring}, xyz::{Camera, Viewport, project_world}},
    track_style::ordinary_track_colors,
};
use foxy_render::{areas, drawing, geometry::Point};
use slint::{Color, ModelRc, VecModel};
use std::{collections::hash_map::RandomState, hash::BuildHasher, rc::Rc};

const MAX_DRAFT_POINTS: usize = 100_000;
const MIN_RADIUS_M: f64 = 1.0;
const MAX_RADIUS_M: f64 = 5_000_000.0;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Kind { Track, Polygon, Circle }

impl Kind {
    fn from_tool(tool: i32) -> Option<Self> {
        match tool { 1 => Some(Self::Track), 2 => Some(Self::Polygon), 3 => Some(Self::Circle), _ => None }
    }

    fn name(self, id: u64) -> String {
        match self {
            Self::Track => format!("Новый трек #{id}"),
            Self::Polygon => format!("Многоугольник {id}"),
            Self::Circle => format!("Окружность {id}"),
        }
    }

    fn color(self) -> [u8; 3] {
        match self {
            Self::Track => {
                let colors = ordinary_track_colors(&[[255,0,0],[0,0,255],[0,128,0],
                    [255,255,255],[0,255,255],[255,255,0],[255,0,255],[0,255,0],[0,0,0]]);
                colors[(RandomState::new().hash_one(0u64) % colors.len() as u64) as usize]
            }
            Self::Polygon => [255, 140, 0],
            Self::Circle => [0x2a, 0x7f, 0xff],
        }
    }
}

/// Convert the actual release position with the current camera, without
/// inventing a coordinate for the blank area outside the XYZ world.
pub fn coordinates(v: Viewport, c: Camera, point: Point) -> Option<Point> {
    if !point.0.is_finite() || !point.1.is_finite() ||
        !(0.0..=v.w).contains(&point.0) || !(0.0..=v.h).contains(&point.1) { return None; }
    let (x, y) = c.projection(v).screen_to_world(point);
    let (lat, lon) = Camera::from_xyz(XyzView { x, y, zoom: c.zoom })?.lat_lon();
    Some((lon, lat))
}

#[derive(Clone)]
pub struct Draft {
    kind: Kind,
    points: Vec<Point>, // longitude, latitude, never rounded
    color: [u8; 3],
}

impl Draft {
    fn new(kind: Kind) -> Self {
        Self { kind, points: Vec::new(), color: kind.color() }
    }

    fn radius(&self) -> Option<f64> {
        if self.kind != Kind::Circle || self.points.len() != 2 { return None; }
        let [a, b] = [self.points[0], self.points[1]];
        let r = haversine_m(a.1, a.0, b.1, b.0);
        (r.is_finite() && r >= MIN_RADIUS_M).then(|| r.min(MAX_RADIUS_M))
    }

    fn add(&mut self, p: Point) -> Result<(), String> {
        if project_world(p.1, p.0).is_none() {
            return Err("Точка вне карты".into());
        }
        if self.kind == Kind::Circle && !self.points.is_empty() {
            let a = self.points[0];
            let r = haversine_m(a.1, a.0, p.1, p.0);
            if !r.is_finite() || r < MIN_RADIUS_M {
                return Err("Радиус окружности должен быть не менее 1 м".into());
            }
            // A third tap changes the radius, without moving the centre.
            self.points.truncate(1);
            self.points.push(p);
        } else if self.points.last() != Some(&p) {
            if self.points.len() >= MAX_DRAFT_POINTS {
                return Err("Достигнут лимит вершин черновика".into());
            }
            self.points.push(p);
        }
        Ok(())
    }

    fn can_finish(&self) -> bool {
        match self.kind {
            Kind::Track => self.points.len() >= 2,
            Kind::Polygon => polygon_ring(&self.points).is_some(),
            Kind::Circle => self.radius().is_some(),
        }
    }

    /// The ID comes from the current dataset at commit time, never from a
    /// preview. Use the same defaults and analytic areas as desktop.
    pub fn build_track(&self, id: u64) -> Result<Track, String> {
        let name = self.kind.name(id);
        match self.kind {
            Kind::Track => {
                if self.points.len() < 2 { return Err("Треку нужны минимум две точки".into()); }
                let points = self.points.iter().map(|&(lon, lat)| TrackPoint {
                    lon, lat, ele: None, time: None, hdop: None, speed_m_s: None,
                }).collect();
                Ok(new_drawn_track(id, name, self.color, points))
            }
            Kind::Polygon => {
                let ring = polygon_ring(&self.points)
                    .ok_or("Многоугольнику нужны минимум три различные вершины")?;
                Ok(new_area_track(id, name, AreaKind::Polygon, ring))
            }
            Kind::Circle => {
                let radius_m = self.radius().ok_or("Укажите центр и радиус окружности")?;
                let (center_lon, center_lat) = self.points[0];
                let ring = circle_ring(center_lon, center_lat, radius_m);
                if ring.len() < 4 || ring.iter().any(|&(lon,lat)| !lon.is_finite() || !lat.is_finite()) {
                    return Err("Не удалось построить окружность".into());
                }
                Ok(new_area_track(id, name, AreaKind::Circle { center_lon, center_lat, radius_m }, ring))
            }
        }
    }
}

fn model<T: Clone + 'static>(rows: Vec<T>) -> ModelRc<T> {
    Rc::new(VecModel::from(rows)).into()
}

fn label(l: drawing::DraftLabel) -> DrawLabel {
    DrawLabel { left: l.left as f32, top: l.top as f32, label_width: l.width as f32,
        label_height: l.height as f32, text: l.text.into(), total: l.total }
}

fn area_label(l: areas::AreaLabel) -> DrawLabel {
    let mut text = format!("{}\n{}\n{}", l.name, l.first, l.second);
    if !l.third.is_empty() { text.push_str(&format!("\n{}", l.third)); }
    DrawLabel { left: l.left as f32, top: l.top as f32, label_width: l.width as f32,
        label_height: if l.third.is_empty() { 60.0 } else { 78.0 }, text: text.into(), total: true }
}

#[derive(Default)]
pub struct Drawing {
    draft: Option<Draft>,
    previous: Option<(Viewport, Camera)>,
    declination: Option<(Camera, Option<f64>)>,
}

impl Drawing {
    pub fn has_points(&self) -> bool {
        self.draft.as_ref().is_some_and(|d| !d.points.is_empty())
    }

    fn clear_preview(ui: &AndroidWindow) {
        ui.set_draw_line("".into());
        ui.set_draw_fill("".into());
        ui.set_draw_markers(model(Vec::<DrawMarker>::new()));
        ui.set_draw_labels(model(Vec::<DrawLabel>::new()));
    }

    fn publish(&mut self, ui: &AndroidWindow) {
        self.previous = None;
        ui.set_draw_count(self.draft.as_ref().map_or(0, |d| d.points.len()) as i32);
        ui.set_draw_can_finish(self.draft.as_ref().is_some_and(Draft::can_finish));
        if !self.has_points() { Self::clear_preview(ui); }
    }

    /// Pan/zoom is a temporary pause. A different drawing tool must not
    /// silently destroy an unfinished draft.
    pub fn choose(&mut self, ui: &AndroidWindow, tool: i32) -> Result<(), String> {
        if tool == 0 {
            ui.set_active_tool(0);
            return Ok(());
        }
        let kind = Kind::from_tool(tool).ok_or("Неизвестный инструмент")?;
        if self.draft.as_ref().is_some_and(|d| d.kind != kind && !d.points.is_empty()) {
            return Err("Сначала завершите или отмените текущий черновик".into());
        }
        if self.draft.as_ref().is_none_or(|d| d.kind != kind) {
            self.draft = Some(Draft::new(kind));
            self.publish(ui);
        }
        if ui.get_active_tool() != tool {
            let hint = match kind {
                Kind::Track => "Трек: касаниями добавляйте точки",
                Kind::Polygon => "Многоугольник: касаниями добавляйте вершины",
                Kind::Circle if self.has_points() => "Окружность: укажите точку на её границе",
                Kind::Circle => "Окружность: укажите центр",
            };
            ui.set_operation_status(hint.into());
        }
        ui.set_active_tool(tool);
        Ok(())
    }

    pub fn tap(&mut self, ui: &AndroidWindow, tool: i32, p: Point) -> Result<(), String> {
        let Some(kind) = Kind::from_tool(tool) else { return Ok(()); };
        if tool != ui.get_active_tool() { return Ok(()); }
        if self.draft.is_none() { self.draft = Some(Draft::new(kind)); }
        let draft = self.draft.as_mut().unwrap();
        if draft.kind != kind { return Ok(()); }
        let count = draft.points.len();
        draft.add(p)?;
        if kind == Kind::Circle && count == 0 {
            ui.set_operation_status("Укажите точку на окружности".into());
        }
        self.publish(ui);
        Ok(())
    }

    pub fn undo(&mut self, ui: &AndroidWindow) {
        if let Some(draft) = self.draft.as_mut() { draft.points.pop(); }
        self.publish(ui);
    }

    pub fn for_commit(&self) -> Option<Draft> {
        self.draft.as_ref().filter(|d| d.can_finish()).cloned()
    }

    /// Success leaves the selected tool ready to draw another object.
    /// The explicit cancel button and session replacement return to Pan.
    pub fn committed(&mut self, ui: &AndroidWindow) {
        self.draft = None;
        self.declination = None;
        self.publish(ui);
    }

    pub fn cancel(&mut self, ui: &AndroidWindow) {
        self.committed(ui);
        ui.set_active_tool(0);
    }

    pub fn update(&mut self, ui: &AndroidWindow, v: Viewport, c: Camera) {
        let Some(d) = self.draft.as_ref().filter(|d| !d.points.is_empty()) else { return; };
        if self.previous == Some((v, c)) { return; }
        self.previous = Some((v, c));
        let [r, g, b] = d.color;
        ui.set_draw_color(Color::from_rgb_u8(r, g, b));
        ui.set_draw_fill_color(Color::from_argb_u8(42, r, g, b));
        let mut labels = Vec::new();
        let (line, fill, markers) = if d.kind == Kind::Circle {
            let center = d.points[0];
            let radius = d.radius().unwrap_or(0.0);
            let f = areas::circle_frame(center, radius, v, c);
            if radius > 0.0 {
                labels.extend(areas::circle_label("Окружность", center, radius, v, c, false, true).map(area_label));
            }
            (f.outline, f.fill, f.center.into_iter().collect::<Vec<_>>())
        } else {
            // Cache the WMM value across vertex taps at the same camera.
            if self.declination.as_ref().is_none_or(|(old,_)| *old != c) {
                let (lat,lon) = c.lat_lon();
                let (year,ordinal) = foxy_services::calendar::local_today();
                self.declination = Some((c,declination::declination_deg(lat,lon,year,ordinal).ok()));
            }
            let decl = self.declination.and_then(|(_,value)| value);
            let f = if d.kind == Kind::Polygon {
                drawing::polygon_outline_frame(&d.points,v,c,None,decl,false)
            } else {
                drawing::frame(&d.points,v,c,None,decl,false)
            };
            labels.extend(f.labels.into_iter().map(label));
            if d.kind == Kind::Polygon {
                labels.extend(areas::PolygonMeasurement::new(&d.points,false)
                    .and_then(|m| m.label("Многоугольник",v,c,false,true)).map(area_label));
            }
            (f.line, String::new(), f.markers)
        };
        ui.set_draw_line(line.into());
        ui.set_draw_fill(fill.into());
        ui.set_draw_markers(model(markers.into_iter().map(|(x,y)| DrawMarker {
            x: x as f32, y: y as f32,
        }).collect()));
        ui.set_draw_labels(model(labels));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn line_and_polygon_require_vertices_and_keep_original_positions() {
        let mut line = Draft::new(Kind::Track);
        line.add((83.0,55.0)).unwrap();
        assert!(!line.can_finish());
        line.add((83.01,55.0)).unwrap();
        assert_eq!(line.build_track(1).unwrap().cached_points, 2);
        let mut polygon = Draft::new(Kind::Polygon);
        for p in [(83.0,55.0),(83.01,55.0),(83.01,55.01)] { polygon.add(p).unwrap(); }
        let t = polygon.build_track(2).unwrap();
        assert!(matches!(t.area, Some(AreaKind::Polygon)));
        assert_eq!(t.cached_points, 4);
        polygon.points.pop();
        assert!(!polygon.can_finish());
    }
    #[test]
    fn circle_keeps_center_and_updates_radius() {
        let mut d = Draft::new(Kind::Circle);
        d.add((83.0,55.0)).unwrap();
        assert!(d.add((83.0,55.0)).is_err());
        d.add((83.01,55.0)).unwrap();
        let old = d.radius().unwrap();
        d.add((83.02,55.0)).unwrap();
        assert_eq!(d.points.len(),2);
        assert!(d.radius().unwrap() > old);
        assert!(matches!(d.build_track(3).unwrap().area, Some(AreaKind::Circle {..})));
        d.points.pop();
        assert!(!d.can_finish());
    }
    #[test]
    fn blank_world_is_not_a_coordinate() {
        let v = Viewport::new(800.0,600.0,1.0).unwrap();
        let c = Camera::from_lat_lon(0.0,0.0,0.0).unwrap();
        assert_eq!(coordinates(v,c,(400.0,300.0)),Some((0.0,0.0)));
        assert!(coordinates(v,c,(0.0,0.0)).is_none());
    }
}
