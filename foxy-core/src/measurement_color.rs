//! Shared opaque RGB measurement spectrum and contrast correction.

// Keep measurement colours independent of the theme palette. Interpolate
// the saturated spectrum first; change its lightness only when the actual
// background requires it for legibility (including selected table rows).
fn luminance(c: [f32; 3]) -> f32 {
    let linear = |v: f32| {
        if v <= 0.04045 { v / 12.92 } else { ((v + 0.055) / 1.055).powf(2.4) }
    };
    0.2126 * linear(c[0]) + 0.7152 * linear(c[1]) + 0.0722 * linear(c[2])
}

fn contrast_ratio(a: f32, b: f32) -> f32 {
    (a.max(b) + 0.05) / (a.min(b) + 0.05)
}

/// Contrast of the opaque foreground/background passed to the renderer.
pub fn text_contrast(foreground: [f32; 3], background: [f32; 3]) -> f32 {
    contrast_ratio(luminance(foreground), luminance(background))
}

fn mix_rgb(a: [f32; 3], b: [f32; 3], t: f32) -> [f32; 3] {
    if t <= 0.0 { return a; }
    if t >= 1.0 { return b; }
    [a[0] + (b[0] - a[0]) * t, a[1] + (b[1] - a[1]) * t, a[2] + (b[2] - a[2]) * t]
}

/// Shared saturated green/yellow/orange/red scale for HDOP and distance.
/// The stops are at 0, 0.5, 0.75 and 1; text colours are fully opaque.
/// Preserve the original hue whenever it already has sufficient contrast.
pub fn measurement_color(fraction: f32, background: [f32; 3]) -> [f32; 3] {
    let green = [0.0, 220.0 / 255.0, 64.0 / 255.0];
    let yellow = [1.0, 224.0 / 255.0, 0.0];
    let orange = [1.0, 136.0 / 255.0, 0.0];
    let red = [1.0, 48.0 / 255.0, 48.0 / 255.0];
    let t = fraction.clamp(0.0, 1.0);
    let base = if t <= 0.5 {
        mix_rgb(green, yellow, t * 2.0)
    } else if t <= 0.75 {
        mix_rgb(yellow, orange, (t - 0.5) * 4.0)
    } else {
        mix_rgb(orange, red, (t - 0.75) * 4.0)
    };

    const MIN_CONTRAST: f32 = 4.5;
    let bg = luminance(background);
    let contrast = |color| contrast_ratio(luminance(color), bg);
    if contrast(base) >= MIN_CONTRAST { return base; }

    // Black or white always provides at least 4.5:1 on an opaque background.
    // Prefer a darker shade where possible: it preserves saturation. Search
    // for the smallest adjustment instead of selecting a pastel endpoint.
    let endpoint = if contrast([0.0; 3]) >= MIN_CONTRAST {
        [0.0; 3]
    } else {
        [1.0; 3]
    };
    let (mut lo, mut hi) = (0.0, 1.0);
    for _ in 0..16 {
        let mid = (lo + hi) * 0.5;
        if contrast(mix_rgb(base, endpoint, mid)) >= MIN_CONTRAST {
            hi = mid;
        } else {
            lo = mid;
        }
    }
    mix_rgb(base, endpoint, hi)
}

/// Quantize for GUI backends that store 8-bit channels. A nearest-channel
/// rounding can slightly reduce a corrected colour's contrast, so move the
/// quantized result toward the appropriate endpoint until it is readable.
pub fn measurement_color_u8(fraction: f32, background: [u8; 3]) -> [u8; 3] {
    let bg = background.map(|v| f32::from(v) / 255.0);
    let mut rgb = measurement_color(fraction, bg).map(|v| (v * 255.0).round() as u8);
    let darken = text_contrast([0.0; 3], bg) >= 4.5;
    while text_contrast(rgb.map(|v| f32::from(v) / 255.0), bg) < 4.5 {
        rgb = rgb.map(|v| if darken { v.saturating_sub(1) } else { v.saturating_add(1) });
    }
    rgb
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn desktop_search_surfaces_have_readable_distance_colors() {
        for bg8 in [[250; 3], [32; 3]] {
            let bg = bg8.map(|v| f32::from(v) / 255.0);
            for i in 0..=100 {
                let rgb = measurement_color(i as f32 / 100.0, bg);
                assert!(text_contrast(rgb, bg) >= 4.499);
                let rgb8 = measurement_color_u8(i as f32 / 100.0, bg8);
                assert!(text_contrast(rgb8.map(|v| f32::from(v) / 255.0), bg) >= 4.5);
            }
        }
    }
}
