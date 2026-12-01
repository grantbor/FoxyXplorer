//! FoxySync: device pairing, LAN contact, incoming geographic file counters.
use iced::widget::{button, column, container, pick_list, row, text, text_input, Space};
use iced::{Alignment, Color, Element, Length, Theme};

use crate::{App, Message};
use crate::foxysync::{Phase, Role};

impl App {
    pub(crate) fn foxysync_toolbar_button(&self) -> Element<'_, Message> {
        let phase = self.sync_phase;
        let icon = lucide_iced::themed_icon(lucide_iced::bytes::FOLDER_SYNC, 20.0);
        button(
            container(icon)
                .width(Length::Fill)
                .height(Length::Fill)
                .center_x(Length::Fill)
                .center_y(Length::Fill)
        )
        .width(Length::Fixed(32.0))
        .height(Length::Fixed(32.0))
        .padding(0)
        .style(move |theme: &Theme, status| {
            let mut style = crate::ui::styles::button(theme, status);
            if phase == Phase::Connected { style.text_color = Color::from_rgb8(235, 137, 38); }
            else if phase != Phase::Off { style.text_color = Color::from_rgb8(48, 132, 235); }
            style
        })
        .on_press(Message::OpenFoxySync)
        .into()
    }

    pub(crate) fn view_foxysync_modal(&self) -> Element<'_, Message> {
        let active = self.sync_phase != Phase::Off;
        let kit = self.last_kit.as_ref()
            .map_or_else(|| "Комплект не открыт".to_owned(),
                |p| p.display().to_string());
        let heading = row![
            text("FoxySync").size(21),
            Space::new().width(Length::Fill),
            self.icon_button(lucide_iced::bytes::X, Message::CloseFoxySync),
        ].spacing(10).align_y(Alignment::Center);

        let state = match self.sync_phase {
            Phase::Off => "Выключен",
            Phase::Waiting => if self.sync_role == Role::Coordinator { "Ожидание ОК" } else { "Ожидание координатора" },
            Phase::Pairing => "Сопряжение компьютеров — требуется подтверждение",
            Phase::Connected => "Есть контакт",
            Phase::Lost => "Разрыв связи — пытаемся восстановить соединение",
        };
        let mut content = column![
            heading,
            text(state).size(16).color(match self.sync_phase {
                Phase::Connected => Color::from_rgb8(235, 137, 38),
                Phase::Off => Color::from_rgb8(150, 150, 150),
                Phase::Lost => Color::from_rgb8(200, 70, 60),
                _ => Color::from_rgb8(48, 132, 235),
            }),
            text(format!("Комплект: {kit}")).size(12),
            row![
                text("Роль:").width(Length::Fixed(145.0)),
                pick_list(
                    [Role::Cartographer, Role::Coordinator],
                    Some(self.sync_role),
                    Message::FoxySyncRoleSelected,
                )
                .padding(crate::ui::styles::button_padding())
                .style(crate::ui::styles::pick_list),
            ].spacing(8).align_y(Alignment::Center),
        ].spacing(14);

        if self.sync_role == Role::Cartographer {
            content = content.push(row![
                text("IP координатора:").width(Length::Fixed(145.0)),
                text_input("Автопоиск; при необходимости IP", &self.sync_peer_ip)
                    .on_input(Message::FoxySyncPeerIpChanged)
                    .padding(crate::ui::styles::input_padding())
                    .style(crate::ui::styles::text_input),
            ].spacing(8).align_y(Alignment::Center));
        } else {
            let address: Element<'_, Message> = if active {
                if let Some(ip) = self.sync_selected_ip {
                    row![text(ip.to_string()).size(15),
                        self.btn_secondary(crate::t!("msg_0316"))
                            .on_press(Message::FoxySyncCopyIp(ip)),
                    ].spacing(12).align_y(Alignment::Center).into()
                } else {
                    text("IPv4-адрес не найден").size(15).into()
                }
            } else {
                pick_list(self.sync_local_ips.clone(), self.sync_selected_ip,
                    Message::FoxySyncLocalIpSelected)
                    .placeholder("IPv4-адрес не найден")
                    .padding(crate::ui::styles::button_padding())
                    .style(crate::ui::styles::pick_list).into()
            };
            content = content.push(row![
                text("Мой IP-адрес:").width(Length::Fixed(145.0)),
                address,
            ].spacing(8).align_y(Alignment::Center));
        }

        if active {
            let exchange = match self.sync_exchange_count {
                Some(count) => format!("{count} файлов в 2OK"),
                None => "2OK: обмен приостановлен".to_owned(),
            };
            content = content.push(text(format!(
                "Локально: {} геофайлов, {exchange}", self.sync_track_count,
            )).size(12));
        }
        if let Some(service) = &self.sync_service {
            let snapshot = service.snapshot();
            if !snapshot.recent_events.is_empty() {
                content = content.push(text("Последние события обмена:").size(12));
                for (_, message) in snapshot.recent_events.iter().rev().take(5) {
                    content = content.push(text(message.clone()).size(12));
                }
            }
            if let Some(code) = snapshot.code {
                content = content.push(text(format!("Код подтверждения: {code}"))
                    .size(24).color(Color::from_rgb8(48, 132, 235)));
                content = content.push(text("Сравните этот код на ОБЕИХ машинах. "
                    .to_owned() + "Подтверждайте только при полном совпадении.")
                    .size(12));
                content = content.push(self.btn("Коды совпали — подтвердить")
                    .on_press(Message::FoxySyncConfirmPair));
            }
        }
        if let Some(error) = &self.sync_error {
            if self.sync_phase != Phase::Connected {
                content = content.push(text(error).color(Color::from_rgb8(200, 70, 60)));
            }
        }
        if !active && crate::foxysync::network::has_peer() {
            if self.sync_reset_armed {
                content = content.push(text("Внимание: потребуется повторно сверить код на обеих машинах.").size(12));
                content = content.push(self.btn_secondary("Подтверждаю сброс привязки")
                    .on_press(Message::FoxySyncResetConfirm));
            } else {
                content = content.push(self.btn_secondary("Сбросить привязку к компьютеру")
                    .on_press(Message::FoxySyncResetArm));
            }
        }
        content = content.push(row![
            Space::new().width(Length::Fill),
            if active {
                self.btn_secondary("Отключить").on_press(Message::FoxySyncStop)
            } else {
                self.btn("Старт").on_press(Message::FoxySyncStart)
            },
            self.btn_secondary("Закрыть").on_press(Message::CloseFoxySync),
        ].spacing(10).align_y(Alignment::Center));

        container(content.padding(20))
            .width(Length::Fixed(580.0))
            .style(|theme: &Theme| {
                let palette = theme.extended_palette();
                container::Style {
                    background: Some(palette.background.base.color.into()),
                    border: iced::Border {
                        color: palette.background.strong.color,
                        width: 1.0,
                        radius: 6.0.into(),
                    },
                    ..Default::default()
                }
            }).into()
    }
}
