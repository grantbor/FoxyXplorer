//! Modal UI for downloading a complete map kit.
use iced::{Alignment, Color, Element, Length, Theme};
use iced::widget::{column, container, row, text, text_input, progress_bar, Space};
use crate::{App, Message, kit_download::{Stage, ProgressSnapshot, ProgressPhase}, t};

impl App {
    pub(crate) fn view_kit_download_modal<'a>(&'a self, input: &'a str, stage: Stage,
        error: Option<&'a str>, progress: ProgressSnapshot) -> Element<'a, Message> {
        let editable = stage == Stage::Input;
        let mut field = text_input("https://maps.lizaalert.ru/maps/.../", input)
            .padding(crate::ui::styles::input_padding())
            .style(crate::ui::styles::text_input);
        if editable {
            field = field.on_input(Message::KitDownloadInput);
            if !input.trim().is_empty() { field = field.on_submit(Message::KitDownloadStart); }
        }
        let mut content = column![text(t!("kit_download_title")).size(21)].spacing(12);
        if stage == Stage::Downloading || stage == Stage::Choosing {
            let phase = if stage == Stage::Choosing { t!("kit_download_choose") }
            else if progress.cancelled { t!("kit_download_cancelling") } else {
                match progress.phase {
                    ProgressPhase::Scanning => t!("kit_download_scan"),
                    ProgressPhase::Downloading => t!("kit_download_transfer"),
                    ProgressPhase::Extracting => t!("kit_download_extract"),
                    ProgressPhase::Publishing => t!("kit_download_publish"),
                }
            };
            content = content.push(text(phase))
                .push(progress_bar(0.0..=100.0, progress.percent())
                    .length(Length::Fill).girth(Length::Fixed(28.0)));
            if stage == Stage::Downloading {
                let detail = if progress.pending_directories > 0 {
                    crate::tf!("kit_download_progress_discovering", done = progress.completed,
                        total = progress.files, mib = format!("{:.1}", progress.bytes as f64 / 1_048_576.0))
                } else {
                    crate::tf!("kit_download_progress", done = progress.completed,
                        total = progress.files, percent = format!("{:.0}", progress.percent().floor()),
                        mib = format!("{:.1}", progress.bytes as f64 / 1_048_576.0))
                };
                content = content.push(text(detail).size(14));
            }
        } else {
            content = content.push(text(t!("kit_download_prompt"))).push(field);
            if stage == Stage::Checking {
                content = content.push(text(t!("kit_download_checking")).size(14));
            }
        }
        if let Some(error) = error {
            content = content.push(text(error).size(14).color(Color::from_rgb8(210, 80, 65)));
        }
        let mut start = self.btn(t!("kit_download_start"));
        let mut close = self.btn_secondary(if stage == Stage::Downloading { t!("kit_download_cancel") } else { t!("kit_download_close") });
        if editable {
            close = close.on_press(Message::CloseKitDownload);
            if !input.trim().is_empty() { start = start.on_press(Message::KitDownloadStart); }
        } else if stage == Stage::Downloading && !progress.cancelled {
            close = close.on_press(Message::CloseKitDownload);
        }
        content = content.push(row![Space::new().width(Length::Fill), start, close]
            .spacing(8).align_y(Alignment::Center));
        container(content.padding(20)).width(Length::Fixed(580.0))
            .style(|theme: &Theme| {
                let palette = theme.extended_palette();
                container::Style {
                    background: Some(palette.background.base.color.into()),
                    border: iced::Border { color: palette.background.strong.color, width: 1.0, radius: 6.0.into() },
                    ..Default::default()
                }
            }).into()
    }
}
