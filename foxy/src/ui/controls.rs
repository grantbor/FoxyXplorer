use iced::widget::{button, container, text, tooltip, Button};
use iced::{Alignment, Color, Element, Length, Theme};
use crate::{App, Message};

/// Оборачивает элемент в тултип с подсказкой снизу и системным стилем.
pub fn with_tooltip<'a>(
    content: impl Into<Element<'a, Message>>,
    tooltip_text: impl Into<String>,
) -> Element<'a, Message> {
    tooltip(
        content,
        container(text(tooltip_text.into()))
            .padding([4, 8])
            .style(|theme: &Theme| {
                let palette = theme.extended_palette();
                container::Style {
                    background: Some(palette.background.weak.color.into()),
                    text_color: Some(palette.background.weak.text),
                    border: iced::Border {
                        color: palette.background.strong.color,
                        width: 1.0,
                        radius: 4.0.into(),
                    },
                    ..Default::default()
                }
            }),
        iced::widget::tooltip::Position::Bottom,
    )
    .into()
}

// Keep the same trailing button in the toolbar and sidebar search fields.
// A placeholder of the same size keeps layout stable when the query is empty.
pub(crate) fn search_clear_button<'a>(visible: bool, on_clear: Message) -> Element<'a, Message> {
    if !visible {
        return iced::widget::Space::new().width(Length::Fixed(22.0))
            .height(Length::Fixed(22.0)).into();
    }
    button(container(lucide_iced::themed_icon(lucide_iced::bytes::CIRCLE_X, 14.0))
        .center_x(Length::Fill).center_y(Length::Fill))
        .width(Length::Fixed(22.0)).height(Length::Fixed(22.0)).padding(0)
        .style(crate::ui::styles::button).on_press(on_clear).into()
}

impl App {
    // =========================================================
    // Основные кнопки
    // =========================================================
    pub fn btn<'a>(&'a self, label: impl Into<String>) -> Button<'a, Message> {
        button(text(label.into()))
            .padding(crate::ui::styles::button_padding())
            .style(crate::ui::styles::button_primary)
    }

    pub fn btn_secondary<'a>(&'a self, label: impl Into<String>) -> Button<'a, Message> {
        button(text(label.into()))
            .padding(crate::ui::styles::button_padding())
            .style(crate::ui::styles::button)
    }

    // =========================================================
    // Кнопки с иконками Lucide
    // =========================================================
    pub fn icon_button<'a>(&'a self, icon: &'static [u8], msg: Message) -> Button<'a, Message> {
        button(
            container(lucide_iced::themed_icon(icon, 20.0))
                .width(Length::Fill)
                .height(Length::Fill)
                .center_x(Length::Fill)
                .center_y(Length::Fill),
        )
        .width(Length::Fixed(32.0))
        .height(Length::Fixed(32.0))
        .padding(0)
        .style(crate::ui::styles::button)
        .on_press(msg)
    }

    pub fn icon_button_disabled<'a>(&'a self, icon: &'static [u8]) -> Button<'a, Message> {
        button(
            container(lucide_iced::themed_icon(icon, 20.0))
                .width(Length::Fill)
                .height(Length::Fill)
                .center_x(Length::Fill)
                .center_y(Length::Fill),
        )
        .width(Length::Fixed(32.0))
        .height(Length::Fixed(32.0))
        .padding(0)
        .style(crate::ui::styles::button)
    }

    // =========================================================
    // Кнопка-переключатель (оранжевая при активном, цвет темы при неактивном)
    // =========================================================
    pub fn icon_toggle_button<'a>(
        &'a self,
        icon: &'static [u8],
        active: bool,
        msg: Message,
    ) -> Button<'a, Message> {
        let icon_widget = lucide_iced::themed_icon(icon, 20.0);

        button(
            container(icon_widget)
                .width(Length::Fill)
                .height(Length::Fill)
                .center_x(Length::Fill)
                .center_y(Length::Fill),
        )
        .width(Length::Fixed(32.0))
        .height(Length::Fixed(32.0))
        .padding(0)
        .style(move |theme: &Theme, status| {
            let mut style = crate::ui::styles::button(theme, status);
            if active {
                style.text_color = Color::from_rgb8(255, 102, 0);
            }
            style
        })
        .on_press(msg)
    }

    // =========================================================
    // Кнопка-действие (иконка без состояния)
    // =========================================================
    pub fn icon_action_button<'a>(
        &'a self,
        icon: &'static [u8],
        msg: Message,
    ) -> Button<'a, Message> {
        let themed = lucide_iced::themed_icon(icon, 20.0);

        button(
            container(themed)
                .width(Length::Fill)
                .height(Length::Fill)
                .center_x(Length::Fill)
                .center_y(Length::Fill),
        )
        .width(Length::Fixed(32.0))
        .height(Length::Fixed(32.0))
        .padding(0)
        .style(crate::ui::styles::button)
        .on_press(msg)
    }

    // =========================================================
    // Кнопка видимости (глаз / перечёркнутый глаз)
    // =========================================================
    pub fn visibility_button<'a>(
        &'a self,
        is_visible: bool,
        msg: Message,
    ) -> Button<'a, Message> {
        let icon = if is_visible {
            lucide_iced::bytes::EYE
        } else {
            lucide_iced::bytes::EYE_CLOSED
        };

        button(
            container(lucide_iced::themed_icon(icon, 16.0))
                .width(Length::Fill)
                .height(Length::Fill)
                .center_x(Length::Fill)
                .center_y(Length::Fill),
        )
        .width(Length::Fixed(24.0))
        .height(Length::Fixed(24.0))
        .padding(0)
        .style(crate::ui::styles::button)
        .on_press(msg)
    }

    // =========================================================
    // Элемент списка (строка, которая подсвечивается при выделении)
    // =========================================================
    pub fn list_item<'a>(
        &'a self,
        icon: &'static [u8],
        label: &str,
        is_selected: bool,
        msg: Message,
    ) -> Element<'a, Message> {
        let content = label.to_string();

        let style = move |theme: &Theme, status| {
            let palette = theme.extended_palette();

            let (bg, text_color) = if is_selected {
                (Some(palette.primary.weak.color.into()), palette.primary.weak.text)
            } else {
                match status {
                    iced::widget::button::Status::Hovered => (
                        Some(palette.background.weak.color.into()),
                        palette.background.weak.text,
                    ),
                    _ => (None, palette.background.base.text),
                }
            };

            iced::widget::button::Style {
                background: bg,
                text_color,
                border: iced::Border {
                    radius: 4.0.into(),
                    ..Default::default()
                },
                ..Default::default()
            }
        };

        button(
            container(
                iced::widget::row![
                    lucide_iced::themed_icon(icon, 16.0),
                    text(content)
                        .wrapping(iced::widget::text::Wrapping::None)
                        .size(14),
                ]
                .spacing(8)
                .align_y(Alignment::Center),
            )
            .width(Length::Fill)
            .align_x(Alignment::Start),
        )
        .on_press(msg)
        .width(Length::Fill)
        .padding([4, 8])
        .style(style)
        .into()
    }
}
