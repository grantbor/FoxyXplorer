//! Shared elevation legend geometry and labels.

// Give the legend all available vertical space while reserving a bottom
// strip for one or two map attributions, even on short viewports.
pub const LEGEND_TOP: f32 = 24.0;
const LEGEND_BOTTOM_RESERVE: f32 = 74.0;
pub const LEGEND_WIDTH: f32 = 59.0;
pub const LEGEND_BAR_WIDTH: f32 = 13.0;
const MIN_LABEL_GAP: f32 = 26.0;

pub fn legend_height(window_height: f32) -> Option<f32> {
    if !window_height.is_finite() { return None; }
    let height = window_height - LEGEND_TOP - LEGEND_BOTTOM_RESERVE;
    (height >= 55.0).then_some(height)
}

// Round the desired metre interval upward to a cartographic 1-2-2.5-5-10 step.
fn nice_tick_step(raw: f64) -> f64 {
    if !raw.is_finite() || raw <= 0.0 { return 1.0; }
    let magnitude = 10.0_f64.powf(raw.log10().floor());
    for multiple in [1.0, 2.0, 2.5, 5.0, 10.0] {
        let step = multiple * magnitude;
        if step >= raw { return step; }
    }
    10.0 * magnitude
}

/// Pairs of (elevation, vertical fraction), high at 0 and low at 1.
/// The two percentile endpoints always appear; intermediate values are rounded
/// to convenient elevation intervals, with room for all labels.
pub fn legend_ticks(lower: f32, upper: f32, bar_height: f32) -> Vec<(f32, f32)> {
    ticks_with_gap(lower, upper, bar_height, MIN_LABEL_GAP)
}

/// Horizontal scale uses wider spacing for multi-digit labels; low is left.
pub fn horizontal_ticks(lower: f32, upper: f32, bar_width: f32) -> Vec<(f32, f32)> {
    let mut ticks = ticks_with_gap(lower, upper, bar_width, 60.0);
    for (_, fraction) in &mut ticks { *fraction = 1.0 - *fraction; }
    ticks.reverse();
    ticks
}

fn ticks_with_gap(lower: f32, upper: f32, bar_height: f32, min_gap: f32) -> Vec<(f32, f32)> {
    if !lower.is_finite() || !upper.is_finite() || upper <= lower || bar_height <= 0.0 {
        return Vec::new();
    }
    let low = lower as f64;
    let high = upper as f64;
    let span = high - low;
    let desired_intervals = (bar_height / (2.0 * min_gap)).max(1.0) as f64;
    let step = nice_tick_step(span / desired_intervals);
    let first = (low / step).ceil() as i64;
    let last = (high / step).floor() as i64;
    let mut ticks = vec![(upper, 0.0)];
    // The number of marks is bounded by the viewport height; the guard also
    // protects against unexpected DEM values or floating-point overflow.
    if last >= first && last - first < 1000 {
        for index in (first..=last).rev() {
            let elevation = index as f64 * step;
            let fraction = ((high - elevation) / span) as f32;
            let distance = fraction * bar_height;
            if distance >= min_gap && bar_height - distance >= min_gap {
                ticks.push((elevation as f32, fraction));
            }
        }
    }
    ticks.push((lower, 1.0));
    ticks
}

pub fn elevation_label(value: f32, span: f32) -> String {
    if span < 10.0 { format!("{value:.1}") } else { format!("{value:.0}") }
}

#[cfg(test)]
mod tests {
    use super::{elevation_label, horizontal_ticks, legend_height, legend_ticks, nice_tick_step};

    #[test]
    fn legend_grows_with_viewport_instead_of_stopping_at_260_pixels() {
        let small = legend_height(360.0).unwrap();
        let large = legend_height(1080.0).unwrap();
        assert!(small >= 200.0 && small < large);
        assert_eq!(large, 1080.0 - 24.0 - 74.0);
        assert_eq!(legend_height(800.0), Some(702.0));
        // The legend background ends before the upper of two attribution rows.
        assert!(24.0 + large + 10.0 < 1080.0 - 46.0);
        assert_eq!(legend_height(100.0), None);
    }

    #[test]
    fn legend_ticks_get_denser_with_more_vertical_space() {
        let small = legend_ticks(590.0, 2750.0, 220.0);
        let large = legend_ticks(590.0, 2750.0, 720.0);
        assert!(large.len() > small.len());
        assert_eq!(small.first(), Some(&(2750.0, 0.0)));
        assert_eq!(small.last(), Some(&(590.0, 1.0)));
        assert_eq!(large.first(), Some(&(2750.0, 0.0)));
        assert_eq!(large.last(), Some(&(590.0, 1.0)));
        assert!(large.windows(2).all(|pair| pair[0].1 < pair[1].1));
        assert_eq!(nice_tick_step(112.0), 200.0);
    }

    #[test]
    fn mobile_legend_low_to_high_and_no_crowded_labels() {
        for width in [80.0, 220.0, 680.0] {
            let ticks = horizontal_ticks(590.0, 2750.0, width);
            assert_eq!(ticks.first(), Some(&(590.0, 0.0)));
            assert_eq!(ticks.last(), Some(&(2750.0, 1.0)));
            assert!(ticks.windows(2).all(|pair| {
                pair[0].0 < pair[1].0 &&
                    (pair[1].1 - pair[0].1) * width >= 59.9
            }));
        }
    }

    #[test]
    fn legend_handles_narrow_elevation_ranges() {
        let ticks = legend_ticks(501.4, 503.8, 600.0);
        assert!(ticks.len() >= 2);
        assert_eq!(elevation_label(ticks[0].0, 2.4), "503.8");
        assert!(legend_ticks(f32::NAN, 100.0, 200.0).is_empty());
        assert!(legend_ticks(500.0, 500.0, 200.0).is_empty());
    }
}
