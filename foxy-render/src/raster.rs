//! Bounded raster dimensions shared by the desktop and Android geometry layers.
//!
//! This is a layout only: it neither allocates pixels nor chooses an image
//! backend. World coordinates and logical input pixels remain separate; only
//! the final raster projection uses the effective pixel scales below.

use foxy_core::map::xyz::Viewport;

const MAX_SIDE: f64 = 4096.0;
const MAX_PIXELS: f64 = 8_388_608.0;

#[derive(Clone, Copy, Debug)]
pub struct Raster {
    pub width: u32,
    pub height: u32,
    /// True if the requested physical dimensions were reduced by a budget.
    pub limited: bool,
    sx: f64,
    sy: f64,
}

impl Raster {
    /// Use a validated viewport (constructed by `Viewport::new`).
    /// Preserve the existing geometry renderer's sizing and rounding policy.
    pub fn new(v: Viewport) -> Self {
        let (w,h) = (v.w * v.dpi, v.h * v.dpi);
        let scale = 1.0_f64.min(MAX_SIDE / w).min(MAX_SIDE / h).min((MAX_PIXELS / (w*h)).sqrt());
        let (width,height) = ((w*scale).floor().max(1.0) as u32, (h*scale).floor().max(1.0) as u32);
        Self { width, height, limited: scale < 1.0, sx: f64::from(width)/v.w, sy: f64::from(height)/v.h }
    }

    /// Effective physical pixels per logical pixel along the horizontal axis.
    #[inline]
    pub fn sx(self) -> f64 { self.sx }
    /// Effective physical pixels per logical pixel along the vertical axis.
    #[inline]
    pub fn sy(self) -> f64 { self.sy }
    /// Convert viewport-local logical coordinates to physical raster pixels.
    #[inline]
    pub fn logical_to_pixel(self, (x, y): (f64, f64)) -> (f64, f64) {
        (x * self.sx, y * self.sy)
    }

    /// The existing marker sizing policy uses the smaller effective scale.
    #[inline]
    pub fn sprite_dpi(self) -> f32 { self.sx.min(self.sy) as f32 }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn normal_and_fractional_dpi_preserve_existing_rounding() {
        let r = Raster::new(Viewport::new(800.0, 600.0, 2.0).unwrap());
        assert_eq!((r.width, r.height), (1600, 1200));
        assert_eq!((r.sx(), r.sy(), r.sprite_dpi()), (2.0, 2.0, 2.0));
        assert!(!r.limited);
        let r = Raster::new(Viewport::new(803.0, 601.0, 1.25).unwrap());
        assert_eq!((r.width, r.height), (1003, 751));
        assert_eq!(r.sx(), 1003.0 / 803.0);
        assert_eq!(r.sy(), 751.0 / 601.0);
        assert_eq!(r.sprite_dpi(), r.sx().min(r.sy()) as f32);
        assert!(!r.limited);
        let c = foxy_core::map::xyz::Camera::from_lat_lon(55.0,83.0,20.0).unwrap();
        let v = Viewport::new(803.0,601.0,1.25).unwrap();
        let p = c.projection(v);
        let pixel = r.logical_to_pixel(p.world_to_screen(c.world_position()));
        assert!((pixel.0-501.5).abs()<1e-9 && (pixel.1-375.5).abs()<1e-9);
    }

    #[test]
    fn side_and_area_budgets_are_independent() {
        let wide = Raster::new(Viewport::new(8192.0, 1000.0, 1.0).unwrap());
        assert_eq!((wide.width, wide.height), (4096, 500));
        assert!(wide.limited);
        let square = Raster::new(Viewport::new(4096.0, 4096.0, 1.0).unwrap());
        assert_eq!((square.width, square.height), (2896, 2896));
        assert!(square.limited);
        let exact = Raster::new(Viewport::new(4096.0, 2048.0, 1.0).unwrap());
        assert_eq!((exact.width, exact.height), (4096, 2048));
        assert!(!exact.limited);
    }

    #[test]
    fn extreme_valid_viewports_stay_bounded_and_nonempty() {
        for (w,h,dpi) in [(1.0,1.0,0.1),(32768.0,32768.0,16.0),
            (32768.0,1.0,16.0),(1.0,32768.0,16.0)] {
            let r = Raster::new(Viewport::new(w,h,dpi).unwrap());
            assert!((1..=4096).contains(&r.width));
            assert!((1..=4096).contains(&r.height));
            assert!(u64::from(r.width) * u64::from(r.height) <= 8_388_608);
            assert_eq!(r.sx(), f64::from(r.width) / w);
            assert_eq!(r.sy(), f64::from(r.height) / h);
            assert!(r.sprite_dpi().is_finite() && r.sprite_dpi() > 0.0);
        }
    }
}
