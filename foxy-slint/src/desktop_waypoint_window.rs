//! The native waypoint window owns the fields. PreviewState owns the draft
//! used by the map. Only Apply may insert or replace a session waypoint.
use crate::{
    Camera, DesktopWindow, GridDisplay, PreviewState, WaypointPropertiesWindow,
    creation_error, desktop_autosave::DesktopAutosave,
    desktop_waypoint_properties::{self, WaypointEdit}, tracklist_busy,
};
use slint::{CloseRequestResponse, ComponentHandle, PlatformError};
use std::{cell::{Cell, RefCell}, rc::Rc};

fn show_editor(parent: &DesktopWindow, editor: &WaypointPropertiesWindow) -> bool {
    if let Err(error) = editor.show() {
        parent.set_object_action_status(format!("{}: {error}",
            if parent.get_english() { "Cannot show waypoint properties" }
            else { "Не удалось открыть свойства точки" }).into());
        return false;
    }
    // A remap on Wayland also needs a fresh parent relationship.
    #[cfg(target_os = "linux")]
    crate::desktop_window_owner::attach_waypoint_properties(parent, editor);
    true
}

fn declination_at_center(camera: Camera) -> f64 {
    let (lat, lon) = camera.lat_lon();
    let (year, ordinal) = foxy_services::calendar::local_today();
    declination::declination_deg(lat, lon, year, ordinal).unwrap_or(f64::NAN)
}

fn begin(parent: &DesktopWindow, editor: &WaypointPropertiesWindow, state: &RefCell<PreviewState>,
    edit: WaypointEdit) {
    editor.set_english(parent.get_english());
    editor.set_dark_mode(parent.get_dark_mode());
    edit.publish(editor);
    editor.window().set_minimized(false);
    if !show_editor(parent, editor) { return; }
    {
        let mut state = state.borrow_mut();
        if edit.is_new() { state.waypoint_labels.invalidate(); }
        state.waypoint_edit = Some(edit);
    }
    parent.set_prop_waypoint(true);
    parent.set_prop_active(true);
    editor.invoke_reset_editor();
}

pub(crate) fn open_new(parent: &DesktopWindow, editor: &WaypointPropertiesWindow,
    state: &RefCell<PreviewState>, camera: Camera, lat: f64, lon: f64, from_context: bool) {
    if tracklist_busy(parent) { return; }
    let english = parent.get_english();
    let waypoint = {
        let Ok(state) = state.try_borrow() else { return; };
        if state.waypoint_edit.is_some() { return; }
        state.new_waypoint(lat, lon, |id| {
            // Preserve the two legacy names, including spacing.
            let prefix = if english { "New waypoint" } else { "Новая точка" };
            format!("{prefix}{}{id}", if from_context { "" } else { " " })
        })
    };
    let Some(waypoint) = waypoint else {
        parent.set_object_action_status(creation_error(english).into());
        return;
    };
    begin(parent, editor, state, WaypointEdit::new_draft(waypoint, declination_at_center(camera)));
}

fn finish(parent: &DesktopWindow, state: &mut PreviewState, autosave: &RefCell<DesktopAutosave>,
    apply: bool) {
    let Some(edit) = state.waypoint_edit.take() else { return; };
    let id = edit.id();
    let redraw_on_discard = edit.is_new() || edit.visual_change();
    let changed = if edit.is_new() {
        let inserted = apply && edit.into_new().is_some_and(|w| state.insert_new_waypoint(w, false));
        if apply && !inserted { parent.set_object_action_status(creation_error(parent.get_english()).into()); }
        inserted
    } else {
        apply && state.commit_existing_waypoint_edit(edit)
    };
    if changed || redraw_on_discard { state.waypoint_labels.invalidate(); }
    if changed {
        state.unfold_waypoint(id);
        state.publish_list(parent, false);
        parent.set_import_dirty(true);
        parent.set_session_save_status("".into());
        autosave.borrow_mut().request_soon();
    }
    parent.set_prop_active(false);
    parent.set_prop_waypoint(false);
}

pub(crate) fn install(
    parent: &DesktopWindow,
    preview: &Rc<RefCell<PreviewState>>,
    autosave: &Rc<RefCell<DesktopAutosave>>,
    camera: &Rc<Cell<Camera>>,
    grids: &Rc<RefCell<GridDisplay>>,
) -> Result<WaypointPropertiesWindow, PlatformError> {
    let editor = WaypointPropertiesWindow::new()?;
    desktop_waypoint_properties::install_palettes(&editor);
    {
        let state = Rc::clone(preview);
        let camera = Rc::clone(camera);
        let main = parent.as_weak();
        let child = editor.as_weak();
        parent.on_open_waypoint_properties(move |index| {
            let (Some(parent), Some(editor)) = (main.upgrade(), child.upgrade()) else { return; };
            if tracklist_busy(&parent) { return; }
            let edit = {
                let state = state.borrow();
                if state.waypoint_edit.is_some() { return; }
                let Ok(index) = usize::try_from(index) else { return; };
                let Some(point) = state.waypoints.get(index) else { return; };
                WaypointEdit::new(point.clone(), declination_at_center(camera.get()))
                    .with_managed_slot(state.waypoint_slot_protected(point.id))
            };
            begin(&parent, &editor, &state, edit);
        });
    }
    {
        let main = parent.as_weak();
        let child = editor.as_weak();
        parent.on_present_waypoint_properties(move || {
            let (Some(parent), Some(editor)) = (main.upgrade(), child.upgrade()) else { return; };
            if !parent.get_prop_active() || !parent.get_prop_waypoint() { return; }
            editor.window().set_minimized(false);
            if let Err(error) = editor.hide() {
                eprintln!("[waypoint-properties] hide: {error}");
                return;
            }
            // Never republish the draft on restore: partial text, including
            // an invalid coordinate expression, belongs to the editor.
            show_editor(&parent, &editor);
        });
    }
    {
        let child = editor.as_weak();
        parent.on_dismiss_waypoint_properties(move || {
            if let Some(editor) = child.upgrade() {
                if let Err(error) = editor.hide() { eprintln!("[waypoint-properties] hide: {error}"); }
            }
        });
    }
    {
        let state = Rc::clone(preview);
        let child = editor.as_weak();
        let grids = Rc::clone(grids);
        editor.on_edit_waypoint_property(move |field, value| {
            let Some(editor) = child.upgrade() else { return; };
            let mut state = state.borrow_mut();
            if !state.waypoint_properties_writable() {
                if state.waypoint_edit.is_some() { editor.set_prop_readonly(true); }
                return;
            }
            let Some(edit) = state.waypoint_edit.as_mut() else { return; };
            let old = edit.render_style();
            let accepted = if field == 2 {
                edit.edit_coordinates(value.as_str(), grids.borrow().active_grid())
            } else { edit.edit(field, value.as_str()) };
            edit.publish_error(&editor);
            if accepted {
                let next = edit.render_style();
                if (old.0, old.1) != (next.0, next.1) { edit.publish_elevation(&editor); }
                edit.publish_colors(&editor);
                if old != next { state.waypoint_labels.invalidate(); }
            }
        });
    }
    {
        let state = Rc::clone(preview);
        let child = editor.as_weak();
        editor.on_edit_waypoint_category(move |index| {
            let Some(editor) = child.upgrade() else { return; };
            let mut state = state.borrow_mut();
            if !state.waypoint_properties_writable() {
                if state.waypoint_edit.is_some() { editor.set_prop_readonly(true); }
                return;
            }
            let Some(edit) = state.waypoint_edit.as_mut() else { return; };
            let old = edit.render_style();
            if edit.category(index) {
                let redraw = old != edit.render_style();
                edit.publish_category(&editor);
                if redraw { state.waypoint_labels.invalidate(); }
            }
        });
    }
    {
        let main = parent.as_weak();
        let child = editor.as_weak();
        let state = Rc::clone(preview);
        let autosave = Rc::clone(autosave);
        editor.on_finish_waypoint_properties(move |apply| {
            let (Some(parent), Some(editor)) = (main.upgrade(), child.upgrade()) else { return; };
            if apply {
                let state = state.borrow();
                if !state.waypoint_properties_writable() {
                    editor.set_prop_readonly(true);
                    return;
                }
                if !state.waypoint_edit.as_ref().is_some_and(WaypointEdit::valid) { return; }
            }
            if let Err(error) = editor.hide() {
                eprintln!("[waypoint-properties] hide: {error}");
                return;
            }
            finish(&parent, &mut state.borrow_mut(), &autosave, apply);
        });
    }
    {
        let main = parent.as_weak();
        let state = Rc::clone(preview);
        let autosave = Rc::clone(autosave);
        editor.window().on_close_requested(move || {
            if let Some(parent) = main.upgrade() {
                finish(&parent, &mut state.borrow_mut(), &autosave, false);
            }
            CloseRequestResponse::HideWindow
        });
    }
    Ok(editor)
}
