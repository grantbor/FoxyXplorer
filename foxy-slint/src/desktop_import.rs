//! Desktop adapter for the production batch importer. Workers return domain
//! objects only. No file writes or session changes before the user's decision.
use crate::{DesktopWindow, PreviewState};
use foxy_services::{geodata_import::{self, Job, Notice, Parsed}, wpt_import::{Resolution, Stats}};
use slint::ComponentHandle;
use std::{path::{Path, PathBuf}, sync::mpsc::{self, Receiver, TryRecvError}, thread, time::{Duration, Instant}};

pub(crate) const PROTECTED_REPLACE_ERROR: &str = "Cannot replace a protected waypoint; import again and choose Skip or Load all";

/// Match Iced: a restored or manually opened kit takes priority over the
/// previous file-picker directory. No directory is created by the picker.
pub(crate) fn import_directory(kit: Option<&Path>, last_dir: Option<&Path>) -> Option<PathBuf> {
    kit.filter(|path| path.is_dir()).map(|kit| {
        let tracks = kit.join("10-Tracks");
        if tracks.is_dir() { tracks } else { kit.to_path_buf() }
    }).or_else(|| last_dir.filter(|path| path.is_dir()).map(Path::to_path_buf))
}

struct Reading {
    job: Job,
    receiver: Receiver<Option<Parsed>>,
    started: Instant,
}

#[derive(Default)]
pub(crate) struct ImportDisplay {
    reading: Option<Reading>,
    conflicts: Option<Parsed>,
}

impl Drop for ImportDisplay {
    fn drop(&mut self) { self.cancel(); }
}

fn choose<'a>(english: bool, en: &'a str, ru: &'a str) -> &'a str {
    if english { en } else { ru }
}

// Opening a different session replaces the local recovery checkpoint.
// Explicit portable saves still clear the dirty flag after successful writing.
pub(crate) fn confirm_discard(ui: &DesktopWindow) -> bool {
    if !ui.get_import_dirty() { return true; }
    let english = ui.get_english();
    let parent = ui.window().window_handle();
    rfd::MessageDialog::new().set_parent(&parent)
        .set_level(rfd::MessageLevel::Warning)
        .set_title(choose(english, "Discard session changes?", "Отбросить изменения сессии?"))
        .set_description(choose(english,
            "Opening another session will replace this local workspace. Save a separate session file first if you need to keep these changes. Continue?",
            "При открытии другой сессии текущая локальная копия будет заменена. Если нужно сохранить изменения, сначала сохраните отдельный файл сессии. Продолжить?"))
        .set_buttons(rfd::MessageButtons::OkCancel)
        .show() == rfd::MessageDialogResult::Ok
}

fn set_status(ui: &DesktopWindow, status: String) {
    println!("[desktop-import] {status}");
    ui.set_import_status(status.into());
}

fn error_suffix(parsed: &Parsed, english: bool) -> String {
    let mut messages = Vec::new();
    if let Some(Notice::Loaded { file, notes }) = &parsed.notice {
        if !notes.is_empty() { messages.push(format!("{file}: {}", notes.join("; "))); }
    }
    if let Some(error) = &parsed.last_error {
        messages.push(format!("{}: {} | {error}", choose(english, "Failed files", "Ошибок чтения"), parsed.failed));
    }
    if messages.is_empty() { String::new() } else { format!(" | {}", messages.join(" | ")) }
}

fn summary(stats: &Stats, english: bool) -> String {
    if english {
        format!("Added: {} · Replaced: {} · Skipped: {}", stats.added, stats.replaced, stats.skipped)
    } else {
        format!("Добавлено: {} · Заменено: {} · Пропущено: {}", stats.added, stats.replaced, stats.skipped)
    }
}

impl ImportDisplay {
    pub(crate) fn start(&mut self, ui: &DesktopWindow, paths: Vec<PathBuf>, grid: Option<grid::Grid>) {
        if self.reading.is_some() || self.conflicts.is_some() || paths.is_empty() { return; }
        let count = paths.len();
        let job = Job::new(count);
        if !job.start() { return; }
        let worker = job.clone();
        let (sender, receiver) = mpsc::sync_channel(1);
        match thread::Builder::new().name("foxy-desktop-import".into()).spawn(move || {
            let parsed = geodata_import::parse(paths, grid.as_ref(), &worker);
            let _ = sender.send(parsed);
        }) {
            Ok(_) => {
                self.reading = Some(Reading { job, receiver, started: Instant::now() });
                ui.set_import_completed(0);
                ui.set_import_total(i32::try_from(count).unwrap_or(i32::MAX));
                ui.set_import_current("".into());
                ui.set_import_cancelling(false);
                ui.set_import_progress_visible(false);
                ui.set_import_status("".into());
                ui.set_import_stage(1);
            }
            Err(error) => set_status(ui, format!("{}: {error}", choose(ui.get_english(), "Cannot start import", "Не удалось запустить импорт"))),
        }
    }

    pub(crate) fn cancel(&self) {
        if let Some(reading) = &self.reading { reading.job.cancel(); }
    }

    fn reset_dialog(ui: &DesktopWindow) {
        ui.set_import_stage(0);
        ui.set_import_progress_visible(false);
        ui.set_import_cancelling(false);
        ui.set_import_conflicts(0);
        ui.set_import_conflict_files("".into());
    }

    pub(crate) fn poll(&mut self, ui: &DesktopWindow, state: &mut PreviewState) {
        let Some(reading) = &self.reading else { return };
        let result = reading.receiver.try_recv();
        if matches!(&result, Err(TryRecvError::Empty)) {
            if reading.started.elapsed() >= Duration::from_millis(250) { reading.job.show_progress(); }
            let snapshot = reading.job.snapshot();
            ui.set_import_progress_visible(reading.job.progress_visible());
            let completed = i32::try_from(snapshot.completed).unwrap_or(i32::MAX);
            if ui.get_import_completed() != completed { ui.set_import_completed(completed); }
            if ui.get_import_current().as_str() != snapshot.current.as_str() { ui.set_import_current(snapshot.current.into()); }
            return;
        }
        let cancelled = reading.job.snapshot().cancelled;
        self.reading = None;
        let english = ui.get_english();
        match result {
            _ if cancelled => {
                Self::reset_dialog(ui);
                set_status(ui, choose(english, "Import cancelled", "Импорт отменён").into());
            }
            Ok(Some(parsed)) => {
                let conflicts = parsed.batch.find_conflicts(&state.waypoints);
                if conflicts.total == 0 {
                    Self::apply(ui, state, parsed, Resolution::LoadAll);
                } else {
                    let files = conflicts.files.iter().map(|(name, count)| format!("{name}: {count}")).collect::<Vec<_>>().join("\n");
                    ui.set_import_conflicts(i32::try_from(conflicts.total).unwrap_or(i32::MAX));
                    ui.set_import_conflict_files(format!("{files}{}", error_suffix(&parsed, english)).into());
                    self.conflicts = Some(parsed);
                    ui.set_import_stage(2);
                    ui.set_import_progress_visible(false);
                }
            }
            Ok(None) => {
                Self::reset_dialog(ui);
                set_status(ui, choose(english, "Import cancelled", "Импорт отменён").into());
            }
            Err(_) => {
                Self::reset_dialog(ui);
                set_status(ui, choose(english, "Import worker failed", "Ошибка фоновой загрузки").into());
            }
        }
    }

    pub(crate) fn resolve(&mut self, ui: &DesktopWindow, state: &mut PreviewState, action: i32) {
        // While reading, only Cancel has meaning. Wait for the worker to
        // finish the current file, then discard the entire result.
        if let Some(reading) = &self.reading {
            if action == 3 {
                reading.job.cancel();
                ui.set_import_cancelling(true);
            }
            return;
        }
        let Some(parsed) = self.conflicts.take() else { return };
        match action {
            0 => Self::apply(ui, state, parsed, Resolution::Replace),
            1 => Self::apply(ui, state, parsed, Resolution::Skip),
            2 => Self::apply(ui, state, parsed, Resolution::LoadAll),
            _ => {
                Self::reset_dialog(ui);
                set_status(ui, choose(ui.get_english(), "Import cancelled", "Импорт отменён").into());
            }
        }
    }

    fn apply(ui: &DesktopWindow, state: &mut PreviewState, parsed: Parsed, resolution: Resolution) {
        let english = ui.get_english();
        let errors = error_suffix(&parsed, english);
        let empty = parsed.batch.files.is_empty();
        Self::reset_dialog(ui);
        match state.apply_batch(parsed.batch, resolution) {
            Ok(stats) => {
                if stats.added > 0 || stats.replaced > 0 {
                    state.publish_list(ui, true);
                    state.publish_list(ui, false);
                    // Preserve the currently displayed geometry until the new
                    // frame is complete, exactly like the visibility toggle.
                    state.invalidate_geometry(ui);
                    ui.set_import_dirty(true);
                }
                let message = if empty && errors.is_empty() {
                    choose(english, "No geodata objects found", "Нет объектов для импорта").to_owned()
                } else { summary(&stats, english) };
                set_status(ui, format!("{message}{errors}"));
            }
            Err(error) => {
                let error = if error == PROTECTED_REPLACE_ERROR {
                    choose(english, PROTECTED_REPLACE_ERROR,
                        "Нельзя заменить защищённую WPT; повторите импорт и выберите «Пропустить» или «Загрузить все»")
                } else if error == "Object ID limit reached" {
                    choose(english, error, "Исчерпан диапазон ID объектов")
                } else { error };
                set_status(ui, format!("{}: {error}{errors}", choose(english, "Import not applied", "Импорт не выполнен")));
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parsed_file(path: PathBuf) -> Parsed {
        let job = Job::new(1);
        assert!(job.start());
        geodata_import::parse(vec![path], None, &job).unwrap()
    }

    #[test]
    fn import_picker_prefers_the_current_session_kit_over_last_directory() {
        let dir = tempfile::tempdir().unwrap();
        let first = dir.path().join("kit-a");
        let second = dir.path().join("kit-b");
        let first_tracks = first.join("10-Tracks");
        let second_tracks = second.join("10-Tracks");
        std::fs::create_dir_all(&first_tracks).unwrap();
        std::fs::create_dir_all(&second_tracks).unwrap();
        assert_eq!(import_directory(Some(&first), None), Some(first_tracks.clone()));
        // Loading another session updates the current kit, not the picker history.
        assert_eq!(import_directory(Some(&second), Some(&first_tracks)), Some(second_tracks.clone()));
        std::fs::remove_dir(&second_tracks).unwrap();
        assert_eq!(import_directory(Some(&second), Some(&first_tracks)), Some(second.clone()));
        assert!(!second_tracks.exists(), "picker must not create folders");
        assert_eq!(import_directory(None, Some(&first_tracks)), Some(first_tracks.clone()));
        assert_eq!(import_directory(Some(&second_tracks), Some(&first_tracks)), Some(first_tracks.clone()));
        assert_eq!(import_directory(None, Some(&second_tracks)), None);
        assert_eq!(import_directory(None, None), None);
    }

    #[test]
    fn wpt_roundtrip_skip_preserves_live_ids_history_and_protected_points() {
        use foxy_core::domain::FileSource;
        use std::sync::Arc;
        let dir = tempfile::tempdir().unwrap();
        let gpx = dir.path().join("recorded.gpx");
        let wpt = dir.path().join("export.wpt");
        std::fs::write(&gpx, br#"<gpx version="1.1" creator="test" xmlns="http://www.topografix.com/GPX/1/1"><wpt lat="55.12345641" lon="83.12345641"><name>Point</name><ele>123.456</ele><time>2026-01-02T03:04:05.123Z</time></wpt></gpx>"#).unwrap();
        let mut state = PreviewState { next_id: 5, ..Default::default() };
        state.apply_batch(parsed_file(gpx.clone()).batch, Resolution::LoadAll).unwrap();
        Arc::make_mut(&mut state.waypoints[0]).bg_color = [10, 20, 30];
        foxy_services::geodata::save_wpt(&[state.waypoints[0].as_ref()], &wpt).unwrap();
        let batch = parsed_file(wpt.clone()).batch;
        let before = (state.next_id, state.undo_stack.len(), state.redo_stack.len());
        let original = state.waypoints[0].clone();
        assert_eq!(batch.find_conflicts(&state.waypoints).total, 1);
        assert_eq!(state.apply_batch(batch.clone(), Resolution::Skip).unwrap(),
            Stats { added: 0, replaced: 0, skipped: 1 });
        assert!(Arc::ptr_eq(&state.waypoints[0], &original));
        assert_eq!((state.next_id, state.undo_stack.len(), state.redo_stack.len()), before);
        // D6.9a's protected replacement guard applies to the wider WPT match, too.
        Arc::make_mut(&mut state.waypoints[0]).source = FileSource::Synced { path: gpx };
        let protected = state.waypoints[0].clone();
        assert_eq!(batch.find_conflicts(&state.waypoints).total, 1);
        assert_eq!(state.apply_batch(batch, Resolution::Replace), Err(PROTECTED_REPLACE_ERROR));
        assert!(Arc::ptr_eq(&state.waypoints[0], &protected));
        assert_eq!((state.next_id, state.undo_stack.len(), state.redo_stack.len()), before);
    }

    #[test]
    fn mixed_gpx_batch_uses_live_ids_and_preserves_input() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("test.gpx");
        let gpx = br#"<?xml version="1.0"?><gpx version="1.1" creator="test" xmlns="http://www.topografix.com/GPX/1/1"><wpt lat="55" lon="83"><name>Point</name></wpt><trk><name>Track</name><trkseg><trkpt lat="55" lon="83"/><trkpt lat="55.01" lon="83.01"/></trkseg></trk></gpx>"#;
        std::fs::write(&path, gpx).unwrap();
        let mut state = PreviewState { next_id: 40, ..Default::default() };
        let batch = parsed_file(path.clone()).batch;
        assert_eq!(batch.find_conflicts(&state.waypoints).total, 0);
        assert_eq!(state.apply_batch(batch, Resolution::LoadAll).unwrap().added, 2);
        assert_eq!((state.tracks[0].id, state.waypoints[0].id, state.next_id), (40, 41, 42));
        assert!(state.track_centers[0].is_some() && state.waypoint_centers[0].is_some());
        let batch = parsed_file(path.clone()).batch;
        assert_eq!(batch.find_conflicts(&state.waypoints).total, 1);
        let stats = state.apply_batch(batch, Resolution::Skip).unwrap();
        assert_eq!((stats.added, stats.skipped), (1, 1));
        assert_eq!((state.tracks.len(), state.waypoints.len()), (2, 1));
        assert_eq!(state.history_step(false).unwrap().as_deref(), Some("import"));
        assert_eq!((state.tracks.len(), state.waypoints.len()), (1, 1));
        assert_eq!(state.history_step(false).unwrap().as_deref(), Some("import"));
        assert!(state.tracks.is_empty() && state.waypoints.is_empty());
        assert_eq!(state.history_step(true).unwrap().as_deref(), Some("import"));
        assert_eq!((state.tracks[0].id, state.waypoints[0].id), (40, 41));
        assert!(state.next_id >= 44);
        assert_eq!(std::fs::read(path).unwrap().as_slice(), gpx);
    }

    #[test]
    fn skip_replace_load_all_and_stale_counter() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("points.gpx");
        std::fs::write(&path, br#"<gpx version="1.1" creator="test" xmlns="http://www.topografix.com/GPX/1/1"><wpt lat="55" lon="83"><name>Point</name></wpt></gpx>"#).unwrap();
        let mut state = PreviewState { next_id: 5, ..Default::default() };
        state.apply_batch(parsed_file(path.clone()).batch, Resolution::LoadAll).unwrap();
        assert_eq!(state.next_id, 6);
        assert_eq!(state.apply_batch(parsed_file(path.clone()).batch, Resolution::Skip).unwrap().skipped, 1);
        assert_eq!(state.next_id, 6);
        assert_eq!(state.apply_batch(parsed_file(path.clone()).batch, Resolution::Replace).unwrap().replaced, 1);
        assert_eq!(state.waypoints[0].id, 5);
        state.next_id = 0;
        state.apply_batch(parsed_file(path.clone()).batch, Resolution::LoadAll).unwrap();
        assert_eq!((state.waypoints[0].id, state.waypoints[1].id, state.next_id), (5, 6, 7));
        state.next_id = u64::MAX;
        assert!(state.apply_batch(parsed_file(path).batch, Resolution::LoadAll).is_err());
        assert_eq!(state.waypoints.len(), 2);
    }

    #[test]
    fn protected_duplicate_replacement_rejects_entire_batch_without_history_or_ids() {
        use foxy_core::domain::FileSource;
        use std::sync::Arc;
        let dir = tempfile::tempdir().unwrap();
        let point_path = dir.path().join("point.gpx");
        let mixed_path = dir.path().join("mixed.gpx");
        let point_bytes = br#"<gpx version="1.1" creator="test" xmlns="http://www.topografix.com/GPX/1/1"><wpt lat="55" lon="83"><name>Point</name></wpt></gpx>"#;
        let mixed_bytes = br#"<gpx version="1.1" creator="test" xmlns="http://www.topografix.com/GPX/1/1"><wpt lat="55" lon="83"><name>Point</name></wpt><trk><name>Track</name><trkseg><trkpt lat="55" lon="83"/><trkpt lat="55.01" lon="83.01"/></trkseg></trk></gpx>"#;
        std::fs::write(&point_path,point_bytes).unwrap();
        std::fs::write(&mixed_path,mixed_bytes).unwrap();
        for managed_slot in [false,true] {
            let mut state = PreviewState {next_id:5,..Default::default()};
            state.apply_batch(parsed_file(point_path.clone()).batch,Resolution::LoadAll).unwrap();
            if managed_slot {
                let flags = crate::desktop_session::ViewFlags {grid:true,utm:false,labels:true,wiki:true,area_labels:true,dem:false,dark:false};
                let mut metadata = crate::desktop_session::snapshot(&state,crate::default_camera(),flags,None,None).unwrap();
                metadata.sync_waypoint_slots.insert(5,1);
                metadata.sync_track_slots.insert(40,2);
                state.session_metadata = Some(metadata);
            } else {
                Arc::make_mut(&mut state.waypoints[0]).source = FileSource::Synced {path:point_path.clone()};
            }
            state.selection.waypoints.insert(5);
            let original = state.waypoints[0].clone();
            let before = (state.next_id,state.undo_stack.len(),state.redo_stack.len());
            let centers = state.waypoint_centers.clone();
            let batch = parsed_file(mixed_path.clone()).batch;
            assert_eq!(batch.find_conflicts(&state.waypoints).total,1);
            assert_eq!(state.apply_batch(batch.clone(),Resolution::Replace),Err(PROTECTED_REPLACE_ERROR));
            assert!(state.tracks.is_empty() && state.track_centers.is_empty());
            assert_eq!(state.waypoints.len(),1);
            assert!(Arc::ptr_eq(&state.waypoints[0],&original));
            assert_eq!(state.waypoint_centers,centers);
            assert_eq!((state.next_id,state.undo_stack.len(),state.redo_stack.len()),before);
            assert!(state.selection.waypoints.contains(&5));
            let stats = state.apply_batch(batch.clone(),Resolution::Skip).unwrap();
            assert_eq!((stats.added,stats.replaced,stats.skipped),(1,0,1));
            assert!(Arc::ptr_eq(&state.waypoints[0],&original));
            assert_eq!(state.tracks[0].id,if managed_slot {41} else {6});
            let stats = state.apply_batch(batch,Resolution::LoadAll).unwrap();
            assert_eq!((stats.added,stats.replaced,stats.skipped),(2,0,0));
            assert!(Arc::ptr_eq(&state.waypoints[0],&original));
            assert_ne!(state.waypoints[1].id,5);
            assert_eq!(state.undo_stack.len(),before.1+2);
        }
        assert_eq!(std::fs::read(&point_path).unwrap().as_slice(),point_bytes);
        assert_eq!(std::fs::read(&mixed_path).unwrap().as_slice(),mixed_bytes);
    }

    #[test]
    fn partial_failure_retains_the_error_for_conflict_resolution() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("bad.gpx");
        let parsed = parsed_file(path);
        assert!(parsed.batch.files.is_empty());
        assert!(error_suffix(&parsed, true).contains("Failed files: 1"));
        assert!(error_suffix(&parsed, false).contains("Ошибок чтения: 1"));
    }
}
