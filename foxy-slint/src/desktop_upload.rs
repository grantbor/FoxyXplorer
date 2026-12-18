//! FoxyUpload: explicit local preparation followed by a separately confirmed
//! transfer of immutable copies. The shared FTP service owns the protocol.
use crate::{DesktopWindow, desktop_ftp};
use foxy_core::domain::{Track, Waypoint};
use foxy_services::{ftp, geodata, kit_download::safe_name, wpt_import};
use slint::ComponentHandle;
use std::{collections::HashSet, fs, io, path::{Path, PathBuf}, sync::Arc, thread, time::{Duration, Instant, SystemTime}};

fn tr(english: bool, en: &'static str, ru: &'static str) -> &'static str { if english { en } else { ru } }

/// The selected kit may be a symlink, but its direct 10-Tracks child must
/// be a real directory, not a redirect to another workspace.
pub(crate) fn tracks_directory(kit: Option<&Path>) -> io::Result<PathBuf> {
    let kit = kit.ok_or_else(|| io::Error::other("no active kit"))?.canonicalize()?;
    if !kit.is_dir() { return Err(io::Error::other("invalid kit directory")); }
    let tracks = kit.join("10-Tracks");
    if !fs::symlink_metadata(&tracks)?.file_type().is_dir() {
        return Err(io::Error::other("10-Tracks is not a real directory"));
    }
    Ok(tracks)
}

pub(crate) fn default_folder(kit: &Path, saved: &str, english: bool) -> String {
    if !saved.trim().is_empty() { return saved.to_owned(); }
    kit.file_name().and_then(|n| n.to_str())
        .filter(|n| ftp::validate_folder(n, desktop_ftp::translator(english)).is_ok())
        .unwrap_or_default().to_owned()
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum Destination { New, Existing { len: u64, modified: Option<SystemTime> } }

fn destination(directory: &Path, path: &Path, extension: &str, english: bool) -> io::Result<(PathBuf, Destination)> {
    let name = path.file_name().and_then(|n| n.to_str()).filter(|n| safe_name(n) && n.len() <= 240)
        .ok_or_else(|| io::Error::other(tr(english, "Invalid filename", "Недопустимое имя файла")))?;
    if !path.extension().and_then(|n| n.to_str()).is_some_and(|n| n.eq_ignore_ascii_case(extension)) {
        return Err(io::Error::other(tr(english, "Unexpected extension", "Неверное расширение файла")));
    }
    if path.parent().ok_or_else(|| io::Error::other(tr(english, "Missing parent directory", "Нет родительской папки")))?.canonicalize()? != directory {
        return Err(io::Error::other(tr(english, "Choose a file directly inside 10-Tracks", "Выберите файл непосредственно в 10-Tracks")));
    }
    let path = directory.join(name);
    let kind = match fs::symlink_metadata(&path) {
        Ok(meta) if meta.file_type().is_file() => Destination::Existing { len: meta.len(), modified: meta.modified().ok() },
        Ok(_) => return Err(io::Error::other(tr(english, "Destination is not a regular file", "Назначение не является обычным файлом"))),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Destination::New,
        Err(e) => return Err(e),
    };
    Ok((path, kind))
}

#[derive(Clone)]
enum Content { Track(Arc<Track>), Points(Vec<Arc<Waypoint>>, bool) }
struct Item { path: PathBuf, expected: Destination, content: Content }

pub(crate) struct Draft { kit: PathBuf, directory: PathBuf, items: Vec<Item>, english: bool }

impl Draft {
    pub(crate) fn protected(&self, state: &crate::PreviewState) -> bool {
        self.items.iter().any(|item| crate::desktop_export::protected_destination(state, &item.path))
    }

    fn tracks(kit: &Path, directory: PathBuf, tracks: Vec<Arc<Track>>, english: bool) -> io::Result<Self> {
        let mut used = HashSet::new();
        let mut items = Vec::new();
        for track in tracks {
            let description = if track.props.description.trim().is_empty() { &track.name } else { &track.props.description };
            let name = format!("{}.plt", ftp::safe_filename(description));
            // Fail before writing anything, including case-only collisions
            // on case-insensitive filesystems / FTP servers.
            if !used.insert(name.to_lowercase()) { return Err(io::Error::other(format!("{}: {name}", tr(english, "Duplicate filename", "Совпадающие имена файлов")))); }
            let (path, expected) = destination(&directory, &directory.join(name), "plt", english)?;
            items.push(Item { path, expected, content: Content::Track(track) });
        }
        if items.is_empty() { return Err(io::Error::other(tr(english, "Select tracks first", "Выберите треки"))); }
        Ok(Self { kit: kit.to_path_buf(), directory, items, english })
    }
    fn points(kit: &Path, directory: PathBuf, points: Vec<Arc<Waypoint>>, path: PathBuf, append: bool, english: bool) -> io::Result<Self> {
        if points.is_empty() { return Err(io::Error::other(tr(english, "Select waypoints first", "Выберите точки"))); }
        let (path, expected) = destination(&directory, &path, "wpt", english)?;
        if append && expected == Destination::New { return Err(io::Error::other(tr(english, "WPT+ requires an existing file", "Для WPT+ нужен существующий файл"))); }
        Ok(Self { kit: kit.to_path_buf(), directory, english, items: vec![Item { path, expected, content: Content::Points(points, append) }] })
    }
    fn check(&self) -> io::Result<()> {
        if tracks_directory(Some(&self.kit))? != self.directory { return Err(io::Error::other(tr(self.english, "10-Tracks changed", "Папка 10-Tracks изменилась"))); }
        for item in &self.items {
            let ext = if matches!(&item.content, Content::Track(_)) { "plt" } else { "wpt" };
            let (_, actual) = destination(&self.directory, &item.path, ext, self.english)?;
            if actual != item.expected { return Err(io::Error::other(format!("{}: {}", tr(self.english, "Destination changed; prepare again", "Файл изменился; начните подготовку заново"), item.path.display()))); }
        }
        Ok(())
    }
    fn summary(&self) -> String {
        self.items.iter().map(|item| {
            let operation = match (&item.content, &item.expected) {
                (Content::Points(_, true), _) => tr(self.english, "WPT+ update", "WPT+ дополнение"),
                (_, Destination::New) => tr(self.english, "Create", "Создать"),
                _ => tr(self.english, "Replace", "Перезаписать"),
            };
            format!("{operation}: {}", item.path.display())
        }).collect::<Vec<_>>().join("\n")
    }
    fn write(self, folder: String) -> Prepared {
        let mut result = Prepared { kit: self.kit.clone(), directory: self.directory.clone(), folder,
            files: Vec::new(), stamps: Vec::new(), details: Vec::new(), error: None };
        if let Err(e) = self.check() { result.error = Some(e.to_string()); return result; }
        for item in self.items {
            let operation = (|| -> Result<String, String> {
                // Recheck immediately before the write as well. The shared
                // codecs perform atomic replacement, never truncate in place.
                if tracks_directory(Some(&self.kit)).map_err(|e| e.to_string())? != self.directory { return Err(tr(self.english, "10-Tracks changed", "Папка 10-Tracks изменилась").into()); }
                let ext = if matches!(&item.content, Content::Track(_)) { "plt" } else { "wpt" };
                let (_, actual) = destination(&self.directory, &item.path, ext, self.english).map_err(|e| e.to_string())?;
                if actual != item.expected { return Err(tr(self.english, "Destination changed", "Файл изменился").into()); }
                let details = match &item.content {
                    Content::Points(points, true) => {
                        let refs: Vec<_> = points.iter().map(Arc::as_ref).collect();
                        let stats = wpt_import::append_to_wpt_file(&item.path, &refs, 0).map_err(|e| e.to_string())?;
                        format!("WPT+: {} {} / {} {} / {} {}", tr(self.english, "added", "добавлено"), stats.added, tr(self.english, "replaced", "заменено"), stats.replaced, tr(self.english, "skipped", "пропущено"), stats.skipped)
                    }
                    _ => {
                        // New destinations are committed without clobbering
                        // even if another application creates them meanwhile.
                        let staged = if actual == Destination::New { Some(tempfile::tempdir_in(&self.directory).map_err(|e| e.to_string())?) } else { None };
                        let target = staged.as_ref().map(|d| d.path().join(item.path.file_name().unwrap())).unwrap_or_else(|| item.path.clone());
                        match &item.content {
                            Content::Track(track) => geodata::save_plt(track.as_ref(), &target),
                            Content::Points(points, _) => geodata::save_wpt(&points.iter().map(Arc::as_ref).collect::<Vec<_>>(), &target),
                        }.map_err(|e| e.to_string())?;
                        if staged.is_some() {
                            let mut temp = tempfile::NamedTempFile::new_in(&self.directory).map_err(|e| e.to_string())?;
                            io::copy(&mut fs::File::open(&target).map_err(|e| e.to_string())?, temp.as_file_mut()).map_err(|e| e.to_string())?;
                            temp.as_file().sync_all().map_err(|e| e.to_string())?;
                            temp.persist_noclobber(&item.path).map_err(|e| e.error.to_string())?;
                        }
                        tr(self.english, "Saved", "Сохранено").to_owned()
                    }
                };
                Ok(details)
            })();
            match operation {
                Ok(details) => {
                    result.details.push(format!("{details}: {}", item.path.display()));
                    result.files.push(item.path.clone());
                    let ext = if matches!(&item.content, Content::Track(_)) { "plt" } else { "wpt" };
                    match destination(&self.directory, &item.path, ext, self.english) {
                        Ok((_, stamp @ Destination::Existing { .. })) => result.stamps.push(stamp),
                        _ => { result.error = Some(format!("{}: {}", item.path.display(), tr(self.english, "Prepared file changed", "Подготовленный файл изменился"))); break; }
                    }
                }
                Err(error) => { result.error = Some(format!("{}: {error}", item.path.display())); break; }
            }
        }
        result
    }
}

/// Kept separate from the live session. The network stage never runs the
/// local exporter or append operation a second time.
#[derive(Clone)]
struct Prepared {
    kit: PathBuf, directory: PathBuf, folder: String, files: Vec<PathBuf>,
    stamps: Vec<Destination>, details: Vec<String>, error: Option<String>,
}

impl Prepared {
    fn complete(&self) -> bool {
        self.error.is_none() && !self.files.is_empty() && self.files.len() == self.stamps.len()
    }
    fn summary(&self, english: bool) -> String {
        format!("{}: {}\n{}\n{}: {}", tr(english, "Prepared locally", "Подготовлено локально"),
            self.files.len(), self.details.join("\n"), tr(english, "Remote FTP folder", "Папка на FTP-сервере"), self.folder)
    }
}

/// The kit grid is authoritative, not the current embedded session overlay.
/// Prefer exact original bytes from the points archive. Legacy kits use the
/// same read-only kit loader and verify the source is inside the kit and
/// matches the opened reference nodes. Never synthesize a replacement grid.
fn grid_bytes(root: &Path, expected: &grid::Grid, english: bool) -> Result<(String, Vec<u8>), String> {
    match fs::symlink_metadata(root.join("3-Points.zip")) {
        Ok(_) => if let Some(original) = foxy_services::kit_download::points_grid_for_upload(root, expected)
            .map_err(|e| e.to_string())? { return Ok(original); },
        Err(e) if e.kind() == io::ErrorKind::NotFound => {},
        Err(e) => return Err(e.to_string()),
    }
    let kit = foxy_services::local_kit::read_kit_prefer_points(root).map_err(|e| format!("{e:?}"))?;
    if !kit.grid.as_ref().is_some_and(|(g, _)| g.nodes == expected.nodes) {
        return Err(tr(english, "Reference grid changed", "Сетка комплекта изменилась").into());
    }
    let path = kit.grid_source.ok_or_else(|| tr(english, "Original GPX unavailable", "Исходный GPX недоступен"))?;
    let name = path.file_name().and_then(|n| n.to_str())
        .filter(|n| safe_name(n) && n.trim_start() == *n && n.len() <= 240)
        .ok_or_else(|| tr(english, "Invalid GPX filename", "Недопустимое имя GPX"))?.to_owned();
    let metadata = fs::symlink_metadata(&path).map_err(|e| e.to_string())?;
    if !metadata.file_type().is_file() || metadata.len() > 32 * 1024 * 1024
        || !path.canonicalize().map_err(|e| e.to_string())?.starts_with(root) {
        return Err(tr(english, "Unsafe grid source", "Небезопасный источник сетки").into());
    }
    use std::io::Read;
    let mut bytes = Vec::new();
    fs::File::open(&path).map_err(|e| e.to_string())?.take(32 * 1024 * 1024 + 1)
        .read_to_end(&mut bytes).map_err(|e| e.to_string())?;
    if bytes.len() as u64 != metadata.len() || !grid::Grid::from_gpx(&geoio::text::decode(&bytes))
        .is_ok_and(|g| g.nodes == expected.nodes) {
        return Err(tr(english, "Reference grid changed", "Сетка комплекта изменилась").into());
    }
    Ok((name, bytes))
}

/// The private staging directory is retained for every retry. A WPT+ is
/// never appended again, and a later external edit cannot change the bytes
/// sent by a retry. Only the original basenames reach the remote server.
struct TransferBatch {
    _staging: tempfile::TempDir,
    pending: ftp::Plan,
    original_count: usize,
    confirmed: usize,
    grid_skipped: bool,
    grid_present: bool,
}

impl TransferBatch {
    fn prepare(prepared: &Prepared, profile: ftp::Profile, grid: Option<&grid::Grid>, english: bool) -> Result<Self, String> {
        if !prepared.complete() { return Err(tr(english, "Local preparation incomplete", "Локальная подготовка не завершена").into()); }
        let translate = desktop_ftp::translator(english);
        profile.validate(translate)?;
        let folder = ftp::validate_folder(&prepared.folder, translate)?.to_owned();
        let directory = tracks_directory(Some(&prepared.kit)).map_err(|e| e.to_string())?;
        if directory != prepared.directory { return Err(tr(english, "10-Tracks changed", "Папка 10-Tracks изменилась").into()); }
        let staging = tempfile::tempdir().map_err(|e| e.to_string())?;
        let mut files = Vec::new();
        for (path, expected) in prepared.files.iter().zip(&prepared.stamps) {
            let ext = path.extension().and_then(|n| n.to_str()).ok_or("Invalid extension")?;
            if !ext.eq_ignore_ascii_case("plt") && !ext.eq_ignore_ascii_case("wpt") { return Err("Invalid extension".into()); }
            let (_, before) = destination(&directory, path, ext, english).map_err(|e| e.to_string())?;
            if &before != expected { return Err(format!("{}: {}", path.display(), tr(english, "Prepared file changed; prepare again", "Подготовленный файл изменился; начните заново"))); }
            let name = path.file_name().and_then(|n| n.to_str())
                .filter(|n| n.trim_start() == *n)
                .ok_or_else(|| tr(english, "Invalid FTP filename", "Недопустимое имя файла FTP"))?;
            let target = staging.path().join(name);
            let length = fs::copy(path, &target).map_err(|e| e.to_string())?;
            let (_, after) = destination(&directory, path, ext, english).map_err(|e| e.to_string())?;
            if &after != expected || !matches!(expected, Destination::Existing { len, .. } if *len == length) {
                return Err(tr(english, "Prepared file changed while staging", "Подготовленный файл изменился при копировании").into());
            }
            files.push(target);
        }
        let grid = match grid {
            Some(expected) => {
                let root = directory.parent().ok_or("Missing kit directory")?;
                let (name, bytes) = grid_bytes(root, expected, english)?;
                let target = staging.path().join(name);
                fs::write(&target, bytes).map_err(|e| e.to_string())?;
                Some(target)
            }
            None => None,
        };
        let grid_present = grid.is_some();
        let original_count = files.len() + grid_present as usize;
        Ok(Self { _staging: staging, pending: ftp::Plan { profile, remote_folder: folder, grid, files },
            original_count, confirmed: 0, grid_skipped: false, grid_present })
    }

    fn remaining(&self) -> usize { self.pending.files.len() + self.pending.grid.is_some() as usize }

    /// The shared worker processes grid first and then files, in order;
    /// completed includes failures and a skipped grid. Keep failed and never
    /// attempted items only. A task-start/validation failure reports zero
    /// completed items and therefore retains the whole batch.
    fn finish(&mut self, report: &ftp::Report, snapshot: &ftp::Snapshot) {
        let mut index = 0;
        let mut pending = |path: &Path| {
            let retain = index >= snapshot.completed || report.failures.iter().any(|f| f.file.as_path() == path);
            index += 1;
            retain
        };
        if self.pending.grid.as_deref().is_some_and(|path| !pending(path)) { self.pending.grid = None; }
        self.pending.files.retain(|path| pending(path));
        self.confirmed += report.uploaded;
        self.grid_skipped |= report.skipped_grid;
    }

    fn summary(&self, prepared: &Prepared, english: bool) -> String {
        let remaining = self.pending.grid.iter().chain(self.pending.files.iter())
            .map(|path| path.file_name().unwrap_or(path.as_os_str()).to_string_lossy())
            .collect::<Vec<_>>().join(", ");
        format!("{}\n{}: {} · {}: {} · {}: {}\n{}: {}\n{}\n{}", prepared.summary(english),
            tr(english, "Server-confirmed transfers", "Подтверждённые сервером передачи"), self.confirmed,
            tr(english, "Skipped", "Пропущено"), self.grid_skipped as usize,
            tr(english, "Still pending", "Осталось отправить"), self.remaining(),
            tr(english, "Total batch (including any GPX)", "Всего в пакете (с учётом GPX)"), self.original_count,
            if self.grid_skipped { tr(english, "Existing remote GPX left unchanged", "Существующая сетка GPX на сервере не изменена") }
            else if !self.grid_present { tr(english, "No kit reference grid to upload", "У комплекта нет сетки для отправки") }
            else { tr(english, "Reference grid included in batch", "Сетка комплекта включена в пакет") }, remaining)
    }
}

#[derive(Default)]
pub(crate) struct UploadDisplay {
    draft: Option<Draft>, worker: Option<thread::JoinHandle<Prepared>>, prepared: Option<Prepared>,
    setup: Option<desktop_ftp::CredentialTask<Result<TransferBatch, String>>>,
    batch: Option<TransferBatch>, job: Option<ftp::Job>, last_refresh: Option<Instant>,
}

/// Native chooser runs without holding any RefCell borrow of the GUI state
/// or controller. The input objects were snapshotted before opening it.
pub(crate) fn choose_draft(ui: &DesktopWindow, kit: &Path, mode: i32,
    tracks: Vec<Arc<Track>>, points: Vec<Arc<Waypoint>>) -> Result<Option<Draft>, String> {
    let english = ui.get_english();
    let directory = tracks_directory(Some(kit)).map_err(|e| format!("{}: {e}", tr(english, "Open a kit with 10-Tracks", "Откройте комплект с папкой 10-Tracks")))?;
    let draft = match mode {
        0 => Draft::tracks(kit, directory, tracks, english),
        1 | 2 => {
            if points.is_empty() { return Err(tr(english, "Select waypoints first", "Выберите точки").into()); }
            let parent = ui.window().window_handle();
            let dialog = rfd::FileDialog::new().set_parent(&parent).set_directory(&directory)
                .set_title(if mode == 2 { tr(english, "FoxyUpload: choose WPT+ file", "FoxyUpload: выберите WPT+") } else { tr(english, "FoxyUpload: save WPT", "FoxyUpload: сохраните WPT") })
                .add_filter("OziExplorer WPT", &["wpt", "WPT"]);
            let selected = if mode == 2 { dialog.pick_file() } else { dialog.set_file_name(&format!("Waypoints_{}.wpt", foxy_services::calendar::local_date_offset(0).replace('-', ""))).save_file() };
            let Some(mut path) = selected else { return Ok(None); };
            if mode == 1 && path.extension().is_none() { path.set_extension("wpt"); }
            Draft::points(kit, directory, points, path, mode == 2, english)
        }
        _ => return Ok(None),
    }.map_err(|e| e.to_string())?;
    Ok(Some(draft))
}

impl UploadDisplay {
    pub(crate) fn open(&mut self, ui: &DesktopWindow, draft: Draft, saved: &str) {
        if ui.get_export_stage() != 0 || ui.get_sync_blocked() || !ui.get_ftp_enabled() || self.worker.is_some() { return; }
        ui.set_upload_folder(default_folder(&draft.kit, saved, ui.get_english()).into());
        ui.set_upload_summary(draft.summary().into());
        ui.set_upload_error("".into());
        self.draft = Some(draft);
        self.prepared = None;
        self.batch = None;
        ui.set_upload_can_send(false);
        ui.set_upload_can_retry(false);
        ui.set_upload_log("".into());
        ui.set_upload_progress("".into());
        ui.set_upload_percent(0.0);
        ui.set_upload_cancelling(false);
        ui.set_export_stage(3);
    }

    pub(crate) fn start(&mut self, ui: &DesktopWindow, kit: Option<&Path>) {
        if ui.get_export_stage() != 3 || ui.get_sync_blocked() || !ui.get_ftp_enabled() || self.worker.is_some() { return; }
        let english = ui.get_english();
        let input = ui.get_upload_folder();
        let folder = match ftp::validate_folder(input.as_str(), desktop_ftp::translator(english)) {
            Ok(folder) => folder.to_owned(), Err(e) => { ui.set_upload_error(e.into()); return; }
        };
        let Some(draft) = self.draft.as_ref() else { return; };
        if kit != Some(draft.kit.as_path()) { ui.set_upload_error(tr(english, "Active kit changed", "Комплект изменился").into()); return; }
        if let Err(e) = draft.check() { ui.set_upload_error(e.to_string().into()); return; }
        let draft = self.draft.take().unwrap();
        match thread::Builder::new().name("desktop-upload-prepare".into()).spawn(move || draft.write(folder)) {
            Ok(worker) => { self.worker = Some(worker); ui.set_upload_error("".into()); ui.set_export_stage(4); }
            Err(e) => { ui.set_upload_summary("".into()); ui.set_upload_error(e.to_string().into()); ui.set_export_stage(5); }
        }
    }

    pub(crate) fn poll(&mut self, ui: &DesktopWindow) -> Option<String> {
        self.poll_transfer(ui);
        if !self.worker.as_ref().is_some_and(|w| w.is_finished()) { return None; }
        let english = ui.get_english();
        let result = match self.worker.take().unwrap().join() {
            Ok(result) => result,
            Err(_) => { ui.set_upload_summary("".into()); ui.set_upload_error(tr(english, "Preparation worker failed", "Ошибка фоновой подготовки").into()); ui.set_export_stage(5); return None; }
        };
        ui.set_upload_summary(result.summary(english).into());
        ui.set_upload_error(result.error.as_deref().unwrap_or("").into());
        ui.set_upload_can_send(result.complete());
        ui.set_export_stage(5);
        let folder = (!result.files.is_empty()).then(|| result.folder.clone());
        self.prepared = Some(result);
        folder
    }

    pub(crate) fn send(&mut self, ui: &DesktopWindow, kit: Option<&Path>, grid: Option<grid::Grid>) {
        let english = ui.get_english();
        if !matches!(ui.get_export_stage(), 5 | 8) || ui.get_sync_blocked() || !ui.get_ftp_enabled() || self.worker.is_some() || self.job.is_some() || self.setup.is_some() { return; }
        let Some(prepared) = self.prepared.as_ref().filter(|p| p.complete()) else { return; };
        if kit != Some(prepared.kit.as_path()) {
            ui.set_upload_error(tr(english, "Active kit changed", "Комплект изменился").into()); return;
        }
        if ui.get_export_stage() == 8 {
            if tracks_directory(Some(&prepared.kit)).ok().as_ref() != Some(&prepared.directory) {
                ui.set_upload_error(tr(english, "10-Tracks changed", "Папка 10-Tracks изменилась").into()); return;
            }
            if self.batch.as_ref().is_some_and(|batch| batch.remaining() > 0) { self.launch(ui); }
            return;
        }
        let prepared = prepared.clone();
        // An abandoned credential read may finish later, but can never
        // start FTP. Only a live GUI poll consumes the resulting batch.
        match desktop_ftp::CredentialTask::start(false, move || {
            let Some(profile) = desktop_ftp::load_profile()? else {
                return Ok(Err(tr(english, "Configure the FTP profile first", "Сначала настройте FTP-профиль").into()));
            };
            Ok(TransferBatch::prepare(&prepared, profile, grid.as_ref(), english))
        }) {
            Ok(task) => {
                self.setup = Some(task);
                ui.set_upload_error("".into());
                ui.set_upload_progress(tr(english, "Reading credentials and staging files…", "Чтение учётных данных и подготовка передачи…").into());
                ui.set_export_stage(6);
            }
            Err(e) => ui.set_upload_error(e.to_string().into()),
        }
    }

    fn launch(&mut self, ui: &DesktopWindow) {
        let Some(batch) = self.batch.as_ref().filter(|b| b.remaining() > 0) else { return; };
        let english = ui.get_english();
        self.job = Some(ftp::Job::start(batch.pending.clone(), desktop_ftp::translator(english)));
        self.last_refresh = None;
        ui.set_upload_error("".into()); ui.set_upload_log("".into());
        ui.set_upload_progress(tr(english, "Starting FTP transfer…", "Начало FTP-передачи…").into());
        ui.set_upload_percent(0.0); ui.set_upload_cancelling(false);
        ui.set_upload_can_send(false); ui.set_upload_can_retry(false);
        if let Some(prepared) = self.prepared.as_ref() { ui.set_upload_summary(batch.summary(prepared, english).into()); }
        ui.set_export_stage(7);
    }

    fn poll_transfer(&mut self, ui: &DesktopWindow) {
        let english = ui.get_english();
        if let Some(result) = self.setup.as_mut().and_then(|task| task.poll()) {
            self.setup = None;
            match result {
                Ok(Ok(batch)) if ui.get_export_stage() == 6 && !ui.get_sync_blocked() && ui.get_ftp_enabled() => {
                    self.batch = Some(batch); self.launch(ui);
                }
                result => {
                    let error = match result {
                        Ok(Err(error)) => error,
                        Err(error) => error.text(english).to_owned(),
                        _ => tr(english, "Transfer disabled", "Отправка отключена").to_owned(),
                    };
                    ui.set_upload_error(error.into()); ui.set_export_stage(5);
                }
            }
        }
        let Some(job) = self.job.as_ref() else { return; };
        if self.last_refresh.is_some_and(|last| last.elapsed() < Duration::from_millis(100)) { return; }
        self.last_refresh = Some(Instant::now());
        // Read report first; if present, the following snapshot is terminal.
        let report = job.take_report();
        let snapshot = job.snapshot();
        ui.set_upload_cancelling(snapshot.cancelled);
        ui.set_upload_progress(format!("{}: {}/{} · {} {}", tr(english, "Processed this attempt", "Обработано за эту попытку"), snapshot.completed, snapshot.total,
            snapshot.elapsed.as_secs(), tr(english, "s", "с")).into());
        ui.set_upload_percent(if snapshot.total == 0 { 0.0 } else { (100.0 * snapshot.completed as f32 / snapshot.total as f32).min(100.0) });
        let log = snapshot.log.iter().rev().map(String::as_str).collect::<Vec<_>>().join("\n");
        if ui.get_upload_log().as_str() != log.as_str() { ui.set_upload_log(log.into()); }
        if let Some(report) = report {
            self.job = None;
            let Some(batch) = self.batch.as_mut() else { return; };
            batch.finish(&report, &snapshot);
            if let Some(prepared) = self.prepared.as_ref() { ui.set_upload_summary(batch.summary(prepared, english).into()); }
            let mut messages = Vec::new();
            if report.cancelled { messages.push(tr(english, "Transfer cancelled", "Передача отменена").to_owned()); }
            for failure in &report.failures {
                messages.push(format!("{}: {}", failure.file.file_name().unwrap_or(failure.file.as_os_str()).to_string_lossy(), failure.error));
            }
            if report.cancelled || !report.failures.is_empty() {
                messages.push(tr(english, "Local files are kept. FTP replacement is not atomic; interrupted remote files may be incomplete.", "Локальные файлы сохранены. Замена по FTP неатомарна; прерванные файлы на сервере могут быть неполными.").into());
                if batch.pending.grid.is_some() {
                    messages.push(tr(english, "Check the server GPX before retrying: any existing remote GPX is preserved, including a possible partial grid.", "Перед повтором проверьте GPX на сервере: существующая сетка не заменяется, даже если она была передана не полностью.").into());
                }
            }
            ui.set_upload_error(messages.join("\n").into());
            ui.set_upload_can_retry(batch.remaining() > 0);
            ui.set_upload_cancelling(false); ui.set_export_stage(8);
        }
    }

    pub(crate) fn close(&mut self, ui: &DesktopWindow) {
        if ui.get_export_stage() == 6 {
            self.setup = None;
            ui.set_upload_error(tr(ui.get_english(), "Transfer not started", "Передача не начата").into());
            ui.set_export_stage(5); return;
        }
        if let Some(job) = self.job.as_ref() {
            job.cancel(); ui.set_upload_cancelling(true); return;
        }
        if !matches!(ui.get_export_stage(), 3 | 5 | 8) || self.worker.is_some() { return; }
        self.draft = None; self.prepared = None; self.batch = None;
        ui.set_upload_summary("".into()); ui.set_upload_error("".into()); ui.set_upload_log("".into());
        ui.set_upload_can_send(false); ui.set_upload_can_retry(false); ui.set_export_stage(0);
    }

    pub(crate) fn shutdown(&mut self) {
        self.setup = None;
        if let Some(job) = self.job.as_ref() { job.cancel(); }
    }
}

impl Drop for UploadDisplay {
    fn drop(&mut self) {
        self.shutdown();
        if let Some(worker) = self.worker.take() { let _ = worker.join(); }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn kit() -> (tempfile::TempDir, PathBuf) {
        let kit = tempfile::tempdir().unwrap();
        fs::create_dir(kit.path().join("10-Tracks")).unwrap();
        let dir = tracks_directory(Some(kit.path())).unwrap();
        (kit, dir)
    }
    fn track(id: u64, name: &str) -> Arc<Track> {
        let points = vec![foxy_core::domain::TrackPoint { lat: 55.0, lon: 83.0, ele: None, time: None, hdop: None, speed_m_s: None }];
        Arc::new(foxy_core::domain::new_drawn_track(id, name.into(), [1,2,3], points))
    }
    fn point(id: u64, name: &str) -> Arc<Waypoint> { Arc::new(foxy_core::domain::new_user_waypoint(id, name.into(), 83.0, 55.0)) }

    #[test]
    fn tracks_use_description_and_preflight_collision_without_writes() {
        let (kit, dir) = kit();
        let a = track(1, "A/B"); let b = track(2, "a_b");
        assert!(Draft::tracks(kit.path(), dir.clone(), vec![a.clone(), b], true).is_err());
        assert_eq!(fs::read_dir(&dir).unwrap().count(), 0);
        let draft = Draft::tracks(kit.path(), dir.clone(), vec![a], true).unwrap();
        assert!(draft.summary().contains("A_B.plt"));
        assert_eq!(fs::read_dir(&dir).unwrap().count(), 0);
        let result = draft.write("kit".into());
        assert!(result.error.is_none()); assert_eq!(result.files, vec![dir.join("A_B.plt")]);
    }

    #[test]
    fn fallback_filename_and_explicit_replacement_use_frozen_track() {
        let (kit, dir) = kit();
        let mut a = track(1, "fallback");
        Arc::make_mut(&mut a).props.description.clear();
        let path = dir.join("fallback.plt");
        fs::write(&path, b"old content").unwrap();
        let draft = Draft::tracks(kit.path(), dir.clone(), vec![a.clone()], true).unwrap();
        assert!(draft.summary().contains("Replace:"));
        assert_eq!(fs::read(&path).unwrap(), b"old content");
        Arc::make_mut(&mut a).name = "changed".into();
        let result = draft.write("kit".into());
        assert!(result.error.is_none());
        assert_eq!(result.files, vec![path.clone()]);
        assert_ne!(fs::read(path).unwrap(), b"old content");
        assert!(!dir.join("changed.plt").exists());
    }

    #[test]
    fn wpt_append_preserves_old_points_and_rejects_bad_input() {
        let (kit, dir) = kit(); let path = dir.join("points.wpt");
        let a = point(1, "A"); let b = point(2, "B");
        assert!(Draft::points(kit.path(), dir.clone(), vec![a.clone()], kit.path().join("outside.wpt"), false, true).is_err());
        assert!(Draft::points(kit.path(), dir.clone(), vec![a.clone()], path.clone(), true, true).is_err());
        let first = Draft::points(kit.path(), dir.clone(), vec![a], path.clone(), false, true).unwrap().write("kit".into());
        assert!(first.error.is_none());
        let append = Draft::points(kit.path(), dir.clone(), vec![b.clone()], path.clone(), true, true).unwrap().write("kit".into());
        assert!(append.error.is_none());
        let before = fs::read(&path).unwrap();
        let decoded = geoio::wpt::read(&before).unwrap();
        assert_eq!(decoded.waypoints.iter().map(|w| w.name.as_str()).collect::<Vec<_>>(), vec!["A", "B"]);
        let repeat = Draft::points(kit.path(), dir.clone(), vec![b.clone()], path.clone(), true, true).unwrap().write("kit".into());
        assert!(repeat.error.is_none()); assert_eq!(fs::read(&path).unwrap(), before);
        fs::write(&path, b"not an Ozi waypoint file").unwrap();
        let invalid = Draft::points(kit.path(), dir, vec![b], path.clone(), true, true).unwrap().write("kit".into());
        assert!(invalid.error.is_some()); assert_eq!(fs::read(&path).unwrap(), b"not an Ozi waypoint file");
    }

    #[test]
    fn changed_target_aborts_before_any_write_and_folder_is_validated() {
        let (kit, dir) = kit();
        let draft = Draft::tracks(kit.path(), dir.clone(), vec![track(1,"A"), track(2,"B")], true).unwrap();
        fs::write(dir.join("B.plt"), b"new external file").unwrap();
        let result = draft.write("kit".into());
        assert!(result.error.is_some()); assert!(result.files.is_empty()); assert!(!dir.join("A.plt").exists());
        assert_eq!(fs::read(dir.join("B.plt")).unwrap(), b"new external file");
        assert_eq!(default_folder(Path::new("/tmp/Kit"), "", true), "Kit");
        assert_eq!(default_folder(Path::new("/tmp/Kit"), "chosen", true), "chosen");
        assert!(ftp::validate_folder("../bad", desktop_ftp::translator(true)).is_err());
        assert!(tracks_directory(None).is_err());
        assert!(tracks_directory(Some(&kit.path().join("missing"))).is_err());
    }

    fn test_profile(port: u16) -> ftp::Profile {
        ftp::Profile { host: "127.0.0.1".into(), port, username: "fixture-user".into(), password: "fixture-secret".into() }
    }

    #[test]
    fn ftp_staging_keeps_prepared_wpt_bytes_and_rejects_later_local_changes() {
        let (kit, dir) = kit();
        let path = dir.join("points.wpt");
        let first = Draft::points(kit.path(), dir.clone(), vec![point(1,"A")], path.clone(), false, true).unwrap().write("kit".into());
        assert!(first.complete());
        let appended = Draft::points(kit.path(), dir.clone(), vec![point(2,"B")], path.clone(), true, true).unwrap().write("kit".into());
        assert!(appended.complete());
        let original = fs::read(&path).unwrap();
        let batch = TransferBatch::prepare(&appended, test_profile(21), None, true).unwrap();
        assert_eq!(batch.pending.files[0].file_name(), path.file_name());
        assert!(batch.summary(&appended, true).contains("Server-confirmed transfers: 0 · Skipped: 0 · Still pending: 1"));
        assert_eq!(batch.original_count, 1);
        assert_eq!(fs::read(&batch.pending.files[0]).unwrap(), original);
        fs::write(&path, b"changed externally").unwrap();
        assert!(TransferBatch::prepare(&appended, test_profile(21), None, true).is_err());
        assert_eq!(fs::read(&batch.pending.files[0]).unwrap(), original);
        assert_eq!(geoio::wpt::read(&original).unwrap().waypoints.len(), 2);
    }

    #[test]
    fn retry_plan_retains_failed_and_unattempted_paths_not_confirmed_or_skipped_grid() {
        let (kit, dir) = kit();
        let bytes = br#"<gpx><wpt lat="55" lon="83"><name>A1</name></wpt></gpx>"#;
        fs::write(dir.join("grid.gpx"), bytes).unwrap();
        let grid = grid::Grid::from_gpx(&geoio::text::decode(bytes)).unwrap();
        let prepared = Draft::tracks(kit.path(), dir, vec![track(1,"A"), track(2,"B"), track(3,"C")], true).unwrap().write("kit".into());
        let mut batch = TransferBatch::prepare(&prepared, test_profile(21), Some(&grid), true).unwrap();
        assert_eq!(fs::read(batch.pending.grid.as_ref().unwrap()).unwrap(), bytes);
        let snapshot = ftp::Snapshot { total: 4, completed: 3, cancelled: true, elapsed: Duration::ZERO, log: Vec::new() };
        let report = ftp::Report { uploaded: 1, skipped_grid: true, failures: vec![ftp::FailedFile { file: batch.pending.files[1].clone(), error: "fixture".into() }], cancelled: true };
        batch.finish(&report, &snapshot);
        assert!(batch.pending.grid.is_none());
        assert_eq!(batch.remaining(), 2);
        assert!(batch.summary(&prepared, false).contains("Подтверждённые сервером передачи: 1 · Пропущено: 1 · Осталось отправить: 2"));
        assert_eq!(batch.pending.files[0].file_name().unwrap().to_str(), Some("B.plt"));
        assert_eq!(batch.pending.files[1].file_name().unwrap().to_str(), Some("C.plt"));
        let startup_error = ftp::Report { failures: vec![ftp::FailedFile { file: "FTP".into(), error: "fixture".into() }], ..Default::default() };
        batch.finish(&startup_error, &ftp::Snapshot { total: 2, completed: 0, cancelled: false, elapsed: Duration::ZERO, log: Vec::new() });
        assert_eq!(batch.remaining(), 2);
        batch.finish(&ftp::Report { uploaded: 2, ..Default::default() }, &ftp::Snapshot { total: 2, completed: 2, cancelled: false, elapsed: Duration::ZERO, log: Vec::new() });
        assert_eq!(batch.remaining(), 0);
        assert_eq!(batch.confirmed, 3);
        assert!(batch.grid_skipped);
        assert_eq!(batch.original_count, batch.confirmed + batch.grid_skipped as usize + batch.remaining());
        let ru = batch.summary(&prepared, false);
        assert!(ru.contains("Подтверждённые сервером передачи: 3 · Пропущено: 1 · Осталось отправить: 0"));
        assert!(ru.contains("Всего в пакете (с учётом GPX): 4"));
        assert!(ru.contains("Существующая сетка GPX на сервере не изменена"));
        let en = batch.summary(&prepared, true);
        assert!(en.contains("Server-confirmed transfers: 3 · Skipped: 1 · Still pending: 0"));
        assert!(en.contains("Total batch (including any GPX): 4"));
    }

    #[test]
    fn ftp_job_sends_exact_prepared_bytes_and_preserves_existing_remote_gpx() {
        use std::{io::{BufRead, BufReader, Read, Write}, net::TcpListener};
        for existing_grid in [false, true] {
            let (kit, dir) = kit();
            let bytes = br#"<gpx><wpt lat="55" lon="83"><name>A1</name></wpt></gpx>"#;
            fs::write(dir.join("grid.gpx"), bytes).unwrap();
            let grid = grid::Grid::from_gpx(&geoio::text::decode(bytes)).unwrap();
            let prepared = Draft::points(kit.path(), dir.clone(), vec![point(1,"A")], dir.join("points.wpt"), false, true).unwrap().write("test-kit".into());
            let expected = fs::read(&prepared.files[0]).unwrap();
            let listener = TcpListener::bind("127.0.0.1:0").unwrap();
            let profile = test_profile(listener.local_addr().unwrap().port());
            let server = thread::spawn(move || {
                let mut transfers = Vec::<(String, Vec<u8>)>::new();
                for _ in 0..2 {
                    let (mut stream, _) = listener.accept().unwrap();
                    stream.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
                    stream.set_write_timeout(Some(Duration::from_secs(5))).unwrap();
                    let mut reader = BufReader::new(stream.try_clone().unwrap());
                    stream.write_all(b"220 Ready\r\n").unwrap();
                    let mut passive: Option<TcpListener> = None;
                    loop {
                        let mut line = String::new();
                        assert!(reader.read_line(&mut line).unwrap() > 0);
                        let cmd = line.trim_end();
                        let (verb, arg) = cmd.split_once(' ').unwrap_or((cmd, ""));
                        match verb {
                            "USER" => stream.write_all(b"331 fixture-user\r\n").unwrap(),
                            "PASS" => stream.write_all(b"230 fixture-secret\r\n").unwrap(),
                            "TYPE" => stream.write_all(b"200 Binary\r\n").unwrap(),
                            "CWD" => { assert_eq!(arg, "test-kit"); stream.write_all(b"250 OK\r\n").unwrap(); }
                            "EPSV" => {
                                let data = TcpListener::bind("127.0.0.1:0").unwrap();
                                write!(stream, "229 Extended Passive (|||{}|)\r\n", data.local_addr().unwrap().port()).unwrap();
                                passive = Some(data);
                            }
                            "NLST" => {
                                stream.write_all(b"150 Listing\r\n").unwrap();
                                let (mut data, _) = passive.take().unwrap().accept().unwrap();
                                if existing_grid { data.write_all(b"some-other-grid.GPX\r\n").unwrap(); }
                                drop(data); stream.write_all(b"226 Done\r\n").unwrap();
                            }
                            "DELE" => {
                                assert!(!existing_grid || !arg.to_ascii_lowercase().ends_with(".gpx"));
                                stream.write_all(b"550 Not found\r\n").unwrap();
                            }
                            "STOR" => {
                                assert!(!existing_grid || !arg.to_ascii_lowercase().ends_with(".gpx"));
                                stream.write_all(b"150 Data\r\n").unwrap();
                                let (mut data, _) = passive.take().unwrap().accept().unwrap();
                                data.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
                                let mut content = Vec::new(); data.read_to_end(&mut content).unwrap();
                                transfers.push((arg.to_owned(), content));
                                stream.write_all(b"226 Done\r\n").unwrap();
                            }
                            "SIZE" => { let len = transfers.last().unwrap().1.len(); write!(stream, "213 {len}\r\n").unwrap(); }
                            "QUIT" => { stream.write_all(b"221 Bye\r\n").unwrap(); break; }
                            _ => panic!("Unexpected FTP command"),
                        }
                    }
                }
                transfers
            });
            let mut batch = TransferBatch::prepare(&prepared, profile, Some(&grid), true).unwrap();
            let job = ftp::Job::start(batch.pending.clone(), desktop_ftp::translator(true));
            let deadline = Instant::now() + Duration::from_secs(10);
            let report = loop {
                if let Some(report) = job.take_report() { break report; }
                assert!(Instant::now() < deadline, "FTP job did not finish");
                thread::sleep(Duration::from_millis(10));
            };
            let snapshot = job.snapshot();
            assert!(report.failures.is_empty() && !report.cancelled);
            assert_eq!(report.skipped_grid, existing_grid);
            assert!(snapshot.log.iter().all(|l| !l.contains("fixture-user") && !l.contains("fixture-secret")));
            batch.finish(&report, &snapshot);
            assert_eq!(batch.remaining(), 0);
            assert_eq!(batch.original_count, batch.confirmed + batch.grid_skipped as usize);
            let expected_summary = if existing_grid { "Server-confirmed transfers: 1 · Skipped: 1 · Still pending: 0" }
                else { "Server-confirmed transfers: 2 · Skipped: 0 · Still pending: 0" };
            assert!(batch.summary(&prepared, true).contains(expected_summary));
            let received = server.join().unwrap();
            assert_eq!(received.len(), if existing_grid { 1 } else { 2 });
            if !existing_grid { assert_eq!(received[0].0, "grid.gpx"); assert_eq!(received[0].1.as_slice(), bytes); }
            assert_eq!(received.last().unwrap().0, "points.wpt");
            assert_eq!(received.last().unwrap().1.as_slice(), expected.as_slice());
            assert_eq!(fs::read(&prepared.files[0]).unwrap(), expected);
        }
    }

    #[cfg(unix)]
    #[test]
    fn symlink_destinations_and_redirected_tracks_directory_are_rejected() {
        let (kit, dir) = kit();
        let outside = tempfile::tempdir().unwrap(); let target = outside.path().join("outside.wpt");
        fs::write(&target, b"original").unwrap();
        std::os::unix::fs::symlink(&target, dir.join("link.wpt")).unwrap();
        assert!(Draft::points(kit.path(), dir.clone(), vec![point(1,"A")], dir.join("link.wpt"), false, true).is_err());
        fs::remove_dir_all(&dir).unwrap();
        std::os::unix::fs::symlink(outside.path(), kit.path().join("10-Tracks")).unwrap();
        assert!(tracks_directory(Some(kit.path())).is_err());
        assert_eq!(fs::read(target).unwrap(), b"original");
    }
}
