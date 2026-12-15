//! Read-only area and editor-handle queries. Saved outlines are picked by
//! TrackLineIndex; draft handles use original, unsimplified vertices.
use std::ops::{Add, Div, Mul, Sub};
use std::sync::Arc;
use crate::domain::Track;
use crate::map::spatial::Point;
use crate::map::xyz::{Projection, project_source_segment, project_world, source_run_can_close};
use super::line::{interpolate_edge, nearest_on_segment};

pub const AREA_HANDLE_RADIUS_PX: f64 = 12.0;
pub const POLYGON_CENTER_RADIUS_PX: f64 = 8.0;
pub const CIRCLE_RING_STEPS: usize = 128;
const EARTH_RADIUS_M: f64 = 6_371_000.0;

/// The saved closing point is not an extra editable vertex. Preserve the last
/// vertex of an unclosed input, and keep source longitude/latitude unchanged.
pub fn area_vertices(track: &Track) -> Vec<Point> {
    let mut points: Vec<_> = track.segments.first().into_iter()
        .flat_map(|seg| &seg.points).map(|p| (p.lon,p.lat)).collect();
    if points.len() > 1 && points.first() == points.last() { points.pop(); }
    points
}

/// Close exactly at the first point, with no duplicate closing vertex in the
/// editable list. A polygon needs at least three distinct finite vertices.
pub fn polygon_ring(vertices: &[(f64, f64)]) -> Option<Vec<(f64, f64)>> {
    let mut points = vertices.to_vec();
    while points.len() > 1 && points.first() == points.last() { points.pop(); }
    points.dedup();
    if points.len() < 3 || points.iter().any(|&(lon, lat)| !lon.is_finite() || !lat.is_finite()) {
        return None;
    }
    let a = points[0];
    let b = points.iter().copied().find(|p| *p != a)?;
    if !points.iter().any(|&p| p != a && p != b) { return None; }
    points.push(a);
    Some(points)
}

/// Original Iced local planar approximation (mean latitude). Not a spherical polygon area.
pub fn polygon_area_m2(points: &[(f64, f64)]) -> f64 {
    if points.len() < 3 { return 0.0; }
    let lat_c = points.iter().map(|p| p.1).sum::<f64>() / points.len() as f64;
    let kx = 111320.0 * lat_c.to_radians().cos();
    let ky = 111320.0;
    let (lon0, lat0) = points[0];
    let mut twice_area = 0.0;
    for i in 0..points.len() {
        let j = (i + 1) % points.len();
        let (x1, y1) = ((points[i].0 - lon0) * kx, (points[i].1 - lat0) * ky);
        let (x2, y2) = ((points[j].0 - lon0) * kx, (points[j].1 - lat0) * ky);
        twice_area += x1 * y2 - x2 * y1;
    }
    (twice_area / 2.0).abs()
}

/// Even-odd ring containment with implicit closure. Keep the original Iced
/// arithmetic in f32, and XYZ in f64. The caller provides valid projected
/// points in a common coordinate system. Boundary priority belongs to the
/// outline query, not this half-open ray crossing test.
pub fn ring_contains_by<T>(len: usize, mut point_at: impl FnMut(usize) -> (T,T), (px,py): (T,T)) -> bool
where T: Copy + PartialOrd + Add<Output=T> + Sub<Output=T> + Mul<Output=T> + Div<Output=T> {
    if len < 3 { return false; }
    let mut inside = false;
    for i in 0..len {
        let (ax,ay) = point_at(i);
        let (bx,by) = point_at((i+1)%len);
        if (ay > py) != (by > py) && px < (bx-ax)*(py-ay)/(by-ay)+ax {
            inside = !inside;
        }
    }
    inside
}

/// Only interactive AreaKind objects have an interior target. The last
/// visible Area in session order wins; fill style is deliberately irrelevant.
pub fn area_by_contains(tracks: &[Arc<Track>], mut contains: impl FnMut(&Track) -> bool) -> Option<u64> {
    tracks.iter().rev().find(|t| t.visible && t.area.is_some() && contains(t)).map(|t| t.id)
}

/// Existing Iced geodesic draft contour, in (longitude, latitude) order.
/// Preserve unwrapped longitudes, the pole clamp, and the exact saved closing
/// point. XYZ subsequently splits invalid/out-of-world runs as in its renderer.
/// The draft owner validates the radius and center before committing geometry.
pub fn circle_ring(center_lon: f64, center_lat: f64, radius_m: f64) -> Vec<Point> {
    if radius_m < 1.0 { return Vec::new(); }
    let lat0 = center_lat.to_radians();
    let lon0 = center_lon.to_radians();
    let distance = radius_m / EARTH_RADIUS_M;
    let mut result = Vec::with_capacity(CIRCLE_RING_STEPS + 1);
    for i in 0..CIRCLE_RING_STEPS {
        let angle = i as f64 * std::f64::consts::TAU / CIRCLE_RING_STEPS as f64;
        let lat = (lat0.sin() * distance.cos()
            + lat0.cos() * distance.sin() * angle.cos()).clamp(-1.0, 1.0).asin();
        let dl = (angle.sin() * distance.sin() * lat0.cos())
            .atan2(distance.cos() - lat0.sin() * lat.sin());
        let lon = (lon0 + dl).to_degrees();
        result.push((lon, lat.to_degrees().clamp(-85.051_128_78, 85.051_128_78)));
    }
    result.push(result[0]);
    result
}

pub fn circle_area_m2(radius_m: f64) -> f64 {
    4.0 * std::f64::consts::PI * EARTH_RADIUS_M.powi(2)
        * (radius_m / (2.0 * EARTH_RADIUS_M)).sin().powi(2)
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct AreaEdgeHit {
    /// Original draft vertex indices; a closing edge has end == 0.
    /// For circle handles these index the generated contour, not a saved track.
    pub start: usize,
    pub end: usize,
    pub t: f64,
    pub distance_px: f64,
    pub screen_position: Point,
    pub world_position: Point,
}

impl AreaEdgeHit {
    fn new(start: usize, end: usize, a: Point, b: Point, projection: Projection, pointer: Point) -> Option<Self> {
        let q = nearest_on_segment(pointer,projection.world_to_screen(a),projection.world_to_screen(b))?;
        (q.distance_px <= AREA_HANDLE_RADIUS_PX).then_some(Self {
            start,end,t:q.t,distance_px:q.distance_px,screen_position:q.position,
            world_position:interpolate_edge(a,b,q.t),
        })
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum PolygonHandleHit {
    Center { screen_position: Point },
    Vertex { point: usize, screen_position: Point },
    Edge(AreaEdgeHit),
}

fn finite(p: Point) -> bool { p.0.is_finite() && p.1.is_finite() }
fn distance(a: Point, b: Point) -> f64 { (a.0-b.0).hypot(a.1-b.1) }

/// XYZ polygon editor: input is the open editable list in (lon,lat) order,
/// e.g. area_vertices(track), not an LOD path or a list with a duplicate closing
/// point. Plain press allows the center before vertices; Shift allows edge
/// insertion only if no vertex hits. Ctrl/Shift disable the center in Iced.
/// The caller supplies these two policy flags and handles edits/permissions.
/// Broken runs retain their original indices and cannot acquire a fake chord
/// or a translation handle for an invisible closed polygon.
pub fn hit_polygon_handles(vertices: &[Point], projection: Projection, pointer: Point,
    allow_center: bool, allow_edge: bool) -> Option<PolygonHandleHit> {
    if !finite(pointer) { return None; }
    let projected = project_source_segment(vertices.iter().map(|&(lon,lat)| (lat,lon)));
    let transform = |p| projection.world_to_screen(p);
    if allow_center && projected.runs.len() == 1 {
        let points = &projected.runs[0].points;
        if source_run_can_close(points,projected.broken) {
            let (x,y) = points.iter().map(|&p| transform(p)).fold((0.0,0.0), |(x,y),(a,b)| (x+a,y+b));
            let center = (x/points.len() as f64,y/points.len() as f64);
            if distance(center,pointer) <= POLYGON_CENTER_RADIUS_PX {
                return Some(PolygonHandleHit::Center { screen_position:center });
            }
        }
    }
    let mut vertex = None;
    let mut best = AREA_HANDLE_RADIUS_PX;
    for run in &projected.runs {
        for (i,&p) in run.points.iter().enumerate() {
            let screen = transform(p);
            let d = distance(screen,pointer);
            if d <= AREA_HANDLE_RADIUS_PX && (vertex.is_none() || d < best) {
                best = d;
                vertex = Some(PolygonHandleHit::Vertex { point:run.first+i,screen_position:screen });
            }
        }
    }
    if vertex.is_some() || !allow_edge || vertices.len() < 3 { return vertex; }
    let mut edge: Option<AreaEdgeHit> = None;
    for run in &projected.runs {
        let mut consider = |start,end,a,b| {
            if let Some(q) = AreaEdgeHit::new(start,end,a,b,projection,pointer) {
                if edge.is_none_or(|old| q.distance_px < old.distance_px) { edge = Some(q); }
            }
        };
        for (i,w) in run.points.windows(2).enumerate() {
            consider(run.first+i,run.first+i+1,w[0],w[1]);
        }
        if source_run_can_close(&run.points,projected.broken) {
            consider(run.first+run.points.len()-1,run.first,*run.points.last().unwrap(),run.points[0]);
        }
    }
    edge.map(PolygonHandleHit::Edge)
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum CircleHandleHit {
    Center { screen_position: Point },
    Edge(AreaEdgeHit),
}

/// Outline of the current draft, not a screen-space Euclidean circle: use the
/// same 128 geodesic edges and break rules as the displayed source contour.
/// The caller permits grabbing the edge only for a fixed draft (as in Iced).
/// Equal-distance circle edges retain the last candidate, matching Iced hover.
pub fn hit_circle_edge(center_lon: f64, center_lat: f64, radius_m: f64,
    projection: Projection, pointer: Point) -> Option<AreaEdgeHit> {
    if !finite(pointer) || !radius_m.is_finite() || radius_m < 1.0 { return None; }
    project_world(center_lat,center_lon)?;
    let projected = project_source_segment(circle_ring(center_lon,center_lat,radius_m)
        .into_iter().map(|(lon,lat)| (lat,lon)));
    let mut best: Option<AreaEdgeHit> = None;
    for run in &projected.runs {
        for (i,w) in run.points.windows(2).enumerate() {
            if let Some(q) = AreaEdgeHit::new(run.first+i,run.first+i+1,w[0],w[1],projection,pointer) {
                if best.is_none_or(|old| q.distance_px <= old.distance_px) { best = Some(q); }
            }
        }
    }
    best
}

/// Center has priority over the outline, even for a very small circle.
/// A non-fixed draft can expose its center but not its radius handle.
pub fn hit_circle_handles(center_lon: f64, center_lat: f64, radius_m: f64,
    fixed: bool, projection: Projection, pointer: Point) -> Option<CircleHandleHit> {
    if !finite(pointer) || !radius_m.is_finite() || radius_m < 0.0 { return None; }
    let center = projection.world_to_screen(project_world(center_lat,center_lon)?);
    if distance(center,pointer) <= AREA_HANDLE_RADIUS_PX {
        return Some(CircleHandleHit::Center { screen_position:center });
    }
    if !fixed { return None; }
    hit_circle_edge(center_lon,center_lat,radius_m,projection,pointer).map(CircleHandleHit::Edge)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::map::xyz::{Camera,Viewport};

    fn projection(dpi:f64) -> Projection {
        Camera::from_lat_lon(0.0,0.0,13.0).unwrap().projection(Viewport::new(800.0,600.0,dpi).unwrap())
    }
    fn screen(p:Projection, (lon,lat):Point) -> Point {
        p.world_to_screen(project_world(lat,lon).unwrap())
    }

    #[test]
    fn even_odd_containment_supports_concavity_closure_and_legacy_f32() {
        let points = [(0.0_f32,0.0_f32),(10.0,0.0),(10.0,10.0),(6.0,10.0),
            (6.0,4.0),(4.0,4.0),(4.0,10.0),(0.0,10.0)];
        assert!(ring_contains_by(points.len(),|i| points[i],(5.0,2.0)));
        assert!(!ring_contains_by(points.len(),|i| points[i],(5.0,8.0)));
        let mut closed:Vec<_> = points.iter().map(|&(x,y)| (f64::from(x),f64::from(y))).collect();
        closed.push(closed[0]);
        closed.reverse();
        assert!(ring_contains_by(closed.len(),|i| closed[i],(5.0,2.0)));
        assert!(!ring_contains_by(closed.len(),|i| closed[i],(5.0,8.0)));
        assert!(!ring_contains_by(0,|_| (0.0,0.0),(0.0,0.0)));
    }

    #[test]
    fn polygon_closure_requires_three_distinct_finite_vertices() {
        let a=(10.0,47.0);let b=(10.01,47.0);let c=(10.01,47.01);
        assert_eq!(polygon_ring(&[a,b,a,b]),None);
        assert_eq!(polygon_ring(&[a,b,(f64::NAN,0.0)]),None);
        assert_eq!(polygon_ring(&[a,a,b,c,a,a]),Some(vec![a,b,c,a]));
        let points=[a,b,c];let reversed=[c,b,a];
        let area=polygon_area_m2(&points);
        assert!(area>0.0);
        assert!((polygon_area_m2(&reversed)-area).abs()<1e-8);
        assert_eq!(polygon_area_m2(&[a,b]),0.0);
    }

    #[test]
    fn polygon_handles_use_center_vertex_and_edge_priorities_and_logical_pixels() {
        let vertices = [(-0.03,-0.03),(0.03,-0.03),(0.03,0.03),(-0.03,0.03)];
        for dpi in [1.0,1.25,2.0] {
            let p = projection(dpi);
            let center = (400.0,300.0);
            assert!(matches!(hit_polygon_handles(&vertices,p,center,true,false),Some(PolygonHandleHit::Center {..})));
            assert!(hit_polygon_handles(&vertices,p,(409.0,300.0),true,false).is_none());
            assert!(hit_polygon_handles(&vertices,p,center,false,true).is_none());
            let v = screen(p,vertices[0]);
            assert!(matches!(hit_polygon_handles(&vertices,p,(v.0+11.99,v.1),false,true),Some(PolygonHandleHit::Vertex {point:0,..})));
            assert!(hit_polygon_handles(&vertices,p,(v.0-12.01,v.1),false,false).is_none());
            let edge = screen(p,(-0.03,0.0));
            assert!(hit_polygon_handles(&vertices,p,edge,false,false).is_none());
            let Some(PolygonHandleHit::Edge(q)) = hit_polygon_handles(&vertices,p,(edge.0+11.99,edge.1),false,true) else { panic!("closing edge"); };
            assert_eq!((q.start,q.end),(3,0));
            assert!((q.t-0.5).abs()<1e-9);
            assert!(hit_polygon_handles(&vertices,p,(edge.0+12.01,edge.1),false,true).is_none());
        }
        // A tiny polygon may have a vertex within the center radius. Plain
        // press grabs the center; a modifier disables it and picks a vertex.
        let tiny = [(0.0,0.0),(0.0005,0.0),(0.0,0.0005)];
        let p = projection(1.0);
        assert!(matches!(hit_polygon_handles(&tiny,p,(400.0,300.0),true,false),Some(PolygonHandleHit::Center {..})));
        assert!(matches!(hit_polygon_handles(&tiny,p,(400.0,300.0),false,true),Some(PolygonHandleHit::Vertex {point:0,..})));
    }

    #[test]
    fn broken_polygon_handles_preserve_source_indices_and_do_not_close_gaps() {
        let vertices = [(-0.02,0.0),(0.02,0.0),(0.02,0.04),(f64::NAN,0.0),(-0.03,-0.03)];
        let p = projection(1.0);
        let a = project_world(vertices[2].1,vertices[2].0).unwrap();
        let b = project_world(vertices[0].1,vertices[0].0).unwrap();
        let phantom = p.world_to_screen(interpolate_edge(a,b,0.5));
        assert!(hit_polygon_handles(&vertices,p,phantom,true,true).is_none());
        assert!(matches!(hit_polygon_handles(&vertices,p,screen(p,vertices[4]),false,true),Some(PolygonHandleHit::Vertex {point:4,..})));
        assert!(hit_polygon_handles(&vertices,p,(f64::NAN,0.0),true,true).is_none());
    }

    #[test]
    fn circle_handles_use_geodesic_outline_and_center_before_edge() {
        let ring = circle_ring(0.0,0.0,1000.0);
        assert_eq!(ring.len(),CIRCLE_RING_STEPS+1);
        assert_eq!(ring.first(),ring.last());
        for dpi in [1.0,2.0] {
            let p = projection(dpi);
            assert!(matches!(hit_circle_handles(0.0,0.0,1.0,true,p,(412.0,300.0)),Some(CircleHandleHit::Center {..})));
            let edge = screen(p,ring[0]);
            assert!(hit_circle_handles(0.0,0.0,1000.0,false,p,edge).is_none());
            let Some(CircleHandleHit::Edge(q)) = hit_circle_handles(0.0,0.0,1000.0,true,p,edge) else {panic!("circle edge");};
            assert!(q.distance_px < 1e-8);
            assert!(hit_circle_edge(0.0,0.0,1000.0,p,(400.0,300.0)).is_none());
            assert!(hit_circle_edge(0.0,0.0,f64::NAN,p,edge).is_none());
        }
    }

    #[test]
    fn circle_generation_preserves_unwrapped_longitudes_but_xyz_does_not_invent_edges() {
        let ring = circle_ring(179.99,0.0,10000.0);
        assert_eq!(ring.first(),ring.last());
        assert!(ring.iter().any(|&(lon,_)| lon > 180.0));
        let projected = project_source_segment(ring.iter().map(|&(lon,lat)| (lat,lon)));
        assert!(projected.broken);
        assert!(projected.runs.iter().all(|r| !source_run_can_close(&r.points,projected.broken)));
        assert!(hit_circle_edge(179.99,0.0,10000.0,projection(1.0),(400.0,300.0)).is_none());
        assert!(circle_ring(0.0,0.0,0.9).is_empty());
        assert!((circle_area_m2(1250.0)/(std::f64::consts::PI*1250.0_f64.powi(2))-1.0).abs()<0.00001);
    }
}
