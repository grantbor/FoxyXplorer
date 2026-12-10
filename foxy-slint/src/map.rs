//! S2.1: Web Mercator/XYZ map geometry, independent of Slint and disk I/O.
use std::f64::consts::PI;

pub const MAX_LAT: f64 = 85.051_128_779_806_6;
pub const MAX_VISIBLE: usize = 192;
const TILE_SIZE: f64 = 256.0;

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
            || !(0.0..=19.0).contains(&zoom) { return None; }
        let x = (lon + 180.0) / 360.0;
        let y = (1.0 - lat.to_radians().tan().asinh() / PI) / 2.0;
        Some(Self { x, y: y.clamp(0.0, 1.0), zoom })
    }

    pub fn lat_lon(self) -> (f64, f64) {
        ((PI * (1.0 - 2.0 * self.y)).sinh().atan().to_degrees(), self.x * 360.0 - 180.0)
    }

    pub(crate) fn world_position(self) -> (f64, f64) { (self.x, self.y) }

    pub(crate) fn world_size(self) -> f64 { TILE_SIZE * self.zoom.exp2() }

    fn world_at(self, v: Viewport, px: f64, py: f64) -> (f64, f64) {
        let size = self.world_size();
        (self.x + (px - v.w / 2.0) / size, self.y + (py - v.h / 2.0) / size)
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
        self.zoom = zoom.clamp(0.0, 19.0);
        let size = self.world_size();
        self.x = (wx - (to.0 - v.w / 2.0) / size).clamp(0.0, 1.0);
        self.y = (wy - (to.1 - v.h / 2.0) / size).clamp(0.0, 1.0);
    }

    pub fn zoom_at(&mut self, v: Viewport, px: f64, py: f64, delta: f64) {
        if !px.is_finite() || !py.is_finite() || !delta.is_finite() { return; }
        let (px, py) = (px.clamp(0.0, v.w), py.clamp(0.0, v.h));
        let (wx, wy) = self.world_at(v, px, py);
        self.zoom = (self.zoom + (delta / 40.0).clamp(-4.0, 4.0) * 1.2_f64.log2())
            .clamp(0.0, 19.0);
        let size = self.world_size();
        self.x = (wx - (px - v.w / 2.0) / size).clamp(0.0, 1.0);
        self.y = (wy - (py - v.h / 2.0) / size).clamp(0.0, 1.0);
    }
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

pub const REPLAY_STEPS: u32 = 240;
/// Repeatable sub-tile pan and fractional zoom around the initial map centre.
/// No input, random data, or elapsed-time dependence.
pub fn replay_camera(base: Camera, v: Viewport, step: u32) -> Camera {
    let angle = f64::from(step) / f64::from(REPLAY_STEPS) * 2.0 * PI;
    let mut camera = base;
    camera.zoom_at(v, v.w / 2.0, v.h / 2.0, 28.0 * angle.sin());
    camera.pan_by(160.0 * angle.sin(), 100.0 * (angle * 2.0).sin());
    camera
}

/// Keep the original fractional pan/zoom benchmark, and optionally measure
/// a centered zoom excursion that crosses both geometry bands and XYZ levels.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ReplayMotion { Standard, WideZoom }

impl ReplayMotion {
    pub fn label(self) -> &'static str {
        match self { Self::Standard => "standard", Self::WideZoom => "wide-zoom" }
    }

    pub fn camera(self, base: Camera, v: Viewport, step: u32) -> Camera {
        match self {
            Self::Standard => replay_camera(base, v, step),
            Self::WideZoom => {
                // A fixed centre isolates the cost of changing zoom from pan.
                // Approach and leave the turning point smoothly. Near the
                // upper zoom limit, make the same excursion towards zoom-out.
                if step == 0 || step >= REPLAY_STEPS { return base; }
                let t = f64::from(step) / f64::from(REPLAY_STEPS);
                let direction = if base.zoom <= 19.0 - 1.25 { 1.0 } else { -1.0 };
                let mut camera = base;
                camera.zoom = (base.zoom + direction * 1.25 * (PI*t).sin().powi(2)).clamp(0.0,19.0);
                camera
            }
        }
    }
}

/// The exact union of tiles required by the base view and every replay step.
/// Uses the very same visibility algorithm as the measured updates.
pub fn replay_coverage(base: Camera, v: Viewport, min_z: u8, max_z: u8, motion: ReplayMotion) -> Vec<TileId> {
    let mut ids = std::collections::BTreeSet::new();
    for step in 0..=REPLAY_STEPS {
        let c = if step == 0 { base } else { motion.camera(base, v, step) };
        ids.extend(visible(c, v, min_z, max_z).1.into_iter().map(|p| p.id));
    }
    ids.into_iter().collect()
}

/// Pick one actual view of the replay which shows the most missing tiles.
/// Called only after a user's click, not as an automatic online sweep.
pub fn gap_view(base: Camera, v: Viewport, min_z: u8, max_z: u8, motion: ReplayMotion,
    missing: impl Fn(TileId) -> bool) -> Option<Camera> {
    let mut best = None;
    let mut best_count = 0;
    for step in 0..=REPLAY_STEPS {
        let c = if step == 0 { base } else { motion.camera(base, v, step) };
        let count = visible(c, v, min_z, max_z).1.iter().filter(|p| missing(p.id)).count();
        if count > best_count { best = Some(c); best_count = count; }
    }
    best
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn replay_coverage_covers_every_measured_view() {
        let base = Camera::from_lat_lon(55.518843, 59.587983, 13.0).unwrap();
        let v = Viewport::new(3000.0, 1571.2, 1.25).unwrap();
        let ids = replay_coverage(base, v, 0, 19, ReplayMotion::Standard);
        assert!(!ids.is_empty() && ids.len() <= 256);
        assert!(ids.windows(2).all(|pair| pair[0] < pair[1]));
        for step in 1..=REPLAY_STEPS {
            for p in visible(replay_camera(base, v, step), v, 0, 19).1 {
                assert!(ids.binary_search(&p.id).is_ok());
            }
        }
        let gap = ids[0];
        let view = gap_view(base, v, 0, 19, ReplayMotion::Standard, |id| id == gap).unwrap();
        assert!(visible(view, v, 0, 19).1.iter().any(|p| p.id == gap));
        assert!(gap_view(base, v, 0, 19, ReplayMotion::Standard, |_| false).is_none());
    }

    #[test]
    fn wide_zoom_replay_covers_levels_and_returns_to_base() {
        let base = Camera::from_lat_lon(55.518843, 59.587983, 13.0).unwrap();
        let v = Viewport::new(1824.8, 1080.8, 1.25).unwrap();
        let motion = ReplayMotion::WideZoom;
        let ids = replay_coverage(base, v, 0, 19, motion);
        assert!(ids.len() <= 256);
        assert!(ids.iter().any(|id| id.z == 13));
        assert!(ids.iter().any(|id| id.z == 14));
        assert_eq!(motion.camera(base,v,0),base);
        assert_eq!(motion.camera(base,v,REPLAY_STEPS),base);
        assert!((motion.camera(base,v,REPLAY_STEPS/2).zoom - 14.25).abs() < 1e-12);
        for step in 0..=REPLAY_STEPS {
            let c = motion.camera(base,v,step);
            assert_eq!(c.world_position(),base.world_position());
            assert!((13.0..=14.25).contains(&c.zoom));
            for p in visible(c,v,0,19).1 {
                assert!(ids.binary_search(&p.id).is_ok());
            }
        }
        let gap = *ids.iter().find(|id| id.z == 14).unwrap();
        let view = gap_view(base,v,0,19,motion,|id| id == gap).unwrap();
        assert!(visible(view,v,0,19).1.iter().any(|p| p.id == gap));
        assert!(gap_view(base,v,0,19,motion,|_| false).is_none());
        let high = Camera::from_lat_lon(55.518843,59.587983,19.0).unwrap();
        assert!((motion.camera(high,v,REPLAY_STEPS/2).zoom - 17.75).abs() < 1e-12);
        assert_eq!(motion.camera(high,v,REPLAY_STEPS),high);
    }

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
        assert_eq!(c.zoom, 19.0);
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
    fn replay_is_deterministic_and_returns_to_start() {
        let v = Viewport::new(984.0, 579.0, 1.25).unwrap();
        let base = Camera::from_lat_lon(54.888521, 83.065862, 13.0).unwrap();
        assert_eq!(replay_camera(base, v, 35), replay_camera(base, v, 35));
        let end = replay_camera(base, v, REPLAY_STEPS);
        assert!((base.x - end.x).abs() < 1e-12 && (base.y - end.y).abs() < 1e-12);
        assert!((base.zoom - end.zoom).abs() < 1e-12);
    }
}
