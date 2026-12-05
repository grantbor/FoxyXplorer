use iced::widget::{column, container, progress_bar, row, scrollable, text, text_input, Space};
use iced::{Alignment, Element, Length, Theme};
use crate::{App, FtpKind, Message, Modal};

pub(super) fn ftp_log(snapshot: &crate::foxyupload::Snapshot, height: f32) -> Element<'static, Message> {
    let mut lines = column![].spacing(3).width(Length::Fill);
    for line in &snapshot.log {
        lines = lines.push(text(line.clone()).size(12).font(iced::Font::MONOSPACE));
    }
    column![text(crate::t!("ftp_log_heading")).size(12),
        scrollable(lines).height(Length::Fixed(height)).width(Length::Fill)]
        .spacing(4).into()
}

impl App {
    pub(crate) fn view_ftp_modal(&self) -> Element<'_, Message> {
        let header = text("FoxyUpload · FTP").size(20);
        let mut body = column![header].spacing(12);
        match self.modal.as_ref() {
            Some(Modal::FtpConfirm { kind, folder, has_grid }) => {
                let operation = match kind {
                    FtpKind::Tracks => format!("{}: {} PLT", crate::t!("msg_0204"), self.selection.tracks.len()),
                    FtpKind::WaypointsNew(path) => format!("{}: {}", crate::t!("msg_0297"), path.file_name().unwrap_or_default().to_string_lossy()),
                    FtpKind::WaypointsAppend(path) => format!("WPT+: {}", path.file_name().unwrap_or_default().to_string_lossy()),
                };
                body = body.push(text(operation));
                body = body.push(text(format!("{}: {}", crate::t!("msg_0318"), self.ftp_local_dir().display())));
                body = body.push(row![
                    text(crate::t!("msg_0299")).width(105),
                    text_input(crate::t!("msg_0300"), folder)
                        .on_input(Message::FtpFolderChanged)
                        .padding(crate::ui::styles::input_padding())
                        .style(crate::ui::styles::text_input)
                        .width(Length::Fill),
                ].align_y(Alignment::Center).spacing(8));
                if *has_grid {
                    body = body.push(text(crate::t!("msg_0301")).size(12));
                } else {
                    body = body.push(text(crate::t!("msg_0638")).size(12));
                }
                body = body.push(text(crate::t!("msg_0302")).size(12));
                body = body.push(row![
                    Space::new().width(Length::Fill),
                    self.btn(crate::t!("msg_0303")).on_press(Message::FtpStart),
                    self.btn_secondary(crate::t!("msg_0152")).on_press(Message::FtpClose),
                ].spacing(8));
            }
            Some(Modal::FtpProgress) => {
                if let Some(job) = &self.ftp_job {
                    let snapshot = job.snapshot();
                    body = body.push(text(if snapshot.cancelled { crate::t!("ftp_cancelling") }
                        else { crate::t!("msg_0304") }).size(14));
                    body = body.push(text(crate::tf!("ftp_progress_count", done = snapshot.completed,
                        total = snapshot.total, seconds = snapshot.elapsed.as_secs())).size(13));
                    body = body.push(progress_bar(0.0..=snapshot.total.max(1) as f32, snapshot.completed as f32));
                    body = body.push(ftp_log(&snapshot, (self.window_size.height - 310.0).clamp(70.0, 360.0)));
                    body = body.push(text(crate::t!("ftp_cancel_warning")).size(12));
                    body = body.push(row![self.btn_secondary(crate::t!("ftp_copy_log")).on_press(Message::FtpCopyLog),
                        Space::new().width(Length::Fill),
                        self.btn_secondary(crate::t!("msg_0152"))
                            .on_press_maybe((!snapshot.cancelled).then_some(Message::FtpCancel))].spacing(8));
                }
            }
            Some(Modal::FtpResult(report, snapshot)) => {
                body = body.push(text(format!("{}: {} / {}", crate::t!("msg_0306"), report.uploaded, snapshot.total)));
                if report.skipped_grid {
                    body = body.push(text(crate::t!("msg_0307")));
                }
                if report.cancelled {
                    body = body.push(text(crate::t!("ftp_cancelled")));
                    body = body.push(text(crate::t!("ftp_cancel_warning")).size(12));
                } else if report.failures.is_empty() {
                    body = body.push(text(crate::t!("msg_0308")));
                }
                if !report.failures.is_empty() {
                    body = body.push(text(format!("{}: {}. {}",
                        crate::t!("msg_0309"), report.failures.len(), crate::t!("msg_0310"))));
                    let mut errors = column![].spacing(6);
                    for f in &report.failures {
                        errors = errors.push(text(format!("{}: {}", f.file.display(), f.error)).size(12));
                    }
                    body = body.push(scrollable(errors).height(Length::Fixed(80.0)));
                }
                if report.cancelled || !report.failures.is_empty() {
                    if self.last_kit.as_ref().is_some_and(|kit| kit.is_dir()) {
                        body = body.push(text(crate::t!("msg_0311")).size(12));
                    } else {
                        body = body.push(text(format!("{}: {}", crate::t!("msg_0318"), self.ftp_local_dir().display())).size(12));
                    }
                }
                body = body.push(ftp_log(snapshot, (self.window_size.height - 380.0).clamp(70.0, 300.0)));
                body = body.push(row![
                    self.btn_secondary(crate::t!("ftp_copy_log")).on_press(Message::FtpCopyLog),
                    Space::new().width(Length::Fill),
                    self.btn_secondary(crate::t!("msg_0133")).on_press(Message::FtpClose),
                ].spacing(8));
            }
            _ => {}
        }
        container(body.padding(20))
            .width(Length::Fixed(if matches!(&self.modal, Some(Modal::FtpConfirm { .. })) { 510.0 }
                else { (self.window_size.width - 30.0).clamp(300.0, 760.0) }))
            .style(|theme: &Theme| {
                let pal = theme.extended_palette();
                container::Style {
                    background: Some(pal.background.base.color.into()),
                    border: iced::Border { color: pal.background.strong.color, width: 1.0, radius: 6.0.into() },
                    ..Default::default()
                }
            })
            .into()
    }
}
