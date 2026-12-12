//! Export-only selection and background file writing. Selection is local to
//! this dialog; visibility, live object IDs and the session are never changed.
use crate::{DesktopExportRow, DesktopWindow, PreviewState};
use foxy_core::domain::{Track, Waypoint};
use foxy_services::{geodata, wpt_import::{self, AppendStats}};
use slint::{ComponentHandle, Model, VecModel};
use std::{io, path::{Path, PathBuf}, rc::Rc, sync::{Arc, mpsc::{self, Receiver, TryRecvError}}, thread};

fn choose<'a>(english: bool, en: &'a str, ru: &'a str) -> &'a str {
    if english { en } else { ru }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Format { Gpx, Plt, Wpt, Kml, Ms, Fit, Append }

impl Format {
    // Order matches the format ComboBox in desktop.slint.
    fn from_index(index: i32) -> Option<Self> {
        Some(match index { 0 => Self::Gpx, 1 => Self::Plt, 2 => Self::Wpt,
            3 => Self::Kml, 4 => Self::Ms, 5 => Self::Fit, 6 => Self::Append, _ => return None })
    }

    fn extension(self) -> &'static str {
        match self { Self::Gpx => "gpx", Self::Plt => "plt", Self::Wpt | Self::Append => "wpt",
            Self::Kml => "kml", Self::Ms => "ms", Self::Fit => "fit" }
    }

    fn valid(self, tracks: usize, points: usize) -> bool {
        if tracks == 0 && points == 0 { return false; }
        match self {
            Self::Plt => tracks == 1 && points == 0,
            Self::Wpt | Self::Append => tracks == 0 && points > 0,
            Self::Fit => tracks <= 1,
            _ => true,
        }
    }

    // A native save chooser can return a name without an extension. Append
    // the chosen extension only in that case, never silently change formats.
    fn destination(self, mut path: PathBuf) -> Result<PathBuf, &'static str> {
        if self != Self::Append && path.extension().is_none() {
            path.set_extension(self.extension());
        }
        if path.extension().and_then(|s| s.to_str()).is_some_and(|s| s.eq_ignore_ascii_case(self.extension())) {
            Ok(path)
        } else { Err("extension") }
    }
}

struct Draft {
    tracks: Vec<Arc<Track>>,
    waypoints: Vec<Arc<Waypoint>>,
    track_rows: Rc<VecModel<DesktopExportRow>>,
    point_rows: Rc<VecModel<DesktopExportRow>>,
}

fn rows(items: impl Iterator<Item = (String, bool)>) -> Rc<VecModel<DesktopExportRow>> {
    let model = Rc::new(VecModel::<DesktopExportRow>::default());
    model.set_vec(items.map(|(name, visible)| DesktopExportRow {
        name: name.into(), selected: visible, visible,
    }).collect::<Vec<_>>());
    model
}

fn count(model: &VecModel<DesktopExportRow>) -> usize {
    (0..model.row_count()).filter(|&i| model.row_data(i).is_some_and(|r| r.selected)).count()
}

impl Draft {
    fn new(state: &PreviewState) -> Self {
        Self {
            tracks: state.tracks.clone(), waypoints: state.waypoints.clone(),
            track_rows: rows(state.tracks.iter().map(|t| (t.name.clone(), t.visible))),
            point_rows: rows(state.waypoints.iter().map(|w| (w.name.clone(), w.visible))),
        }
    }

    fn model(&self, tracks: bool) -> &VecModel<DesktopExportRow> {
        if tracks { &self.track_rows } else { &self.point_rows }
    }

    fn toggle(&self, tracks: bool, index: usize) {
        let model = self.model(tracks);
        if let Some(mut row) = model.row_data(index) {
            row.selected = !row.selected;
            model.set_row_data(index, row);
        }
    }

    // 0 = none, 1 = all, 2 = visible. Does not use the sidebar search filter.
    fn select_group(&self, tracks: bool, mode: i32) {
        if !(0..=2).contains(&mode) { return; }
        let model = self.model(tracks);
        for i in 0..model.row_count() {
            let Some(mut row) = model.row_data(i) else { continue };
            let selected = mode == 1 || (mode == 2 && row.visible);
            if row.selected != selected {
                row.selected = selected;
                model.set_row_data(i, row);
            }
        }
    }

    fn plan(&self, format: Format) -> Option<Plan> {
        let tracks: Vec<_> = self.tracks.iter().enumerate()
            .filter(|(i, _)| self.track_rows.row_data(*i).is_some_and(|r| r.selected))
            .map(|(_, t)| t.clone()).collect();
        let waypoints: Vec<_> = self.waypoints.iter().enumerate()
            .filter(|(i, _)| self.point_rows.row_data(*i).is_some_and(|r| r.selected))
            .map(|(_, w)| w.clone()).collect();
        format.valid(tracks.len(), waypoints.len()).then_some(Plan { format, tracks, waypoints })
    }
}

pub(crate) struct Plan {
    format: Format,
    tracks: Vec<Arc<Track>>,
    waypoints: Vec<Arc<Waypoint>>,
}

impl Plan {
    fn write(&self, path: &Path) -> Result<Option<AppendStats>, geodata::Error> {
        let tracks: Vec<_> = self.tracks.iter().map(|t| t.as_ref()).collect();
        let waypoints: Vec<_> = self.waypoints.iter().map(|w| w.as_ref()).collect();
        if self.format == Format::Append {
            // File parsing uses a private temporary ID counter. Saving never
            // consumes IDs from the live session, as in the Iced adapter.
            wpt_import::append_to_wpt_file(path, &waypoints, 0).map(Some)
        } else {
            geodata::save_any(&tracks, &waypoints, path).map(|()| None)
        }
    }

    fn default_name(&self) -> String {
        let base = match (self.tracks.is_empty(), self.waypoints.is_empty()) {
            (true, false) => "Waypoints", (false, true) => "Tracks", _ => "Geodata",
        };
        format!("{base}.{}", self.format.extension())
    }
}

// Native dialogs run on the GUI thread, outside any RefCell borrow of the
// importer/exporter. The actual encoding and disk writes run in a worker.
pub(crate) fn choose_destination(ui: &DesktopWindow, plan: &Plan, directory: Option<&Path>) -> Result<Option<PathBuf>, String> {
    let english = ui.get_english();
    let parent = ui.window().window_handle();
    let append = plan.format == Format::Append;
    let extension = plan.format.extension();
    let upper = extension.to_ascii_uppercase();
    let mut dialog = rfd::FileDialog::new().set_parent(&parent)
        .set_title(if append { choose(english, "Append to existing WPT", "Добавить в существующий WPT") }
            else { choose(english, "Export geodata", "Экспорт геоданных") })
        .add_filter(upper.as_str(), &[extension, upper.as_str()]);
    if let Some(dir) = directory { dialog = dialog.set_directory(dir); }
    let path = if append { dialog.pick_file() } else { dialog.set_file_name(&plan.default_name()).save_file() };
    let Some(selected) = path else { return Ok(None) };
    let path = plan.format.destination(selected.clone()).map_err(|_| format!("{} .{extension}",
        choose(english, "Expected file extension", "Ожидается расширение файла")))?;
    if append && !path.is_file() {
        return Err(choose(english, "Select an existing WPT file", "Выберите существующий WPT-файл").into());
    }
    let existing = match std::fs::symlink_metadata(&path) {
        Ok(_) => true,
        Err(error) if error.kind() == io::ErrorKind::NotFound => false,
        Err(error) => return Err(format!("{}: {error}", path.display())),
    };
    // The native Save dialog already confirms its returned path. An extra
    // confirmation is needed only for a changed destination or WPT+, which
    // uses an Open dialog and modifies an existing file.
    if existing && (append || path != selected) {
        let message = if append { choose(english, "Update this WPT file using WPT+ rules?", "Обновить этот WPT-файл по правилам WPT+?") }
            else { choose(english, "Replace this existing file?", "Перезаписать существующий файл?") };
        let result = rfd::MessageDialog::new().set_parent(&parent)
            .set_level(rfd::MessageLevel::Warning)
            .set_title(choose(english, "Confirm export", "Подтверждение экспорта"))
            .set_description(&format!("{message}\n{}", path.display()))
            .set_buttons(rfd::MessageButtons::OkCancel).show();
        if result != rfd::MessageDialogResult::Ok { return Ok(None); }
    }
    Ok(Some(path))
}

/// Properties Save is a single-track write, not the export-selection dialog.
/// The file extension selects the encoder, as in Iced.
pub(crate) fn choose_track_destination(ui: &DesktopWindow, name: &str, directory: Option<&Path>) -> Result<Option<PathBuf>, String> {
    let english = ui.get_english();
    let parent = ui.window().window_handle();
    let mut dialog = rfd::FileDialog::new().set_parent(&parent)
        .set_title(choose(english, "Save track", "Сохранить трек"))
        .set_file_name(&format!("{name}.plt"))
        .add_filter("OziExplorer (PLT)", &["plt"])
        .add_filter("GPX", &["gpx"])
        .add_filter("Guru Maps (MS)", &["ms"])
        .add_filter("KML", &["kml"])
        .add_filter("Garmin FIT", &["fit"]);
    if let Some(dir) = directory { dialog = dialog.set_directory(dir); }
    let Some(selected) = dialog.save_file() else { return Ok(None); };
    let path = track_destination(selected.clone()).ok_or_else(||
        choose(english, "Expected .plt, .gpx, .ms, .kml or .fit", "Ожидается .plt, .gpx, .ms, .kml или .fit").to_owned())?;
    // Native dialogs confirm replacement of the selected path. If we added
    // an extension, the final path may be different and needs confirmation.
    if path != selected {
        match std::fs::symlink_metadata(&path) {
            Ok(_) => {
                let result = rfd::MessageDialog::new().set_parent(&parent)
                    .set_level(rfd::MessageLevel::Warning)
                    .set_title(choose(english, "Confirm save", "Подтверждение сохранения"))
                    .set_description(&format!("{}\n{}", choose(english, "Replace this existing file?", "Перезаписать существующий файл?"), path.display()))
                    .set_buttons(rfd::MessageButtons::OkCancel).show();
                if result != rfd::MessageDialogResult::Ok { return Ok(None); }
            }
            Err(error) if error.kind() == io::ErrorKind::NotFound => {},
            Err(error) => return Err(format!("{}: {error}", path.display())),
        }
    }
    Ok(Some(path))
}

fn track_destination(mut path: PathBuf) -> Option<PathBuf> {
    if path.extension().is_none() { path.set_extension("plt"); }
    let ext = path.extension()?.to_str()?.to_ascii_lowercase();
    matches!(ext.as_str(), "plt" | "gpx" | "ms" | "kml" | "fit").then_some(path)
}

pub(crate) struct TrackSaveResult {
    pub(crate) path: PathBuf,
    pub(crate) result: Result<(), geodata::Error>,
}

pub(crate) fn start_track_save(track: Arc<Track>, path: PathBuf) -> io::Result<Receiver<TrackSaveResult>> {
    let (sender, receiver) = mpsc::sync_channel(1);
    thread::Builder::new().name("foxy-desktop-track-save".into()).spawn(move || {
        let result = geodata::save_track_from_properties(&track, &path);
        let _ = sender.send(TrackSaveResult { path, result });
    })?;
    Ok(receiver)
}

struct Completed {
    path: PathBuf,
    result: Result<Option<AppendStats>, geodata::Error>,
}

#[derive(Default)]
pub(crate) struct ExportDisplay {
    draft: Option<Draft>,
    worker: Option<Receiver<Completed>>,
    last_directory: Option<PathBuf>,
}

impl ExportDisplay {
    pub(crate) fn open(&mut self, ui: &DesktopWindow, state: &PreviewState) {
        if self.draft.is_some() || self.worker.is_some() || (state.tracks.is_empty() && state.waypoints.is_empty()) { return; }
        let draft = Draft::new(state);
        ui.set_export_tracks(draft.track_rows.clone().into());
        ui.set_export_waypoints(draft.point_rows.clone().into());
        ui.set_export_format(0);
        ui.set_export_error("".into());
        self.draft = Some(draft);
        self.publish_counts(ui);
        ui.set_export_stage(1);
    }

    fn publish_counts(&self, ui: &DesktopWindow) {
        if let Some(draft) = &self.draft {
            ui.set_export_track_count(i32::try_from(count(&draft.track_rows)).unwrap_or(i32::MAX));
            ui.set_export_waypoint_count(i32::try_from(count(&draft.point_rows)).unwrap_or(i32::MAX));
        }
    }

    pub(crate) fn toggle(&self, ui: &DesktopWindow, tracks: bool, index: i32) {
        if let (Some(draft), Ok(index)) = (&self.draft, usize::try_from(index)) {
            draft.toggle(tracks, index);
            self.publish_counts(ui);
            ui.set_export_error("".into());
        }
    }

    pub(crate) fn select_group(&self, ui: &DesktopWindow, tracks: bool, mode: i32) {
        if let Some(draft) = &self.draft {
            draft.select_group(tracks, mode);
            self.publish_counts(ui);
            ui.set_export_error("".into());
        }
    }

    pub(crate) fn plan(&self, index: i32) -> Option<Plan> { self.draft.as_ref()?.plan(Format::from_index(index)?) }

    pub(crate) fn directory(&self) -> Option<PathBuf> { self.last_directory.clone() }

    fn close_dialog(&mut self, ui: &DesktopWindow) {
        self.draft = None;
        ui.set_export_tracks(Rc::new(VecModel::<DesktopExportRow>::default()).into());
        ui.set_export_waypoints(Rc::new(VecModel::<DesktopExportRow>::default()).into());
        ui.set_export_stage(0);
        ui.set_export_error("".into());
    }

    pub(crate) fn cancel(&mut self, ui: &DesktopWindow) {
        if self.worker.is_none() { self.close_dialog(ui); }
    }

    pub(crate) fn start(&mut self, ui: &DesktopWindow, plan: Plan, path: PathBuf) {
        if self.draft.is_none() || self.worker.is_some() { return; }
        let directory = path.parent().map(Path::to_path_buf);
        let (sender, receiver) = mpsc::sync_channel(1);
        match thread::Builder::new().name("foxy-desktop-export".into()).spawn(move || {
            let result = plan.write(&path);
            let _ = sender.send(Completed { path, result });
        }) {
            Ok(_) => {
                self.worker = Some(receiver);
                self.last_directory = directory;
                ui.set_export_error("".into());
                ui.set_export_status("".into());
                ui.set_export_stage(2);
            }
            Err(error) => ui.set_export_error(format!("{}: {error}", choose(ui.get_english(), "Cannot start export", "Не удалось запустить экспорт")).into()),
        }
    }

    pub(crate) fn poll(&mut self, ui: &DesktopWindow) {
        let Some(worker) = &self.worker else { return };
        let result = worker.try_recv();
        if matches!(&result, Err(TryRecvError::Empty)) { return; }
        self.worker = None;
        let english = ui.get_english();
        match result {
            Ok(Completed { path, result: Ok(stats) }) => {
                let message = match stats {
                    None => format!("{}: {}", choose(english, "Exported", "Экспортировано"), path.display()),
                    Some(stats) => if english {
                        format!("WPT+: added {} · replaced {} · skipped {} | {}", stats.added, stats.replaced, stats.skipped, path.display())
                    } else {
                        format!("WPT+: добавлено {} · заменено {} · пропущено {} | {}", stats.added, stats.replaced, stats.skipped, path.display())
                    },
                };
                println!("[desktop-export] {message}");
                ui.set_export_status(message.into());
                self.close_dialog(ui);
            }
            other => {
                let error = match other {
                    Ok(Completed { path, result: Err(error) }) => format!("{}: {error}", path.display()),
                    _ => choose(english, "Export worker failed", "Ошибка фоновой записи").to_owned(),
                };
                eprintln!("[desktop-export] {error}");
                ui.set_export_error(error.into());
                ui.set_export_stage(1);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample(dir: &Path) -> PreviewState {
        let path = dir.join("source.gpx");
        std::fs::write(&path, br#"<gpx version="1.1" creator="test" xmlns="http://www.topografix.com/GPX/1/1"><wpt lat="55" lon="83"><name>Point</name></wpt><trk><name>Track</name><trkseg><trkpt lat="55" lon="83"/><trkpt lat="55.01" lon="83.01"/></trkseg></trk></gpx>"#).unwrap();
        let mut next_id = 40;
        let data = geodata::load_user_file(&path, &mut next_id).unwrap();
        PreviewState { next_id, tracks: data.tracks.into_iter().map(Arc::new).collect(),
            waypoints: data.waypoints.into_iter().map(Arc::new).collect(), ..Default::default() }
    }

    #[test]
    fn track_properties_destination_supports_only_track_formats() {
        assert_eq!(track_destination("file".into()), Some("file.plt".into()));
        for ext in ["PLT", "gpx", "ms", "kml", "fit"] {
            let path = PathBuf::from(format!("file.{ext}"));
            assert_eq!(track_destination(path.clone()), Some(path));
        }
        assert!(track_destination("file.wpt".into()).is_none());
        assert!(track_destination("file.foxy".into()).is_none());
    }

    #[test]
    fn track_properties_worker_writes_snapshot_and_reports_failure() {
        let dir = tempfile::tempdir().unwrap();
        let state = sample(dir.path());
        let mut snapshot = state.tracks[0].clone();
        Arc::make_mut(&mut snapshot).props.description = "saved name".into();
        let path = dir.path().join("out.gpx");
        let done = start_track_save(snapshot.clone(), path.clone()).unwrap().recv().unwrap();
        assert_eq!(done.path, path);
        assert!(done.result.is_ok());
        let mut id = 0;
        let saved = geodata::load_user_file(&path, &mut id).unwrap();
        assert_eq!(saved.tracks[0].name, "saved name");
        assert_eq!(state.tracks[0].name, "Track");
        let done = start_track_save(snapshot, dir.path().join("missing/out.gpx")).unwrap().recv().unwrap();
        assert!(done.result.is_err());
    }

    #[test]
    fn format_limits_and_extension_normalization() {
        assert!(!Format::Gpx.valid(0, 0));
        assert!(Format::Gpx.valid(2, 3));
        assert!(Format::Plt.valid(1, 0));
        assert!(!Format::Plt.valid(2, 0));
        assert!(!Format::Plt.valid(1, 1));
        assert!(!Format::Wpt.valid(1, 1));
        assert!(Format::Append.valid(0, 1));
        assert!(!Format::Append.valid(1, 1));
        assert!(Format::Fit.valid(0, 1) && Format::Fit.valid(1, 1));
        assert!(!Format::Fit.valid(2, 1));
        assert_eq!(Format::Gpx.destination("file".into()).unwrap(), PathBuf::from("file.gpx"));
        assert_eq!(Format::Wpt.destination("file.WPT".into()).unwrap(), PathBuf::from("file.WPT"));
        assert!(Format::Gpx.destination("file.foxy".into()).is_err());
        assert!(Format::Append.destination("file".into()).is_err());
    }

    #[test]
    fn selection_is_independent_of_visibility_and_sidebar_filter() {
        let dir = tempfile::tempdir().unwrap();
        let mut state = sample(dir.path());
        Arc::make_mut(&mut state.waypoints[0]).visible = false;
        state.tracks_query = "not a match".into();
        let draft = Draft::new(&state);
        assert_eq!(count(&draft.track_rows), 1);
        assert_eq!(count(&draft.point_rows), 0);
        draft.select_group(true, 0);
        draft.toggle(false, 0);
        let plan = draft.plan(Format::Wpt).unwrap();
        assert!(plan.tracks.is_empty());
        assert_eq!(plan.waypoints[0].id, state.waypoints[0].id);
        assert!(!state.waypoints[0].visible && state.tracks[0].visible);
        draft.select_group(false, 2);
        assert!(draft.plan(Format::Wpt).is_none());
        draft.select_group(true, 1);
        assert!(draft.plan(Format::Plt).is_some());
    }

    #[test]
    fn export_selected_gpx_and_append_wpt_preserve_live_objects() {
        let dir = tempfile::tempdir().unwrap();
        let state = sample(dir.path());
        let original = std::fs::read(dir.path().join("source.gpx")).unwrap();
        let draft = Draft::new(&state);
        let out = dir.path().join("out.gpx");
        draft.plan(Format::Gpx).unwrap().write(&out).unwrap();
        let mut id = 0;
        let saved = geodata::load_user_file(&out, &mut id).unwrap();
        assert_eq!((saved.tracks.len(), saved.waypoints.len()), (1, 1));
        draft.select_group(true, 0);
        let out = dir.path().join("out.wpt");
        draft.plan(Format::Wpt).unwrap().write(&out).unwrap();
        let before = std::fs::read(&out).unwrap();
        // Compare with the actual WPT record, not potentially lossy GPX fields.
        let saved = geodata::load_user_file(&out, &mut id).unwrap();
        let wpt_state = PreviewState { waypoints: saved.waypoints.into_iter().map(Arc::new).collect(), ..Default::default() };
        let stats = Draft::new(&wpt_state).plan(Format::Append).unwrap().write(&out).unwrap().unwrap();
        assert_eq!((stats.added, stats.replaced, stats.skipped), (0, 0, 1));
        assert_eq!(std::fs::read(&out).unwrap(), before);
        assert_eq!(std::fs::read(dir.path().join("source.gpx")).unwrap(), original);
        assert_eq!((state.tracks.len(), state.waypoints.len()), (1, 1));
        assert_eq!(state.waypoints[0].name, "Point");
    }

    #[test]
    fn append_failure_does_not_replace_a_bad_file() {
        let dir = tempfile::tempdir().unwrap();
        let state = sample(dir.path());
        let draft = Draft::new(&state);
        draft.select_group(true, 0);
        let target = dir.path().join("bad.wpt");
        let original = b"not an OziExplorer WPT file";
        std::fs::write(&target, original).unwrap();
        assert!(draft.plan(Format::Append).unwrap().write(&target).is_err());
        assert_eq!(std::fs::read(&target).unwrap().as_slice(), original);
    }
}
