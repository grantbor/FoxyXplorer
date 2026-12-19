//! Native Slint adapter. Only the main thread touches editor models.
use crate::{DesktopWindow, FoxySyncWindow, PreviewState, TrackPropertiesWindow, WaypointPropertiesWindow,
    desktop_foxydrop::DropDisplay, desktop_grid::GridDisplay, desktop_session, center_of};
use foxy_services::foxysync::{Phase, Role, auto_import::ImportState, client::Client, network};
use slint::{CloseRequestResponse, ComponentHandle, Model, PlatformError, SharedString, VecModel};
use std::{cell::{Cell, RefCell}, path::{Path, PathBuf}, rc::Rc, sync::Arc};

type Shared<T> = Rc<RefCell<T>>;

fn preferences(profile: &Path) -> (Role, String) {
    let saved = std::fs::read_to_string(profile.join("foxysync.txt")).unwrap_or_default();
    let mut lines = saved.lines();
    let role = Role::from_config(lines.next().unwrap_or_default());
    let ip = lines.next().unwrap_or_default().trim();
    (role, ip.to_owned())
}

pub(crate) fn remember(profile: &Path, role: Role, ip: &str) -> std::io::Result<()> {
    std::fs::create_dir_all(profile)?;
    let ip = ip.lines().next().unwrap_or_default().trim();
    foxy_services::atomic_write::write(&profile.join("foxysync.txt"), format!("{}\n{ip}\n", role.as_config()))
}

fn phase_number(phase: Phase) -> i32 {
    match phase {
        Phase::Off => 0, Phase::Waiting => 1, Phase::Pairing => 2,
        Phase::Connected => 3, Phase::Lost => 4,
    }
}

fn label(phase: Phase, coordinator: bool, en: bool) -> &'static str {
    let (ru, english) = match phase {
        Phase::Off => ("Выключен", "Off"),
        Phase::Waiting if coordinator => ("Ожидание ОК", "Waiting for Cartographer"),
        Phase::Waiting => ("Ожидание Координатора", "Waiting for Coordinator"),
        Phase::Pairing => ("Сопряжение компьютеров", "Pairing computers"),
        Phase::Connected => ("Есть контакт", "Connected"),
        Phase::Lost => ("Связь потеряна · переподключение", "Connection lost · reconnecting"),
    };
    if en { english } else { ru }
}

pub(crate) struct SyncDisplay {
    parent: slint::Weak<DesktopWindow>,
    form: FoxySyncWindow,
    profile: PathBuf,
    kit: Shared<Option<PathBuf>>,
    grids: Shared<GridDisplay>,
    drop_display: Shared<DropDisplay>,
    client: RefCell<Option<Client>>,
    locked: Cell<bool>,
    notice: RefCell<String>,
    prompted: RefCell<Option<String>>,
    seq: Cell<u64>,
}

impl SyncDisplay {
    pub fn install(ui: &DesktopWindow, profile: &Path, kit: &Shared<Option<PathBuf>>,
        grids: &Shared<GridDisplay>, drop_display: &Shared<DropDisplay>) -> Result<Rc<Self>, PlatformError> {
        let form = FoxySyncWindow::new()?;
        let (role, ip) = preferences(profile);
        form.set_role_index(if role == Role::Coordinator { 1 } else { 0 });
        form.set_peer_ip(ip.into());
        let this = Rc::new(Self {
            parent: ui.as_weak(), form, profile: profile.to_owned(), kit: kit.clone(),
            grids: grids.clone(), drop_display: drop_display.clone(), client: RefCell::default(),
            locked: Cell::new(false), notice: RefCell::default(), prompted: RefCell::default(),
            seq: Cell::new(0),
        });
        let weak = Rc::downgrade(&this);
        ui.on_show_foxysync(move || {
            if let Some(s) = weak.upgrade() { s.show(); }
        });
        let weak = Rc::downgrade(&this);
        this.form.on_refresh(move || {
            if let Some(s) = weak.upgrade() { s.refresh_ips(); }
        });
        let weak = Rc::downgrade(&this);
        this.form.on_toggle_service(move || {
            if let Some(s) = weak.upgrade() { s.toggle(); }
        });
        let weak = Rc::downgrade(&this);
        this.form.on_approve(move |code| {
            if let Some(s) = weak.upgrade() {
                if s.client.borrow().as_ref().is_some_and(|c| c.confirm(code.as_str())) {
                    s.form.set_confirmed(true);
                }
            }
        });
        let weak = Rc::downgrade(&this);
        this.form.on_forget(move || {
            let Some(s) = weak.upgrade() else { return; };
            if s.client.borrow().is_some() || !s.form.get_reset_armed() { return; }
            s.form.set_reset_armed(false);
            s.notice.replace(network::forget_peer(&s.profile).err().unwrap_or_default());
            s.form.set_pinned(network::has_peer(&s.profile));
            s.form.set_details(s.notice.borrow().as_str().into());
        });
        let weak = Rc::downgrade(&this);
        this.form.on_dismiss(move || {
            if let Some(s) = weak.upgrade() { s.close(); }
        });
        let weak = Rc::downgrade(&this);
        this.form.window().on_close_requested(move || {
            if let Some(s) = weak.upgrade() { s.close(); }
            CloseRequestResponse::KeepWindowShown
        });
        Ok(this)
    }

    fn refresh_ips(&self) {
        if self.client.borrow().is_some() { return; }
        let old = usize::try_from(self.form.get_ip_index()).ok()
            .and_then(|i| self.form.get_ips().row_data(i));
        let ips: Vec<SharedString> = foxy_services::foxydrop::local_ipv4_addresses()
            .into_iter().map(|ip| ip.to_string().into()).collect();
        let index = if ips.is_empty() { -1 } else {
            ips.iter().position(|v| old.as_ref() == Some(v)).unwrap_or(0) as i32
        };
        self.form.set_ips(Rc::new(VecModel::from(ips)).into());
        self.form.set_ip_index(index);
    }

    fn show(&self) {
        let Some(ui) = self.parent.upgrade() else { return; };
        if ui.get_toolbar_dialog() != 3 { return; }
        self.form.set_english(ui.get_english());
        self.form.set_dark_mode(ui.get_dark_mode());
        self.form.set_kit(self.kit.borrow().as_deref().map(|p| p.display().to_string()).unwrap_or_default().into());
        self.form.set_reset_armed(false);
        self.form.set_pinned(network::has_peer(&self.profile));
        if self.form.get_role_index() == 1 { self.refresh_ips(); }
        self.render(&ui);
        self.form.window().set_minimized(false);
        if let Err(e) = self.form.show() {
            ui.set_object_action_status(e.to_string().into());
            self.close();
            return;
        }
        #[cfg(target_os = "linux")]
        crate::desktop_window_owner::attach_auxiliary(&ui, &self.form, "foxysync");
    }

    fn close(&self) {
        self.form.set_reset_armed(false);
        let _ = self.form.hide();
        if let Some(ui) = self.parent.upgrade() {
            if ui.get_toolbar_dialog() == 3 { ui.invoke_close_toolbar_dialog(); }
        }
    }

    fn toggle(&self) {
        let Some(ui) = self.parent.upgrade() else { return; };
        if ui.get_toolbar_dialog() != 3 { return; }
        if self.client.borrow().is_some() { self.stop(&ui); return; }
        let Some(kit) = self.kit.borrow().clone() else { return; };
        let role = if self.form.get_role_index() == 1 { Role::Coordinator } else { Role::Cartographer };
        let ip = self.form.get_peer_ip().trim().to_owned();
        let grid = if role == Role::Coordinator { self.grids.borrow().import_grid() } else { None };
        self.form.set_reset_armed(false);
        self.form.set_events("".into());
        self.form.set_counts("".into());
        self.seq.set(0);
        match Client::start(&self.profile, &kit, role, &ip, grid) {
            Ok(client) => {
                self.client.replace(Some(client));
                self.notice.replace(remember(&self.profile, role, &ip).err().map(|e| e.to_string()).unwrap_or_default());
            }
            Err(error) => { self.notice.replace(error); }
        }
        self.render(&ui);
    }

    pub fn stop(&self, ui: &DesktopWindow) {
        if let Some(c) = self.client.borrow_mut().as_mut() { c.stop(); }
        self.render(ui);
    }

    pub fn shutdown(&self) {
        drop(self.client.take());
        let _ = self.form.hide();
    }

    fn render(&self, ui: &DesktopWindow) {
        let live = self.client.borrow();
        let snapshot = live.as_ref().map(Client::snapshot);
        let stopping = live.as_ref().is_some_and(Client::stopping);
        let coordinator = live.as_ref().is_some_and(|c| c.role() == Role::Coordinator);
        // Remember successful bind even if Stop happened between two ticks.
        if snapshot.as_ref().is_some_and(|s| s.coordinator_started) && !self.locked.replace(true) {
            self.drop_display.borrow_mut().stop(ui);
        }
        // While binding, prevent a new competing operation. A failed bind
        // does not latch the process lock or stop an existing receiver.
        ui.set_sync_blocked(self.locked.get() || (coordinator && !stopping));
        let phase = if stopping { Phase::Off } else { snapshot.as_ref().map_or(Phase::Off, |s| s.phase) };
        let before = ui.get_sync_phase();
        ui.set_sync_phase(phase_number(phase));
        let en = ui.get_english();
        self.form.set_service_active(live.is_some());
        self.form.set_stopping(stopping);
        self.form.set_connected(phase == Phase::Connected);
        self.form.set_status(if stopping {
            if en { "Stopping…" } else { "Остановка…" }
        } else { label(phase, coordinator, en) }.into());
        let code = snapshot.as_ref().filter(|_| phase == Phase::Pairing).and_then(|s| s.code.as_deref()).unwrap_or("");
        if self.form.get_code().as_str() != code {
            self.form.set_confirmed(false);
            self.form.set_code(code.into());
            self.prompted.replace(None);
        }
        let mut lines = Vec::new();
        if let Some(s) = &snapshot {
            if self.seq.get() != s.received_seq {
                self.seq.set(s.received_seq);
                if let Some(event) = &s.last_event { ui.set_object_action_status(event.as_str().into()); }
                self.form.set_events(s.recent_events.iter().rev().take(5)
                    .map(|(_, msg)| msg.as_str()).collect::<Vec<_>>().join("\n").into());
            }
            if !matches!(phase, Phase::Pairing | Phase::Connected) && !stopping {
                if let Some(message) = &s.message { lines.push(message.clone()); }
            }
        }
        if coordinator && !stopping && !self.locked.get() && phase == Phase::Waiting {
            self.form.set_status(if en { "Starting Coordinator…" } else { "Запуск Координатора…" }.into());
        }
        if self.locked.get() {
            lines.push(if en { "FoxyDrop and FoxyUpload disabled until exit." }
                else { "FoxyDrop и FoxyUpload отключены до выхода из приложения." }.to_owned());
        }
        if !self.notice.borrow().is_empty() { lines.push(self.notice.borrow().clone()); }
        self.form.set_details(lines.join("\n").into());
        let departed = before == 3 && (phase == Phase::Lost || snapshot.as_ref().is_some_and(|s| s.peer_left));
        let pending = !code.is_empty() && self.prompted.borrow().as_deref() != Some(code);
        drop(live);
        if (pending || departed) && !crate::tracklist_busy(ui) {
            ui.invoke_request_sync();
        }
        if !code.is_empty() && ui.get_toolbar_dialog() == 3 { self.prompted.replace(Some(code.to_owned())); }
    }

    /// The caller refreshes search and requests an autosave once per batch.
    pub fn poll(&self, ui: &DesktopWindow, state: &RefCell<PreviewState>,
        track: &TrackPropertiesWindow, waypoint: &WaypointPropertiesWindow) -> bool {
        if self.client.borrow().is_none() { return false; }
        if self.client.borrow().as_ref().is_some_and(Client::finished) {
            self.render(ui);
            let Some(client) = self.client.take() else { return false; };
            if !client.stopping() {
                self.notice.replace(if ui.get_english() { "FoxySync worker stopped" } else { "Служба FoxySync завершена" }.into());
            }
            self.form.set_counts("".into());
            self.form.set_pinned(network::has_peer(&self.profile));
            self.render(ui);
            return false;
        }
        self.render(ui);
        if crate::NativeDialogGuard::active() || crate::confirmation_pending() || ui.get_prop_saving()
            || ui.get_import_stage() != 0 || ui.get_export_stage() != 0 || ui.get_kit_download_stage() != 0 {
            return false;
        }
        let Ok(mut state) = state.try_borrow_mut() else { return false; };
        // A new waypoint has a provisional ID until Apply.
        if state.waypoint_edit.as_ref().is_some_and(|e| e.is_new()) { return false; }
        let old_track = state.track_edit.as_ref().and_then(|e| state.tracks.iter().find(|t| t.id == e.id())).cloned();
        let old_point = state.waypoint_edit.as_ref().and_then(|e| state.waypoints.iter().find(|p| p.id == e.id())).cloned();
        let update = {
            let mut live = self.client.borrow_mut();
            let Some(c) = live.as_mut() else { return false; };
            if c.stopping() { return false; }
            // Preserve a fresh workspace's lack of metadata until the first
            // successful install. Merely running as OK never edits a session.
            let fresh = state.session_metadata.is_none();
            let update = c.poll(&mut state.sync_model());
            if fresh && !update.changed { state.session_metadata = None; }
            update
        };
        if let Some((tracks, exchange)) = update.counts {
            let count = exchange.map(|n| n.to_string()).unwrap_or_else(|| if ui.get_english() { "paused" } else { "приостановлен" }.into());
            let text = if ui.get_english() { format!("Local geodata files: {tracks} · 2OK: {count}") }
                else { format!("Геофайлов на диске: {tracks} · 2OK: {count}") };
            self.form.set_counts(text.into());
        }
        if let Some(error) = update.error {
            ui.set_object_action_status(format!("FoxySync: {error}").into());
            self.notice.replace(error);
        }
        if !update.changed { return false; }
        let cancel_track = old_track.is_some_and(|old| !state.tracks.iter().any(|t| Arc::ptr_eq(t, &old)));
        let cancel_point = old_point.is_some_and(|old| !state.waypoints.iter().any(|p| Arc::ptr_eq(p, &old)));
        state.sync_refresh();
        state.publish_list(ui, true);
        state.publish_list(ui, false);
        state.publish_selection();
        state.invalidate_geometry(ui);
        drop(state);
        if cancel_track { track.invoke_finish_track_properties(false); }
        if cancel_point { waypoint.invoke_finish_waypoint_properties(false); }
        ui.set_import_dirty(true);
        ui.set_session_save_status("".into());
        true
    }
}

impl PreviewState {
    fn sync_model(&mut self) -> ImportState<'_> {
        let meta = self.session_metadata.get_or_insert_with(desktop_session::empty_session);
        ImportState {
            tracks: &mut self.tracks, waypoints: &mut self.waypoints, next_id: &mut self.next_id,
            sync_track_slots: &mut meta.sync_track_slots, sync_waypoint_slots: &mut meta.sync_waypoint_slots,
            sync_dismissed: &meta.sync_dismissed,
        }
    }

    fn sync_refresh(&mut self) {
        self.track_centers = self.tracks.iter().map(|t| center_of(t.segments.iter()
            .flat_map(|seg| seg.points.iter()).map(|p| (p.lat, p.lon)))).collect();
        self.waypoint_centers = self.waypoints.iter().map(|w| center_of([(w.lat, w.lon)])).collect();
        self.selection.prune_after_history_restore(&self.tracks, &self.waypoints);
        self.tracklist.retire_unavailable(&self.tracks, &mut self.selection);
        self.map_vertices.clear();
        self.waypoint_labels.invalidate();
        self.map_context = None;
        self.sidebar_double_click.reset();
        self.rebalance_history();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::desktop_export::protected_destination;
    use foxy_core::{domain::{FileSource, new_drawn_track, new_user_waypoint}, session};
    use foxy_services::foxysync::{inventory, auto_import::load_stable};
    use std::{collections::HashSet, fs};

    #[test]
    fn only_role_and_address_are_restored_in_the_slint_profile() {
        let temp = tempfile::tempdir().unwrap();
        let profile = temp.path().join("slint");
        assert_eq!(preferences(&profile), (Role::Cartographer, String::new()));
        assert!(!profile.exists());
        remember(&profile, Role::Coordinator, " 192.0.2.1 ").unwrap();
        assert_eq!(preferences(&profile), (Role::Coordinator, "192.0.2.1".into()));
        assert_eq!(fs::read_dir(&profile).unwrap().count(), 1);
        assert!(!network::has_peer(&profile));
    }

    fn import(state: &mut PreviewState, dir: &Path, received: bool) {
        let stamp = inventory(dir, true).unwrap().files.remove(0);
        let parsed = load_stable(dir, &stamp, None).unwrap().unwrap();
        let owner = received.then_some(stamp.path.as_path());
        state.sync_model().install(dir, &stamp, owner, None, parsed).unwrap();
        state.sync_refresh();
    }

    #[test]
    fn received_update_keeps_ids_visibility_local_edits_and_session_dismissals() {
        let temp = tempfile::tempdir().unwrap();
        let dir = temp.path();
        let input = dir.join("from-ok.gpx");
        let write = |lat: &str| fs::write(&input, format!(
            r#"<gpx><wpt lat="{lat}" lon="83.1"><name>Point</name></wpt><trk><name>Route</name><trkseg><trkpt lat="{lat}" lon="83.1"/><trkpt lat="55.3" lon="83.2"/></trkseg></trk></gpx>"#
        )).unwrap();
        let mut state = PreviewState::default();
        state.waypoints.push(Arc::new(new_user_waypoint(100, "Local".into(), 83., 55.)));
        write("55.1");
        import(&mut state, dir, true);
        let id = state.tracks[0].id;
        let point = state.waypoints[1].id;
        assert!(id > 100 && point > id);
        assert!(matches!(&state.tracks[0].source, FileSource::Synced { .. }));
        assert!(state.waypoint_protected(&state.waypoints[1]));
        assert!(state.undo_stack.is_empty());
        Arc::make_mut(&mut state.tracks[0]).visible = false;
        state.copy_track(id, "copy").unwrap();
        let copy = state.tracks[1].id;
        assert!(matches!(&state.tracks[1].source, FileSource::New));
        write("55.25");
        import(&mut state, dir, true);
        assert_eq!(state.tracks.len(), 2);
        assert_eq!(state.track_centers.len(), 2);
        assert_eq!(state.waypoints[0].id, 100);
        assert_eq!(state.waypoints[1].id, point);
        assert_eq!(state.waypoints[1].lat, 55.25);
        let current = state.tracks.iter().find(|t| t.id == id).unwrap().clone();
        assert!(!current.visible);
        assert_eq!(current.segments[0].points[0].lat, 55.25);
        state.history_step(false).unwrap().unwrap();
        assert_eq!(state.tracks.len(), 1);
        assert!(Arc::ptr_eq(&state.tracks[0], &current));
        state.history_step(true).unwrap().unwrap();
        assert!(state.tracks.iter().any(|t| t.id == copy));
        let before = state.undo_stack.len();
        assert_eq!(state.remove_local_objects(&HashSet::from([id]), &HashSet::from([point])), (1, 1, 0));
        assert_eq!(state.undo_stack.len(), before);
        assert!(protected_destination(&state, &input));
        assert!(input.is_file());
        let flags = desktop_session::ViewFlags { grid: true, utm: false, labels: true,
            wiki: false, area_labels: false, dem: false, dark: false };
        let saved = desktop_session::snapshot(&state, crate::default_camera(), flags, None, None).unwrap();
        let target = dir.join("test.foxy");
        session::write_session_to(&saved, &target).unwrap();
        let loaded = session::load_session_from(&target).unwrap();
        assert!(loaded.sync_dismissed.track_hidden(&input, 0));
        assert!(loaded.sync_dismissed.waypoint_hidden(&input, 0));
        state.session_metadata = Some(loaded);
        write("55.27");
        import(&mut state, dir, true);
        assert_eq!(state.tracks.len(), 1);
        assert_eq!(state.tracks[0].id, copy);
        assert_eq!(state.waypoints.len(), 1);
        assert_eq!(state.waypoints[0].id, 100);
    }

    #[test]
    fn managed_local_copy_does_not_inherit_the_watched_path() {
        let mut state = PreviewState::default();
        let mut track = new_drawn_track(7, "Local".into(), [1, 2, 3], Vec::new());
        track.source = FileSource::File { path: "local.plt".into(), read_only: true };
        state.tracks.push(Arc::new(track));
        state.track_centers.push(None);
        state.sync_model().sync_track_slots.insert(7, 0);
        state.copy_track(7, "copy").unwrap();
        assert!(matches!(&state.tracks[1].source, FileSource::New));
    }
}
