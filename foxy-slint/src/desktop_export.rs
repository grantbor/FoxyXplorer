//! Snapshot the sidebar selection once, then use the native file chooser.
//! The background writer never mutates the session, selection or history.
use crate::{ConfirmationPrompt, DestinationChoice, DesktopWindow, PreviewState};
use foxy_core::domain::{Track, Waypoint};
use foxy_services::{geodata, wpt_import::{self, AppendStats}};
use slint::ComponentHandle;
use std::{collections::HashSet, io, path::{Path, PathBuf}, sync::{Arc, mpsc::{self, Receiver, TryRecvError}}, thread};

fn choose<'a>(english: bool, en: &'a str, ru: &'a str) -> &'a str {
    if english { en } else { ru }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Format { Gpx, Plt, Wpt, Kml, Ms, Fit, Append }

impl Format {
    // IDs match ObjectList.choose-format in desktop.slint.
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
            // Multi-track selection saves one .plt per track (Block 4b).
            Self::Plt => points == 0,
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

// Include even unselected and dismissed sync sources. An exported copy
// may be saved elsewhere, but must never replace a managed file.
pub(crate) fn protected_destination(state: &PreviewState, path: &Path) -> bool {
    use foxy_core::{domain::FileSource, sync_policy::source_path};
    let mut sources: HashSet<&Path> = HashSet::new();
    for track in &state.tracks {
        if matches!(&track.source, FileSource::Synced { .. }) || state.tracklist_slot_protected(track.id) {
            if let Some(source) = source_path(&track.source) { sources.insert(source); }
        }
    }
    for point in &state.waypoints {
        if state.waypoint_protected(point) {
            if let Some(source) = source_path(&point.source) { sources.insert(source); }
        }
    }
    if let Some(session) = &state.session_metadata {
        let dismissed = &session.sync_dismissed;
        sources.extend(dismissed.tracks.keys().chain(dismissed.waypoints.keys()).map(PathBuf::as_path));
    }
    if sources.is_empty() { return false; }
    if sources.contains(path) { return true; }
    path.canonicalize().is_ok_and(|target| {
        sources.into_iter().any(|source| source.canonicalize().is_ok_and(|p| p == target))
    })
}

pub(crate) struct Plan {
    format: Format,
    tracks: Vec<Arc<Track>>,
    waypoints: Vec<Arc<Waypoint>>,
}

impl Plan {
    pub(crate) fn from_selection(state: &PreviewState, index: i32) -> Option<Self> {
        Self::selected(state, Format::from_index(index)?)
    }

    fn selected(state: &PreviewState, format: Format) -> Option<Self> {
        let selected = &state.selection;
        if !format.valid(selected.tracks.len(), selected.waypoints.len()) { return None; }
        // Preserve session order even when the sidebar is filtered. Reject
        // stale IDs rather than silently saving only a subset.
        let tracks: Vec<_> = state.tracks.iter().filter(|t| selected.tracks.contains(&t.id)).cloned().collect();
        let waypoints: Vec<_> = state.waypoints.iter().filter(|w| selected.waypoints.contains(&w.id)).cloned().collect();
        if tracks.len() != selected.tracks.len() || waypoints.len() != selected.waypoints.len() { return None; }
        Some(Self { format, tracks, waypoints })
    }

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

    fn suggested_name(&self, local_date: &str) -> Option<String> {
        let fallback = match self.format {
            Format::Append => return None,
            Format::Wpt => return Some(format!("Waypoints_{}.wpt", local_date.replace('-', ""))),
            Format::Fit => "Locations",
            Format::Plt => "track",
            _ => "tracks",
        };
        let base = self.tracks.first().map(|track| {
            let description = track.props.description.trim();
            if description.is_empty() { track.name.trim() } else { description }
        }).filter(|name| !name.is_empty()).unwrap_or(fallback);
        // Keep separators in imported descriptions out of the directory.
        let name = foxy_services::ftp::safe_filename(base);
        Some(format!("{name}.{}", self.format.extension()))
    }

    /// A PLT plan with more than one track: one file per track, no Save As
    /// dialog; the user confirms a prepared list of destinations instead.
    pub(crate) fn is_multi_plt(&self) -> bool {
        self.format == Format::Plt && self.tracks.len() > 1
    }

    /// File names for the multi-track PLT save; the same track-name rule
    /// as the single-track suggested name (description first).
    pub(crate) fn multi_plt_names(&self) -> Vec<String> {
        self.tracks.iter().map(|track| {
            let description = track.props.description.trim();
            let base = if description.is_empty() { track.name.trim() } else { description };
            let base = if base.is_empty() { "track" } else { base };
            format!("{}.plt", foxy_services::ftp::safe_filename(base))
        }).collect()
    }

    /// One .plt per track into `dir`. Returns the saved count and the failed
    /// destinations; a failure on one track never stops the others.
    fn write_multi(&self, dir: &Path) -> (usize, Vec<(PathBuf, geodata::Error)>) {
        let mut saved = 0;
        let mut failed = Vec::new();
        for (track, name) in self.tracks.iter().zip(self.multi_plt_names()) {
            let path = dir.join(name);
            match geodata::save_track_from_properties(track, &path) {
                Ok(()) => saved += 1,
                Err(error) => failed.push((path, error)),
            }
        }
        (saved, failed)
    }
}

// Native dialogs run on the GUI thread, outside any RefCell borrow of the
// importer/exporter. The actual encoding and disk writes run in a worker.
pub(crate) fn choose_destination(ui: &DesktopWindow, plan: &Plan, directory: Option<&Path>) -> Result<Option<DestinationChoice>, String> {
    let english = ui.get_english();
    let parent = ui.window().window_handle();
    let append = plan.format == Format::Append;
    let extension = plan.format.extension();
    let upper = extension.to_ascii_uppercase();
    let mut dialog = rfd::FileDialog::new().set_parent(&parent)
        .set_title(if append { choose(english, "Append to existing WPT", "Добавить в существующий WPT") }
            else { choose(english, "Save as", "Сохранить как") })
        .add_filter(upper.as_str(), &[extension, upper.as_str()]);
    if let Some(dir) = directory { dialog = dialog.set_directory(dir); }
    let path = match plan.suggested_name(&foxy_services::calendar::local_date_offset(0)) {
        Some(name) => dialog.set_file_name(&name).save_file(),
        None => dialog.pick_file(),
    };
    let Some(selected) = path else { return Ok(None) };
    let path = plan.format.destination(selected.clone()).map_err(|_| format!("{} .{extension}",
        choose(english, "Expected file extension", "Ожидается расширение файла")))?;
    if append {
        if !path.is_file() {
            return Err(choose(english, "Select an existing WPT file", "Выберите существующий WPT-файл").into());
        }
        // WPT+ is an explicit merge with the selected file, as in Iced.
        return Ok(Some((path, None)));
    }
    let prompt = confirm_added_extension(english, &selected, &path)?;
    Ok(Some((path, prompt)))
}

/// Save As confirms the path entered by the user. If adding a suffix
/// changes the actual destination, ask before replacing an existing file.
fn confirm_added_extension(english: bool, selected: &Path, path: &Path) -> Result<Option<ConfirmationPrompt>, String> {
    if path == selected { return Ok(None); }
    match std::fs::symlink_metadata(path) {
        Ok(_) => Ok(Some(ConfirmationPrompt::new(choose(english, "Confirm save", "Подтверждение сохранения"),
            format!("{}\n{}", choose(english, "Replace this existing file?", "Перезаписать существующий файл?"), path.display())))),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(format!("{}: {error}", path.display())),
    }
}

/// Folder chooser for the multi-track PLT save. Cancel returns None.
pub(crate) fn choose_multi_destination(ui: &DesktopWindow, directory: Option<&Path>) -> Result<Option<PathBuf>, String> {
    let english = ui.get_english();
    let parent = ui.window().window_handle();
    let mut dialog = rfd::FileDialog::new().set_parent(&parent)
        .set_title(choose(english, "Choose a folder for the tracks", "Выберите папку для треков"));
    if let Some(dir) = directory { dialog = dialog.set_directory(dir); }
    Ok(dialog.pick_folder())
}

/// Properties Save is a single-track write.
/// The file extension selects the encoder, as in Iced.
pub(crate) fn choose_track_destination(ui: &crate::TrackPropertiesWindow, name: &str, directory: Option<&Path>) -> Result<Option<DestinationChoice>, String> {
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
    let prompt = confirm_added_extension(english, &selected, &path)?;
    Ok(Some((path, prompt)))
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

enum Outcome {
    Single(PathBuf, Result<Option<AppendStats>, geodata::Error>),
    Multi(usize, Vec<(PathBuf, geodata::Error)>),
}

struct Completed {
    outcome: Outcome,
}

#[derive(Default)]
pub(crate) struct ExportDisplay {
    worker: Option<Receiver<Completed>>,
}

pub(crate) fn report_error(ui: &DesktopWindow, error: &str) {
    eprintln!("[desktop-export] {error}");
    ui.set_export_status(format!("{}: {error}", choose(ui.get_english(), "Save failed", "Ошибка сохранения")).into());
}

impl ExportDisplay {
    pub(crate) fn start(&mut self, ui: &DesktopWindow, plan: Plan, path: PathBuf) {
        if ui.get_export_stage() != 0 || self.worker.is_some() { return; }
        let (sender, receiver) = mpsc::sync_channel(1);
        match thread::Builder::new().name("foxy-desktop-export".into()).spawn(move || {
            let result = plan.write(&path);
            let _ = sender.send(Completed { outcome: Outcome::Single(path, result) });
        }) {
            Ok(_) => {
                self.worker = Some(receiver);
                ui.set_export_status(choose(ui.get_english(), "Saving…", "Сохранение…").into());
                ui.set_export_stage(2);
            }
            Err(error) => report_error(ui, &error.to_string()),
        }
    }

    /// Multi-track PLT save: the worker writes one file per track and only
    /// reports; a failure on one track never aborts the batch.
    pub(crate) fn start_multi(&mut self, ui: &DesktopWindow, plan: Plan, dir: PathBuf) {
        if ui.get_export_stage() != 0 || self.worker.is_some() { return; }
        let (sender, receiver) = mpsc::sync_channel(1);
        match thread::Builder::new().name("foxy-desktop-export".into()).spawn(move || {
            let (saved, failed) = plan.write_multi(&dir);
            let _ = sender.send(Completed { outcome: Outcome::Multi(saved, failed) });
        }) {
            Ok(_) => {
                self.worker = Some(receiver);
                ui.set_export_status(choose(ui.get_english(), "Saving…", "Сохранение…").into());
                ui.set_export_stage(2);
            }
            Err(error) => report_error(ui, &error.to_string()),
        }
    }

    pub(crate) fn poll(&mut self, ui: &DesktopWindow) -> Option<PathBuf> {
        let worker = self.worker.as_ref()?;
        let result = worker.try_recv();
        if matches!(&result, Err(TryRecvError::Empty)) { return None; }
        self.worker = None;
        ui.set_export_stage(0);
        let english = ui.get_english();
        match result {
            Ok(Completed { outcome: Outcome::Multi(saved, failed) }) => {
                if let Some((path, error)) = failed.first() {
                    report_error(ui, &format!("{}: {error}", path.display()));
                }
                let message = if english { format!("Saved tracks: {saved}") }
                    else { format!("Сохранено треков: {saved}") };
                println!("[desktop-export] {message}");
                ui.set_export_status(message.into());
                None
            }
            Ok(Completed { outcome: Outcome::Single(path, Ok(stats)) }) => {
                let message = match stats {
                    None => format!("{}: {}", choose(english, "Saved", "Сохранено"), path.display()),
                    Some(stats) => if english {
                        format!("WPT+: added {} · replaced {} · skipped {} | {}", stats.added, stats.replaced, stats.skipped, path.display())
                    } else {
                        format!("WPT+: добавлено {} · заменено {} · пропущено {} | {}", stats.added, stats.replaced, stats.skipped, path.display())
                    },
                };
                println!("[desktop-export] {message}");
                ui.set_export_status(message.into());
                path.parent().map(Path::to_path_buf)
            }
            Ok(Completed { outcome: Outcome::Single(path, Err(error)) }) => {
                report_error(ui, &format!("{}: {error}", path.display()));
                None
            }
            Err(_) => {
                report_error(ui, choose(english, "Export worker failed", "Ошибка фоновой записи"));
                None
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use slint::{Model, VecModel};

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
        assert!(Format::Plt.valid(2, 0));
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
    fn multi_plt_saves_one_named_file_per_track() {
        use foxy_core::domain::{TrackPoint, new_drawn_track};
        let dir = tempfile::tempdir().unwrap();
        let point = |lon: f64| TrackPoint { lon, lat: 55.0, ele: None, time: None, hdop: None, speed_m_s: None };
        let mut first = new_drawn_track(1, "Alpha".into(), [0, 0, 0], vec![point(83.0), point(83.01)]);
        first.props.description = "20250815_Lisa8".into();
        let second = new_drawn_track(2, "Beta".into(), [0, 0, 0], vec![point(83.0), point(83.02)]);
        let mut state = PreviewState { next_id: 9, tracks: vec![Arc::new(first), Arc::new(second)], ..Default::default() };
        state.selection.tracks = HashSet::from([1, 2]);
        let plan = Plan::from_selection(&state, 1).unwrap();
        assert!(plan.is_multi_plt());
        assert_eq!(plan.multi_plt_names(), vec!["20250815_Lisa8.plt", "Beta.plt"]);
        let (saved, failed) = plan.write_multi(dir.path());
        assert_eq!((saved, failed.len()), (2, 0));
        let mut id = 0;
        let data = geodata::load_user_file(&dir.path().join("Beta.plt"), &mut id).unwrap();
        assert_eq!(data.tracks[0].name, "Beta");
    }

    #[test]
    fn sidebar_export_uses_mixed_selection_and_keeps_hidden_rows() {
        let dir = tempfile::tempdir().unwrap();
        let mut state = sample(dir.path());
        state.selection.tracks.insert(state.tracks[0].id);
        state.selection.waypoints.insert(state.waypoints[0].id);
        Arc::make_mut(&mut state.tracks[0]).visible = false;
        state.tracks_query = "unmatched".into();
        assert!(Plan::selected(&state, Format::Plt).is_none());
        assert!(Plan::selected(&state, Format::Wpt).is_none());
        let plan = Plan::selected(&state, Format::Gpx).unwrap();
        assert_eq!((plan.tracks.len(), plan.waypoints.len()), (1, 1));
        assert_eq!(state.selection.tracks.len(), 1);
        assert_eq!(state.selection.waypoints.len(), 1);
        state.selection.waypoints.clear();
        assert!(Plan::selected(&state, Format::Plt).is_some());
        assert!(!state.tracks[0].visible);
    }

    #[test]
    fn sidebar_waypoint_uses_recorded_offset_and_refreshes_in_place() {
        let dir = tempfile::tempdir().unwrap();
        let mut state = sample(dir.path());
        let w = Arc::make_mut(&mut state.waypoints[0]);
        w.time = Some(0.0);
        w.utc_offset_minutes = Some(-60);
        let mut row = crate::DesktopObject::default();
        crate::waypoint_details(&mut row, w, foxy_services::waypoint_groups::recording_time(w));
        assert_eq!(row.metric.as_str(), "1969-12-31\n23:00");
        assert_eq!(row.detail.as_str(), "55.000000\n83.000000");
        let model = VecModel::default();
        crate::publish_rows(&model, vec![row.clone()]);
        w.lat = 54.0;
        w.time = None;
        crate::waypoint_details(&mut row, w, foxy_services::waypoint_groups::recording_time(w));
        crate::publish_rows(&model, vec![row]);
        let updated = model.row_data(0).unwrap();
        assert_eq!(updated.metric.as_str(), "—");
        assert_eq!(updated.detail.as_str(), "54.000000\n83.000000");
    }

    #[test]
    fn selection_is_independent_of_visibility_and_sidebar_filter() {
        let dir = tempfile::tempdir().unwrap();
        let mut state = sample(dir.path());
        Arc::make_mut(&mut state.waypoints[0]).visible = false;
        state.tracks_query = "not a match".into();
        assert!(Plan::from_selection(&state, 0).is_none());
        state.selection.waypoints.insert(state.waypoints[0].id);
        let plan = Plan::from_selection(&state, 2).unwrap();
        assert!(plan.tracks.is_empty());
        assert_eq!(plan.waypoints[0].id, state.waypoints[0].id);
        assert!(!state.waypoints[0].visible && state.tracks[0].visible);
        state.selection.waypoints.clear();
        assert!(Plan::from_selection(&state, 2).is_none());
        state.selection.tracks.insert(state.tracks[0].id);
        assert!(Plan::from_selection(&state, 1).is_some());
        state.selection.tracks.insert(u64::MAX);
        assert!(Plan::from_selection(&state, 0).is_none());
        assert!(Plan::from_selection(&state, 99).is_none());
    }

    #[test]
    fn native_chooser_uses_iced_names_and_append_has_no_proposed_name() {
        let dir = tempfile::tempdir().unwrap();
        let mut state = sample(dir.path());
        state.selection.waypoints.insert(state.waypoints[0].id);
        let suggested = |s: &PreviewState, id| Plan::from_selection(s, id).unwrap().suggested_name("2026-01-03");
        assert_eq!(suggested(&state, 2).as_deref(), Some("Waypoints_20260103.wpt"));
        assert_eq!(suggested(&state, 6), None);
        assert_eq!(suggested(&state, 5).as_deref(), Some("Locations.fit"));
        assert_eq!(suggested(&state, 0).as_deref(), Some("tracks.gpx"));
        state.selection.tracks.insert(state.tracks[0].id);
        Arc::make_mut(&mut state.tracks[0]).props.description = "20250815_Lisa8".into();
        for (index, ext) in [(0, "gpx"), (3, "kml"), (4, "ms"), (5, "fit")] {
            assert_eq!(suggested(&state, index), Some(format!("20250815_Lisa8.{ext}")));
        }
        state.selection.waypoints.clear();
        let frozen = Plan::from_selection(&state, 1).unwrap();
        Arc::make_mut(&mut state.tracks[0]).props.description = "   ".into();
        assert_eq!(suggested(&state, 1).as_deref(), Some("Track.plt"));
        assert_eq!(frozen.suggested_name("").as_deref(), Some("20250815_Lisa8.plt"));
        Arc::make_mut(&mut state.tracks[0]).props.description = "A/B".into();
        assert_eq!(suggested(&state, 1).as_deref(), Some("A_B.plt"));
    }

    #[test]
    fn multiple_tracks_use_first_selected_in_session_order() {
        let dir = tempfile::tempdir().unwrap();
        let mut state = sample(dir.path());
        let mut second = (*state.tracks[0]).clone();
        second.id = 601;
        second.props.description = "Second".into();
        let mut third = second.clone();
        third.id = 602;
        third.props.description = "Third".into();
        state.tracks.extend([Arc::new(second), Arc::new(third)]);
        state.selection.tracks.extend([602, 601]);
        let plan = Plan::from_selection(&state, 0).unwrap();
        assert_eq!(plan.suggested_name("").as_deref(), Some("Second.gpx"));
        assert_eq!(plan.tracks.len(), 2);
        let multi = Plan::from_selection(&state, 1).unwrap();
        assert!(multi.is_multi_plt());
        assert_eq!(multi.multi_plt_names(), vec!["Second.plt", "Third.plt"]);
        assert!(Plan::from_selection(&state, 5).is_none());
    }

    #[test]
    fn adding_an_extension_cannot_bypass_overwrite_confirmation() {
        let dir = tempfile::tempdir().unwrap();
        let selected = dir.path().join("existing");
        let target = Format::Wpt.destination(selected.clone()).unwrap();
        assert!(confirm_added_extension(true, &selected, &target).unwrap().is_none());
        std::fs::write(&target, b"existing").unwrap();
        assert!(confirm_added_extension(true, &selected, &target).unwrap().is_some());
        assert!(confirm_added_extension(true, &target, &target).unwrap().is_none());
        assert_eq!(std::fs::read(&target).unwrap().as_slice(), b"existing");
    }

    #[test]
    fn unselected_sync_source_cannot_be_overwritten_by_sidebar_save() {
        let dir = tempfile::tempdir().unwrap();
        let mut state = sample(dir.path());
        let source = dir.path().join("source.gpx");
        assert!(!protected_destination(&state, &source));
        Arc::make_mut(&mut state.waypoints[0]).source =
            foxy_core::domain::FileSource::Synced { path: source.clone() };
        state.selection.tracks.insert(state.tracks[0].id);
        assert!(protected_destination(&state, &source));
        assert!(!protected_destination(&state, &dir.path().join("copy.gpx")));
        #[cfg(unix)]
        {
            let alias = dir.path().join("alias.gpx");
            std::os::unix::fs::symlink(&source, &alias).unwrap();
            assert!(protected_destination(&state, &alias));
        }
    }

    #[test]
    fn export_selected_gpx_and_append_wpt_preserve_live_objects() {
        let dir = tempfile::tempdir().unwrap();
        let mut state = sample(dir.path());
        state.selection.waypoints.insert(state.waypoints[0].id);
        let original = std::fs::read(dir.path().join("source.gpx")).unwrap();
        state.selection.tracks.insert(state.tracks[0].id);
        let out = dir.path().join("out.gpx");
        Plan::selected(&state, Format::Gpx).unwrap().write(&out).unwrap();
        let mut id = 0;
        let saved = geodata::load_user_file(&out, &mut id).unwrap();
        assert_eq!((saved.tracks.len(), saved.waypoints.len()), (1, 1));
        state.selection.tracks.clear();
        let out = dir.path().join("out.wpt");
        Plan::selected(&state, Format::Wpt).unwrap().write(&out).unwrap();
        let before = std::fs::read(&out).unwrap();
        // Compare with the actual WPT record, not potentially lossy GPX fields.
        let saved = geodata::load_user_file(&out, &mut id).unwrap();
        let mut wpt_state = PreviewState { waypoints: saved.waypoints.into_iter().map(Arc::new).collect(), ..Default::default() };
        wpt_state.selection.waypoints.insert(wpt_state.waypoints[0].id);
        let stats = Plan::selected(&wpt_state, Format::Append).unwrap().write(&out).unwrap().unwrap();
        assert_eq!((stats.added, stats.replaced, stats.skipped), (0, 0, 1));
        assert_eq!(std::fs::read(&out).unwrap(), before);
        assert_eq!(std::fs::read(dir.path().join("source.gpx")).unwrap(), original);
        assert_eq!((state.tracks.len(), state.waypoints.len()), (1, 1));
        assert_eq!(state.waypoints[0].name, "Point");
    }

    #[test]
    fn append_updates_matching_records_and_keeps_unrelated_points() {
        let dir = tempfile::tempdir().unwrap();
        let mut state = sample(dir.path());
        let target = dir.path().join("existing.wpt");
        let mut other = (*state.waypoints[0]).clone();
        other.name = "Other".into();
        geodata::save_wpt(&[state.waypoints[0].as_ref(), &other], &target).unwrap();
        Arc::make_mut(&mut state.waypoints[0]).description = Some("Updated".into());
        let mut added = other;
        added.id = 900;
        added.name = "New".into();
        state.waypoints.push(Arc::new(added));
        state.selection.waypoints.extend(state.waypoints.iter().map(|w| w.id));
        let stats = Plan::from_selection(&state, 6).unwrap().write(&target).unwrap().unwrap();
        assert_eq!((stats.added, stats.replaced, stats.skipped), (1, 1, 0));
        let mut id = 0;
        let saved = geodata::load_user_file(&target, &mut id).unwrap();
        assert_eq!(saved.waypoints.len(), 3);
        assert_eq!(saved.waypoints[0].description.as_deref(), Some("Updated"));
        assert_eq!(saved.waypoints[1].name, "Other");
        assert_eq!(saved.waypoints[2].name, "New");
    }

    #[test]
    fn append_failure_does_not_replace_a_bad_file() {
        let dir = tempfile::tempdir().unwrap();
        let mut state = sample(dir.path());
        state.selection.waypoints.insert(state.waypoints[0].id);
        state.selection.tracks.clear();
        let target = dir.path().join("bad.wpt");
        let original = b"not an OziExplorer WPT file";
        std::fs::write(&target, original).unwrap();
        assert!(Plan::selected(&state, Format::Append).unwrap().write(&target).is_err());
        assert_eq!(std::fs::read(&target).unwrap().as_slice(), original);
    }
}
