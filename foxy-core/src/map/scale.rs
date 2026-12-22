//! A metric map scale for the continuous Web Mercator camera. The scale is
//! local to the latitude at the center of the view, not the projected metres
//! per pixel or the current raster's native tile level.
use super::{WORLD_METRES, xyz::{Camera, MAX_CAMERA_ZOOM}};

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ScaleBar {
    pub metres: f64,
    pub logical_width: f64,
}

impl ScaleBar {
    /// Largest 1/2/5 × 10^n distance that fits in max_width logical pixels.
    /// No dependence on device DPI, renderer resolution or the basemap.
    pub fn for_camera(camera: Camera, max_width: f64) -> Option<Self> {
        if !(0.0..=MAX_CAMERA_ZOOM).contains(&camera.zoom) {
            return None;
        }
        let (lat, _) = camera.lat_lon();
        let metres_per_pixel = WORLD_METRES * lat.to_radians().cos() / camera.world_size();
        Self::from_resolution(metres_per_pixel, max_width)
    }

    fn from_resolution(metres_per_pixel: f64, max_width: f64) -> Option<Self> {
        if !metres_per_pixel.is_finite() || metres_per_pixel <= 0.0
            || !max_width.is_finite() || max_width < 1.0 {
            return None;
        }
        let maximum = metres_per_pixel * max_width;
        if !maximum.is_finite() || maximum < 0.001 { return None; }
        let magnitude = 10.0_f64.powf(maximum.log10().floor());
        let metres = [5.0, 2.0, 1.0, 0.5].into_iter()
            .map(|step| step * magnitude)
            .find(|distance| *distance <= maximum)?;
        let logical_width = metres / metres_per_pixel;
        Some(Self { metres, logical_width })
    }

    pub fn label(self, english: bool) -> String {
        let (value, unit) = if self.metres >= 1000.0 {
            (self.metres / 1000.0, if english { "km" } else { "км" })
        } else if self.metres >= 1.0 {
            (self.metres, if english { "m" } else { "м" })
        } else if self.metres >= 0.01 {
            (self.metres * 100.0, if english { "cm" } else { "см" })
        } else {
            (self.metres * 1000.0, if english { "mm" } else { "мм" })
        };
        format!("{value:.0} {unit}")
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::map::xyz::{MAX_LAT, Viewport};

    #[test]
    fn selects_round_metric_lengths_without_exceeding_width() {
        for (maximum, expected) in [(0.8, 0.5), (1.0, 1.0), (1.99, 1.0),
            (2.0, 2.0), (4.99, 2.0), (5.0, 5.0), (9.99, 5.0),
            (10.0, 10.0), (999.0, 500.0), (1000.0, 1000.0), (7300.0, 5000.0)] {
            let bar = ScaleBar::from_resolution(maximum / 100.0, 100.0).unwrap();
            assert!((bar.metres - expected).abs() < 1e-10);
            assert!(bar.logical_width <= 100.0 + 1e-10);
            assert!((bar.logical_width * maximum / 100.0 - bar.metres).abs() < 1e-10);
        }
    }

    #[test]
    fn follows_latitude_and_fractional_zoom() {
        let equator = Camera::from_lat_lon(0.0, 0.0, 13.25).unwrap();
        let north = Camera::from_lat_lon(60.0, 83.0, 13.25).unwrap();
        let zoomed = Camera::from_lat_lon(60.0, 83.0, 14.25).unwrap();
        let resolution = |c| {
            let bar = ScaleBar::for_camera(c, 140.0).unwrap();
            bar.metres / bar.logical_width
        };
        let eq = resolution(equator);
        assert!((eq - WORLD_METRES / equator.world_size()).abs() < 1e-9);
        assert!((resolution(north) / eq - 0.5).abs() < 1e-12);
        assert!((resolution(zoomed) / resolution(north) - 0.5).abs() < 1e-12);

        // A logical 140 pixels represent exactly the same distance at any DPI.
        let a = Viewport::new(700.0, 400.0, 1.0).unwrap();
        let b = Viewport::new(700.0, 400.0, 2.5).unwrap();
        let max_width = |v: Viewport| (v.w * 0.36).min(140.0);
        assert_eq!(ScaleBar::for_camera(north, max_width(a)),
            ScaleBar::for_camera(north, max_width(b)));
    }

    #[test]
    fn labels_and_zoom_limits() {
        let label = |resolution, en| ScaleBar::from_resolution(resolution, 100.0).unwrap().label(en);
        assert_eq!(label(15.0, false), "1 км");
        assert_eq!(label(3.0, true), "200 m");
        assert_eq!(label(0.008, false), "50 см");
        for lat in [-MAX_LAT, 0.0, MAX_LAT] {
            for zoom in [0.0, MAX_CAMERA_ZOOM] {
                let c = Camera::from_lat_lon(lat, 0.0, zoom).unwrap();
                let bar = ScaleBar::for_camera(c, 140.0).unwrap();
                assert!(bar.metres > 0.0 && bar.logical_width <= 140.0);
            }
        }
        let c = Camera::from_lat_lon(0.0, 0.0, 13.0).unwrap();
        for width in [0.0, -1.0, f64::NAN, f64::INFINITY] {
            assert!(ScaleBar::for_camera(c, width).is_none());
        }
    }
}
