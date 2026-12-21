//! Mobile adapter for the same typed group projections as the desktop.
//! Folders and filtering are view state only; the stable domain IDs own eyes.
use crate::{AndroidWindow, GeoListRow, ExportFormatView, geodata::Dataset, mobile_export::{Format, ObjectId}};
use foxy_core::waypoint_categories;
use foxy_services::{track_groups as tg, waypoint_groups as wg};
use slint::{Color, Model, VecModel};
use std::{collections::{HashMap, HashSet}, rc::Rc, sync::Arc};

pub enum ListAction {
    Query(bool, String),
    Group(bool, i32),
    Row(bool, String, bool),
    Gesture(bool, String, bool, f32, f32),
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Change {
    None,
    Tracks,
    Waypoints,
}

#[derive(Default)]
pub struct Lists {
    tracks: tg::View,
    waypoints: wg::View,
    track_query: String,
    point_query: String,
    track_folders: HashMap<String, tg::Folder>,
    point_folders: HashMap<String, wg::Folder>,
    track_rows: Rc<VecModel<GeoListRow>>,
    point_rows: Rc<VecModel<GeoListRow>>,
    selected: Vec<ObjectId>,
    context: Vec<ObjectId>,
}

fn color([r, g, b]: [u8; 3]) -> Color {
    Color::from_rgb_u8(r, g, b)
}

fn track_folder(folder: tg::Folder) -> (String, String) {
    use tg::Folder::*;
    match folder {
        Day(day) => (format!("date:{day}"), day.to_string()),
        Undated => ("undated".into(), "Без даты".into()),
        Foot => ("foot".into(), "Пешие".into()),
        Car => ("car".into(), "Авто".into()),
        Air => ("air".into(), "Воздух".into()),
        Horse => ("horse".into(), "Конные".into()),
        Other => ("other".into(), "Прочие".into()),
    }
}

fn point_folder(folder: &wg::Folder) -> (String, String) {
    use wg::Folder::*;
    match folder {
        Day(day) => (format!("date:{day}"), day.to_string()),
        Undated => ("undated".into(), "Без даты".into()),
        Category(i) => {
            let category = &waypoint_categories::all()[*i];
            (format!("category:{}", category.code), category.name.clone())
        }
        Unknown(code) => (format!("unknown:{code}"), code.clone()),
        Unassigned => ("unassigned".into(), "Без категории".into()),
    }
}

fn folder_row(
    key: String,
    name: String,
    expanded: bool,
    all_visible: bool,
    any_visible: bool,
) -> GeoListRow {
    GeoListRow {
        key: key.into(),
        name: name.into(),
        folder: true,
        expanded,
        shown: all_visible,
        partial: any_visible && !all_visible,
        ..Default::default()
    }
}

// Don't replace the list model just because an eye changed. Its rows keep
// their scroll position, including when a group is partially visible.
fn publish(model: &VecModel<GeoListRow>, rows: Vec<GeoListRow>) {
    if model.row_count() == rows.len()
        && rows.iter().enumerate().all(|(i, row)| {
            model
                .row_data(i)
                .is_some_and(|old| old.key == row.key && old.folder == row.folder)
        })
    {
        for (i, row) in rows.into_iter().enumerate() {
            if model.row_data(i).is_none_or(|old| old != row) {
                model.set_row_data(i, row);
            }
        }
    } else {
        model.set_vec(rows);
    }
}

impl Lists {
    pub fn attach(&self, ui: &AndroidWindow) {
        ui.set_track_rows(self.track_rows.clone().into());
        ui.set_point_rows(self.point_rows.clone().into());
        ui.set_object_menu(0);
        ui.set_selected_count(self.selected.len() as i32);
    }

    pub fn reset(&mut self, ui: &AndroidWindow) {
        *self = Self::default();
        self.attach(ui);
        ui.set_track_query("".into());
        ui.set_point_query("".into());
        ui.set_track_grouping(0);
        ui.set_point_grouping(0);
        ui.set_open_list(0);
        ui.set_previous_object_list(0);
        ui.set_floating_x(-1.0);
        ui.set_floating_y(-1.0);
    }

    pub fn update(&mut self, ui: &AndroidWindow, data: &Dataset, colors: &HashMap<u64, [u8; 3]>) {
        // Sync/import refreshes may remove a previously selected object.
        let exists: HashSet<_> = data.tracks().map(|t| ObjectId::Track(t.id))
            .chain(data.waypoints().map(|w| ObjectId::Waypoint(w.id))).collect();
        self.selected.retain(|id| exists.contains(id));
        ui.set_selected_count(self.selected.len() as i32);
        if self.context.iter().any(|id| !exists.contains(id)) {
            self.context.clear();
            ui.set_object_menu(0);
        }
        if ui.get_object_menu() == 1 {
            self.publish_context(ui, data);
        }
        self.publish_tracks(ui, data, colors);
        self.publish_points(ui, data);
    }

    // A global search result uses stable IDs, not currently visible list rows.
    pub fn select_search(&mut self, ui: &AndroidWindow, data: &mut Dataset,
        colors: &HashMap<u64, [u8; 3]>, id: ObjectId) -> Option<Change> {
        let changed = match id {
            ObjectId::Track(key) => {
                let track = data.track_mut(key)?;
                let was = track.visible;
                track.visible = true;
                if !foxy_core::search_text::NameQuery::new(&self.track_query).matches(&track.name) {
                    self.track_query.clear();
                    ui.set_track_query("".into());
                }
                self.tracks.reveal(track, !self.track_query.trim().is_empty());
                if was { Change::None } else { Change::Tracks }
            }
            ObjectId::Waypoint(key) => {
                let point = data.waypoint_mut(key)?;
                let was = point.visible;
                point.visible = true;
                if !foxy_core::search_text::NameQuery::new(&self.point_query).matches(&point.name) {
                    self.point_query.clear();
                    ui.set_point_query("".into());
                }
                self.waypoints.reveal(point, !self.point_query.trim().is_empty());
                if was { Change::None } else { Change::Waypoints }
            }
        };
        self.selected.clear();
        self.selected.push(id);
        self.context.clear();
        ui.set_object_menu(0);
        self.update(ui, data, colors);
        Some(changed)
    }

    pub fn context(&self) -> &[ObjectId] { &self.context }

    pub fn selected(&self) -> &[ObjectId] { &self.selected }

    pub fn select_all_or_clear(&mut self, ui: &AndroidWindow, data: &Dataset,
        colors: &HashMap<u64, [u8; 3]>, all: bool) {
        self.selected.clear();
        self.context.clear();
        ui.set_object_menu(0);
        if all {
            let tracks = data.tracks().cloned().map(Arc::new).collect::<Vec<_>>();
            let points = data.waypoints().cloned().map(Arc::new).collect::<Vec<_>>();
            let chosen = foxy_core::selection::selection_for_visible_objects(&tracks, &points);
            self.selected.extend(tracks.iter().filter(|t| chosen.tracks.contains(&t.id))
                .map(|t| ObjectId::Track(t.id)));
            self.selected.extend(points.iter().filter(|w| chosen.waypoints.contains(&w.id))
                .map(|w| ObjectId::Waypoint(w.id)));
        }
        self.update(ui, data, colors);
    }

    fn publish_context(&self, ui: &AndroidWindow, data: &Dataset) {
        let processing = data.processing_ids(&self.context).is_ok();
        let single = match self.context.as_slice() { [ObjectId::Track(id)] => Some(*id), _ => None };
        ui.set_context_simplify(processing);
        ui.set_context_cleanup(processing && single.is_some());
        ui.set_context_tracklist(single.is_some_and(|id| data.tracklist_source(id).is_ok()));
        ui.set_context_merge(processing && self.context.len() > 1);
        ui.set_context_split(processing && single.is_some_and(|id|
            data.editable_line(id).is_ok_and(|t| t.segments.len() > 1)));
        ui.set_context_convert(single.is_some_and(|id| data.convertible_area(id)));
        ui.set_context_geometry(single.is_some_and(|id| data.geometry_source(id).is_ok()));
    }

    fn gesture(&mut self, ui: &AndroidWindow, data: &Dataset, colors: &HashMap<u64, [u8; 3]>, tracks: bool, key: &str,
        long: bool, x: f32, y: f32) {
        let Ok(id) = key.parse::<u64>() else { return; };
        let id = if tracks { ObjectId::Track(id) } else { ObjectId::Waypoint(id) };
        self.object_gesture(ui, data, colors, id, long, x, y);
    }

    /// The map menu uses the very same selection and contextual commands.
    pub fn object_gesture(&mut self, ui: &AndroidWindow, data: &Dataset,
        colors: &HashMap<u64, [u8; 3]>, id: ObjectId, long: bool, x: f32, y: f32) {
        let exists = match id {
            ObjectId::Track(id) => data.tracks().any(|t| t.id == id),
            ObjectId::Waypoint(id) => data.waypoints().any(|w| w.id == id),
        };
        if !exists { return; }
        self.context.clear();
        ui.set_object_menu(0);
        if long {
            if let Some(index) = self.selected.iter().position(|&selected| selected == id) {
                self.selected.remove(index);
            } else { self.selected.push(id); }
        } else {
            if self.selected.contains(&id) {
                self.context.extend(self.selected.iter().copied());
            } else {
                if !self.selected.is_empty() {
                    self.selected.clear();
                    self.update(ui, data, colors);
                    return;
                }
                self.context.push(id);
            }
            let tracks = self.context.iter().filter(|id| matches!(id, ObjectId::Track(_))).count();
            let points = self.context.len() - tracks;
            let formats = Format::ALL.into_iter().filter(|f| f.valid(tracks, points)).map(|f|
                ExportFormatView { code: f.extension().into(), label: f.extension().to_uppercase().into() }
            ).collect::<Vec<_>>();
            ui.set_export_formats(Rc::new(VecModel::from(formats)).into());
            ui.set_context_count(self.context.len() as i32);
            ui.set_context_has_tracks(tracks > 0);
            self.publish_context(ui, data);
            ui.set_context_x(x);
            ui.set_context_y(y);
            ui.set_object_menu(1);
        }
        self.update(ui, data, colors);
    }

    fn publish_tracks(&mut self, ui: &AndroidWindow, data: &Dataset, colors: &HashMap<u64, [u8; 3]>) {
        let tracks: Vec<_> = data.tracks().cloned().map(Arc::new).collect();
        ui.set_track_count(tracks.len() as i32);
        ui.set_tracks_all_visible(!tracks.is_empty() && tracks.iter().all(|t| t.visible));
        ui.set_tracks_any_visible(tracks.iter().any(|t| t.visible));
        self.track_folders.clear();
        let selected: HashSet<_> = self.selected.iter().copied().collect();
        let rows = self
            .tracks
            .rows(&tracks, &self.track_query)
            .into_iter()
            .map(|row| match row {
                tg::Row::Header {
                    folder,
                    expanded,
                    all_visible,
                    any_visible,
                } => {
                    let (key, name) = track_folder(folder);
                    self.track_folders.insert(key.clone(), folder);
                    folder_row(key, name, expanded, all_visible, any_visible)
                }
                tg::Row::Track(i) => {
                    let t = &tracks[i];
                    let distance = if t.cached_distance_m >= 1000.0 {
                        format!("{:.1} км", t.cached_distance_m / 1000.0)
                    } else {
                        format!("{:.0} м", t.cached_distance_m)
                    };
                    GeoListRow {
                        key: t.id.to_string().into(),
                        name: t.name.as_str().into(),
                        detail: format!("{} точ. · {distance}", t.cached_points).into(),
                        shown: t.visible,
                        marker: color(colors.get(&t.id).copied().unwrap_or(t.props.line_color)),
                        selected: selected.contains(&ObjectId::Track(t.id)),
                        ..Default::default()
                    }
                }
            })
            .collect();
        publish(&self.track_rows, rows);
    }

    fn publish_points(&mut self, ui: &AndroidWindow, data: &Dataset) {
        let points: Vec<_> = data.waypoints().cloned().map(Arc::new).collect();
        ui.set_point_count(points.len() as i32);
        ui.set_points_all_visible(!points.is_empty() && points.iter().all(|w| w.visible));
        ui.set_points_any_visible(points.iter().any(|w| w.visible));
        self.point_folders.clear();
        let selected: HashSet<_> = self.selected.iter().copied().collect();
        let rows = self
            .waypoints
            .rows(&points, &self.point_query)
            .into_iter()
            .map(|row| match row {
                wg::Row::Header {
                    folder,
                    expanded,
                    all_visible,
                    any_visible,
                } => {
                    let (key, name) = point_folder(&folder);
                    self.point_folders.insert(key.clone(), folder);
                    folder_row(key, name, expanded, all_visible, any_visible)
                }
                wg::Row::Point { index, local } => {
                    let w = &points[index];
                    GeoListRow {
                        key: w.id.to_string().into(),
                        name: w.name.as_str().into(),
                        detail: format!("{:.6}  {:.6}", w.lat, w.lon).into(),
                        metric: local
                            .map_or_else(|| "—".into(), |t| t.format("%Y-%m-%d %H:%M").to_string())
                            .into(),
                        shown: w.visible,
                        marker: color(w.bg_color),
                        selected: selected.contains(&ObjectId::Waypoint(w.id)),
                        ..Default::default()
                    }
                }
            })
            .collect();
        publish(&self.point_rows, rows);
    }

    pub fn action(&mut self, ui: &AndroidWindow, data: &mut Dataset, colors: &HashMap<u64, [u8; 3]>, action: ListAction) -> Change {
        if let ListAction::Gesture(tracks, key, long, x, y) = &action {
            self.gesture(ui, data, colors, *tracks, key, *long, *x, *y);
            return Change::None;
        }
        ui.set_object_menu(0);
        let tracks = match &action {
            ListAction::Query(t, _) | ListAction::Group(t, _) | ListAction::Row(t, _, _) => *t,
            ListAction::Gesture(..) => unreachable!(),
        };
        let mut change = Change::None;
        match action {
            ListAction::Gesture(..) => unreachable!(),
            ListAction::Query(true, query) => {
                self.track_query = query.trim().to_owned();
                self.tracks.restart_search();
            }
            ListAction::Query(false, query) => {
                self.point_query = query.trim().to_owned();
                self.waypoints.restart_search();
            }
            ListAction::Group(true, i) => {
                self.tracks.mode = match i {
                    0 => tg::Mode::Flat,
                    1 => tg::Mode::Date,
                    2 => tg::Mode::Transport,
                    _ => return Change::None,
                };
                ui.set_track_grouping(i);
            }
            ListAction::Group(false, i) => {
                self.waypoints.mode = match i {
                    0 => wg::Mode::Flat,
                    1 => wg::Mode::Date,
                    2 => wg::Mode::Category,
                    _ => return Change::None,
                };
                ui.set_point_grouping(i);
            }
            ListAction::Row(true, key, eye) => {
                if let Some(&folder) = self.track_folders.get(&key) {
                    if eye {
                        if data.toggle_tracks(|t| self.tracks.mode.folder(t) == Some(folder)) {
                            change = Change::Tracks;
                        }
                    } else {
                        self.tracks
                            .toggle_fold(folder, !self.track_query.is_empty());
                    }
                } else if eye {
                    let changed = if key.is_empty() {
                        data.toggle_tracks(|_| true)
                    } else if let Ok(id) = key.parse::<u64>() {
                        data.toggle_tracks(|t| t.id == id)
                    } else {
                        false
                    };
                    if changed {
                        change = Change::Tracks;
                    }
                }
            }
            ListAction::Row(false, key, eye) => {
                if let Some(folder) = self.point_folders.get(&key).cloned() {
                    if eye {
                        if data.toggle_waypoints(|w| {
                            self.waypoints.mode.folder(w).as_ref() == Some(&folder)
                        }) {
                            change = Change::Waypoints;
                        }
                    } else {
                        self.waypoints
                            .toggle_fold(folder, !self.point_query.is_empty());
                    }
                } else if eye {
                    let changed = if key.is_empty() {
                        data.toggle_waypoints(|_| true)
                    } else if let Ok(id) = key.parse::<u64>() {
                        data.toggle_waypoints(|w| w.id == id)
                    } else {
                        false
                    };
                    if changed {
                        change = Change::Waypoints;
                    }
                }
            }
        }
        if tracks {
            self.publish_tracks(ui, data, colors);
        } else {
            self.publish_points(ui, data);
        }
        change
    }
}
