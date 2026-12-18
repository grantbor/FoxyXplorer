//! Map typed waypoint folders to Slint keys. Folder rows never have object IDs.
use crate::{DesktopObject, DesktopWindow, PreviewState, NameQuery, publish_rows, waypoint_details};
use foxy_core::waypoint_categories;
use foxy_services::waypoint_groups::{Folder, Mode, Row};
use slint::{ComponentHandle, Model};
use std::{cell::RefCell, rc::Rc};

fn header(folder: Folder) -> (String, String) {
    match folder {
        Folder::Day(day) => (day.to_string(), String::new()),
        Folder::Undated => ("undated".into(), String::new()),
        Folder::Category(i) => {
            let category = &waypoint_categories::all()[i];
            (format!("category:{}", category.code), category.name.clone())
        }
        Folder::Unknown(code) => (format!("unknown:{code}"), code),
        Folder::Unassigned => ("unassigned".into(), String::new()),
    }
}

fn resolve(mode: Mode, token: &str) -> Option<Folder> {
    match mode {
        Mode::Flat => None,
        Mode::Date if token == "undated" => Some(Folder::Undated),
        Mode::Date => token.parse().ok().map(Folder::Day),
        Mode::Category if token == "unassigned" => Some(Folder::Unassigned),
        Mode::Category => {
            if let Some(code) = token.strip_prefix("unknown:") {
                return Some(Folder::Unknown(code.into()));
            }
            let code = token.strip_prefix("category:")?;
            waypoint_categories::all().iter().position(|c| c.code == code).map(Folder::Category)
        }
    }
}

impl PreviewState {
    pub(crate) fn publish_waypoint_rows(&self) {
        let rows = self.waypoint_groups.rows(&self.waypoints, &self.waypoints_query)
            .into_iter().filter_map(|row| match row {
                Row::Header { folder, expanded, all_visible, any_visible } => {
                    let (key, label) = header(folder);
                    Some(DesktopObject {
                        name: label.into(), source_index: -1, folder_key: key.into(), expanded,
                        visible: all_visible, partial: any_visible && !all_visible, ..Default::default()
                    })
                }
                Row::Point { index, local } => {
                    let point = &self.waypoints[index];
                    let mut row = DesktopObject {
                        name: point.name.as_str().into(), object_id: point.id.to_string().into(),
                        source_index: i32::try_from(index).ok()?, visible: point.visible,
                        selected: self.selection.waypoints.contains(&point.id), ..Default::default()
                    };
                    waypoint_details(&mut row, point, local);
                    Some(row)
                }
            }).collect();
        publish_rows(&self.waypoint_rows, rows);
    }

    /// The caller publishes after editing, choosing a search hit or opening a folder.
    pub(crate) fn unfold_waypoint(&mut self, id: u64) -> bool {
        if self.waypoint_groups.mode == Mode::Flat { return false; }
        let Some(point) = self.waypoints.iter().find(|p| p.id == id) else { return false; };
        NameQuery::new(&self.waypoints_query).matches(&point.name)
            && self.waypoint_groups.reveal(point, !self.waypoints_query.is_empty())
    }
}

pub(crate) fn install(ui: &DesktopWindow, state: &Rc<RefCell<PreviewState>>) {
    let weak = ui.as_weak();
    let live = state.clone();
    ui.on_choose_waypoint_grouping(move |index| {
        let Some(ui) = weak.upgrade() else { return; };
        if crate::tracklist_busy(&ui) { return; }
        let mode = match index { 0 => Mode::Flat, 1 => Mode::Date, 2 => Mode::Category, _ => return };
        let mut state = live.borrow_mut();
        if mode == state.waypoint_groups.mode { return; }
        state.sidebar_double_click.reset();
        state.last_waypoint_clicked = None;
        state.waypoint_groups.mode = mode;
        state.publish_waypoint_rows();
        ui.set_waypoint_grouping(index);
    });

    let weak = ui.as_weak();
    let live = state.clone();
    ui.on_waypoint_folder_action(move |token, eye| {
        let Some(ui) = weak.upgrade() else { return; };
        if crate::tracklist_busy(&ui) { return; }
        let mut state = live.borrow_mut();
        if !state.waypoint_rows.iter().any(|r| r.folder_key == token) { return; }
        let Some(folder) = resolve(state.waypoint_groups.mode, token.as_str()) else { return; };
        state.sidebar_double_click.reset();
        if eye {
            let PreviewState { waypoint_groups, waypoints, .. } = &mut *state;
            if !waypoint_groups.toggle_visibility(waypoints, &folder) { return; }
            state.waypoint_labels.invalidate();
            state.publish_list(&ui, false);
            ui.set_import_dirty(true);
        } else {
            let searching = !state.waypoints_query.is_empty();
            state.waypoint_groups.toggle_fold(folder, searching);
            state.publish_waypoint_rows();
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{collections::HashSet, sync::Arc};
    use foxy_core::domain::new_user_waypoint;

    #[test]
    fn category_tokens_are_distinct_from_dates_and_track_keys() {
        for (i, c) in waypoint_categories::all().iter().enumerate() {
            let (key, name) = header(Folder::Category(i));
            assert_eq!(name, c.name);
            assert_eq!(resolve(Mode::Category, &key), Some(Folder::Category(i)));
            assert_eq!(resolve(Mode::Date, &key), None);
        }
        for code in ["foot", "undated", "unassigned", "2026-10-23", "category:important"] {
            let folder = Folder::Unknown(code.into());
            let (key, label) = header(folder.clone());
            assert_eq!(label, code);
            assert_eq!(resolve(Mode::Category, &key), Some(folder));
        }
    }

    #[test]
    fn waypoint_range_uses_rows_without_headers_and_keeps_track_view() {
        let mut state = PreviewState::default();
        state.track_groups.mode = foxy_services::track_groups::Mode::Transport;
        state.waypoint_groups.mode = Mode::Category;
        let id = u64::MAX;
        for (i, code) in ["cam", "important", "cam", "important"].into_iter().enumerate() {
            let mut p = new_user_waypoint(id - i as u64, format!("Point {i}"), 82.9, 55.);
            p.category_code = Some(code.into());
            state.waypoints.push(Arc::new(p));
            state.waypoint_centers.push(None);
        }
        state.publish_waypoint_rows();
        assert_eq!(state.waypoint_rows.row_count(), 6);
        assert!(state.waypoint_rows.row_data(0).unwrap().object_id.is_empty());
        assert_eq!(state.waypoint_rows.row_data(4).unwrap().source_index, 0);
        assert!(state.select_object(false, id - 3, false, false));
        assert!(state.select_object(false, id, false, true));
        assert_eq!(state.selection.waypoints, HashSet::from([id - 3, id]));
        assert_eq!(state.waypoint_measure_destination, Some(id));
        assert!(!state.move_dragged(false, id, 3));
        let folder = Mode::Category.folder(&state.waypoints[0]).unwrap();
        state.waypoint_groups.toggle_fold(folder, false);
        state.publish_waypoint_rows();
        assert_eq!(state.waypoint_rows.row_count(), 4);
        assert!(state.unfold_waypoint(id));
        state.publish_waypoint_rows();
        assert!(state.waypoint_rows.row_data(4).unwrap().selected);
        assert_eq!(state.track_groups.mode, foxy_services::track_groups::Mode::Transport);
        assert!(state.undo_stack.is_empty() && state.redo_stack.is_empty());
    }
}
