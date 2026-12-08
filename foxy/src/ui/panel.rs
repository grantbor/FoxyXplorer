use iced::widget::{
    column, container, mouse_area, row, scrollable, text, text_input, Space, stack,
};
use iced::{Alignment, Color, Element, Length};
use crate::{App, Message, ContextMenuItem, SidebarKind};
use crate::ui::controls::with_tooltip;
use crate::t;

/// Show the waypoint's wall-clock time in its recording region, not the
/// timezone of the computer where FoxyXplorer is running.
fn waypoint_panel_date_time(w: &crate::domain::Waypoint) -> (String, String) {
    let Some(utc) = w.time.filter(|t| t.is_finite()) else {
        return ("-".to_owned(), "-".to_owned());
    };

    // Imported WPT offsets must survive Save/Append. For GPX, timezone metadata
    // is set from the geographic location and timestamp during import. Legacy
    // sessions can still resolve an offset using the same offline lookup.
    let offset_minutes = w.utc_offset_minutes
        .or_else(|| w.timezone_id.as_deref()
            .and_then(|zone| crate::util::timezones::offset_for_zone(zone, utc)))
        .or_else(|| crate::util::timezones::at(w.lon, w.lat, utc)
            .map(|(_, offset)| offset))
        .unwrap_or(0); // If location cannot be resolved, show UTC rather than host local time.

    let local = utc + f64::from(offset_minutes) * 60.0;
    let (year, month, day, hour, minute, _, _) = geoio::time::parts(local);
    (
        format!("{year:04}-{month:02}-{day:02}"),
        format!("{hour:02}:{minute:02}"),
    )
}

// A passive label lets the mouse gesture decide between a click and a drag.
// A button would also emit SelectTrack/SelectWaypoint after a drag release.
fn sidebar_name_label(label: &str, selected: bool) -> Element<'_, Message> {
    container(text(label.to_owned())
        .wrapping(iced::widget::text::Wrapping::None)
        .size(14))
        .width(Length::Fill)
        .padding([4, 8])
        .style(move |theme: &iced::Theme| {
            let palette = theme.extended_palette();
            container::Style {
                background: selected.then(|| palette.primary.weak.color.into()),
                text_color: Some(if selected {
                    palette.primary.weak.text
                } else {
                    palette.background.base.text
                }),
                border: iced::Border { radius: 4.0.into(), ..Default::default() },
                ..Default::default()
            }
        })
        .into()
}

// The existing 2 px gap between rows is the drop target. Never draw over
// a row's name, and never change row heights while dragging.
fn sidebar_drop_gap(from: usize, to: usize) -> Option<usize> {
    if from == to { return None; }
    // move_to_index removes the source first. In the original list, its final
    // position is after the hovered row when moving down, before it otherwise.
    Some(if from < to { to + 1 } else { to })
}

// Which row should own hover events in a gap? A gap before the dragged row
// or directly after it would be a no-op and deliberately has no target.
fn sidebar_gap_target(source: usize, gap: usize, count: usize) -> Option<usize> {
    let target = if source < gap { gap.checked_sub(1)? } else { gap };
    (target < count && target != source).then_some(target)
}

// Keep the regular arrow while hovering rows; show a closed hand only
// once a real row drag has started (not just after mouse-down).
fn sidebar_drag_cursor(dragging: bool) -> iced::mouse::Interaction {
    if dragging {
        iced::mouse::Interaction::Grabbing
    } else {
        iced::mouse::Interaction::Idle
    }
}

fn sidebar_insertion_gap(visible: bool) -> Element<'static, Message> {
    container(Space::new().width(Length::Fill).height(Length::Fill))
        .width(Length::Fill)
        .height(Length::Fixed(crate::SIDEBAR_ROW_SPACING))
        .style(move |theme: &iced::Theme| container::Style {
            background: visible.then(|| theme.extended_palette().primary.strong.color.into()),
            ..Default::default()
        })
        .into()
}

// Separate the docked sections without changing their internal row spacing.
fn sidebar_section_separator() -> Element<'static, Message> {
    container(Space::new().width(Length::Fill).height(Length::Fill))
        .width(Length::Fill)
        .height(Length::Fixed(2.0))
        .style(|theme: &iced::Theme| container::Style {
            background: Some(theme.extended_palette().background.strong.color.into()),
            ..Default::default()
        })
        .into()
}

fn sidebar_section_title(icon: &'static [u8], title: String) -> Element<'static, Message> {
    row![
        lucide_iced::themed_icon(icon, 16.0),
        text(title).size(14),
    ].spacing(6).align_y(Alignment::Center).into()
}

// Shared by the search input and the visibility button in both layouts.
const SIDEBAR_CONTROL_HEIGHT: f32 = 28.0;
const SIDEBAR_SEARCH_LINE_HEIGHT: f32 = 16.0;

// Use a conservative viewport bound (the whole window) rather than the
// measured section height, which can change when a toolbar or panel changes.
// A full window above the reported offset also covers the native scrollbar
// clamping near the end of a shorter/reshaped list. Small lists stay intact.
const SIDEBAR_OVERSCAN: usize = 8;
const SIDEBAR_VIRTUAL_THRESHOLD: usize = 128;

fn sidebar_row_step() -> f32 {
    crate::SIDEBAR_ROW_HEIGHT + crate::SIDEBAR_ROW_SPACING
}

fn sidebar_visible_rows(count: usize, y: f32, window_height: f32) -> std::ops::Range<usize> {
    if count <= SIDEBAR_VIRTUAL_THRESHOLD || !window_height.is_finite() || window_height <= 0.0 {
        return 0..count;
    }
    let step = sidebar_row_step();
    let content_height = count as f32 * step + crate::SIDEBAR_ROW_SPACING;
    let y = if y.is_finite() { y.clamp(0.0, content_height) } else { 0.0 };
    let first = ((y - window_height).max(0.0) / step).floor() as usize;
    let end = ((y + window_height) / step).ceil() as usize;
    first.saturating_sub(SIDEBAR_OVERSCAN).min(count)
        ..end.saturating_add(SIDEBAR_OVERSCAN).min(count)
}

fn sidebar_space(rows: usize) -> Space {
    Space::new().height(Length::Fixed(rows as f32 * sidebar_row_step()))
}

// The query must already be lowercased. Share this predicate with range
// selection so the displayed rows and selectable rows cannot diverge.
pub(crate) fn sidebar_name_matches(name: &str, query: &str) -> bool {
    query.is_empty() || name.to_lowercase().contains(query)
}

// Avoid allocating a list of indices for the common, unfiltered case.
fn sidebar_filter_indices<'a>(names: impl Iterator<Item = &'a str>, query: &str) -> Option<Vec<usize>> {
    if query.is_empty() { return None; }
    Some(names.enumerate().filter_map(|(index, name)|
        sidebar_name_matches(name, query).then_some(index)).collect())
}

impl App {
    fn search_input<'a>(
        &'a self,
        placeholder: &'a str,
        value: &'a str,
        on_input: fn(String) -> Message,
        on_clear: Message,
    ) -> Element<'a, Message> {
        let mut pad = crate::ui::styles::input_padding();
        pad.right += 22.0;
        let vertical = (SIDEBAR_CONTROL_HEIGHT - SIDEBAR_SEARCH_LINE_HEIGHT) / 2.0;
        pad.top = vertical;
        pad.bottom = vertical;

        let input = text_input(placeholder, value)
            .padding(pad)
            .style(crate::ui::styles::text_input)
            .on_input(on_input)
            .size(12)
            .line_height(iced::widget::text::LineHeight::Absolute(iced::Pixels(SIDEBAR_SEARCH_LINE_HEIGHT)));

        // Второй слой stack! присутствует всегда — либо кнопка, либо пустышка.
        // Это стабилизирует дерево виджетов, и text_input не пересоздаётся.
        let trailing: Element<'a, Message> = if value.is_empty() {
            Space::new()
                .width(Length::Fixed(22.0))
                .height(Length::Fixed(22.0))
                .into()
        } else {
            iced::widget::button(
                iced::widget::container(
                    lucide_iced::themed_icon(lucide_iced::bytes::CIRCLE_X, 14.0)
                )
                .center_x(Length::Fill)
                .center_y(Length::Fill)
            )
            .width(Length::Fixed(22.0))
            .height(Length::Fixed(22.0))
            .padding(0)
            .style(crate::ui::styles::button)
            .on_press(on_clear)
            .into()
        };

        container(stack![
            input,
            container(trailing)
                .width(Length::Fill)
                .height(Length::Fill)
                .align_x(Alignment::End)
                .align_y(Alignment::Center)
                .padding([0, 3]),
        ])
        .width(Length::Fill)
        .height(Length::Fixed(SIDEBAR_CONTROL_HEIGHT))
        .align_y(Alignment::Center)
        .into()
    }

    fn sidebar_list_controls(&self, kind: SidebarKind) -> Element<'_, Message> {
        let (all_visible, toggle, hide_hint, show_hint, placeholder, query, change):
            (bool, Message, &str, &str, &str, &str, fn(String) -> Message) = match kind {
            SidebarKind::Tracks => (
                self.tracks.iter().all(|t| t.visible), Message::ToggleAllTracksVisible,
                t!("msg_0080"), t!("msg_0081"), t!("msg_0082"),
                &self.search_tracks, Message::SearchTracksChanged,
            ),
            SidebarKind::Waypoints => (
                self.waypoints.iter().all(|w| w.visible), Message::ToggleAllWaypointsVisible,
                t!("msg_0099"), t!("msg_0100"), t!("msg_0101"),
                &self.search_waypoints, Message::SearchWaypointsChanged,
            ),
        };
        row![
            with_tooltip(
                self.icon_button(lucide_iced::bytes::EYE, toggle)
                    .width(Length::Fixed(SIDEBAR_CONTROL_HEIGHT))
                    .height(Length::Fixed(SIDEBAR_CONTROL_HEIGHT)),
                if all_visible { hide_hint } else { show_hint },
            ),
            self.search_input(placeholder, query, change, change(String::new())),
        ]
        .spacing(4)
        .align_y(Alignment::Center)
        .width(Length::Fill)
        .into()
    }

    pub(crate) fn view_right_panel(&self) -> Element<'_, Message> {
        if self.track_inspection.is_some() {
            return self.view_recovery_panel();
        }
        column![
            self.view_maps_section(),
            sidebar_section_separator(),
            self.view_tracks_section(false),
            sidebar_section_separator(),
            self.view_waypoints_section(false),
        ]
        .spacing(5)
        .width(Length::Fill)
        .height(Length::Fill)
        .into()
    }

    pub(crate) fn fullscreen_lists_bounds(&self) -> iced::Rectangle {
        self.fullscreen_lists.bounds(self.window_size, self.right_panel_width,
            self.tracks.len(), self.waypoints.len())
    }

    pub(crate) fn fullscreen_lists_contains(&self, point: iced::Point) -> bool {
        self.compact_view && self.fullscreen_lists_bounds().contains(point)
    }

    fn fullscreen_list_header(&self, kind: SidebarKind) -> Element<'_, Message> {
        let title = match kind {
            SidebarKind::Tracks => format!("{} ({})", t!("msg_0204"), self.tracks.len()),
            SidebarKind::Waypoints => format!("{} ({})", t!("msg_0205"), self.waypoints.len()),
        };
        let open = self.fullscreen_lists.open == Some(kind);
        let icon = if open { lucide_iced::bytes::CHEVRON_DOWN } else { lucide_iced::bytes::CHEVRON_RIGHT };
        // Only the title/chevron is a drag handle. The search field and
        // visibility button are siblings, never children of this mouse_area.
        let handle = mouse_area(container(row![
            lucide_iced::themed_icon(icon, 14.0),
            text(title).size(14).wrapping(iced::widget::text::Wrapping::None),
        ].spacing(6).align_y(Alignment::Center))
            .width(if open { Length::FillPortion(2) } else { Length::Fill })
            .height(Length::Fixed(crate::fullscreen_lists::HEADER_HEIGHT))
            .align_y(Alignment::Center)
            .clip(true))
            .on_press(Message::FullscreenHeaderPressed(kind))
            .interaction(if self.fullscreen_lists.dragging() { iced::mouse::Interaction::Grabbing }
                else { iced::mouse::Interaction::Grab });
        let mut header = row![handle].spacing(6).align_y(Alignment::Center);
        if open {
            header = header.push(container(self.sidebar_list_controls(kind))
                .width(Length::FillPortion(3)));
        }
        container(header)
            .width(Length::Fill)
            .height(Length::Fixed(crate::fullscreen_lists::HEADER_HEIGHT))
            .padding([0, 8]).align_y(Alignment::Center)
            .style(|theme: &iced::Theme| {
                let p = theme.extended_palette();
                container::Style {
                    background: Some(p.background.weak.color.into()),
                    border: iced::Border { color: p.background.strong.color, width: 1.0, ..Default::default() },
                    ..Default::default()
                }
            })
            .into()
    }

    pub(crate) fn view_fullscreen_lists_overlay(&self) -> Element<'_, Message> {
        let bounds = self.fullscreen_lists_bounds();
        let open = self.fullscreen_lists.open;
        let mut content = column![self.fullscreen_list_header(SidebarKind::Tracks)]
            .spacing(0).width(Length::Fixed(bounds.width));
        if open == Some(SidebarKind::Tracks) && !self.tracks.is_empty() {
            content = content.push(self.view_tracks_section(true));
        }
        content = content.push(self.fullscreen_list_header(SidebarKind::Waypoints));
        if open == Some(SidebarKind::Waypoints) && !self.waypoints.is_empty() {
            content = content.push(self.view_waypoints_section(true));
        }
        let panel = container(content).width(Length::Fixed(bounds.width))
            .style(|theme: &iced::Theme| container::Style {
                background: Some(theme.extended_palette().background.base.color.into()),
                ..Default::default()
            });
        // Only the actual panel is opaque to input. Its Pin covers the window
        // for positioning but must not capture clicks outside the panel.
        let panel = mouse_area(panel)
            .on_press(Message::None).on_release(Message::None)
            .on_right_press(Message::None).on_middle_press(Message::None)
            .on_scroll(|_| Message::None)
            .interaction(iced::mouse::Interaction::Idle);
        iced::widget::pin(panel).position(bounds.position()).into()
    }

    pub(crate) fn view_maps_section(&self) -> Element<'_, Message> {
        let kit_name = self.last_kit.as_ref()
            .and_then(|p| p.file_name()).and_then(|n| n.to_str())
            .or_else(|| self.layers.first().map(|l| l.kit_name.as_str()))
            .unwrap_or("");
        
        let header = row![
            sidebar_section_title(lucide_iced::bytes::MAP,
                format!("{} ({})", t!("msg_0180"), self.layers.len() + crate::BasemapSource::MENU.len() + self.garmin.map.is_some() as usize)),
            Space::new().width(Length::Fill),
            if !kit_name.is_empty() {
                text(kit_name).size(11).color(Color::from_rgb(0.6, 0.6, 0.6))
            } else {
                text("").size(11)
            }
        ]
        .align_y(Alignment::Center);
        
        let mut list = column![].spacing(2).padding([0.0, 12.0]);
        
        // Список локальных карт
        for (i, l) in self.layers.iter().enumerate() {
            list = list.push(
                self.list_item(lucide_iced::bytes::FOLDER_KANBAN, &l.name, !self.garmin.active && self.active == i, Message::Layer(i))
            );
        }
        
        if let Some(map)=&self.garmin.map {
            list=list.push(self.list_item(lucide_iced::bytes::PACKAGE,&map.name(),self.garmin.active,Message::GarminSelect));
        }
        for source in crate::BasemapSource::MENU {
            let index = self.layers.len() + source.index();
            list = list.push(self.list_item(
                lucide_iced::bytes::GLOBE, source.menu_name(), !self.garmin.active && self.active == index, Message::Layer(index),
            ));
        }

        let mut section = column![header];
        if self.garmin.is_opening() {
            section = section.push(text(t!("garmin_opening")).size(11));
        } else if self.garmin.map.is_none() && self.garmin.error.is_some() {
            section = section.push(text(t!("garmin_unavailable")).size(11));
        }
        section.push(container(scrollable(list).height(Length::Fixed(150.0))).padding(2))
        .spacing(4)
        .width(Length::Fill)
        .into()
    }

    fn view_tracks_section(&self, floating: bool) -> Element<'_, Message> {
        let header = sidebar_section_title(lucide_iced::bytes::AUDIO_WAVEFORM,
            format!("{} ({})", t!("msg_0204"), self.tracks.len()));

        let cols = row![
            Space::new().width(24.0),
            Space::new().width(16.0),
            container(text(t!("msg_0083")).size(11)).width(Length::Fill),
            container(text(t!("msg_0084")).size(11)).width(Length::Fixed(50.0)).align_x(Alignment::End),
            container(text(t!("msg_0085")).size(11)).width(Length::Fixed(60.0)).align_x(Alignment::End),
        ].spacing(4);

        let query = self.search_tracks.to_lowercase();
        // Use the same temporary colors as the map, including hidden and filtered tracks.
        let display_colors = self.track_display_mode.colors(&self.tracks);
        let mut list = column![].spacing(0).padding([0.0, 12.0]);
        // Keep the same 2 px row spacing at all times; the insertion marker
        // replaces the empty gap instead of occupying the middle of a row.
        let drag_source_index = self.sidebar_drag.as_ref()
            .filter(|drag| !floating && drag.moved && drag.kind == SidebarKind::Tracks)
            .and_then(|drag| self.tracks.iter().position(|item| item.id == drag.source_id));
        let drag_cursor = sidebar_drag_cursor(drag_source_index.is_some());
        let insertion_gap = self.sidebar_drag.as_ref()
            .filter(|drag| !floating && drag.moved && drag.kind == SidebarKind::Tracks)
            .and_then(|drag| {
                let from = drag_source_index?;
                let to = self.tracks.iter().position(|item| Some(item.id) == drag.hovered_id)?;
                sidebar_drop_gap(from, to)
            });

        let filtered = sidebar_filter_indices(self.tracks.iter().map(|item| item.name.as_str()), &query);
        let count = filtered.as_ref().map_or(self.tracks.len(), Vec::len);
        let visible = sidebar_visible_rows(count, self.sidebar_tracks_y, self.window_size.height);
        list = list.push(sidebar_space(visible.start));
        for slot in visible.clone() {
            let row_index = filtered.as_ref().map_or(slot, |rows| rows[slot]);
            let t = &self.tracks[row_index];

            // Each gap is an actual 2 px widget, so a marker is drawn exactly
            // between adjacent entries, not across either entry.
            let gap_hover_id = drag_source_index
                .and_then(|from| sidebar_gap_target(from, row_index, self.tracks.len()))
                .and_then(|index| self.tracks.get(index).map(|item| item.id));
            let gap = mouse_area(sidebar_insertion_gap(insertion_gap == Some(row_index)));
            let gap = if let Some(id) = gap_hover_id {
                gap.on_enter(Message::SidebarDragHover(SidebarKind::Tracks, id))
                    .on_move(move |_| Message::SidebarDragHover(SidebarKind::Tracks, id))
                    .on_exit(Message::SidebarDragLeave(SidebarKind::Tracks, id))
            } else { gap };
            list = list.push(gap.interaction(drag_cursor));
            let selected = self.selection.tracks.contains(&t.id);
            let marker = container(Space::new().width(4).height(4))
                .width(4).height(4)
                .style(move |_| container::Style {
                    background: t.area.is_some().then_some(iced::Background::Color(Color::WHITE)),
                    ..Default::default()
                });
            let [r, g, b] = display_colors.get(&t.id).copied().unwrap_or(t.color);
            let color_box = container(marker)
                .center_x(Length::Fixed(12.0)).center_y(Length::Fixed(12.0))
                .style(move |_| container::Style {
                    background: Some(iced::Background::Color(Color::from_rgb8(r, g, b))),
                    border: iced::Border { color: Color::from_rgb8(60, 60, 60), width: 1.0, radius: 2.0.into() },
                    ..Default::default()
                });

            let dist = if t.cached_distance_m >= 1000.0 {
                format!("{:.1}{}", t.cached_distance_m / 1000.0, crate::t!("msg_0259"))
            } else {
                format!("{:.0}{}", t.cached_distance_m, crate::t!("msg_0258"))
            };

            let track_id = t.id;
            let mut context_items = vec![
                        ContextMenuItem::Label(t.name.clone()),
                        ContextMenuItem::Action(t!("msg_0074").to_string(), Message::OpenTrackProps(track_id)),
                        ContextMenuItem::Action(t!("msg_0076").to_string(), Message::OpenTrackList(track_id)),
                        ContextMenuItem::Action(t!("msg_0431").to_string(), Message::InspectTrack(track_id)),
                        ContextMenuItem::Action(t!("msg_0086").to_string(), Message::FitTrackById(track_id)),
                        ContextMenuItem::Action(t!("msg_0648").to_string(), Message::CopyTrackById(track_id)),
                        ContextMenuItem::Separator,
                        ContextMenuItem::Action(t!("msg_0075").to_string(), Message::DeleteTrackById(track_id)),
                    ];
            crate::area::context_items(&mut context_items, t);
            let name_area = mouse_area(sidebar_name_label(&t.name, selected))
                .on_right_press(Message::ShowContextMenu(self.global_cursor, context_items));
            let name_area = if floating {
                name_area.on_press(Message::SelectTrack(track_id))
            } else if query.is_empty() {
                name_area
                    .on_press(Message::SidebarDragStart(SidebarKind::Tracks, track_id))
                    .on_release(Message::SidebarDragFinish)
                    .interaction(drag_cursor)
            } else {
                name_area.on_release(Message::SelectTrack(track_id)).interaction(drag_cursor)
            };
            let points = text(t.cached_points.to_string()).size(12);
            let points = if t.needs_simplification { points.color(Color::from_rgb8(230, 48, 48)) } else { points };
            let r = row![
                self.visibility_button(t.visible, Message::ToggleTrackVisible(t.id, !t.visible)),
                color_box,
                container(name_area).width(Length::Fill).clip(true),
                container(points).width(Length::Fixed(30.0)).align_x(Alignment::End),
                container(text(dist).size(12)).width(Length::Fixed(50.0)).align_x(Alignment::End),
            ].spacing(4).align_y(Alignment::Center)
                .height(Length::Fixed(crate::SIDEBAR_ROW_HEIGHT));

            let r = container(r).width(Length::Fill);
            list = list.push(mouse_area(r)
                .on_enter(Message::SidebarDragHover(SidebarKind::Tracks, track_id))
                .on_move(move |_| Message::SidebarDragHover(SidebarKind::Tracks, track_id))
                .on_exit(Message::SidebarDragLeave(SidebarKind::Tracks, track_id))
                .interaction(drag_cursor));
        }

        // Spacers replace every omitted row and its preceding 2 px gap.
        list = list.push(sidebar_space(count - visible.end));
        // A drop after the last row also has a real 2 px insertion gap.
        let final_gap_index = self.tracks.len();
        let final_gap_hover_id = drag_source_index
            .and_then(|from| sidebar_gap_target(from, final_gap_index, final_gap_index))
            .and_then(|index| self.tracks.get(index).map(|item| item.id));
        let gap = mouse_area(sidebar_insertion_gap(insertion_gap == Some(final_gap_index)));
        let gap = if let Some(id) = final_gap_hover_id {
            gap.on_enter(Message::SidebarDragHover(SidebarKind::Tracks, id))
                .on_move(move |_| Message::SidebarDragHover(SidebarKind::Tracks, id))
                .on_exit(Message::SidebarDragLeave(SidebarKind::Tracks, id))
        } else { gap };
        list = list.push(gap.interaction(drag_cursor));

        if floating {
            return scrollable(list)
                .width(Length::Fill)
                .id(crate::TRACKS_SIDEBAR_SCROLL_ID)
                .on_scroll(move |viewport| Message::SidebarScrolled {
                    kind: SidebarKind::Tracks, floating, y: viewport.absolute_offset().y,
                })
                .height(Length::Fixed(crate::fullscreen_lists::body_height(self.window_size, self.tracks.len())))
                .into();
        }

        let has_tracks = !self.selection.tracks.is_empty();
        let has_wps = !self.selection.waypoints.is_empty();
        let one_track = self.selection.tracks.len() == 1;
        let selected_id = self.selection.tracks.iter().next().copied();
        let multi_seg_selected = self.selection.tracks.len() == 1
            && self.tracks.iter()
                .find(|t| self.selection.tracks.contains(&t.id))
                .map_or(false, |t| t.segments.len() > 1);
        let has_areas = self.tracks.iter().any(|t| t.area.is_some() && self.selection.tracks.contains(&t.id));
        let mergeable = self.selection.tracks.len() >= 2 && !has_areas;
        
        let row_normal = row![
            with_tooltip(
                if one_track {
                    self.icon_button(lucide_iced::bytes::SETTINGS, Message::OpenTrackProps(selected_id.unwrap()))
                } else {
                    self.icon_button_disabled(lucide_iced::bytes::SETTINGS)
                },
                t!("msg_0087")
            ),
            with_tooltip(
                if has_tracks && !has_areas {
                    self.icon_button(lucide_iced::bytes::FUNNEL, Message::SimplifyTracks)
                } else {
                    self.icon_button_disabled(lucide_iced::bytes::FUNNEL)
                },
                t!("track_filter_tooltip")
            ),
            with_tooltip(
                if one_track && !has_areas {
                    self.icon_button(lucide_iced::bytes::BROOM_SPARKLES, Message::InspectTrack(selected_id.unwrap()))
                } else {
                    self.icon_button_disabled(lucide_iced::bytes::BROOM_SPARKLES)
                },
                t!("track_cleanup_tooltip")
            ),
            with_tooltip(
                if one_track && !has_areas {
                    self.icon_button(lucide_iced::bytes::LIST, Message::OpenTrackList(selected_id.unwrap()))
                } else {
                    self.icon_button_disabled(lucide_iced::bytes::LIST)
                },
                t!("msg_0076")
            ),
            with_tooltip(
                if mergeable {
                    self.icon_button(lucide_iced::bytes::GIT_MERGE, Message::MergeTracks)
                } else {
                    self.icon_button_disabled(lucide_iced::bytes::GIT_MERGE)
                },
                t!("msg_0089")
            ),
            with_tooltip(
                if multi_seg_selected && !has_areas {
                    self.icon_button(lucide_iced::bytes::GIT_GRAPH, Message::SplitTrackBySegments)
                } else {
                    self.icon_button_disabled(lucide_iced::bytes::GIT_GRAPH)
                },
                t!("msg_0090")
            ),
            with_tooltip(
                if has_tracks {
                    self.icon_button(lucide_iced::bytes::SCAN_EYE, Message::FitTrackToScreen)
                } else {
                    self.icon_button_disabled(lucide_iced::bytes::SCAN_EYE)
                },
                t!("msg_0091")
            ),
            with_tooltip(
                if has_tracks {
                    self.icon_button(lucide_iced::bytes::SAVE, Message::ToggleTrackSaveMenu)
                } else {
                    self.icon_button_disabled(lucide_iced::bytes::SAVE)
                },
                t!("msg_0092")
            ),
            if self.ftp_enabled {
                with_tooltip(
                    if has_tracks {
                        self.icon_button(lucide_iced::bytes::CLOUD_UPLOAD, Message::FtpTracks)
                    } else { self.icon_button_disabled(lucide_iced::bytes::CLOUD_UPLOAD) },
                    crate::t!("msg_0367")
                )
            } else { Space::new().width(Length::Fixed(0.0)).into() },
            Space::new().width(Length::Fill),
            with_tooltip(
                if has_tracks {
                    self.icon_button(lucide_iced::bytes::TRASH, Message::DeleteSelectedTracks)
                } else {
                    self.icon_button_disabled(lucide_iced::bytes::TRASH)
                },
                t!("msg_0093")
            ),
        ].spacing(4).align_y(Alignment::Center);

        let row_save = row![
            with_tooltip(
                if has_tracks && !has_wps && self.selection.tracks.len() == 1 {
                    self.btn_secondary("PLT").on_press(Message::SaveTracksPlt)
                } else {
                    self.btn_secondary("PLT")
                },
                t!("msg_0094")
            ),
            with_tooltip(
                if has_tracks || has_wps {
                    self.btn_secondary("GPX").on_press(Message::SaveTracksGpx)
                } else {
                    self.btn_secondary("GPX")
                },
                t!("msg_0095")
            ),
            with_tooltip(
                if has_tracks || has_wps {
                    self.btn_secondary("MS").on_press(Message::SaveTracksMs)
                } else {
                    self.btn_secondary("MS")
                },
                t!("msg_0096")
            ),
             with_tooltip(
                 if has_tracks || has_wps {
                     self.btn_secondary("KML").on_press(Message::SaveTracksKml)
                 } else {
                     self.btn_secondary("KML")
                 },
                 t!("msg_0097")
             ),
            with_tooltip(
                if self.selection.tracks.len() == 1 || (!has_tracks && has_wps) {
                    self.btn_secondary("FIT").on_press(Message::SaveTracksFit)
                } else {
                    self.btn_secondary("FIT")
                },
                t!("msg_0636")
            ),
            Space::new().width(Length::Fill),
            with_tooltip(
                self.icon_button(lucide_iced::bytes::X, Message::ToggleTrackSaveMenu),
                t!("msg_0098")
            ),
        ].spacing(4).align_y(Alignment::Center);

        let bottom_bar = if self.show_track_save_menu { row_save } else { row_normal };

        column![
            header,
            container(self.sidebar_list_controls(SidebarKind::Tracks)).padding(2),
            container(cols).padding(2),
            container(scrollable(list)
                .id(crate::TRACKS_SIDEBAR_SCROLL_ID)
                .on_scroll(move |viewport| Message::SidebarScrolled {
                    kind: SidebarKind::Tracks, floating, y: viewport.absolute_offset().y,
                })
                .height(Length::FillPortion(1))).padding(2),
            container(bottom_bar).padding(2),
        ]
        .spacing(4)
        .width(Length::Fill)
        .height(Length::FillPortion(1))
        .into()
    }

    fn view_waypoints_section(&self, floating: bool) -> Element<'_, Message> {
        let header = sidebar_section_title(lucide_iced::bytes::LAYOUT_GRID_CIRCLES,
            format!("{} ({})", t!("msg_0205"), self.waypoints.len()));

        let cols = row![
            Space::new().width(24.0),
            Space::new().width(14.0),
            container(text(t!("msg_0083")).size(11)).width(Length::Fill),
            container(text(t!("msg_0102")).size(11)).width(Length::Fixed(100.0)).align_x(Alignment::End),
            container(text(crate::t!("msg_0366")).size(11))
                .width(Length::Fixed(100.0)).align_x(Alignment::End),
        ].spacing(4);

        let query = self.search_waypoints.to_lowercase();
        let mut list = column![].spacing(0).padding([0.0, 12.0]);
        // Keep the same 2 px row spacing at all times; the insertion marker
        // replaces the empty gap instead of occupying the middle of a row.
        let drag_source_index = self.sidebar_drag.as_ref()
            .filter(|drag| !floating && drag.moved && drag.kind == SidebarKind::Waypoints)
            .and_then(|drag| self.waypoints.iter().position(|item| item.id == drag.source_id));
        let drag_cursor = sidebar_drag_cursor(drag_source_index.is_some());
        let insertion_gap = self.sidebar_drag.as_ref()
            .filter(|drag| !floating && drag.moved && drag.kind == SidebarKind::Waypoints)
            .and_then(|drag| {
                let from = drag_source_index?;
                let to = self.waypoints.iter().position(|item| Some(item.id) == drag.hovered_id)?;
                sidebar_drop_gap(from, to)
            });

        let filtered = sidebar_filter_indices(self.waypoints.iter().map(|item| item.name.as_str()), &query);
        let count = filtered.as_ref().map_or(self.waypoints.len(), Vec::len);
        let visible = sidebar_visible_rows(count, self.sidebar_waypoints_y, self.window_size.height);
        list = list.push(sidebar_space(visible.start));
        for slot in visible.clone() {
            let row_index = filtered.as_ref().map_or(slot, |rows| rows[slot]);
            let w = &self.waypoints[row_index];

            // Each gap is an actual 2 px widget, so a marker is drawn exactly
            // between adjacent entries, not across either entry.
            let gap_hover_id = drag_source_index
                .and_then(|from| sidebar_gap_target(from, row_index, self.waypoints.len()))
                .and_then(|index| self.waypoints.get(index).map(|item| item.id));
            let gap = mouse_area(sidebar_insertion_gap(insertion_gap == Some(row_index)));
            let gap = if let Some(id) = gap_hover_id {
                gap.on_enter(Message::SidebarDragHover(SidebarKind::Waypoints, id))
                    .on_move(move |_| Message::SidebarDragHover(SidebarKind::Waypoints, id))
                    .on_exit(Message::SidebarDragLeave(SidebarKind::Waypoints, id))
            } else { gap };
            list = list.push(gap.interaction(drag_cursor));
            let selected = self.selection.waypoints.contains(&w.id);
            let icon = container(text("●").size(11).color(Color::from_rgb8(w.bg_color[0], w.bg_color[1], w.bg_color[2]))).width(14);
            let coord = coord::format_pair(w.lat, w.lon, self.format);
            let (date, time) = waypoint_panel_date_time(w);

            // Only waypoint descriptions need a tooltip. Empty descriptions
            // leave the row without a tooltip, just like track names.
            let waypoint_label: Element<'_, Message> = {
                let name_button = sidebar_name_label(&w.name, selected);
                match w.description.as_deref().filter(|desc| !desc.trim().is_empty()) {
                    // Hide description tooltip as soon as any context menu opens.
                    Some(description) if self.context_menu.is_none() => with_tooltip(name_button, description),
                    _ => name_button,
                }
            };

            let wp_id = w.id;
            let name_area = mouse_area(waypoint_label)
                .on_right_press(Message::ShowContextMenu(
                    self.global_cursor,
                    vec![
                        ContextMenuItem::Label(w.name.clone()),
                        ContextMenuItem::Action(t!("msg_0073").to_string(), Message::CopyCoordinates(w.lat, w.lon)),
                        ContextMenuItem::Action(t!("msg_0074").to_string(), Message::OpenWaypointProps(wp_id)),
                        ContextMenuItem::Action(t!("msg_0103").to_string(), Message::CenterOnWaypoint(wp_id)),
                        ContextMenuItem::Action(t!("msg_0062").to_string(), Message::OpenWaypointProjection(wp_id)),
                        ContextMenuItem::Separator,
                        ContextMenuItem::Action(t!("msg_0075").to_string(), Message::DeleteWaypointById(wp_id)),
                    ],
                ));
            let name_area = if floating {
                name_area.on_press(Message::SelectWaypoint(wp_id))
            } else if query.is_empty() {
                name_area
                    .on_press(Message::SidebarDragStart(SidebarKind::Waypoints, wp_id))
                    .on_release(Message::SidebarDragFinish)
                    .interaction(drag_cursor)
            } else {
                name_area.on_release(Message::SelectWaypoint(wp_id)).interaction(drag_cursor)
            };
            let mut coordinate_items = vec![ContextMenuItem::Label(w.name.clone())];
            for format in [coord::CoordFormat::Decimal, coord::CoordFormat::DegMin, coord::CoordFormat::DegMinSec] {
                let value = crate::util::coords::format_coordinate_menu_pair(w.lat, w.lon, format);
                coordinate_items.push(ContextMenuItem::Action(
                    value.clone(), Message::CopyFormattedCoordinates(value),
                ));
            }
            let coordinate_cell = mouse_area(
                container(text(coord).size(11).font(iced::Font::MONOSPACE))
                    .width(Length::Fixed(80.0))
                    .height(Length::Fill)
                    .align_x(Alignment::End)
                    .align_y(Alignment::Center)
            ).on_right_press(Message::ShowContextMenu(self.global_cursor, coordinate_items));
            let r = row![
                self.visibility_button(w.visible, Message::ToggleWaypointVisible(w.id, !w.visible)),
                icon,
                container(name_area).width(Length::Fill).clip(true),
                coordinate_cell,
                container(column![
                    text(date).size(11).font(iced::Font::MONOSPACE),
                    text(time).size(11).font(iced::Font::MONOSPACE),
                ].spacing(0).align_x(Alignment::End))
                    .width(Length::Fixed(86.0)).align_x(Alignment::End),
            ].spacing(4).align_y(Alignment::Center)
                .height(Length::Fixed(crate::SIDEBAR_ROW_HEIGHT));

            let r = container(r).width(Length::Fill);
            list = list.push(mouse_area(r)
                .on_enter(Message::SidebarDragHover(SidebarKind::Waypoints, wp_id))
                .on_move(move |_| Message::SidebarDragHover(SidebarKind::Waypoints, wp_id))
                .on_exit(Message::SidebarDragLeave(SidebarKind::Waypoints, wp_id))
                .interaction(drag_cursor));
        }

        // Spacers replace every omitted row and its preceding 2 px gap.
        list = list.push(sidebar_space(count - visible.end));
        // A drop after the last row also has a real 2 px insertion gap.
        let final_gap_index = self.waypoints.len();
        let final_gap_hover_id = drag_source_index
            .and_then(|from| sidebar_gap_target(from, final_gap_index, final_gap_index))
            .and_then(|index| self.waypoints.get(index).map(|item| item.id));
        let gap = mouse_area(sidebar_insertion_gap(insertion_gap == Some(final_gap_index)));
        let gap = if let Some(id) = final_gap_hover_id {
            gap.on_enter(Message::SidebarDragHover(SidebarKind::Waypoints, id))
                .on_move(move |_| Message::SidebarDragHover(SidebarKind::Waypoints, id))
                .on_exit(Message::SidebarDragLeave(SidebarKind::Waypoints, id))
        } else { gap };
        list = list.push(gap.interaction(drag_cursor));

        if floating {
            return scrollable(list)
                .width(Length::Fill)
                .id(crate::WAYPOINTS_SIDEBAR_SCROLL_ID)
                .on_scroll(move |viewport| Message::SidebarScrolled {
                    kind: SidebarKind::Waypoints, floating, y: viewport.absolute_offset().y,
                })
                .height(Length::Fixed(crate::fullscreen_lists::body_height(self.window_size, self.waypoints.len())))
                .into();
        }

        let has_wps = !self.selection.waypoints.is_empty();
        let has_tracks = !self.selection.tracks.is_empty();
        let one_wp = self.selection.waypoints.len() == 1;
        let two_wps = self.selection.waypoints.len() == 2;
        let selected_id = self.selection.waypoints.iter().next().copied();

        let row_normal = row![
            with_tooltip(
                self.icon_button(lucide_iced::bytes::PLUS, Message::AddNewWaypoint),
                t!("msg_0104")
            ),
            with_tooltip(
                if one_wp {
                    self.icon_button(lucide_iced::bytes::SETTINGS, Message::OpenWaypointProps(selected_id.unwrap()))
                } else {
                    self.icon_button_disabled(lucide_iced::bytes::SETTINGS)
                },
                t!("msg_0105") 
            ),
            with_tooltip(
                if one_wp {
                    self.icon_button(lucide_iced::bytes::DIAMOND_PLUS, Message::CenterOnWaypoint(selected_id.unwrap()))
                } else {
                    self.icon_button_disabled(lucide_iced::bytes::DIAMOND_PLUS)
                },
                t!("msg_0106")
            ),
            with_tooltip(
                if one_wp {
                    self.icon_button(lucide_iced::bytes::CIRCLE_ARROW_UP_RIGHT_EXIT, Message::OpenWaypointProjection(selected_id.unwrap()))
                } else {
                    self.icon_button_disabled(lucide_iced::bytes::CIRCLE_ARROW_UP_RIGHT_EXIT)
                },
                t!("msg_0062")
            ),
            with_tooltip(
                if two_wps {
                    self.icon_button(lucide_iced::bytes::RULER, Message::MeasureWaypoints)
                } else {
                    self.icon_button_disabled(lucide_iced::bytes::RULER)
                },
                t!("msg_0107")
            ),
            with_tooltip(
                if has_wps {
                    self.icon_button(lucide_iced::bytes::SAVE, Message::ToggleWpSaveMenu)
                } else {
                    self.icon_button_disabled(lucide_iced::bytes::SAVE)
                },
                t!("msg_0108")
            ),
            if self.ftp_enabled {
                with_tooltip(
                    if has_wps {
                        self.icon_button(lucide_iced::bytes::CLOUD_UPLOAD, Message::FtpWaypointNew)
                    } else { self.icon_button_disabled(lucide_iced::bytes::CLOUD_UPLOAD) },
                    crate::t!("msg_0368")
                )
            } else { Space::new().width(Length::Fixed(0.0)).into() },
            Space::new().width(Length::Fill),
            with_tooltip(
                if has_wps {
                    self.icon_button(lucide_iced::bytes::TRASH, Message::DeleteSelectedWaypoints)
                } else {
                    self.icon_button_disabled(lucide_iced::bytes::TRASH)
                },
                t!("msg_0049")
            ),
        ].spacing(4).align_y(Alignment::Center);

        let row_save = row![
            with_tooltip(
                if has_wps && !has_tracks {
                    self.btn_secondary("WPT").on_press(Message::SaveWaypointsWptNew)
                } else {
                    self.btn_secondary("WPT")
                },
                t!("msg_0109")
            ),
            with_tooltip(
                if has_wps && !has_tracks {
                    self.btn_secondary("WPT+").on_press(Message::SaveWaypointsWptAppend)
                } else {
                    self.btn_secondary("WPT+")
                },
                t!("msg_0110")
            ),
            with_tooltip(
                if has_wps || has_tracks {
                    self.btn_secondary("GPX").on_press(Message::SaveTracksGpx)
                } else {
                    self.btn_secondary("GPX")
                },
                t!("msg_0095")
            ),
            with_tooltip(
                if has_wps || has_tracks {
                    self.btn_secondary("MS").on_press(Message::SaveTracksMs)
                } else {
                    self.btn_secondary("MS")
                },
                t!("msg_0096")
            ),
             with_tooltip(
                 if has_tracks || has_wps {
                     self.btn_secondary("KML").on_press(Message::SaveTracksKml)
                 } else {
                     self.btn_secondary("KML")
                 },
                 t!("msg_0097")
             ),
            with_tooltip(
                if self.selection.tracks.len() == 1 || (!has_tracks && has_wps) {
                    self.btn_secondary("FIT").on_press(Message::SaveTracksFit)
                } else {
                    self.btn_secondary("FIT")
                },
                t!("msg_0636")
            ),
            Space::new().width(Length::Fill),
            with_tooltip(
                self.icon_button(lucide_iced::bytes::X, Message::ToggleWpSaveMenu),
                t!("msg_0098")
            ),
        ].spacing(4).align_y(Alignment::Center);

        let row_ftp = row![
            with_tooltip(self.btn_secondary("WPT").on_press(Message::FtpNewDialog), crate::t!("msg_0369")),
            with_tooltip(self.btn_secondary("WPT+").on_press(Message::FtpAppendDialog), crate::t!("msg_0370")),
            Space::new().width(Length::Fill),
            self.icon_button(lucide_iced::bytes::X, Message::FtpWaypointNew),
        ].spacing(4).align_y(Alignment::Center);
        let bottom_bar = if self.ftp_enabled && self.show_wp_ftp_menu { row_ftp } else if self.show_wp_save_menu { row_save } else { row_normal };

        column![
            header,
            container(self.sidebar_list_controls(SidebarKind::Waypoints)).padding(2),
            container(cols).padding(2),
            container(scrollable(list)
                .id(crate::WAYPOINTS_SIDEBAR_SCROLL_ID)
                .on_scroll(move |viewport| Message::SidebarScrolled {
                    kind: SidebarKind::Waypoints, floating, y: viewport.absolute_offset().y,
                })
                .height(Length::FillPortion(1))).padding(2),
            container(bottom_bar).padding(2),
        ]
        .spacing(4)
        .width(Length::Fill)
        .height(Length::FillPortion(1))
        .into()
    }
}

#[cfg(test)]
mod sidebar_insertion_tests {
    use super::{sidebar_drag_cursor, sidebar_drop_gap, sidebar_gap_target};

    #[test]
    fn cursor_is_normal_until_a_row_is_dragged() {
        assert_eq!(sidebar_drag_cursor(false), iced::mouse::Interaction::Idle);
        assert_eq!(sidebar_drag_cursor(true), iced::mouse::Interaction::Grabbing);
    }

    #[test]
    fn insertion_line_marks_actual_gap_after_reorder() {
        // A B C D: moving B over D yields A C D B (gap after D).
        assert_eq!(sidebar_drop_gap(1, 3), Some(4));
        // A B C D: moving D over B yields A D B C (gap before B).
        assert_eq!(sidebar_drop_gap(3, 1), Some(1));
        // Hovering the dragged item must not create a marker.
        assert_eq!(sidebar_drop_gap(2, 2), None);
    }

    #[test]
    fn hovering_between_rows_selects_matching_drop_target() {
        // Dragging A downward: gap after C targets C.
        assert_eq!(sidebar_gap_target(0, 3, 4), Some(2));
        // Dragging D upward: gap before B targets B.
        assert_eq!(sidebar_gap_target(3, 1, 4), Some(1));
        // The two gaps adjacent to the source are no-ops.
        assert_eq!(sidebar_gap_target(1, 1, 4), None);
        assert_eq!(sidebar_gap_target(1, 2, 4), None);
        assert_eq!(sidebar_gap_target(1, 4, 4), Some(3));
        assert_eq!(sidebar_gap_target(3, 0, 4), Some(0));
    }
}

#[cfg(test)]
mod sidebar_virtual_tests {
    use super::*;

    #[test]
    fn virtual_rows_cover_native_viewport_and_preserve_height() {
        let step = sidebar_row_step();
        for count in [0usize, 1, 128, 129, 10_000, 100_000] {
            let content = count as f32 * step + crate::SIDEBAR_ROW_SPACING;
            for window in [200.0_f32, 880.0, 1440.0] {
                for height in [window / 4.0, window * 0.75, window] {
                    for y in [0.0, 1.0, content / 2.0, content - 10.0, content, content * 2.0] {
                        let native_y = y.clamp(0.0, (content - height).max(0.0));
                        let visible = sidebar_visible_rows(count, y, window);
                        assert!(visible.start <= visible.end && visible.end <= count);
                        let start = visible.start as f32 * step;
                        let end = visible.end as f32 * step;
                        assert!(start <= native_y);
                        assert!(end >= (native_y + height).min(count as f32 * step));
                        assert_eq!(start + visible.len() as f32 * step
                            + (count - visible.end) as f32 * step + crate::SIDEBAR_ROW_SPACING, content);
                    }
                }
            }
        }
    }

    #[test]
    fn distant_scroll_and_reveal_construct_only_a_bounded_window() {
        let count = 100_000;
        let step = sidebar_row_step();
        for row in [0, 10, 50_000, count - 1] {
            let visible = sidebar_visible_rows(count, row as f32 * step, 1126.0);
            assert!(visible.contains(&row));
            assert!(visible.len() <= 84);
        }
        // A stale offset after deleting/filtering most of a long list still
        // includes the last page, where the native scrollbar clamps it.
        let visible = sidebar_visible_rows(200, 99999.0 * step, 1126.0);
        assert_eq!(visible.end, 200);
        assert!(visible.start <= 200 - (1126.0 / step).ceil() as usize);
    }

    #[test]
    fn filtered_rows_keep_original_indices_and_order() {
        let names = ["Alpha", "Beta", "ALPHA-2", "Gamma", "alpha-3"];
        assert_eq!(sidebar_filter_indices(names.into_iter(), ""), None);
        assert_eq!(sidebar_filter_indices(names.into_iter(), "alpha"), Some(vec![0, 2, 4]));
        assert_eq!(sidebar_filter_indices(names.into_iter(), "missing"), Some(vec![]));
    }
}
