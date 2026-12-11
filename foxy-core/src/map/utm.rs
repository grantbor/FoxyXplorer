//! WGS 84 / UTM overlay. The grid is generated in metres and transformed
//! back to Web Mercator; it is not a screen-aligned approximation.
//! Kruger fourth-order series (PROJ tmerc mathematical definition):
//! https://proj.org/en/stable/operations/projections/tmerc.html
use super::{MercatorView, lonlat_of, merc_of};

const A: f64 = 6_378_137.0;
const F: f64 = 1.0 / 298.257_223_563;
const N: f64 = F / (2.0 - F);
const N2: f64 = N * N;
const N3: f64 = N2 * N;
const N4: f64 = N2 * N2;
const K: f64 = 0.9996 * A / (1.0 + N) * (1.0 + N2 / 4.0 + N4 / 64.0);
const ALPHA: [f64; 4] = [
    N / 2.0 - 2.0 * N2 / 3.0 + 5.0 * N3 / 16.0 + 41.0 * N4 / 180.0,
    13.0 * N2 / 48.0 - 3.0 * N3 / 5.0 + 557.0 * N4 / 1440.0,
    61.0 * N3 / 240.0 - 103.0 * N4 / 140.0,
    49561.0 * N4 / 161280.0,
];
const BETA: [f64; 4] = [
    N / 2.0 - 2.0 * N2 / 3.0 + 37.0 * N3 / 96.0 - N4 / 360.0,
    N2 / 48.0 + N3 / 15.0 - 437.0 * N4 / 1440.0,
    17.0 * N3 / 480.0 - 37.0 * N4 / 840.0,
    4397.0 * N4 / 161280.0,
];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Zone { number: u8, north: bool }

impl Zone {
    fn at(lon: f64, lat: f64) -> Option<Self> {
        if !lon.is_finite() || !lat.is_finite() || !(-180.0..=180.0).contains(&lon)
            || !(-80.0..=84.0).contains(&lat) { return None; }
        let mut number = (((lon + 180.0) / 6.0).floor() as u8 + 1).min(60);
        if (56.0..64.0).contains(&lat) && (3.0..12.0).contains(&lon) {
            number = 32;
        } else if (72.0..=84.0).contains(&lat) && (0.0..42.0).contains(&lon) {
            number = if lon < 9.0 { 31 } else if lon < 21.0 { 33 }
                else if lon < 33.0 { 35 } else { 37 };
        }
        Some(Self { number, north: lat >= 0.0 })
    }
    fn meridian(self) -> f64 { f64::from(self.number) * 6.0 - 183.0 }
    fn false_northing(self) -> f64 { if self.north { 0.0 } else { 10_000_000.0 } }
    fn name(self) -> String { format!("UTM {}{}", self.number, if self.north { 'N' } else { 'S' }) }

    fn forward(self, lon: f64, lat: f64) -> (f64, f64) {
        let e = (F * (2.0 - F)).sqrt();
        let phi = lat.to_radians();
        let lambda = (lon - self.meridian()).to_radians();
        let tau = (phi.tan().asinh() - e * (e * phi.sin()).atanh()).sinh();
        let xi0 = tau.atan2(lambda.cos());
        let eta0 = (lambda.sin() / tau.hypot(lambda.cos())).asinh();
        let (mut xi, mut eta) = (xi0, eta0);
        for (i, coefficient) in ALPHA.iter().enumerate() {
            let j = 2.0 * (i + 1) as f64;
            xi += coefficient * (j * xi0).sin() * (j * eta0).cosh();
            eta += coefficient * (j * xi0).cos() * (j * eta0).sinh();
        }
        (500_000.0 + K * eta, self.false_northing() + K * xi)
    }

    fn inverse(self, east: f64, north: f64) -> (f64, f64) {
        let xi = (north - self.false_northing()) / K;
        let eta = (east - 500_000.0) / K;
        let (mut xi0, mut eta0) = (xi, eta);
        for (i, coefficient) in BETA.iter().enumerate() {
            let j = 2.0 * (i + 1) as f64;
            xi0 -= coefficient * (j * xi).sin() * (j * eta).cosh();
            eta0 -= coefficient * (j * xi).cos() * (j * eta).sinh();
        }
        let tau = xi0.sin() / eta0.sinh().hypot(xi0.cos());
        let q = tau.asinh();
        let e = (F * (2.0 - F)).sqrt();
        let mut phi = tau.atan();
        for _ in 0..8 {
            phi = (q + e * (e * phi.sin()).atanh()).sinh().atan();
        }
        let lon = self.meridian() + eta0.sinh().atan2(xi0.cos()).to_degrees();
        (lon, phi.to_degrees())
    }
}

/// The visible geographic rectangles of a UTM zone, including the exceptional
/// Norway and Svalbard zones. Never draw one zone's coordinates in its neighbour.
#[derive(Clone, Copy, Debug)]
struct Region { zone: Zone, west: f64, east: f64, south: f64, north: f64 }

fn regions(west: f64, east: f64, south: f64, north: f64) -> Vec<Region> {
    let (west, east) = (west.max(-180.0), east.min(180.0));
    let (south, north) = (south.max(-80.0), north.min(84.0));
    if west >= east || south >= north { return Vec::new(); }
    let mut xs = vec![west, east];
    xs.extend((-30..=30).map(|i| f64::from(i) * 6.0).filter(|x| *x > west && *x < east));
    xs.extend([3.0, 9.0, 21.0, 33.0].into_iter().filter(|x| *x > west && *x < east));
    xs.sort_by(f64::total_cmp);
    let mut ys = vec![south, north];
    ys.extend([0.0, 56.0, 64.0, 72.0].into_iter().filter(|y| *y > south && *y < north));
    ys.sort_by(f64::total_cmp);
    let mut result: Vec<Region> = Vec::new();
    for y in ys.windows(2) {
        let mut row: Vec<Region> = Vec::new();
        for x in xs.windows(2) {
            let Some(zone) = Zone::at((x[0] + x[1]) / 2.0, (y[0] + y[1]) / 2.0) else { continue; };
            if let Some(last) = row.last_mut().filter(|r| r.zone == zone) {
                last.east = x[1];
            } else {
                row.push(Region { zone, west: x[0], east: x[1], south: y[0], north: y[1] });
            }
        }
        for r in row {
            if let Some(previous) = result.iter_mut().find(|p| p.zone == r.zone && p.west == r.west
                && p.east == r.east && p.north == r.south) {
                previous.north = r.north;
            } else { result.push(r); }
        }
    }
    result
}

/// Use round metric intervals, with a minimum step of one metre.
fn grid_step(metres_per_pixel: f64) -> f64 {
    let target = (metres_per_pixel * 110.0).max(1.0);
    let decade = 10_f64.powf(target.log10().floor());
    [1.0, 2.0, 5.0, 10.0].into_iter().map(|n| n * decade)
        .find(|&n| n >= target).unwrap_or(10.0 * decade)
}

#[derive(Clone, Copy, Debug)]
struct Rect { left: f64, top: f64, right: f64, bottom: f64 }
type XY = (f64, f64);

/// Liang-Barsky clipping, in screen coordinates. In particular, endpoints of
/// visible segments lie on the appropriate zone or viewport boundary.
fn clip(a: XY, b: XY, r: Rect) -> Option<(XY, XY)> {
    if ![a.0, a.1, b.0, b.1].iter().all(|v| v.is_finite()) { return None; }
    let (dx, dy) = (b.0 - a.0, b.1 - a.1);
    let (mut t0, mut t1): (f64, f64) = (0.0, 1.0);
    for (p, q) in [(-dx, a.0 - r.left), (dx, r.right - a.0),
        (-dy, a.1 - r.top), (dy, r.bottom - a.1)] {
        if p == 0.0 { if q < 0.0 { return None; } }
        else if p < 0.0 { t0 = t0.max(q / p); }
        else { t1 = t1.min(q / p); }
        if t0 > t1 { return None; }
    }
    Some(((a.0 + t0 * dx, a.1 + t0 * dy), (a.0 + t1 * dx, a.1 + t1 * dy)))
}

/// Rectangle in viewport-local logical pixels, independent of the UI toolkit.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct LabelRect {
    pub x: f32,
    pub y: f32,
    pub width: f32,
    pub height: f32,
}

/// Avoid interface overlays when placing coordinate and zone labels.
/// The left-edge override is (height, x): above that height, use x instead
/// of the usual 35 px inset. Iced reserves its floating tool palette here.
#[derive(Clone, Copy, Debug, Default)]
pub struct LabelLayout<'a> {
    pub reserved: &'a [LabelRect],
    pub zone_left_inset: f64,
    pub left_edge_override: Option<(f64, f64)>,
}

/// A stroke can contain disjoint, clipped subpaths. Preserve the joins
/// within each subpath and draw all strokes before the labels.
#[derive(Debug)]
pub struct UtmStroke {
    pub width: f32,
    pub subpaths: Vec<Vec<(f32, f32)>>,
}

#[derive(Debug)]
pub struct UtmLabel {
    pub text: String,
    pub rect: LabelRect,
}

#[derive(Debug, Default)]
pub struct UtmOverlay {
    pub strokes: Vec<UtmStroke>,
    pub labels: Vec<UtmLabel>,
}

fn reserve_label(text: &str, x: f64, y: f64, bounds: (f32, f32),
    occupied: &mut Vec<LabelRect>) -> Option<LabelRect> {
    let w = text.chars().count() as f32 * 7.5 + 8.0;
    let h = 17.0;
    let (x, y) = (x as f32 - w / 2.0, y as f32 - h / 2.0);
    let r = LabelRect { x, y, width: w, height: h };
    if x < 0.0 || y < 0.0 || x + w > bounds.0 || y + h > bounds.1 { return None; }
    if occupied.iter().any(|o| x < o.x + o.width + 3.0 && x + w + 3.0 > o.x
        && y < o.y + o.height + 3.0 && y + h + 3.0 > o.y) { return None; }
    occupied.push(r);
    Some(r)
}

fn label(overlay: &mut UtmOverlay, text: String, x: f64, y: f64, bounds: (f32, f32),
    occupied: &mut Vec<LabelRect>) {
    if let Some(rect) = reserve_label(&text, x, y, bounds, occupied) {
        overlay.labels.push(UtmLabel { text, rect });
    }
}

/// Generate the production WGS84/UTM grid in logical viewport pixels.
/// Translated hint strings are supplied by the UI so collision checks use
/// the actual displayed text. No drawing or UI types are required.
pub fn build_overlay(view: MercatorView, bounds: (f32, f32), layout: LabelLayout<'_>,
    zoom_hint: &str, outside_hint: &str) -> UtmOverlay {
    let mut overlay = UtmOverlay::default();
    let (w, h) = (bounds.0 as f64, bounds.1 as f64);
    let scale = view.scale;
    if ![w, h, scale, view.cx, view.cy].iter().all(|v| v.is_finite())
        || w < 160.0 || h < 90.0 || scale <= 0.0 { return overlay; }
    let (west, south) = lonlat_of(view.cx - w / 2.0 * scale, view.cy - h / 2.0 * scale);
    let (east, north) = lonlat_of(view.cx + w / 2.0 * scale, view.cy + h / 2.0 * scale);
    let (_, center_lat) = lonlat_of(view.cx, view.cy);
    let mut occupied = Vec::new();
    // At continental/world scale the UTM labels cannot be read safely.
    if east - west > 12.0 || north - south > 8.0 {
        label(&mut overlay, zoom_hint.to_string(), w / 2.0, 12.0, bounds, &mut occupied);
        return overlay;
    }
    let parts = regions(west, east, south, north);
    if parts.is_empty() {
        label(&mut overlay, outside_hint.to_string(), w / 2.0, 12.0, bounds, &mut occupied);
        return overlay;
    }
    let step = grid_step(scale * center_lat.to_radians().cos().abs());
    if !step.is_finite() || step <= 0.0 { return overlay; }
    let to_screen = |lon, lat| {
        let (mx, my) = merc_of(lon, lat);
        (w / 2.0 + (mx - view.cx) / scale, h / 2.0 - (my - view.cy) / scale)
    };
    let mut labels: Vec<(String, f64, f64)> = Vec::new();
    let mut zone_labels: Vec<(String, LabelRect)> = Vec::new();
    occupied.extend_from_slice(layout.reserved);
    for region in &parts {
        let (left, top) = to_screen(region.west, region.north);
        let (right, bottom) = to_screen(region.east, region.south);
        let r = Rect { left: left.max(0.0), top: top.max(0.0), right: right.min(w), bottom: bottom.min(h) };
        // A very narrow sliver cannot carry an unambiguous zone identifier.
        let usable_left = r.left.max(layout.zone_left_inset);
        if r.right - usable_left < 90.0 || r.bottom - r.top < 48.0 { continue; }
        let zone_x = (usable_left + r.right) / 2.0;
        let name = region.zone.name();
        let Some(zone_rect) = [r.top + 31.0, (r.top + r.bottom) / 2.0, r.bottom - 12.0]
            .into_iter().find_map(|y| reserve_label(&name, zone_x, y, bounds, &mut occupied))
        else { continue; };
        zone_labels.push((name, zone_rect));
        let (mut emin, mut emax, mut nmin, mut nmax) = (f64::INFINITY, f64::NEG_INFINITY, f64::INFINITY, f64::NEG_INFINITY);
        // Sample all edges, rather than assuming that UTM extrema are corners.
        for i in 0..=16 {
            let t = f64::from(i) / 16.0;
            let lon = region.west + t * (region.east - region.west);
            let lat = region.south + t * (region.north - region.south);
            for (lon, lat) in [(lon, region.south), (lon, region.north), (region.west, lat), (region.east, lat)] {
                let (e, n) = region.zone.forward(lon, lat);
                emin = emin.min(e); emax = emax.max(e); nmin = nmin.min(n); nmax = nmax.max(n);
            }
        }
        // Curves are sampled at a maximum of roughly 32 screen pixels. Extra
        // padding covers extrema between perimeter samples; clipping removes it.
        for vertical in [true, false] {
            let (lo, hi, along_lo, along_hi) = if vertical { (emin, emax, nmin, nmax) }
                else { (nmin, nmax, emin, emax) };
            let first = (lo / step).floor() as i64 - 1;
            let last = (hi / step).ceil() as i64 + 1;
            if last - first > 100 { continue; }
            let a0 = along_lo - step;
            let a1 = along_hi + step;
            let samples = (((a1 - a0) / (step / 4.0)).ceil() as usize).clamp(16, 512);
            for index in first..=last {
                let value = index as f64 * step;
                let point = |i| {
                    let along = a0 + (a1 - a0) * i as f64 / samples as f64;
                    let (e, n) = if vertical { (value, along) } else { (along, value) };
                    let (lon, lat) = region.zone.inverse(e, n);
                    to_screen(lon, lat)
                };
                let mut prev = point(0);
                let mut subpaths: Vec<Vec<(f32, f32)>> = Vec::new();
                let mut last_end: Option<XY> = None;
                for i in 1..=samples {
                    let next = point(i);
                    if let Some((a, b)) = clip(prev, next, r) {
                        if !last_end.is_some_and(|end| (end.0 - a.0).hypot(end.1 - a.1) < 1e-6) {
                            subpaths.push(vec![(a.0 as f32, a.1 as f32)]);
                        }
                        // The first accepted segment always starts a subpath.
                        subpaths.last_mut().unwrap().push((b.0 as f32, b.1 as f32));
                        last_end = Some(b);
                        for (x, y) in [a, b] {
                            let pos = if vertical && y.abs() < 0.05 { Some((x, 11.0)) }
                                else if vertical && (y - h).abs() < 0.05 { Some((x, h - 11.0)) }
                                else if !vertical && x.abs() < 0.05 {
                                    let inset = layout.left_edge_override
                                        .filter(|&(height, _)| y < height)
                                        .map_or(35.0, |(_, x)| x);
                                    Some((inset, y))
                                }
                                else if !vertical && (x - w).abs() < 0.05 { Some((w - 36.0, y)) }
                                else { None };
                            if let Some((x, y)) = pos { labels.push((format!("{value:.0}"), x, y)); }
                        }
                    } else { last_end = None; }
                    prev = next;
                }
                if !subpaths.is_empty() {
                    overlay.strokes.push(UtmStroke { width: 1.0, subpaths });
                }
            }
        }
    }
    // Draw the shared boundaries only where the actual zone or hemisphere
    // changes. Rectangular pieces of the same zone have no artificial seam.
    for (i, a) in parts.iter().enumerate() {
        for b in &parts[i + 1..] {
            if a.zone == b.zone { continue; }
            let segment = if a.east == b.west || b.east == a.west {
                let lon = a.west.max(b.west);
                let south = a.south.max(b.south);
                let north = a.north.min(b.north);
                (south < north).then(|| (to_screen(lon, south), to_screen(lon, north)))
            } else if a.north == b.south || b.north == a.south {
                let lat = a.south.max(b.south);
                let west = a.west.max(b.west);
                let east = a.east.min(b.east);
                (west < east).then(|| (to_screen(west, lat), to_screen(east, lat)))
            } else { None };
            if let Some((a, b)) = segment {
                overlay.strokes.push(UtmStroke { width: 2.0,
                    subpaths: vec![vec![(a.0 as f32, a.1 as f32), (b.0 as f32, b.1 as f32)]] });
            }
        }
    }
    for (text, rect) in zone_labels { overlay.labels.push(UtmLabel { text, rect }); }
    for (text, x, y) in labels { label(&mut overlay, text, x, y, bounds, &mut occupied); }
    overlay
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wgs84_matches_reference_utm_coordinates() {
        // Independent PROJ / EPSG:326xx and 327xx reference values.
        for (lon, lat, e, n) in [(46.03, 51.53, 571447.307485, 5709268.399786),
            (83.1, 54.95, 634490.679731, 6091245.575456),
            (151.21, -33.87, 334435.706142, 6250816.397805),
            (5.9, 60.0, 327131.363877, 6655462.683925),
            (8.9, 78.0, 636716.845989, 8665261.549758),
            (0.0, 0.0, 166021.443081, 0.0)] {
            let zone = Zone::at(lon, lat).unwrap();
            let (actual_e, actual_n) = zone.forward(lon, lat);
            assert!((actual_e - e).abs() < 0.001 && (actual_n - n).abs() < 0.001);
            let (actual_lon, actual_lat) = zone.inverse(e, n);
            assert!((actual_lon - lon).abs() < 1e-8 && (actual_lat - lat).abs() < 1e-8);
        }
    }

    #[test]
    fn zone_exceptions_and_hemispheres() {
        assert_eq!(Zone::at(5.0, 60.0).unwrap().number, 32);
        assert_eq!(Zone::at(8.0, 78.0).unwrap().number, 31);
        assert_eq!(Zone::at(10.0, 78.0).unwrap().number, 33);
        assert_eq!(Zone::at(22.0, 78.0).unwrap().number, 35);
        assert_eq!(Zone::at(34.0, 78.0).unwrap().number, 37);
        assert!(!Zone::at(151.0, -1.0).unwrap().north);
        assert!(Zone::at(0.0, 85.0).is_none());
        assert!(Zone::at(0.0, -81.0).is_none());
        assert_eq!(Zone::at(180.0, 0.0).unwrap().number, 60);
    }

    #[test]
    fn regions_split_at_meridian_and_equator() {
        let parts = regions(47.0, 49.0, -1.0, 1.0);
        assert_eq!(parts.len(), 4);
        assert!(parts.iter().all(|r| r.east <= 48.0 || r.west >= 48.0));
        assert!(parts.iter().all(|r| r.north <= 0.0 || r.south >= 0.0));
        assert_eq!(regions(5.0, 11.0, 59.0, 61.0).len(), 1);
        assert!(regions(0.0, 1.0, 85.0, 86.0).is_empty());
    }

    #[test]
    fn spacing_is_metric_and_adaptive() {
        assert_eq!(grid_step(0.0001), 1.0);
        assert_eq!(grid_step(0.4), 50.0);
        assert_eq!(grid_step(0.8), 100.0);
        assert_eq!(grid_step(3.0), 500.0);
        assert_eq!(grid_step(8.0), 1000.0);
    }

    #[test]
    fn clips_to_actual_grid_region() {
        let r = Rect { left: 0.0, right: 100.0, top: 0.0, bottom: 100.0 };
        assert_eq!(clip((-10.0, 50.0), (110.0, 50.0), r), Some(((0.0, 50.0), (100.0, 50.0))));
        assert_eq!(clip((-5.0, -5.0), (-1.0, -1.0), r), None);
        assert_eq!(clip((50.0, -10.0), (50.0, 110.0), r), Some(((50.0, 0.0), (50.0, 100.0))));
    }

    #[test]
    fn overlay_is_clipped_and_labels_avoid_ui_and_each_other() {
        let (cx, cy) = merc_of(83.1, 54.95);
        let view = MercatorView { cx, cy, scale: 5.0 };
        let reserved = [LabelRect { x: 0.0, y: 0.0, width: 56.0, height: 360.0 },
            LabelRect { x: 0.0, y: 703.0, width: 235.0, height: 65.0 }];
        let layout = LabelLayout { reserved: &reserved, zone_left_inset: 60.0,
            left_edge_override: Some((360.0, 91.0)) };
        let scene = build_overlay(view, (1024.0, 768.0), layout, "Zoom", "Outside");
        assert!(!scene.strokes.is_empty());
        assert!(scene.labels.iter().any(|label| label.text == "UTM 44N"));
        assert!(scene.labels.iter().any(|label| label.text.parse::<i64>().is_ok()));
        for stroke in &scene.strokes {
            assert_eq!(stroke.width, 1.0);
            for path in &stroke.subpaths {
                assert!(path.len() >= 2);
                for &(x, y) in path {
                    assert!(x.is_finite() && y.is_finite());
                    assert!((-0.001..=1024.001).contains(&x));
                    assert!((-0.001..=768.001).contains(&y));
                }
            }
        }
        let mut occupied = reserved.to_vec();
        for label in &scene.labels {
            let r = label.rect;
            assert!(r.x >= 0.0 && r.y >= 0.0);
            assert!(r.x + r.width <= 1024.0 && r.y + r.height <= 768.0);
            assert!(!occupied.iter().any(|o| r.x < o.x + o.width + 3.0
                && r.x + r.width + 3.0 > o.x && r.y < o.y + o.height + 3.0
                && r.y + r.height + 3.0 > o.y));
            occupied.push(r);
        }
    }

    #[test]
    fn overlay_marks_real_zone_boundary() {
        // 84 E is the boundary between zones 44 and 45.
        let (cx, cy) = merc_of(84.0, 55.0);
        let scene = build_overlay(MercatorView { cx, cy, scale: 20.0 }, (1000.0, 600.0),
            LabelLayout::default(), "Zoom", "Outside");
        assert!(scene.labels.iter().any(|label| label.text == "UTM 44N"));
        assert!(scene.labels.iter().any(|label| label.text == "UTM 45N"));
        let boundaries: Vec<_> = scene.strokes.iter().filter(|s| s.width == 2.0).collect();
        assert_eq!(boundaries.len(), 1);
        let path = &boundaries[0].subpaths[0];
        assert_eq!(path.len(), 2);
        assert!(path.iter().all(|&(x, _)| (x - 500.0).abs() < 0.001));
        assert!((path[0].1 - 600.0).abs() < 0.001 && path[1].1.abs() < 0.001);
    }

    #[test]
    fn overlay_hints_and_invalid_views_do_not_draw_lines() {
        let (cx, cy) = merc_of(83.1, 54.95);
        let wide = build_overlay(MercatorView { cx, cy, scale: 3000.0 }, (1024.0, 768.0),
            LabelLayout::default(), "Zoom", "Outside");
        assert!(wide.strokes.is_empty());
        assert_eq!(wide.labels.len(), 1);
        assert_eq!(wide.labels[0].text, "Zoom");
        let (cx, cy) = merc_of(0.0, 85.0);
        let polar = build_overlay(MercatorView { cx, cy, scale: 1.0 }, (1024.0, 768.0),
            LabelLayout::default(), "Zoom", "Outside");
        assert!(polar.strokes.is_empty());
        assert_eq!(polar.labels.len(), 1);
        assert_eq!(polar.labels[0].text, "Outside");
        let invalid = build_overlay(MercatorView { cx, cy, scale: 0.0 }, (1024.0, 768.0),
            LabelLayout::default(), "Zoom", "Outside");
        assert!(invalid.strokes.is_empty() && invalid.labels.is_empty());
    }

}
