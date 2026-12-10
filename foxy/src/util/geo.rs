use iced::Point;

pub use foxy_core::map::{R, merc_of, lonlat_of, true_bearing};

pub struct Affine {
    pub x0: f64,
    pub y0: f64,
    pub ax: f64,
    pub ay: f64,
    pub bx: f64,
    pub by: f64,
}

pub fn affine(g: &ozmap::Georef, cx: f64, cy: f64) -> Affine {
    const D: f64 = 1000.0;
    let at = |mx: f64, my: f64| {
        let (lon, lat) = lonlat_of(mx, my);
        g.lonlat_to_pixel(lon, lat)
    };
    let (x0, y0) = at(cx, cy);
    let (x1, y1) = at(cx + D, cy);
    let (x2, y2) = at(cx, cy + D);
    Affine {
        x0,
        y0,
        ax: (x1 - x0) / D,
        ay: (y1 - y0) / D,
        bx: (x2 - x0) / D,
        by: (y2 - y0) / D,
    }
}

pub(crate) fn dist_to_segment(p: Point, a: Point, b: Point) -> f32 {
    foxy_core::map::dist_to_segment((p.x, p.y), (a.x, a.y), (b.x, b.y))
}
