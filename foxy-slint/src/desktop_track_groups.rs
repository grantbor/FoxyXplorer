//! Translate shared folder rows to Slint. Folder keys never share the object ID channel.
use crate::{DesktopObject, DesktopWindow, PreviewState, NameQuery, publish_rows, track_details};
use foxy_services::track_groups::{Folder, Mode, Row};
use slint::{ComponentHandle, Model};
use std::{cell::RefCell, rc::Rc};

fn key(folder: Folder) -> String {
    match folder {
        Folder::Day(day) => return day.to_string(),
        Folder::Undated => "undated",
        Folder::Foot => "foot",
        Folder::Car => "car",
        Folder::Air => "air",
        Folder::Horse => "horse",
        Folder::Other => "other",
    }.into()
}

impl PreviewState {
    pub(crate) fn publish_track_rows(&self) {
        let rows = self.track_groups.rows(&self.tracks, &self.tracks_query).into_iter().filter_map(|row| {
            match row {
                Row::Header { folder, expanded, all_visible, any_visible } => Some(DesktopObject {
                    source_index: -1, folder_key: key(folder).into(), expanded,
                    visible: all_visible, partial: any_visible && !all_visible, ..Default::default()
                }),
                Row::Track(index) => {
                    let t = &self.tracks[index];
                    let mut row = DesktopObject {
                        name: t.name.as_str().into(), object_id: t.id.to_string().into(),
                        source_index: i32::try_from(index).ok()?, visible: t.visible,
                        selected: self.selection.tracks.contains(&t.id), ..Default::default()
                    };
                    track_details(&mut row, t, self.display_colors.get(&t.id).copied().unwrap_or(t.props.line_color));
                    Some(row)
                }
            }
        }).collect();
        publish_rows(&self.track_rows, rows);
    }

    pub(crate) fn reveal_track_folder(&mut self, id: u64) {
        if self.track_groups.mode == Mode::Flat { return; }
        let Some(t) = self.tracks.iter().find(|t| t.id == id) else { return; };
        if NameQuery::new(&self.tracks_query).matches(&t.name)
            && self.track_groups.reveal(t, !self.tracks_query.is_empty()) {
            self.publish_track_rows();
        }
    }

    fn current_folder(&self, token: &str) -> Option<Folder> {
        if !self.track_rows.iter().any(|r| r.folder_key.as_str() == token) { return None; }
        self.tracks.iter().filter_map(|t| self.track_groups.mode.folder(t)).find(|&f| key(f) == token)
    }
}

pub(crate) fn install(ui: &DesktopWindow, state: &Rc<RefCell<PreviewState>>) {
    let weak = ui.as_weak();
    let live = state.clone();
    ui.on_choose_track_grouping(move |index| {
        let Some(ui) = weak.upgrade() else { return; };
        if crate::tracklist_busy(&ui) { return; }
        let mode = match index { 0 => Mode::Flat, 1 => Mode::Date, 2 => Mode::Transport, _ => return };
        let mut state = live.borrow_mut();
        if mode == state.track_groups.mode { return; }
        state.sidebar_double_click.reset();
        state.last_track_clicked = None;
        state.track_groups.mode = mode;
        state.publish_track_rows();
        ui.set_track_grouping(index);
    });

    let weak = ui.as_weak();
    let live = state.clone();
    ui.on_track_folder_action(move |token, eye| {
        let Some(ui) = weak.upgrade() else { return; };
        if crate::tracklist_busy(&ui) { return; }
        let mut state = live.borrow_mut();
        let Some(folder) = state.current_folder(token.as_str()) else { return; };
        state.sidebar_double_click.reset();
        if eye {
            let PreviewState { track_groups, tracks, .. } = &mut *state;
            if !track_groups.toggle_visibility(tracks, folder) { return; }
            state.publish_list(&ui, true);
            state.invalidate_geometry(&ui);
            ui.set_import_dirty(true);
        } else {
            let searching = !state.tracks_query.is_empty();
            state.track_groups.toggle_fold(folder, searching);
            state.publish_track_rows();
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{collections::HashSet, sync::Arc};
    use foxy_core::domain::new_drawn_track;

    #[test]
    fn grouped_selection_follows_display_order_and_preserves_colors_and_history() {
        let mut state = PreviewState::default();
        state.tracks = ["Veter1", "Lisa2", "Bort3", "Avtonom1"].into_iter().enumerate()
            .map(|(i, name)| Arc::new(new_drawn_track(u64::MAX - i as u64,
                name.into(), [1, 2, 3], Vec::new()))).collect();
        state.track_centers = vec![None; 4];
        state.track_groups.mode = Mode::Transport;
        let id = u64::MAX;
        state.display_colors.insert(id, [4, 5, 6]);
        state.publish_track_rows();
        assert_eq!(state.track_rows.row_count(), 7);
        let row = state.track_rows.row_data(4).unwrap();
        assert_eq!(row.marker, crate::sidebar_color([4, 5, 6]));
        assert_eq!(row.source_index, 0);
        assert_eq!(row.object_id.as_str(), id.to_string().as_str());
        assert!(state.select_object(true, id - 3, false, false));
        assert!(state.select_object(true, id, false, true));
        assert_eq!(state.selection.tracks, HashSet::from([id - 3, id]));
        assert!(!state.move_dragged(true, id, 3));
        state.track_groups.toggle_fold(Folder::Foot, false);
        state.publish_track_rows();
        assert_eq!(state.track_rows.row_count(), 5);
        assert!(state.selection.tracks.contains(&(id - 3)));
        state.reveal_track_folder(id - 3);
        assert!(state.track_rows.row_data(2).unwrap().selected);
        state.track_groups.mode = Mode::Flat;
        state.publish_track_rows();
        assert_eq!(state.track_rows.row_count(), 4);
        assert_eq!(state.tracks[0].props.line_color, [1, 2, 3]);
        assert!(state.undo_stack.is_empty() && state.redo_stack.is_empty());
    }
}
