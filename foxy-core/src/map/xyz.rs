//! Bounded XYZ camera and tile placement, independent of GUI and disk I/O.
use std::f64::consts::PI;

pub const MAX_LAT: f64 = 85.051_128_779_806_6;
pub const MAX_VISIBLE: usize = 192;
/// Continuous camera zoom, independent of the available XYZ tile levels.
/// Equivalent to the legacy Iced minimum projected scale of 0.05 m/px:
/// log2(WORLD_METRES / TILE_SIZE) - log2(0.05).
pub const MAX_CAMERA_ZOOM: f64 = 21.578_127_880_157_36;
/// Keep the original synthetic benchmark trajectory and input limits.
pub const PROTOTYPE_MAX_ZOOM: f64 = 19.0;
use super::{MercatorView, XyzView, TILE_SIZE};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct TileId { pub z: u8, pub x: u32, pub y: u32 }

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Viewport { pub w: f64, pub h: f64, pub dpi: f64 }

impl Viewport {
    pub fn new(w: f64, h: f64, dpi: f64) -> Option<Self> {
        ((1.0..=32768.0).contains(&w) && (1.0..=32768.0).contains(&h)
            && (0.1..=16.0).contains(&dpi)).then_some(Self { w, h, dpi })
    }
}

/// Coordinates are fractions of the Web Mercator world, north at y=0.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Camera { x: f64, y: f64, pub zoom: f64 }

impl Camera {
    pub fn from_lat_lon(lat: f64, lon: f64, zoom: f64) -> Option<Self> {
        if !(-MAX_LAT..=MAX_LAT).contains(&lat) || !(-180.0..=180.0).contains(&lon)
            || !(0.0..=MAX_CAMERA_ZOOM).contains(&zoom) { return None; }
        let x = (lon + 180.0) / 360.0;
        let y = (1.0 - lat.to_radians().tan().asinh() / PI) / 2.0;
        Some(Self { x, y: y.clamp(0.0, 1.0), zoom })
    }

    /// Import a continuous XYZ view without silently clipping coordinates or zoom.
    /// A legacy Iced session may legitimately be outside this prototype's bounds.
    pub fn from_xyz(view: XyzView) -> Option<Self> {
        if !(0.0..=1.0).contains(&view.x) || !(0.0..=1.0).contains(&view.y)
            || !(0.0..=MAX_CAMERA_ZOOM).contains(&view.zoom) { return None; }
        Some(Self { x: view.x, y: view.y, zoom: view.zoom })
    }

    /// For explicit fit/navigation commands, clamp zoom but do not silently
    /// change the requested center. Session restoration uses the strict API.
    pub fn from_xyz_clamped_zoom(mut view: XyzView) -> Option<Self> {
        if !view.zoom.is_finite() { return None; }
        view.zoom = view.zoom.clamp(0.0, MAX_CAMERA_ZOOM);
        Self::from_xyz(view)
    }

    pub fn to_xyz(self) -> XyzView {
        XyzView { x: self.x, y: self.y, zoom: self.zoom }
    }

    /// Only import a Mercator view representable by the bounded XYZ camera.
    pub fn from_mercator(view: MercatorView) -> Option<Self> {
        Self::from_xyz(view.to_xyz()?)
    }

    pub fn to_mercator(self) -> Option<MercatorView> {
        self.to_xyz().to_mercator()
    }

    pub fn lat_lon(self) -> (f64, f64) {
        ((PI * (1.0 - 2.0 * self.y)).sinh().atan().to_degrees(), self.x * 360.0 - 180.0)
    }

    pub fn world_position(self) -> (f64, f64) { (self.x, self.y) }

    pub fn world_size(self) -> f64 { TILE_SIZE * self.zoom.exp2() }

    /// Precompute a logical-pixel projection once per frame, not per vertex.
    pub fn projection(self, v: Viewport) -> Projection {
        Projection { center: (self.x, self.y), half: (v.w / 2.0, v.h / 2.0),
            size: self.world_size() }
    }

    fn world_at(self, v: Viewport, px: f64, py: f64) -> (f64, f64) {
        self.projection(v).screen_to_world((px, py))
    }

    pub fn pan_by(&mut self, dx: f64, dy: f64) {
        if !dx.is_finite() || !dy.is_finite() { return; }
        let size = self.world_size();
        // S2.1, like the existing desktop map: show one copy of the world.
        self.x = (self.x - dx / size).clamp(0.0, 1.0);
        self.y = (self.y - dy / size).clamp(0.0, 1.0);
    }

    /// Move the world point under `from` to `to` while setting an absolute zoom.
    /// Both positions are viewport-local logical pixels, not physical pixels.
    /// This also handles a moving two-finger centroid and pure two-finger pan.
    pub fn zoom_to_between(&mut self, v: Viewport, from: (f64, f64), to: (f64, f64), zoom: f64) {
        if ![from.0, from.1, to.0, to.1, zoom].iter().all(|n| n.is_finite()) { return; }
        let (wx, wy) = self.world_at(v, from.0, from.1);
        self.zoom = zoom.clamp(0.0, MAX_CAMERA_ZOOM);
        let size = self.world_size();
        self.x = (wx - (to.0 - v.w / 2.0) / size).clamp(0.0, 1.0);
        self.y = (wy - (to.1 - v.h / 2.0) / size).clamp(0.0, 1.0);
    }

    pub fn zoom_at(&mut self, v: Viewport, px: f64, py: f64, delta: f64) {
        self.zoom_at_with_max(v, px, py, delta, MAX_CAMERA_ZOOM);
    }

    /// A client may impose a narrower zoom range (e.g. the old benchmark).
    pub fn zoom_at_with_max(&mut self, v: Viewport, px: f64, py: f64, delta: f64, max_zoom: f64) {
        if !px.is_finite() || !py.is_finite() || !delta.is_finite() || !max_zoom.is_finite() { return; }
        let (px, py) = (px.clamp(0.0, v.w), py.clamp(0.0, v.h));
        let (wx, wy) = self.world_at(v, px, py);
        self.zoom = (self.zoom + (delta / 40.0).clamp(-4.0, 4.0) * 1.2_f64.log2())
            .clamp(0.0, max_zoom.clamp(0.0, MAX_CAMERA_ZOOM));
        let size = self.world_size();
        self.x = (wx - (px - v.w / 2.0) / size).clamp(0.0, 1.0);
        self.y = (wy - (py - v.h / 2.0) / size).clamp(0.0, 1.0);
    }
}

/// Display transform from normalized XYZ world to viewport-local logical
/// pixels. DPI and raster downscaling are deliberately not part of this type.
#[derive(Debug, Clone, Copy)]
pub struct Projection {
    center: (f64, f64),
    half: (f64, f64),
    size: f64,
}

impl Projection {
    #[inline]
    pub fn world_to_screen(self, (x, y): (f64, f64)) -> (f64, f64) {
        ((x - self.center.0) * self.size + self.half.0,
         (y - self.center.1) * self.size + self.half.1)
    }

    #[inline]
    pub fn screen_to_world(self, (x, y): (f64, f64)) -> (f64, f64) {
        (self.center.0 + (x - self.half.0) / self.size,
         self.center.1 + (y - self.half.1) / self.size)
    }
}

/// Project a geographic source point using the same domain as the XYZ camera.
#[inline]
pub fn project_world(lat: f64, lon: f64) -> Option<(f64, f64)> {
    Camera::from_lat_lon(lat, lon, 0.0).map(Camera::world_position)
}

/// A contiguous run of original points. `first` is the index in the source
/// segment, not a renumbered display vertex. No LOD or clipping is applied.
pub struct SourceRun {
    pub first: usize,
    pub points: Vec<(f64, f64)>,
}

pub struct ProjectedSourceSegment {
    pub runs: Vec<SourceRun>,
    pub broken: bool,
    pub skipped: usize,
}

/// The renderer closes only an unbroken run of at least three points,
/// and never draws a closing chord across the antimeridian. Keep this
/// predicate shared by scene assembly and source contour hit-testing.
pub fn source_run_can_close(points: &[(f64, f64)], broken: bool) -> bool {
    !broken && points.len() >= 3 && (points[0].0 - points[points.len()-1].0).abs() <= 0.5
}

/// Shared source projection for drawing and hit-testing. Break at invalid
/// coordinates and at the antimeridian; never invent an intervening edge.
pub fn project_source_segment(segment: impl IntoIterator<Item = (f64, f64)>) -> ProjectedSourceSegment {
    let mut run: Vec<(f64, f64)> = Vec::new();
    let mut first = 0;
    let mut runs = Vec::new();
    let mut broken = false;
    let mut skipped = 0;
    for (i, (lat, lon)) in segment.into_iter().enumerate() {
        match project_world(lat, lon) {
            Some(q) => {
                if run.last().is_some_and(|last| (last.0 - q.0).abs() > 0.5) {
                    runs.push(SourceRun { first, points: std::mem::take(&mut run) });
                    broken = true;
                }
                if run.is_empty() { first = i; }
                run.push(q);
            }
            None => {
                skipped += 1;
                broken = true;
                if !run.is_empty() {
                    runs.push(SourceRun { first, points: std::mem::take(&mut run) });
                }
            }
        }
    }
    if !run.is_empty() { runs.push(SourceRun { first, points: run }); }
    ProjectedSourceSegment { runs, broken, skipped }
}

#[derive(Debug, Clone, Copy)]
pub struct Placement { pub id: TileId, pub x: f32, pub y: f32, pub w: f32, pub h: f32 }

fn range(camera: Camera, v: Viewport, z: u8) -> (u32, u32, u32, u32) {
    let n = f64::from(1u32 << z);
    let (left, top) = camera.world_at(v, 0.0, 0.0);
    let (right, bottom) = camera.world_at(v, v.w, v.h);
    let first = |a: f64| (a * n).floor().clamp(0.0, n - 1.0) as u32;
    // Half-open screen rectangle. A tile touching only the right/bottom edge
    // is not visible. The same integer boundaries are used for placement.
    let last = |a: f64| ((a * n).ceil() - 1.0).clamp(0.0, n - 1.0) as u32;
    (first(left), last(right), first(top), last(bottom))
}

pub fn visible(camera: Camera, v: Viewport, min_z: u8, max_z: u8) -> (u8, Vec<Placement>) {
    let mut z = (camera.zoom.round() as u8).clamp(min_z, max_z);
    let (mut x0, mut x1, mut y0, mut y1) = range(camera, v, z);
    let count = |a: u32, b: u32, c: u32, d: u32| {
        u64::from(b.saturating_sub(a) + 1) * u64::from(d.saturating_sub(c) + 1)
    };
    while count(x0, x1, y0, y1) > MAX_VISIBLE as u64 && z > min_z {
        z -= 1;
        (x0, x1, y0, y1) = range(camera, v, z);
    }
    let n = f64::from(1u32 << z);
    let size = camera.world_size();
    // Round shared tile edges in physical pixels, then return logical pixels.
    // Adjacent images get identical edges, including at a fractional DPI.
    let edge_x = |x: u32| {
        ((((f64::from(x) / n - camera.x) * size + v.w / 2.0) * v.dpi).round() / v.dpi) as f32
    };
    let edge_y = |y: u32| {
        ((((f64::from(y) / n - camera.y) * size + v.h / 2.0) * v.dpi).round() / v.dpi) as f32
    };
    let mut out = Vec::new();
    for y in y0..=y1 {
        for x in x0..=x1 {
            if out.len() == MAX_VISIBLE { return (z, out); }
            let (left, top) = (edge_x(x), edge_y(y));
            let (w, h) = (edge_x(x + 1) - left, edge_y(y + 1) - top);
            if w > 0.0 && h > 0.0 {
                out.push(Placement { id: TileId { z, x, y }, x: left, y: top, w, h });
            }
        }
    }
    (z, out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mercator_round_trip() {
        for (lat, lon) in [(0.0, 0.0), (54.888521, 83.065862), (MAX_LAT, 180.0), (-MAX_LAT, -180.0)] {
            let c = Camera::from_lat_lon(lat, lon, 12.0).unwrap();
            let (a, b) = c.lat_lon();
            assert!((a - lat).abs() < 1e-8 && (b - lon).abs() < 1e-8);
        }
        assert!(Camera::from_lat_lon(90.0, 0.0, 12.0).is_none());
        assert!(Camera::from_lat_lon(0.0, f64::NAN, 12.0).is_none());
    }

    #[test]
    fn exact_tile_alignment() {
        let c = Camera::from_lat_lon(0.0, 0.0, 2.0).unwrap();
        let v = Viewport::new(512.0, 512.0, 1.25).unwrap();
        let (z, tiles) = visible(c, v, 0, 19);
        assert_eq!(z, 2);
        assert_eq!(tiles.len(), 4);
        assert_eq!(tiles[0].id, TileId { z: 2, x: 1, y: 1 });
        assert_eq!((tiles[0].x, tiles[0].y, tiles[0].w, tiles[0].h), (0.0, 0.0, 256.0, 256.0));
        assert_eq!((tiles[3].x, tiles[3].y), (256.0, 256.0));
    }

    #[test]
    fn cursor_anchor_and_dpi() {
        let v = Viewport::new(984.0, 579.0, 1.25).unwrap();
        let mut c = Camera::from_lat_lon(54.888521, 83.065862, 13.0).unwrap();
        let a = c.world_at(v, 600.0, 150.0);
        for d in [40.0, -40.0, 120.0, -120.0] {
            c.zoom_at(v, 600.0, 150.0, d);
            let b = c.world_at(v, 600.0, 150.0);
            assert!((a.0 - b.0).abs() < 1e-12 && (a.1 - b.1).abs() < 1e-12);
        }
        let (_, tiles) = visible(c, v, 0, 19);
        for pair in tiles.windows(2) {
            if pair[0].id.y == pair[1].id.y {
                assert!((pair[0].x + pair[0].w - pair[1].x).abs() < 0.001);
            }
        }
    }

    #[test]
    fn moving_zoom_anchor_and_limits() {
        let v = Viewport::new(351.4, 570.0, 3.5).unwrap();
        let mut c = Camera::from_lat_lon(55.518843, 59.587983, 13.0).unwrap();
        let from = (110.0, 220.0);
        let to = (164.0, 287.0);
        let anchor = c.world_at(v, from.0, from.1);
        c.zoom_to_between(v, from, to, 14.0);
        assert_eq!(c.zoom, 14.0);
        let now = c.world_at(v, to.0, to.1);
        assert!((now.0 - anchor.0).abs() < 1e-12 && (now.1 - anchor.1).abs() < 1e-12);
        // Translation still works at a fixed zoom, including a zoom limit.
        c.zoom_to_between(v, to, from, 14.0);
        let now = c.world_at(v, from.0, from.1);
        assert!((now.0 - anchor.0).abs() < 1e-12 && (now.1 - anchor.1).abs() < 1e-12);
        let before = c;
        c.zoom_to_between(v, from, to, f64::NAN);
        assert_eq!(c, before);
        c.zoom_to_between(v, from, to, 100.0);
        assert_eq!(c.zoom, MAX_CAMERA_ZOOM);
    }

    #[test]
    fn close_camera_restores_iced_scale_and_keeps_source_tile_ceiling() {
        let v = Viewport::new(984.0, 579.0, 1.25).unwrap();
        let (cx, cy) = super::super::merc_of(83.0, 55.0);
        for scale in [0.05, 0.1, 0.2, 1.0, 10000.0] {
            let c = Camera::from_mercator(MercatorView { cx, cy, scale }).unwrap();
            let restored = c.to_mercator().unwrap();
            assert!((restored.scale - scale).abs() <= scale * 1e-12);
            assert!((restored.cx - cx).abs() < 1e-7 && (restored.cy - cy).abs() < 1e-7);
            let (z, tiles) = visible(c, v, 0, 19);
            assert!(z <= 19 && !tiles.is_empty());
            if scale <= 0.2 { assert_eq!(z, 19); }
            assert!(tiles.iter().all(|t| t.id.z == z && t.w > 0.0 && t.h > 0.0));
        }
        let mut c = Camera::from_lat_lon(55.0, 83.0, 19.0).unwrap();
        let point = (710.0, 330.0);
        let anchor = c.projection(v).screen_to_world(point);
        for _ in 0..10 { c.zoom_at(v, point.0, point.1, 120.0); }
        assert_eq!(c.zoom, MAX_CAMERA_ZOOM);
        let pixel = c.projection(v).world_to_screen(anchor);
        assert!((pixel.0-point.0).abs() < 1e-5 && (pixel.1-point.1).abs() < 1e-5);
        let mut legacy = Camera::from_lat_lon(55.0, 83.0, 19.0).unwrap();
        legacy.zoom_at_with_max(v, point.0, point.1, 120.0, PROTOTYPE_MAX_ZOOM);
        assert_eq!(legacy.zoom, PROTOTYPE_MAX_ZOOM);
    }

    #[test]
    fn projection_is_inverse_and_independent_of_dpi() {
        for zoom in [0.0, 13.25, 19.0, MAX_CAMERA_ZOOM] {
            let c = Camera::from_lat_lon(55.0, 83.0, zoom).unwrap();
            let a = c.projection(Viewport::new(803.0, 601.0, 1.0).unwrap());
            let b = c.projection(Viewport::new(803.0, 601.0, 2.5).unwrap());
            for point in [(0.0,0.0), (401.5,300.5), (803.0,601.0)] {
                let world = a.screen_to_world(point);
                assert_eq!(world, b.screen_to_world(point));
                let pixel = b.world_to_screen(world);
                assert!((pixel.0-point.0).abs() < 1e-6 && (pixel.1-point.1).abs() < 1e-6);
            }
        }
    }

    #[test]
    fn bounded_visibility() {
        let v = Viewport::new(32768.0, 32768.0, 16.0).unwrap();
        for zoom in [0.0, 10.0, 19.0] {
            let c = Camera::from_lat_lon(MAX_LAT, 180.0, zoom).unwrap();
            let (_, tiles) = visible(c, v, 0, 19);
            assert!(!tiles.is_empty() && tiles.len() <= MAX_VISIBLE);
            for t in tiles {
                assert!(t.id.x < 1 << t.id.z && t.id.y < 1 << t.id.z);
            }
        }
    }

    #[test]
    fn legacy_session_camera_bridge_preserves_screen_location() {
        let c = Camera::from_lat_lon(55.518843, 59.587983, 13.25).unwrap();
        let view = c.to_mercator().unwrap();
        let restored = Camera::from_mercator(view).unwrap();
        let v = Viewport::new(351.4, 465.7, 3.5).unwrap();
        for (px, py) in [(0.0, 0.0), (v.w / 2.0, v.h / 2.0), (v.w, v.h)] {
            let (x, y) = c.world_at(v, px, py);
            let (rx, ry) = restored.world_at(v, px, py);
            assert!((x - rx).abs() < 1e-12 && (y - ry).abs() < 1e-12);
            let (mx, my) = view.screen_to_mercator((v.w, v.h), (px, py));
            assert!((x - (mx / super::super::WORLD_METRES + 0.5)).abs() < 1e-12);
            assert!((y - (0.5 - my / super::super::WORLD_METRES)).abs() < 1e-12);
        }
        let (z, tiles) = visible(c, v, 13, 14);
        let (rz, restored_tiles) = visible(restored, v, 13, 14);
        assert_eq!(z, rz);
        assert_eq!(tiles.len(), restored_tiles.len());
        for (a, b) in tiles.iter().zip(restored_tiles.iter()) {
            assert_eq!(a.id, b.id);
            assert_eq!((a.x, a.y, a.w, a.h), (b.x, b.y, b.w, b.h));
        }
    }

    #[test]
    fn bounded_camera_rejects_unrepresentable_legacy_views() {
        for xyz in [
            XyzView { x: -0.01, y: 0.5, zoom: 13.0 },
            XyzView { x: 0.5, y: 1.01, zoom: 13.0 },
            XyzView { x: 0.5, y: 0.5, zoom: MAX_CAMERA_ZOOM + 0.01 },
            XyzView { x: 0.5, y: 0.5, zoom: -0.01 },
            XyzView { x: f64::NAN, y: 0.5, zoom: 13.0 },
        ] {
            assert!(Camera::from_xyz(xyz).is_none());
            if let Some(view) = xyz.to_mercator() {
                assert!(Camera::from_mercator(view).is_none());
            }
        }
        assert!(Camera::from_mercator(MercatorView { cx: 0.0, cy: 0.0, scale: 0.0 }).is_none());
        for xyz in [XyzView { x: 0.0, y: 1.0, zoom: 0.0 }, XyzView { x: 1.0, y: 0.0, zoom: MAX_CAMERA_ZOOM }] {
            assert_eq!(Camera::from_xyz(xyz).unwrap().to_xyz(), xyz);
        }
    }
}
