//! A normal Slint top-level window on the desktop event loop. The parent
//! retains the session, renderer, history and the foreground operation guard.
use crate::{
    DesktopWindow, NativeDialogGuard, PreviewState, TrackPropertiesWindow, desktop_autosave::DesktopAutosave,
    desktop_export, desktop_properties, tracklist_busy,
};
use foxy_core::domain::Track;
use slint::{CloseRequestResponse, ComponentHandle, PlatformError};
use std::{cell::RefCell, path::PathBuf, rc::Rc, sync::Arc};

#[derive(Debug, PartialEq, Eq)]
enum CloseAction { Ignore, DeclineOverwrite, Discard }

fn close_action(native_dialog: bool, saving: bool, confirming: bool) -> CloseAction {
    if native_dialog { CloseAction::Ignore }
    else if confirming { CloseAction::DeclineOverwrite }
    else if saving { CloseAction::Ignore }
    else { CloseAction::Discard }
}

fn saving(parent: &DesktopWindow, editor: &TrackPropertiesWindow, value: bool) {
    parent.set_prop_saving(value);
    editor.set_prop_saving(value);
}

fn finish(parent: &DesktopWindow, state: &mut PreviewState, autosave: &RefCell<DesktopAutosave>, apply: bool) {
    let Some(edit) = state.track_edit.take() else { return; };
    let redraw_on_discard = edit.visual_change();
    let before = apply.then(|| state.history_snapshot("track-properties"));
    if apply && !state.tracklist_slot_protected(edit.id()) && edit.commit(&mut state.tracks) {
        if let Some(before) = before { state.record_history(before); }
        state.publish_list(parent, true);
        parent.set_import_dirty(true);
        parent.set_session_save_status("".into());
        autosave.borrow_mut().request_soon();
    } else if redraw_on_discard {
        state.invalidate_geometry(parent);
    }
    parent.set_prop_active(false);
}

fn write(parent: &DesktopWindow, editor: &TrackPropertiesWindow, state: &RefCell<PreviewState>,
    snapshot: Arc<Track>, path: PathBuf) {
    if desktop_export::protected_destination(&state.borrow(), &path) {
        editor.set_prop_save_error(if parent.get_english() { "FoxySync: protected destination" }
            else { "FoxySync: файл защищён от перезаписи" }.into());
        saving(parent, editor, false);
        return;
    }
    match desktop_export::start_track_save(snapshot, path) {
        Ok(worker) => state.borrow_mut().track_save = Some(worker),
        Err(error) => {
            editor.set_prop_save_error(format!("{}: {error}",
                if parent.get_english() { "Cannot start save" } else { "Не удалось запустить сохранение" }).into());
            saving(parent, editor, false);
        }
    }
}

// Reapply the owner on every show, including when Wayland has recreated
// the surface. Window levels alone are unsupported on Wayland.
fn show_editor(_parent: &DesktopWindow, editor: &TrackPropertiesWindow) -> Result<(), PlatformError> {
    editor.show()?;
    #[cfg(target_os = "linux")]
    crate::desktop_window_owner::attach_track_properties(_parent, editor);
    Ok(())
}

pub(crate) fn install(
    parent: &DesktopWindow,
    preview: &Rc<RefCell<PreviewState>>,
    autosave: &Rc<RefCell<DesktopAutosave>>,
    export_kit: &Rc<RefCell<Option<PathBuf>>>,
) -> Result<TrackPropertiesWindow, PlatformError> {
    let editor = TrackPropertiesWindow::new()?;
    desktop_properties::install_track_palettes(&editor);
    {
        let state = Rc::clone(preview);
        let main = parent.as_weak();
        let child = editor.as_weak();
        parent.on_open_track_properties(move |index| {
            let (Some(parent), Some(editor)) = (main.upgrade(), child.upgrade()) else { return; };
            if tracklist_busy(&parent) { return; }
            let edit = {
                let state = state.borrow();
                let Ok(index) = usize::try_from(index) else { return; };
                let Some(track) = state.tracks.get(index) else { return; };
                desktop_properties::TrackEdit::new(track.clone())
                    .with_managed_slot(state.tracklist_slot_protected(track.id))
            };
            editor.set_english(parent.get_english());
            editor.set_dark_mode(parent.get_dark_mode());
            editor.set_prop_error("".into());
            editor.set_prop_save_error("".into());
            edit.publish(&editor, None);
            editor.window().set_minimized(false);
            if let Err(error) = show_editor(&parent, &editor) {
                parent.set_export_status(format!("{}: {error}",
                    if parent.get_english() { "Cannot open track properties" } else { "Не удалось открыть свойства трека" }).into());
                return;
            }
            state.borrow_mut().track_edit = Some(edit);
            parent.set_prop_waypoint(false);
            parent.set_prop_active(true);
            editor.invoke_reset_editor();
        });
    }
    {
        let child = editor.as_weak();
        let main = parent.as_weak();
        // Present only on an explicit request. A minimized Wayland surface
        // may need remapping. The component and all draft fields stay alive.
        parent.on_present_track_properties(move || {
            let (Some(parent), Some(editor)) = (main.upgrade(), child.upgrade()) else { return; };
            if !parent.get_prop_active() || parent.get_prop_waypoint() || NativeDialogGuard::active() { return; }
            if editor.get_prop_saving() && editor.get_save_prompt().is_empty() { return; }
            editor.window().set_minimized(false);
            if let Err(error) = editor.hide().and_then(|_| show_editor(&parent, &editor)) {
                parent.set_export_status(format!("{}: {error}",
                    if parent.get_english() { "Cannot show track properties" } else { "Не удалось показать свойства трека" }).into());
            }
        });
    }
    {
        let state = Rc::clone(preview);
        let main = parent.as_weak();
        let child = editor.as_weak();
        editor.on_edit_track_property(move |field, value| {
            let (Some(parent), Some(editor)) = (main.upgrade(), child.upgrade()) else { return; };
            if editor.get_prop_saving() || !parent.get_prop_active() { return; }
            let mut state = state.borrow_mut();
            if state.track_edit.as_ref().is_some_and(|edit| state.tracklist_slot_protected(edit.id())) { return; }
            let Some(edit) = state.track_edit.as_mut() else { return; };
            let old_style = edit.render_style();
            editor.set_prop_save_error("".into());
            if desktop_properties::input(field, value.as_str()).is_some_and(|input| edit.edit(input)) {
                let redraw = old_style != edit.render_style();
                edit.publish(&editor, (field == 6).then_some(value.as_str()));
                editor.set_prop_error("".into());
                if redraw { state.invalidate_geometry(&parent); }
            } else {
                editor.set_prop_error((if editor.get_english() { "Invalid value; correct it or cancel." }
                    else { "Недопустимое значение; исправьте его или отмените изменения." }).into());
            }
        });
    }
    {
        let state = Rc::clone(preview);
        let main = parent.as_weak();
        let child = editor.as_weak();
        let autosave = Rc::clone(autosave);
        editor.on_finish_track_properties(move |apply| {
            let (Some(parent), Some(editor)) = (main.upgrade(), child.upgrade()) else { return; };
            if editor.get_prop_saving() || NativeDialogGuard::active()
                || (apply && (editor.get_prop_readonly() || !editor.get_prop_error().is_empty())) { return; }
            if let Err(error) = editor.hide() {
                editor.set_prop_save_error(error.to_string().into());
                return;
            }
            finish(&parent, &mut state.borrow_mut(), &autosave, apply);
        });
    }
    {
        let state = Rc::clone(preview);
        let main = parent.as_weak();
        let child = editor.as_weak();
        let autosave = Rc::clone(autosave);
        editor.window().on_close_requested(move || {
            let (Some(parent), Some(editor)) = (main.upgrade(), child.upgrade()) else {
                return CloseRequestResponse::HideWindow;
            };
            match close_action(NativeDialogGuard::active(), editor.get_prop_saving(), !editor.get_save_prompt().is_empty()) {
                CloseAction::Ignore => CloseRequestResponse::KeepWindowShown,
                CloseAction::DeclineOverwrite => {
                    editor.invoke_save_answer(false);
                    CloseRequestResponse::KeepWindowShown
                }
                CloseAction::Discard => {
                    finish(&parent, &mut state.borrow_mut(), &autosave, false);
                    CloseRequestResponse::HideWindow
                }
            }
        });
    }

    // Only the extra extension-confirmation path needs a pending snapshot.
    // No parent-window confirmation can be obscured by the editor.
    let pending = Rc::new(RefCell::new(None::<(Arc<Track>, PathBuf)>));
    {
        let pending = pending.clone();
        let state = Rc::clone(preview);
        let main = parent.as_weak();
        let child = editor.as_weak();
        let kit = Rc::clone(export_kit);
        editor.on_save_track_properties(move || {
            let (Some(parent), Some(editor)) = (main.upgrade(), child.upgrade()) else { return; };
            if !parent.get_prop_active() || editor.get_prop_saving() || !editor.get_prop_error().is_empty() { return; }
            let snapshot = {
                let state = state.borrow();
                state.track_edit.as_ref().filter(|edit| !state.tracklist_slot_protected(edit.id()))
                    .and_then(|edit| edit.save_snapshot(&state.tracks))
            };
            let Some(snapshot) = snapshot else { return; };
            let directory = kit.borrow().as_ref().and_then(|kit| {
                let tracks = kit.join("10-Tracks");
                if tracks.is_dir() { Some(tracks) } else if kit.is_dir() { Some(kit.clone()) } else { None }
            });
            let Some(_dialog_guard) = NativeDialogGuard::enter() else { return; };
            editor.set_prop_save_error("".into());
            saving(&parent, &editor, true);
            // Do not hold a session borrow across the platform file dialog.
            match desktop_export::choose_track_destination(&editor, &snapshot.props.description, directory.as_deref()) {
                Ok(Some((path, Some(prompt)))) => {
                    *pending.borrow_mut() = Some((snapshot, path));
                    editor.set_save_prompt(prompt.description.into());
                    return;
                }
                Ok(Some((path, None))) => {
                    write(&parent, &editor, &state, snapshot, path);
                    return;
                }
                Ok(None) => {}
                Err(error) => editor.set_prop_save_error(error.into()),
            }
            saving(&parent, &editor, false);
        });
    }
    {
        let state = Rc::clone(preview);
        let main = parent.as_weak();
        let child = editor.as_weak();
        editor.on_save_answer(move |accepted| {
            let (Some(parent), Some(editor)) = (main.upgrade(), child.upgrade()) else { return; };
            let Some((snapshot, path)) = pending.borrow_mut().take() else { return; };
            editor.set_save_prompt("".into());
            if accepted { write(&parent, &editor, &state, snapshot, path); }
            else { saving(&parent, &editor, false); }
        });
    }
    Ok(editor)
}

pub(crate) fn poll(ui: &DesktopWindow, editor: &TrackPropertiesWindow, preview_state: &RefCell<PreviewState>,
    autosave: &RefCell<DesktopAutosave>) {
    use std::sync::mpsc::TryRecvError;
    let mut state = preview_state.borrow_mut();
    let result = state.track_save.as_ref().map(|worker| worker.try_recv());
    if let Some(result) = result.filter(|result| !matches!(result, Err(TryRecvError::Empty))) {
        state.track_save = None;
        saving(ui, editor, false);
        match result {
            Ok(desktop_export::TrackSaveResult { path, result: Ok(()) }) => {
                let before = state.history_snapshot("track-properties");
                let committed = state.track_edit.take().is_some_and(|edit| {
                    !state.tracklist_slot_protected(edit.id()) && edit.commit_saved(&mut state.tracks)
                });
                if committed {
                    // commit_saved preserves Arc identity on a no-op save.
                    if before.tracks.iter().zip(&state.tracks).any(|(a, b)| !Arc::ptr_eq(a, b)) {
                        state.record_history(before);
                    }
                    state.publish_list(ui, true);
                    ui.set_import_dirty(true);
                    ui.set_session_save_status("".into());
                    autosave.borrow_mut().request_soon();
                    ui.set_export_status(format!("{}: {}", if ui.get_english() { "Saved" } else { "Сохранено" }, path.display()).into());
                } else {
                    // A stale completion must never replace a different object.
                    state.invalidate_geometry(ui);
                    ui.set_export_status(format!("{}: {}", if ui.get_english() { "File saved, but track changed; session not updated" } else { "Файл сохранён, но объект изменился; сессия не обновлена" }, path.display()).into());
                }
                ui.set_prop_active(false);
                drop(state);
                if let Err(error) = editor.hide() { eprintln!("[track-properties] hide: {error}"); }
            }
            Ok(desktop_export::TrackSaveResult { path, result: Err(error) }) => {
                editor.set_prop_save_error(format!("{}: {}: {error}", if ui.get_english() { "Save failed" } else { "Ошибка сохранения" }, path.display()).into());
            }
            Err(_) => editor.set_prop_save_error((if ui.get_english() { "Save worker failed" } else { "Ошибка фоновой записи" }).into()),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn closing_an_idle_editor_cancels_the_preview() {
        assert_eq!(close_action(false, false, false), CloseAction::Discard);
    }

    #[test]
    fn closing_during_save_never_discards_or_confirms() {
        assert_eq!(close_action(true, true, false), CloseAction::Ignore);
        assert_eq!(close_action(false, true, false), CloseAction::Ignore);
        assert_eq!(close_action(false, true, true), CloseAction::DeclineOverwrite);
        assert_eq!(close_action(true, true, true), CloseAction::Ignore);
    }
}
