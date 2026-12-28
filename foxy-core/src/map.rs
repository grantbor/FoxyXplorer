//! GUI-independent map mathematics and compatibility with the prototype camera.
//!
//! Production Iced coordinates: Web Mercator metres, north-positive y,
//! projected metres per logical pixel. XYZ coordinates: normalized world,
//! south-positive y, fractional zoom with a 256-logical-pixel world at zoom 0.
//! No DPI correction belongs in this conversion. Keep the legacy tile-level
//! selection and scroll policies separate from the continuous XYZ scale.

pub mod xyz;
pub mod utm;
pub mod hit;
pub mod spatial;
pub mod scale;

pub const R: f64 = 6_378_137.0;

pub fn merc_of(lon: f64, lat: f64) -> (f64, f64) {
    (
        R * lon.to_radians(),
        R * (std::f64::consts::FRAC_PI_4 + lat.to_radians() / 2.0).tan().ln(),
    )
}

pub fn lonlat_of(x: f64, y: f64) -> (f64, f64) {
    (
        (x / R).to_degrees(),
        (2.0 * (y / R).exp().atan() - std::f64::consts::FRAC_PI_2).to_degrees(),
    )
}

pub fn true_bearing(lat1: f64, lon1: f64, lat2: f64, lon2: f64) -> f64 {
    let lat1 = lat1.to_radians();
    let lat2 = lat2.to_radians();
    let dlon = (lon2 - lon1).to_radians();
    let y = dlon.sin() * lat2.cos();
    let x = lat1.cos() * lat2.sin() - lat1.sin() * lat2.cos() * dlon.cos();
    y.atan2(x).to_degrees()
}

/// Normalize any azimuth to [0, 360). true_bearing returns atan2 in
/// (-180, 180]; every displayed or compared azimuth must pass through here.
pub fn normalize_bearing(degrees: f64) -> f64 {
    degrees.rem_euclid(360.0)
}

/// Magnetic azimuth from a true azimuth; declination is east-positive.
pub fn magnetic_from_true(true_degrees: f64, declination_deg: f64) -> f64 {
    (true_degrees - declination_deg).rem_euclid(360.0)
}

/// True azimuth from a magnetic azimuth; declination is east-positive.
pub fn true_from_magnetic(magnetic_degrees: f64, declination_deg: f64) -> f64 {
    (magnetic_degrees + declination_deg).rem_euclid(360.0)
}

pub fn dist_to_segment(p: (f32, f32), a: (f32, f32), b: (f32, f32)) -> f32 {
    let dx = b.0 - a.0;
    let dy = b.1 - a.1;
    let l2 = dx * dx + dy * dy;
    if l2 == 0.0 { return (p.0 - a.0).hypot(p.1 - a.1); }
    let t = ((p.0 - a.0) * dx + (p.1 - a.1) * dy) / l2;
    let t = t.clamp(0.0, 1.0);
    let proj_x = a.0 + t * dx;
    let proj_y = a.1 + t * dy;
    (p.0 - proj_x).hypot(p.1 - proj_y)
}

pub const TILE_SIZE: f64 = 256.0;
pub const WORLD_METRES: f64 = 2.0 * std::f64::consts::PI * R;

/// Legacy Iced tile-level selection. Keep the existing latitude correction
/// and rounding policy for compatibility; this is NOT the continuous camera
/// zoom used by `MercatorView::to_xyz`.
pub fn zoom_for_scale(scale_m_per_px: f64, lat_deg: f64) -> u8 {
    let coslat = lat_deg.to_radians().cos().abs().max(1e-6);
    let ideal = (156543.03392 * coslat / scale_m_per_px).log2();
    (ideal.round() as i32).clamp(0, 19) as u8
}

/// Мировые пиксели Web Mercator по (lon, lat, z).
pub fn world_px(lon: f64, lat: f64, z: u8) -> (f64, f64) {
    let n = TILE_SIZE * 2f64.powi(z as i32);
    let x = (lon + 180.0) / 360.0 * n;
    let lat_r = lat.to_radians();
    let y = (1.0 - (lat_r.tan() + 1.0 / lat_r.cos()).ln() / std::f64::consts::PI) / 2.0 * n;
    (x, y)
}

/// Обратное: мировые пиксели → (lon, lat).
pub fn px_world(x: f64, y: f64, z: u8) -> (f64, f64) {
    let n = TILE_SIZE * 2f64.powi(z as i32);
    let lon = x / n * 360.0 - 180.0;
    let lat_r = (std::f64::consts::PI * (1.0 - 2.0 * y / n)).sinh().atan();
    (lon, lat_r.to_degrees())
}

/// Runtime view only: do not replace the serialized SessionView with this type.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct MercatorView {
    pub cx: f64,
    pub cy: f64,
    pub scale: f64,
}

/// Continuous XYZ camera coordinates. Unlike the experimental UI camera,
/// this conversion type does not clamp world bounds or the zoom.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct XyzView {
    pub x: f64,
    pub y: f64,
    pub zoom: f64,
}

/// Fit projected points into the viewport with the original Iced policy:
/// 100 logical pixels of padding on the shorter viewport side, and a
/// continuous Mercator scale of 0.1..=10000 metres per logical pixel.
/// The caller's camera adapter may have a narrower supported zoom range.
pub fn fit_mercator_points(
    points: impl IntoIterator<Item = (f64, f64)>, viewport: (f64, f64),
) -> Option<MercatorView> {
    let (vw, vh) = viewport;
    if !vw.is_finite() || !vh.is_finite() { return None; }
    let mut points = points.into_iter().filter(|(x, y)| x.is_finite() && y.is_finite());
    let (x, y) = points.next()?;
    let (mut min_x, mut max_x, mut min_y, mut max_y) = (x, x, y, y);
    for (x, y) in points {
        min_x = min_x.min(x); max_x = max_x.max(x);
        min_y = min_y.min(y); max_y = max_y.max(y);
    }
    let (pad_x, pad_y) = if vw < vh { (100.0, 0.0) } else { (0.0, 100.0) };
    let sx = (max_x - min_x).max(0.001) / (vw - pad_x).max(1.0);
    let sy = (max_y - min_y).max(0.001) / (vh - pad_y).max(1.0);
    Some(MercatorView { cx: (min_x + max_x) / 2.0, cy: (min_y + max_y) / 2.0,
        scale: sx.max(sy).clamp(0.1, 10000.0) })
}

/// TrackList Center fits projected points with a 100 logical px margin on
/// every edge (unlike the whole-track fit policy). Preserve the Iced scale
/// limits, including coincident points and the very-small-viewport fallback.
pub fn fit_tracklist_mercator_points(
    points: impl IntoIterator<Item = (f64, f64)>, viewport: (f64, f64),
) -> Option<MercatorView> {
    let (width, height) = viewport;
    if width <= 0.0 || height <= 0.0 || !width.is_finite() || !height.is_finite() {
        return None;
    }
    let mut points = points.into_iter().filter(|(x, y)| x.is_finite() && y.is_finite());
    let (x, y) = points.next()?;
    let (mut min_x, mut max_x, mut min_y, mut max_y) = (x, x, y, y);
    for (x, y) in points {
        min_x = min_x.min(x); max_x = max_x.max(x);
        min_y = min_y.min(y); max_y = max_y.max(y);
    }
    let w = (max_x - min_x).max(0.001);
    let h = (max_y - min_y).max(0.001);
    let usable_width = (width - 200.0).max(1.0);
    let usable_height = (height - 200.0).max(1.0);
    let scale = (w / usable_width).max(h / usable_height).clamp(0.1, 10000.0);
    Some(MercatorView { cx: (min_x + max_x) / 2.0, cy: (min_y + max_y) / 2.0, scale })
}

impl MercatorView {
    /// Viewport and point are in viewport-local logical pixels.
    pub fn screen_to_mercator(self, viewport: (f64, f64), point: (f64, f64)) -> (f64, f64) {
        (self.cx + (point.0 - viewport.0 / 2.0) * self.scale,
         self.cy - (point.1 - viewport.1 / 2.0) * self.scale)
    }

    pub fn screen_to_lonlat(self, viewport: (f64, f64), point: (f64, f64)) -> (f64, f64) {
        let (x, y) = self.screen_to_mercator(viewport, point);
        lonlat_of(x, y)
    }

    pub fn mercator_to_screen(self, viewport: (f64, f64), point: (f64, f64)) -> (f64, f64) {
        (viewport.0 / 2.0 + (point.0 - self.cx) / self.scale,
         viewport.1 / 2.0 - (point.1 - self.cy) / self.scale)
    }

    /// Drag by logical pixels; preserve the Iced unbounded pan policy.
    pub fn pan_by(&mut self, dx: f64, dy: f64) {
        self.cx -= dx * self.scale;
        self.cy += dy * self.scale;
    }

    /// Legacy Iced scroll-wheel behaviour, including its original limits.
    /// Input conversion (lines vs pixel events) belongs to the UI adapter.
    pub fn scroll_at(&mut self, viewport: (f64, f64), point: (f64, f64), steps: f64) {
        let (ox, oy) = (point.0 - viewport.0 / 2.0, point.1 - viewport.1 / 2.0);
        let (mx, my) = (self.cx + ox * self.scale, self.cy - oy * self.scale);
        self.scale = (self.scale * 0.8f64.powf(steps)).clamp(0.05, 2000.0);
        self.cx = mx - ox * self.scale;
        self.cy = my + oy * self.scale;
    }

    /// Convert projected metres to continuous XYZ without changing scale or
    /// location, even when outside the current experimental camera's bounds.
    pub fn to_xyz(self) -> Option<XyzView> {
        if !self.cx.is_finite() || !self.cy.is_finite() || !self.scale.is_finite() || self.scale <= 0.0 {
            return None;
        }
        let view = XyzView {
            x: self.cx / WORLD_METRES + 0.5,
            y: 0.5 - self.cy / WORLD_METRES,
            zoom: (WORLD_METRES / TILE_SIZE).log2() - self.scale.log2(),
        };
        (view.x.is_finite() && view.y.is_finite() && view.zoom.is_finite()).then_some(view)
    }
}

impl XyzView {
    /// Inverse of `MercatorView::to_xyz`; no wrapping or rounding of zoom.
    pub fn to_mercator(self) -> Option<MercatorView> {
        if !self.x.is_finite() || !self.y.is_finite() || !self.zoom.is_finite() { return None; }
        let view = MercatorView {
            cx: (self.x - 0.5) * WORLD_METRES,
            cy: (0.5 - self.y) * WORLD_METRES,
            scale: ((WORLD_METRES / TILE_SIZE).log2() - self.zoom).exp2(),
        };
        (view.cx.is_finite() && view.cy.is_finite() && view.scale.is_finite() && view.scale > 0.0)
            .then_some(view)
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn fit_points_preserves_padding_scale_and_center() {
        let points = [(100.0, 200.0), (500.0, 700.0)];
        let v = super::fit_mercator_points(points, (800.0, 600.0)).unwrap();
        assert_eq!((v.cx, v.cy, v.scale), (300.0, 450.0, 1.0));
        let v = super::fit_mercator_points(points, (300.0, 800.0)).unwrap();
        assert_eq!(v.scale, 2.0);
        assert_eq!(super::fit_mercator_points([(1.0, 2.0)], (800.0, 600.0)).unwrap().scale, 0.1);
        assert!(super::fit_mercator_points([], (800.0, 600.0)).is_none());
        assert!(super::fit_mercator_points([(f64::NAN, 1.0)], (800.0, 600.0)).is_none());
    }

    use super::*;

    fn close(a: f64, b: f64, tolerance: f64) {
        assert!((a - b).abs() <= tolerance, "{a} != {b} (tolerance {tolerance})");
    }

    #[test]
    fn mercator_lonlat_roundtrip() {
        for (lon, lat) in [(0.0, 0.0), (59.587983, 55.518843), (-123.4, -42.1), (180.0, 85.0511287798066)] {
            let (x, y) = merc_of(lon, lat);
            let (lo, la) = lonlat_of(x, y);
            close(lo, lon, 1e-10);
            close(la, lat, 1e-10);
        }
        let (x, y) = merc_of(180.0, 85.0511287798066);
        close(x, WORLD_METRES / 2.0, 1e-7);
        close(y, WORLD_METRES / 2.0, 1e-7);
    }

    #[test]
    fn camera_roundtrip_keeps_legacy_range_and_scale() {
        for scale in [0.05, 0.1, 20.0, 2000.0, 10000.0] {
            for (cx, cy) in [(0.0, 0.0), merc_of(59.587983, 55.518843), (WORLD_METRES, -WORLD_METRES)] {
                let view = MercatorView { cx, cy, scale };
                let back = view.to_xyz().unwrap().to_mercator().unwrap();
                close(cx, back.cx, 1e-7);
                close(cy, back.cy, 1e-7);
                close(scale, back.scale, scale * 1e-12);
            }
        }
        let v = MercatorView { cx: WORLD_METRES, cy: -WORLD_METRES, scale: 0.05 }.to_xyz().unwrap();
        assert!(v.x > 1.0 && v.y > 1.0 && v.zoom > 19.0);
    }

    #[test]
    fn bridge_agrees_with_prototype_screen_formula() {
        let (lon, lat): (f64, f64) = (59.587983, 55.518843);
        let (cx, cy) = merc_of(lon, lat);
        let scale = WORLD_METRES / (TILE_SIZE * 13.25_f64.exp2());
        let view = MercatorView { cx, cy, scale };
        let xyz = view.to_xyz().unwrap();
        // S3/A4 camera formula, using (lat, lon) input in that prototype.
        close(xyz.x, (lon + 180.0) / 360.0, 1e-12);
        close(xyz.y, (1.0 - lat.to_radians().tan().asinh() / std::f64::consts::PI) / 2.0, 1e-12);
        close(xyz.zoom, 13.25, 1e-12);
        let viewport = (351.4, 465.7);
        let (mx, my) = merc_of(lon + 0.015, lat - 0.009);
        let (px, py) = view.mercator_to_screen(viewport, (mx, my));
        let size = TILE_SIZE * xyz.zoom.exp2();
        close(px, ((mx / WORLD_METRES + 0.5) - xyz.x) * size + viewport.0 / 2.0, 1e-7);
        close(py, ((0.5 - my / WORLD_METRES) - xyz.y) * size + viewport.1 / 2.0, 1e-7);
        let (back_x, back_y) = view.screen_to_mercator(viewport, (px, py));
        close(back_x, mx, 1e-7);
        close(back_y, my, 1e-7);
    }

    #[test]
    fn invalid_bridge_values_are_rejected() {
        for scale in [0.0, -1.0, f64::NAN, f64::INFINITY] {
            assert!(MercatorView { cx: 0.0, cy: 0.0, scale }.to_xyz().is_none());
        }
        assert!(MercatorView { cx: f64::NAN, cy: 0.0, scale: 1.0 }.to_xyz().is_none());
        for zoom in [f64::NAN, f64::INFINITY, 10000.0, -10000.0] {
            assert!(XyzView { x: 0.5, y: 0.5, zoom }.to_mercator().is_none());
        }
    }

    #[test]
    fn pan_and_scroll_preserve_iced_arithmetic_and_anchor() {
        let mut view = MercatorView { cx: 100.0, cy: 200.0, scale: 20.0 };
        view.pan_by(1.25, -2.5);
        assert_eq!(view, MercatorView { cx: 75.0, cy: 150.0, scale: 20.0 });
        let viewport = (1100.0, 720.0);
        let point = (125.25, 620.75);
        let anchor = view.screen_to_mercator(viewport, point);
        for steps in [1.0, -0.5, 100.0, -100.0] {
            let (ox, oy) = (point.0 - viewport.0 / 2.0, point.1 - viewport.1 / 2.0);
            let scale = (view.scale * 0.8_f64.powf(steps)).clamp(0.05, 2000.0);
            let expected = MercatorView { cx: view.cx + ox * view.scale - ox * scale,
                cy: view.cy - oy * view.scale + oy * scale, scale };
            view.scroll_at(viewport, point, steps);
            assert_eq!(view, expected);
            let now = view.screen_to_mercator(viewport, point);
            close(now.0, anchor.0, 1e-8);
            close(now.1, anchor.1, 1e-8);
        }
        assert_eq!(view.scale, 2000.0);
    }

    #[test]
    fn legacy_xyz_projection_and_level_selection() {
        assert_eq!(world_px(0.0, 0.0, 0), (128.0, 128.0));
        for z in [0, 5, 13, 19] {
            let (x, y) = world_px(59.587983, 55.518843, z);
            let (lon, lat) = px_world(x, y, z);
            close(lon, 59.587983, 1e-10);
            close(lat, 55.518843, 1e-10);
        }
        assert_eq!(zoom_for_scale(20.0, 0.0), 13);
        assert_eq!(zoom_for_scale(20.0, 55.518843), 12);
        assert_eq!(zoom_for_scale(0.05, 0.0), 19);
        assert_eq!(zoom_for_scale(1e9, 0.0), 0);
    }

    #[test]
    fn distance_and_bearing_helpers_keep_existing_semantics() {
        assert_eq!(dist_to_segment((1.0, 3.0), (0.0, 0.0), (2.0, 0.0)), 3.0);
        assert_eq!(dist_to_segment((3.0, 4.0), (0.0, 0.0), (0.0, 0.0)), 5.0);
        assert_eq!(dist_to_segment((5.0, 4.0), (0.0, 0.0), (2.0, 0.0)), 5.0);
        close(true_bearing(0.0, 0.0, 0.0, 10.0), 90.0, 1e-12);
    }

    #[test]
    fn bearing_conversion_helpers_normalize_and_agree() {
        close(normalize_bearing(-137.0), 223.0, 1e-12);
        close(normalize_bearing(360.0), 0.0, 1e-12);
        close(true_from_magnetic(208.0, 15.0), 223.0, 1e-12);
        close(magnetic_from_true(223.0, 15.0), 208.0, 1e-12);
        close(magnetic_from_true(-10.0, -25.0), 15.0, 1e-12);
        close(true_from_magnetic(350.0, 20.0), 10.0, 1e-12);
    }
}
