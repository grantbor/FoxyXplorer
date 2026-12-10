//! Synthetic scene in a local Cartesian plane, independent of any GUI toolkit.
//! All pointer coordinates and camera zoom refer to logical pixels.

use tiny_skia::{Color, FillRule, Paint, PathBuilder, PixmapMut, Stroke, Transform};

const MAX_SIDE: f64 = 4096.0;
const MAX_PIXELS: f64 = 8_388_608.0;
const MAX_LOGICAL_SIDE: f64 = 32_768.0;
const MIN_ZOOM: f64 = 0.25;
const MAX_ZOOM: f64 = 8.0;

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Viewport {
    pub logical_width: f64,
    pub logical_height: f64,
    pub dpi: f64,
    pub width: u32,
    pub height: u32,
}

impl Viewport {
    pub fn new(w: f64, h: f64, dpi: f64) -> Option<Self> {
        if !valid_size(w, h) || !dpi.is_finite() || !(0.1..=16.0).contains(&dpi) {
            return None;
        }
        let (pw, ph) = (w * dpi, h * dpi);
        let scale = 1.0_f64.min(MAX_SIDE / pw).min(MAX_SIDE / ph)
            .min((MAX_PIXELS / (pw * ph)).sqrt());
        Some(Self {
            logical_width: w, logical_height: h, dpi,
            width: (pw * scale).floor().max(1.0) as u32,
            height: (ph * scale).floor().max(1.0) as u32,
        })
    }

    pub fn limited(self) -> bool {
        self.logical_width * self.dpi > f64::from(self.width) + 1.0
            || self.logical_height * self.dpi > f64::from(self.height) + 1.0
    }

    fn sx(self) -> f64 { f64::from(self.width) / self.logical_width }
    fn sy(self) -> f64 { f64::from(self.height) / self.logical_height }
}

fn valid_size(w: f64, h: f64) -> bool {
    (1.0..=MAX_LOGICAL_SIDE).contains(&w) && (1.0..=MAX_LOGICAL_SIDE).contains(&h)
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Camera {
    pub x: f64,
    pub y: f64,
    pub zoom: f64,
}

impl Default for Camera {
    fn default() -> Self { Self { x: 0.0, y: 0.0, zoom: 1.0 } }
}

impl Camera {
    fn world_at(self, w: f64, h: f64, x: f64, y: f64) -> (f64, f64) {
        (self.x + (x - w / 2.0) / self.zoom, self.y + (y - h / 2.0) / self.zoom)
    }

    pub fn pan_by(&mut self, dx: f64, dy: f64) {
        if dx.is_finite() && dy.is_finite() {
            self.x = (self.x - dx / self.zoom).clamp(-1e7, 1e7);
            self.y = (self.y - dy / self.zoom).clamp(-1e7, 1e7);
        }
    }

    pub fn zoom_at(&mut self, w: f64, h: f64, x: f64, y: f64, delta: f64) {
        if !valid_size(w, h) || !x.is_finite() || !y.is_finite() || !delta.is_finite() {
            return;
        }
        let x = x.clamp(0.0, w);
        let y = y.clamp(0.0, h);
        let (wx, wy) = self.world_at(w, h, x, y);
        let zoom = (self.zoom * 1.2_f64.powf((delta / 40.0).clamp(-4.0, 4.0)))
            .clamp(MIN_ZOOM, MAX_ZOOM);
        if zoom == self.zoom { return; }
        self.zoom = zoom;
        self.x = (wx - (x - w / 2.0) / zoom).clamp(-1e7, 1e7);
        self.y = (wy - (y - h / 2.0) / zoom).clamp(-1e7, 1e7);
    }

    fn pixel(self, v: Viewport, x: f64, y: f64) -> (f32, f32) {
        let px = ((x - self.x) * self.zoom + v.logical_width / 2.0) * v.sx();
        let py = ((y - self.y) * self.zoom + v.logical_height / 2.0) * v.sy();
        (px as f32, py as f32)
    }
}

fn paint(r: u8, g: u8, b: u8, a: u8) -> Paint<'static> {
    let mut paint = Paint::default();
    paint.set_color_rgba8(r, g, b, a);
    paint.anti_alias = true;
    paint
}

fn stroke(width: f32) -> Stroke { Stroke { width, ..Stroke::default() } }

/// Draw directly into Slint's premultiplied RGBA8 allocation; no intermediate image.
pub fn draw(bytes: &mut [u8], v: Viewport, camera: Camera) {
    let mut pixmap = PixmapMut::from_bytes(bytes, v.width, v.height)
        .expect("matching RGBA8 buffer size");
    pixmap.fill(Color::from_rgba8(232, 235, 223, 255));
    let transform = Transform::identity();
    let dpi = v.sx().min(v.sy()) as f32;

    // World-aligned grid. Each loop has a bounded number of iterations,
    // even for a heavily downscaled high-DPI buffer.
    let mut grid = PathBuilder::new();
    let (left, top) = camera.world_at(v.logical_width, v.logical_height, 0.0, 0.0);
    let spacing = 64.0;
    let step_x = spacing * camera.zoom * v.sx();
    let step_y = spacing * camera.zoom * v.sy();
    let mut x = (-left).rem_euclid(spacing) * camera.zoom * v.sx();
    while x < f64::from(v.width) {
        grid.move_to(x as f32, 0.0);
        grid.line_to(x as f32, v.height as f32);
        x += step_x;
    }
    let mut y = (-top).rem_euclid(spacing) * camera.zoom * v.sy();
    while y < f64::from(v.height) {
        grid.move_to(0.0, y as f32);
        grid.line_to(v.width as f32, y as f32);
        y += step_y;
    }
    if let Some(path) = grid.finish() {
        pixmap.stroke_path(&path, &paint(153, 165, 151, 190), &stroke(dpi.max(0.5)), transform, None);
    }

    // A filled area and a curved line exercise antialiasing and alpha blending.
    let project = |x, y| camera.pixel(v, x, y);
    let mut area = PathBuilder::new();
    for (i, (x, y)) in [(-210., -105.), (-75., -180.), (70., -110.), (30., 10.), (-150., 65.)]
        .into_iter().enumerate()
    {
        let (x, y) = project(x, y);
        if i == 0 { area.move_to(x, y); } else { area.line_to(x, y); }
    }
    area.close();
    if let Some(path) = area.finish() {
        pixmap.fill_path(&path, &paint(54, 133, 76, 80), FillRule::Winding, transform, None);
        pixmap.stroke_path(&path, &paint(45, 114, 62, 255), &stroke(2.0 * dpi), transform, None);
    }
    let mut curve = PathBuilder::new();
    let (x, y) = project(-420., 110.);
    curve.move_to(x, y);
    let a = project(-130., -40.);
    let b = project(100., 240.);
    let c = project(170., 50.);
    curve.cubic_to(a.0, a.1, b.0, b.1, c.0, c.1);
    let a = project(230., -135.);
    let b = project(300., -70.);
    let c = project(420., -160.);
    curve.cubic_to(a.0, a.1, b.0, b.1, c.0, c.1);
    if let Some(path) = curve.finish() {
        pixmap.stroke_path(&path, &paint(255, 255, 255, 255), &stroke(7.0 * dpi), transform, None);
        pixmap.stroke_path(&path, &paint(32, 112, 199, 255), &stroke(3.0 * dpi), transform, None);
    }
    for (x, y) in [(-240., 80.), (170., 50.), (280., -95.), (0., 0.)] {
        let (x, y) = project(x, y);
        if let Some(path) = PathBuilder::from_circle(x, y, 5.0 * dpi) {
            pixmap.fill_path(&path, &paint(201, 49, 47, 255), FillRule::Winding, transform, None);
            pixmap.stroke_path(&path, &paint(255, 255, 255, 255), &stroke(1.5 * dpi), transform, None);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn high_dpi_and_buffer_limit() {
        let v = Viewport::new(800.0, 600.0, 2.0).unwrap();
        assert_eq!((v.width, v.height), (1600, 1200));
        assert!(!v.limited());
        for (w, h) in [(4000.0, 3000.0), (32768.0, 32768.0), (32768.0, 1.0)] {
            let v = Viewport::new(w, h, 2.0).unwrap();
            assert!(v.width > 0 && v.height > 0);
            assert!(v.width <= 4096 && v.height <= 4096);
            assert!(u64::from(v.width) * u64::from(v.height) <= 8_388_608);
            assert!(v.limited());
        }
    }

    #[test]
    fn invalid_viewport() {
        assert!(Viewport::new(0.0, 800.0, 1.0).is_none());
        assert!(Viewport::new(f64::NAN, 1.0, 1.0).is_none());
        assert!(Viewport::new(500.0, 800.0, f64::INFINITY).is_none());
    }

    #[test]
    fn zoom_preserves_cursor_anchor() {
        let mut c = Camera::default();
        c.pan_by(150.0, -70.0);
        let before = c.world_at(800.0, 600.0, 600.0, 150.0);
        for delta in [40.0, -40.0, 480.0, 480.0, 480.0, -480.0] {
            c.zoom_at(800.0, 600.0, 600.0, 150.0, delta);
            let after = c.world_at(800.0, 600.0, 600.0, 150.0);
            assert!((before.0 - after.0).abs() < 1e-8);
            assert!((before.1 - after.1).abs() < 1e-8);
            assert!((MIN_ZOOM..=MAX_ZOOM).contains(&c.zoom));
        }
    }

    #[test]
    fn pan_uses_logical_pixels_at_any_dpi() {
        let mut c = Camera { zoom: 2.0, ..Camera::default() };
        c.pan_by(100.0, -50.0);
        assert_eq!((c.x, c.y), (-50.0, 25.0));
        let v = Viewport::new(800.0, 600.0, 2.0).unwrap();
        assert_eq!(c.pixel(v, c.x, c.y), (800.0, 600.0));
    }

    #[test]
    fn raster_is_opaque_and_changes_with_camera() {
        let v = Viewport::new(640.0, 480.0, 1.0).unwrap();
        let mut first = vec![0; (v.width * v.height * 4) as usize];
        draw(&mut first, v, Camera::default());
        assert!(first.chunks_exact(4).all(|p| p[3] == 255));
        assert!(first.chunks_exact(4).any(|p| p == [201, 49, 47, 255]));
        let mut other = vec![0; first.len()];
        let mut camera = Camera::default();
        camera.pan_by(20.0, 40.0);
        draw(&mut other, v, camera);
        assert_ne!(first, other);
    }
}
