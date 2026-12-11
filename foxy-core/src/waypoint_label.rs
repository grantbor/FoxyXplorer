//! Logical-pixel label geometry, shared by presentation adapters.
//! Text measurement is intentionally left to each GUI's font renderer.

pub const FONT_SIZE: f32 = 14.0;
pub const BOX_HEIGHT: f32 = 24.0;
pub const BOX_OFFSET: f32 = 40.0;
pub const MIN_BOX_WIDTH: f32 = 40.0;
pub const TEXT_PADDING: f32 = 16.0;
pub const ANCHOR_RADIUS: f32 = 5.0;
pub const DOT_RADIUS: f32 = 2.0;
pub const STROKE_WIDTH: f32 = 1.5;

/// The rectangle starts above the anchor, and its horizontal centre is
/// exactly the anchor x. Width is based on actual measured text.
pub fn box_bounds(anchor: (f32, f32), text_width: f32) -> (f32, f32, f32, f32) {
    let width = (text_width + TEXT_PADDING).max(MIN_BOX_WIDTH);
    (anchor.0 - width / 2.0, anchor.1 - BOX_OFFSET, width, BOX_HEIGHT)
}

/// Broad-phase culling for a renderer that measures text in its UI. Allow
/// a generous two-em advance per Unicode scalar, plus padding and stroke.
/// The final viewport clip and actual text measurement belong to the GUI.
/// `text_scalars` is prepared once per data change, not per camera frame.
pub fn candidate_in_view(anchor: (f64, f64), viewport: (f64, f64), text_scalars: usize) -> bool {
    let (x, y) = anchor;
    if !x.is_finite() || !y.is_finite() { return false; }
    let half_width = ((text_scalars as f64 * 2.0 * f64::from(FONT_SIZE)
        + f64::from(TEXT_PADDING)).max(f64::from(MIN_BOX_WIDTH))) / 2.0 + f64::from(STROKE_WIDTH);
    let bottom = f64::from(ANCHOR_RADIUS + STROKE_WIDTH);
    let top = f64::from(BOX_OFFSET + STROKE_WIDTH);
    x + half_width >= 0.0 && x - half_width <= viewport.0
        && y + bottom >= 0.0 && y - top <= viewport.1
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bounds_use_measured_text_with_minimum_width() {
        assert_eq!(box_bounds((100.0, 100.0), 0.0), (80.0, 60.0, 40.0, 24.0));
        assert_eq!(box_bounds((100.0, 100.0), 84.0), (50.0, 60.0, 100.0, 24.0));
    }

    #[test]
    fn culling_preserves_labels_entering_from_viewport_edges() {
        let v = (800.0, 600.0);
        assert!(candidate_in_view((400.0, 630.0), v, 4));
        assert!(candidate_in_view((-80.0, 100.0), v, 10));
        assert!(candidate_in_view((400.0, -5.0), v, 0));
        assert!(!candidate_in_view((400.0, 650.0), v, 4));
        assert!(!candidate_in_view((400.0, -10.0), v, 4));
        assert!(!candidate_in_view((-500.0, 100.0), v, 4));
        assert!(!candidate_in_view((f64::NAN, 100.0), v, 4));
    }
}
