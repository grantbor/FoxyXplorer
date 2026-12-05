//! Modal UI for downloading a complete map kit.
use iced::{Alignment, Color, Element, Length, Theme};
use iced::widget::{checkbox, column, container, row, text, text_input, progress_bar, Space};
use crate::{App, Message, kit_download::{Stage, ProgressSnapshot, ProgressPhase}, t};

impl App {
    pub(crate) fn view_kit_download_modal<'a>(&'a self, input: &'a str, stage: Stage,
        error: Option<&'a str>, progress: ProgressSnapshot, ftp_available: bool, check_ftp: bool,
        ftp_offer: Option<&'a crate::kit_download::FtpOffer>,
        ftp_snapshot: Option<crate::foxyupload::Snapshot>) -> Element<'a, Message> {
        // Only a confirmed FTP transfer (or its final result) may display a journal.
        let ftp_snapshot = if stage == Stage::FtpFetching
            || (stage == Stage::FtpOffer && ftp_offer.is_some_and(|offer| offer.manifest.is_none())) {
            ftp_snapshot
        } else { None };
        let copy_log = || self.btn_secondary(t!("ftp_copy_log")).on_press(Message::KitDownloadCopyFtpLog);
        let log_height = (self.window_size.height - 330.0).clamp(70.0, 360.0);
        let editable = stage == Stage::Input;
        let mut field = text_input("https://maps.lizaalert.ru/maps/.../", input)
            .padding(crate::ui::styles::input_padding())
            .style(crate::ui::styles::text_input);
        if editable {
            field = field.on_input(Message::KitDownloadInput);
            if !input.trim().is_empty() { field = field.on_submit(Message::KitDownloadStart); }
        }
        let mut content = column![text(t!("kit_download_title")).size(21)].spacing(12);
        if stage == Stage::FtpOffer {
            if let Some(offer) = ftp_offer {
                content = content.push(text(offer.message.as_str()));
                let mut buttons = row![].spacing(8);
                if let Some(snapshot) = &ftp_snapshot {
                    content = content.push(super::ftp::ftp_log(snapshot, log_height));
                    buttons = buttons.push(copy_log());
                }
                buttons = buttons.push(Space::new().width(Length::Fill));
                if let Some(manifest) = &offer.manifest {
                    let mut load = self.btn(t!("kit_ftp_load"));
                    if ftp_available && manifest.counts() != (0, 0) {
                        load = load.on_press(Message::KitDownloadAcceptFtp);
                    }
                    buttons = buttons.push(load).push(self.btn_secondary(t!("kit_download_cancel")).on_press(Message::CloseKitDownload));
                } else {
                    buttons = buttons.push(self.btn_secondary(t!("kit_download_close")).on_press(Message::CloseKitDownload));
                }
                content = content.push(buttons.align_y(Alignment::Center));
            }
        } else if stage == Stage::FtpFetching {
            content = content.push(text(if progress.cancelled { t!("kit_download_cancelling") } else { t!("kit_ftp_fetching") }));
            let mut cancel = self.btn_secondary(t!("kit_download_cancel"));
            if !progress.cancelled { cancel = cancel.on_press(Message::CloseKitDownload); }
            let mut buttons = row![].spacing(8);
            if let Some(snapshot) = &ftp_snapshot {
                content = content.push(text(crate::tf!("ftp_progress_count", done = snapshot.completed,
                    total = snapshot.total, seconds = snapshot.elapsed.as_secs())).size(13));
                content = content.push(progress_bar(0.0..=snapshot.total.max(1) as f32, snapshot.completed as f32));
                content = content.push(super::ftp::ftp_log(snapshot, log_height));
                buttons = buttons.push(copy_log());
            }
            content = content.push(buttons.push(Space::new().width(Length::Fill)).push(cancel));
        } else if stage == Stage::Downloading || stage == Stage::Choosing {
            let phase = if stage == Stage::Choosing { t!("kit_download_choose") }
            else if progress.cancelled { t!("kit_download_cancelling") } else {
                match progress.phase {
                    ProgressPhase::Scanning => t!("kit_download_scan"),
                    ProgressPhase::Downloading => t!("kit_download_transfer"),
                    ProgressPhase::Extracting => t!("kit_download_extract"),
                    ProgressPhase::Publishing => t!("kit_download_publish"),
                    ProgressPhase::CheckingFtp => t!("kit_ftp_checking"),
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
            let mut check = checkbox(check_ftp && ftp_available).label(t!("kit_ftp_check"));
            if editable && ftp_available { check = check.on_toggle(Message::KitDownloadCheckFtp); }
            content = content.push(check);
            if !ftp_available { content = content.push(text(t!("kit_ftp_setup")).size(14)); }
            if stage == Stage::Checking {
                content = content.push(text(t!("kit_download_checking")).size(14));
            }
        }
        if let Some(error) = error {
            content = content.push(text(error).size(14).color(Color::from_rgb8(210, 80, 65)));
        }
        if !matches!(stage, Stage::FtpOffer | Stage::FtpFetching) {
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
        }
        container(content.padding(20)).width(Length::Fixed(if ftp_snapshot.is_some() {
            (self.window_size.width - 30.0).clamp(300.0, 760.0)
        } else { 580.0 }))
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
