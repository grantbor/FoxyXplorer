//! Desktop adapter for the production batch importer. Workers return domain
//! objects only. No file writes or session changes before the user's decision.
use crate::{DesktopWindow, PreviewState};
use foxy_services::{geodata_import::{self, Job, Notice, Parsed}, wpt_import::{Resolution, Stats}};
use slint::ComponentHandle;
use std::{path::PathBuf, sync::mpsc::{self, Receiver, TryRecvError}, thread, time::{Duration, Instant}};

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
            Err(error) => set_status(ui, format!("{}: {error}{errors}", choose(english, "Import not applied", "Импорт не выполнен"))),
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
    fn partial_failure_retains_the_error_for_conflict_resolution() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("bad.gpx");
        let parsed = parsed_file(path);
        assert!(parsed.batch.files.is_empty());
        assert!(error_suffix(&parsed, true).contains("Failed files: 1"));
        assert!(error_suffix(&parsed, false).contains("Ошибок чтения: 1"));
    }
}
