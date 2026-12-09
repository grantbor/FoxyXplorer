//! FoxyXplorer widget styling based solely on iced::Theme (iced 0.14).
//! Avoid storing a second independent theme state in App.
use iced::{Color, Padding, Theme};


pub(crate) const fn border_radius() -> f32 { 4.0 }
pub(crate) fn button_padding() -> Padding { Padding::from([5, 10]) }
pub(crate) fn input_padding() -> Padding { Padding::from([6, 10]) }

pub(crate) fn button(theme: &Theme, status: iced::widget::button::Status) -> iced::widget::button::Style {
    let mut style = iced::widget::button::secondary(theme, status);
    style.border.radius = border_radius().into();
    style
}
pub(crate) fn button_primary(theme: &Theme, status: iced::widget::button::Status) -> iced::widget::button::Style {
    let mut style = iced::widget::button::primary(theme, status);
    style.border.radius = border_radius().into();
    style
}
pub(crate) fn text_input(theme: &Theme, status: iced::widget::text_input::Status) -> iced::widget::text_input::Style {
    let mut style = iced::widget::text_input::default(theme, status);
    style.border.radius = border_radius().into();
    style
}
pub(crate) fn pick_list(theme: &Theme, status: iced::widget::pick_list::Status) -> iced::widget::pick_list::Style {
    let mut style = iced::widget::pick_list::default(theme, status);
    style.border.radius = border_radius().into();
    style
}

// Keep measurement colours independent of the theme palette. Interpolate
// the saturated spectrum first; change its lightness only when the actual
// background requires it for legibility (including selected table rows).
fn luminance(c: Color) -> f32 {
    let linear = |v: f32| {
        if v <= 0.04045 { v / 12.92 } else { ((v + 0.055) / 1.055).powf(2.4) }
    };
    0.2126 * linear(c.r) + 0.7152 * linear(c.g) + 0.0722 * linear(c.b)
}

fn contrast_ratio(a: f32, b: f32) -> f32 {
    (a.max(b) + 0.05) / (a.min(b) + 0.05)
}

/// Contrast of the opaque foreground/background passed to the renderer.
pub(super) fn text_contrast(foreground: Color, background: Color) -> f32 {
    contrast_ratio(luminance(foreground), luminance(background))
}

fn mix_rgb(a: Color, b: Color, t: f32) -> Color {
    if t <= 0.0 { return a; }
    if t >= 1.0 { return b; }
    Color::from_rgb(a.r + (b.r - a.r) * t,
        a.g + (b.g - a.g) * t, a.b + (b.b - a.b) * t)
}

/// Shared saturated green/yellow/orange/red scale for HDOP and distance.
/// The stops are at 0, 0.5, 0.75 and 1; text colours are fully opaque.
/// Preserve the original hue whenever it already has sufficient contrast.
pub(crate) fn measurement_color(fraction: f32, background: Color) -> Color {
    let green = Color::from_rgb8(0, 220, 64);
    let yellow = Color::from_rgb8(255, 224, 0);
    let orange = Color::from_rgb8(255, 136, 0);
    let red = Color::from_rgb8(255, 48, 48);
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
    let endpoint = if contrast(Color::BLACK) >= MIN_CONTRAST {
        Color::BLACK
    } else {
        Color::WHITE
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

#[cfg(test)]
mod measurement_color_tests {
    use super::*;

    #[test]
    fn saturated_stops_are_not_lightened_on_dark_backgrounds() {
        for (t, rgb) in [
            (0.0, [0, 220, 64]), (0.5, [255, 224, 0]),
            (0.75, [255, 136, 0]), (1.0, [255, 48, 48]),
        ] {
            assert_eq!(measurement_color(t, Color::BLACK),
                Color::from_rgb8(rgb[0], rgb[1], rgb[2]));
        }
        // Green and yellow already have sufficient contrast on this dark
        // background and must not be changed into pastel colours.
        let bg = Color::from_rgb8(48, 52, 70);
        assert_eq!(measurement_color(0.0, bg), Color::from_rgb8(0, 220, 64));
        assert_eq!(measurement_color(0.5, bg), Color::from_rgb8(255, 224, 0));
    }

    #[test]
    fn opaque_measurement_colors_are_readable_on_all_theme_row_backgrounds() {
        for theme in Theme::ALL.iter() {
            let p = theme.extended_palette();
            let search_bg = match button(theme, iced::widget::button::Status::Active).background {
                Some(iced::Background::Color(color)) => color,
                _ => p.background.base.color,
            };
            for bg in [p.background.base.color, p.primary.weak.color, search_bg] {
                for i in 0..=100 {
                    let color = measurement_color(i as f32 / 100.0, bg);
                    assert_eq!(color.a, 1.0);
                    assert!(contrast_ratio(luminance(color), luminance(bg)) >= 4.499,
                        "{theme:?}, {bg:?}, {i}: {color:?}");
                }
            }
        }
    }
}
