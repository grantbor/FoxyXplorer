use iced::widget::{button, column, container, row, text, tooltip, Space};
use iced::{Alignment, Element, Length, Theme};
use crate::{App, Message};
use crate::ui::controls::with_tooltip;
use crate::AppTheme;
use crate::t;

impl App {
    pub(crate) fn view_top_toolbar(&self) -> Element<'_, Message> {
        let history_available = self.modal.is_none() && self.context_menu.is_none();
        let selection_available = self.map_object_actions_available();
        let has_objects = !self.selection.tracks.is_empty() || !self.selection.waypoints.is_empty();
        let has_visible = self.tracks.iter().any(|t| t.visible)
            || self.waypoints.iter().any(|w| w.visible);
        let action = |icon: &'static [u8], message: Message, enabled: bool, tip: &'static str| {
            with_tooltip(self.icon_button_disabled(icon).on_press_maybe(enabled.then_some(message)), tip)
        };
        // The extra buttons must not make the session/settings controls
        // unreachable on a small window. Keep the usual layout on wide screens.
        let narrow = self.window_size.width < 1450.0;
        let toolbar = row![
            with_tooltip(
                self.icon_button(lucide_iced::bytes::CLOUD_DOWNLOAD, Message::OpenKitDownload),
                t!("kit_download_title")
            ),
            with_tooltip(
                self.btn_secondary(t!("msg_0180")).on_press(Message::PickKit),
                t!("msg_0181")
            ),
            with_tooltip(
                self.btn_secondary(t!("msg_0182")).on_press(Message::PickTrack),
                t!("msg_0183")
            ),
            text(" | ").size(18),
            with_tooltip(
                self.icon_toggle_button(
                    lucide_iced::bytes::GRID_3X3,
                    self.show_grid,
                    Message::ToggleGrid,
                ),
                if self.show_grid { t!("msg_0184") } else { t!("msg_0185") }
            ),
            with_tooltip(
                self.icon_toggle_button(
                    lucide_iced::bytes::GRIP,
                    self.show_labels,
                    Message::ToggleLabels,
                ),
                if self.show_labels { t!("msg_0186") } else { t!("msg_0187") }
            ),
            with_tooltip(
                self.icon_toggle_button(
                    lucide_iced::bytes::GRID_2X2,
                    self.show_utm_grid,
                    Message::ToggleUtmGrid,
                ),
                if self.show_utm_grid { t!("utm_grid_hide") } else { t!("utm_grid_show") }
            ),
            with_tooltip(
                self.icon_toggle_button(
                    lucide_iced::bytes::MAP_PIN,
                    self.show_wiki && !self.wiki_points.is_empty(),
                    Message::ToggleWiki,
                ),
                if self.wiki_points.is_empty() {
                    t!("msg_0243")
                } else if self.show_wiki {
                    t!("msg_0244")
                } else {
                    t!("msg_0245")
                }
            ),
            with_tooltip(
                self.icon_toggle_button(
                    lucide_iced::bytes::MAP_PINNED,
                    self.wikimapia.enabled, Message::ToggleWikimapia,
                ),
                if self.wikimapia.enabled { t!("wm_hide") } else { t!("wm_show") }
            ),
            with_tooltip(
                self.icon_toggle_button(
                    lucide_iced::bytes::RULER,
                    self.show_area_labels,
                    Message::ToggleAreaLabels,
                ),
                if self.show_area_labels { t!("area_labels_hide") } else { t!("area_labels_show") }
            ),
            with_tooltip(
                self.icon_toggle_button(
                    lucide_iced::bytes::MOUNTAIN,
                    self.dem.enabled,
                    Message::ToggleDem,
                ),
                if self.dem.enabled { t!("msg_0615") } else { t!("msg_0616") }
            ),
            with_tooltip(
                self.icon_toggle_button(
                    lucide_iced::bytes::PALETTE,
                    !matches!(&self.track_display_mode, crate::track_display::Mode::Properties),
                    Message::CycleTrackDisplay,
                ),
                match &self.track_display_mode {
                    crate::track_display::Mode::Properties => t!("track_display_properties"),
                    crate::track_display::Mode::Rainbow(_) => t!("track_display_rainbow"),
                    crate::track_display::Mode::Chronology => t!("track_display_chronology"),
                }
            ),
            with_tooltip(
                self.icon_action_button(
                    lucide_iced::bytes::FULLSCREEN,
                    Message::Fit,
                ),
                t!("msg_0188")
            ),
            text(" | ").size(18),
            action(lucide_iced::bytes::UNDO_2, Message::UndoEdit,
                history_available && (!self.undo_stack.is_empty() || self.area_edit.is_some()),
                t!("toolbar_undo")),
            action(lucide_iced::bytes::REDO_2, Message::RedoEdit,
                history_available && !self.redo_stack.is_empty(), t!("toolbar_redo")),
            action(lucide_iced::bytes::SQUARE_DASHED_PLUS, Message::SelectAllMapObjects,
                selection_available && has_visible, t!("toolbar_select_all")),
            action(lucide_iced::bytes::SQUARE_DASHED_X, Message::ClearMapSelection,
                selection_available && (has_objects || !self.selection.points.is_empty()),
                t!("toolbar_clear_selection")),
            Space::new().width(Length::Fixed(8.0)),
            action(lucide_iced::bytes::TRASH, Message::DeleteSelectedMapObjects,
                selection_available && has_objects, t!("toolbar_delete_selected")),
            Space::new().width(Length::Fixed(if narrow { 16.0 } else { 40.0 })),
            self.view_global_search(narrow),
            // Restore the original right-aligned session/settings group.
            // A fill spacer is unsuitable inside a horizontal scrollable.
            Space::new().width(if narrow { Length::Fixed(8.0) } else { Length::Fill }),

            with_tooltip(
                self.icon_button(lucide_iced::bytes::FOLDER_OPEN, Message::LoadSessionPrompt),
                t!("msg_0190")
            ),
            with_tooltip(
                self.icon_button(lucide_iced::bytes::SAVE, Message::SaveSessionAs),
                t!("msg_0191")
            ),
            container(Space::new().width(Length::Fixed(8.0))),   // отступ
            with_tooltip(
                self.icon_button(lucide_iced::bytes::ERASER, Message::ConfirmClearAll),
                t!("msg_0192")
            ),
            text(" | ").size(18),     
            with_tooltip(
                self.icon_button(
                    if self.current_theme == AppTheme::Dark {
                        lucide_iced::bytes::SUN
                    } else {
                        lucide_iced::bytes::MOON
                    },
                    Message::ToggleTheme,
                ),
                t!("msg_0189"),
            ),
            // FoxySync: theme colour when off, blue when locally prepared.
            with_tooltip(
                self.foxysync_toolbar_button(),
                "FoxySync · связь Координатора и ОК"
            ),
            // FoxyDrop
            with_tooltip(
                self.icon_toggle_button(
                    lucide_iced::bytes::DOWNLOAD,
                    self.drop_phase == crate::foxydrop::Phase::Running,
                    Message::OpenFoxyDrop,
                ),
                match self.drop_phase {
                    crate::foxydrop::Phase::Running => t!("msg_0239"),
                    crate::foxydrop::Phase::Starting => t!("msg_0240"),
                    crate::foxydrop::Phase::Stopping => t!("msg_0241"),
                    crate::foxydrop::Phase::Stopped => t!("msg_0242"),
                },
            ),
            with_tooltip(
                self.icon_button(lucide_iced::bytes::SETTINGS, Message::OpenSettings),
                         t!("msg_0202")
            ),
            with_tooltip(
                button(
                    container(
                        iced::widget::svg(iced::widget::svg::Handle::from_memory(crate::ICON_SVG))
                            .width(Length::Fixed(22.0))
                            .height(Length::Fixed(22.0))
                    )
                    .center_x(Length::Fill)
                    .center_y(Length::Fill)
                )
                .width(Length::Fixed(32.0))
                .height(Length::Fixed(32.0))
                .padding(0)
                .style(crate::ui::styles::button)
                .on_press(Message::OpenAbout),
                t!("msg_0179"),
            ),
            
        ]
        .spacing(if narrow { 4 } else { 6 })
        .align_y(Alignment::Center);
        if narrow {
            iced::widget::scrollable(toolbar).horizontal()
                .width(Length::Fill).height(Length::Shrink).into()
        } else {
            toolbar.into()
        }
    }

    pub(crate) fn view_tool_palette(&self) -> Element<'_, Message> {
        // Теперь функция принимает текст подсказки
        let make_tool_btn = |tool: crate::Tool, icon: &'static [u8], tooltip_text: &'static str| -> Element<'_, Message> {
            let is_active = self.active_tool == tool;
            
            let btn = button(
                container(lucide_iced::themed_icon(icon, 26.0))
                    .width(Length::Fill)
                    .height(Length::Fill)
                    .center_x(Length::Fill) 
                    .center_y(Length::Fill) 
            )
            .width(Length::Fixed(40.0))
            .height(Length::Fixed(40.0))
            .padding(0)
            .on_press(Message::SelectTool(tool));

            let styled_btn = if is_active {
                btn.style(crate::ui::styles::button_primary)
            } else {
                btn.style(crate::ui::styles::button)
            };

            // Оборачиваем в тултип (появляется справа)
            tooltip(
                styled_btn,
                container(text(tooltip_text)).padding([4, 8]).style(|theme: &Theme| {
                    let palette = theme.extended_palette();
                    container::Style {
                        background: Some(palette.background.weak.color.into()),
                        text_color: Some(palette.background.weak.text),
                        border: iced::Border { color: palette.background.strong.color, width: 1.0, radius: 4.0.into() },
                        ..Default::default()
                    }
                }),
                iced::widget::tooltip::Position::Right,
            ).into()
        };

        column![
            make_tool_btn(crate::Tool::Pan, lucide_iced::bytes::HAND, t!("msg_0193")),
            make_tool_btn(crate::Tool::SelectObjects, lucide_iced::bytes::MOUSE_POINTER, t!("msg_0194")),
            make_tool_btn(crate::Tool::SelectPoints, lucide_iced::bytes::MOUSE_POINTER_2, t!("msg_0195")),
            make_tool_btn(crate::Tool::DrawTrack, lucide_iced::bytes::PEN_TOOL, t!("msg_0196")),
            make_tool_btn(crate::Tool::Freehand, lucide_iced::bytes::PENCIL, t!("msg_0197")),
            make_tool_btn(crate::Tool::AddWaypoint, lucide_iced::bytes::CIRCLE_PLUS, t!("msg_0198")),
            make_tool_btn(crate::Tool::Circle, lucide_iced::bytes::RADIUS, t!("msg_0629")),
            make_tool_btn(crate::Tool::Polygon, lucide_iced::bytes::PENTAGON, t!("msg_0199")),
        ]
        .spacing(4)
        .padding([4, 4])
        .width(Length::Fixed(56.0))
        .into()
    }
}
