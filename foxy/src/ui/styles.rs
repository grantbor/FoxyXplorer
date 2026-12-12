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

fn rgb(color: Color) -> [f32; 3] { [color.r, color.g, color.b] }

pub(super) fn text_contrast(foreground: Color, background: Color) -> f32 {
    foxy_core::measurement_color::text_contrast(rgb(foreground), rgb(background))
}

pub(crate) fn measurement_color(fraction: f32, background: Color) -> Color {
    let [r, g, b] = foxy_core::measurement_color::measurement_color(fraction, rgb(background));
    Color::from_rgb(r, g, b)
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
                    assert!(text_contrast(color, bg) >= 4.499,
                        "{theme:?}, {bg:?}, {i}: {color:?}");
                }
            }
        }
    }
}
