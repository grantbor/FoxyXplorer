//! Slint adapter for the shared HTTPS kit downloader and confirmed FTP retrieval. The GUI owns one job;
//! no worker ever mutates the session, Slint, or the active kit directly.
use crate::{DesktopWindow, desktop_ftp::{self, CredentialTask, StoreError}};
use foxy_services::ftp::{self, GridMatch, KitManifest, Profile};
use foxy_services::kit_download::{self as service, Error, Plan, Progress, ProgressPhase, ProgressSnapshot, Scope};
use std::{io, path::{Path, PathBuf}, sync::mpsc::{self, Receiver, TryRecvError}, thread::{self, JoinHandle}};

fn tr(english: bool, en: &'static str, ru: &'static str) -> &'static str {
    if english { en } else { ru }
}

fn scope_text(english: bool, scope: Scope) -> &'static str {
    match scope {
        Scope::Minimal => tr(english, "Minimal", "Минимальный"),
        Scope::WithoutPrint => tr(english, "Without print", "Без печати"),
        Scope::Full => tr(english, "Full", "Полный"),
    }
}

fn error_text(english: bool, error: &Error) -> String {
    match error {
        Error::NotFound => tr(english, "Map kit not found or required files are missing.", "Комплект не найден или отсутствуют обязательные файлы.").into(),
        Error::AlreadyExists => tr(english, "The kit folder already exists. Choose another destination.", "Папка комплекта уже существует. Выберите другую папку.").into(),
        Error::Failed(detail) => format!("{}: {detail}", tr(english, "Download failed", "Ошибка загрузки")),
        Error::Cancelled => tr(english, "Download cancelled.", "Загрузка отменена.").into(),
        Error::Partial { path, cause } => format!("{}\n{}: {}", error_text(english, cause), tr(english, "Published files remain in", "Сохранённые файлы остались в"), path.display()),
    }
}

fn phase_text(english: bool, p: ProgressSnapshot, checking: bool) -> &'static str {
    if p.cancelled { return tr(english, "Cancelling…", "Отмена…"); }
    if checking { return tr(english, "Checking the kit…", "Проверка комплекта…"); }
    match p.phase {
        ProgressPhase::Scanning => tr(english, "Reading directory…", "Чтение каталога…"),
        ProgressPhase::Downloading => tr(english, "Downloading…", "Скачивание…"),
        ProgressPhase::Extracting => tr(english, "Extracting ZIP…", "Распаковка ZIP…"),
        ProgressPhase::Publishing => tr(english, "Saving completed files…", "Сохранение готовых файлов…"),
        ProgressPhase::CheckingFtp => tr(english, "Checking FTP…", "Проверка FTP…"),
    }
}

enum Request {
    Check(String),
    Download(Plan, PathBuf, Scope),
    ScanFtp(Profile, String, bool),
    FetchFtp(FtpOffer, ftp::Job, bool),
}

enum Completion {
    Checked(Result<Plan, Error>),
    Downloaded(Result<PathBuf, Error>),
    FtpScanned(Result<Option<KitManifest>, String>),
    FtpFetched(Result<Vec<PathBuf>, String>),
    WorkerFailed(String),
}

struct Job {
    progress: Progress,
    receiver: Receiver<Completion>,
    thread: Option<JoinHandle<()>>,
}

impl Job {
    fn start(request: Request) -> io::Result<Self> {
        let progress = Progress::default();
        let worker_progress = progress.clone();
        let (sender, receiver) = mpsc::channel();
        let thread = thread::Builder::new().name("desktop-kit-download".into()).spawn(move || {
            // Own the runtime for the entire operation, including the ZIP
            // spawn_blocking tasks. Send completion only after it is dropped.
            let result = match tokio::runtime::Builder::new_current_thread().enable_all().build() {
                Ok(runtime) => match request {
                    Request::Check(input) => Completion::Checked(runtime.block_on(service::check_cancellable(input, worker_progress))),
                    Request::Download(plan, parent, scope) => Completion::Downloaded(runtime.block_on(service::download_scoped(plan, parent, scope, worker_progress))),
                    Request::ScanFtp(profile, folder, english) => {
                        if worker_progress.snapshot().cancelled {
                            Completion::FtpScanned(Err("cancelled".into()))
                        } else {
                            let read = ftp::scan_kit(profile, folder, desktop_ftp::translator(english));
                            Completion::FtpScanned(runtime.block_on(read.wait(&worker_progress)))
                        }
                    }
                    Request::FetchFtp(offer, ftp_job, missing_only) => {
                        if worker_progress.snapshot().cancelled || ftp_job.snapshot().cancelled {
                            Completion::FtpFetched(Err("cancelled".into()))
                        } else if let Err(error) = offer.check_destination() {
                            Completion::FtpFetched(Err(error.to_string()))
                        } else {
                            // Refresh the destination names just before launching FTP, not
                            // the objects in the session or the contents of 2OK.
                            let existing = if missing_only {
                                local_geodata_names(&offer.kit)
                            } else { Ok(Vec::new()) };
                            match existing {
                                Err(error) => Completion::FtpFetched(Err(error.to_string())),
                                Ok(existing) => {
                                    let read = ftp::fetch_kit_missing(offer.profile, offer.manifest, offer.kit, ftp_job, &existing);
                                    Completion::FtpFetched(runtime.block_on(read.wait(&worker_progress)))
                                }
                            }
                        }
                    }
                },
                Err(error) => Completion::WorkerFailed(error.to_string()),
            };
            let _ = sender.send(result);
        })?;
        Ok(Self { progress, receiver, thread: Some(thread) })
    }

    fn poll(&mut self) -> Option<Completion> {
        let result = match self.receiver.try_recv() {
            Ok(result) => result,
            Err(TryRecvError::Empty) => return None,
            Err(TryRecvError::Disconnected) => Completion::WorkerFailed("worker disconnected".into()),
        };
        if let Some(thread) = self.thread.take() {
            if thread.join().is_err() { return Some(Completion::WorkerFailed("worker panicked".into())); }
        }
        Some(result)
    }
}

impl Drop for Job {
    fn drop(&mut self) {
        // Normal cancellation/close polls to completion. If the event loop
        // exits exceptionally, signal and join rather than leave a detached
        // publication running against the user's files.
        if let Some(thread) = self.thread.take() {
            self.progress.cancel();
            let _ = thread.join();
        }
    }
}

struct Outcome {
    path: Option<PathBuf>,
    core_ready: bool,
    ftp_allowed: bool,
    message: String,
}

impl Outcome {
    /// A simulation is an explicitly selected existing directory, not a
    /// successful HTTPS request. Validation is read-only until Open kit.
    fn simulated(english: bool, path: &Path) -> io::Result<Self> {
        check_existing_kit(path)?;
        Ok(Self { path: Some(path.to_path_buf()), core_ready: true, ftp_allowed: true,
            message: format!("{}\n{}", tr(english, "Simulated download (no HTTPS requests).", "Имитация загрузки (без HTTPS-запросов)."), path.display()) })
    }

    fn from_result(english: bool, result: Result<PathBuf, Error>, progress: ProgressSnapshot) -> Self {
        match result {
            Ok(path) => Self { message: format!("{}\n{}", tr(english, "Selected kit contents downloaded.", "Выбранный состав комплекта загружен."), path.display()), path: Some(path), core_ready: progress.core_ready, ftp_allowed: progress.core_ready && !progress.cancelled },
            Err(error) => {
                let path = match &error { Error::Partial { path, .. } => Some(path.clone()), _ => None };
                Self { message: error_text(english, &error), core_ready: path.is_some() && progress.core_ready, ftp_allowed: false, path }
            }
        }
    }
}

// Own the exact profile, directory and manifest that were checked. A later
// credential-store change cannot silently switch the confirmed FTP server.
struct FtpOffer {
    kit: PathBuf,
    profile: Profile,
    manifest: KitManifest,
    require_core: bool,
}

impl FtpOffer {
    fn check_destination(&self) -> io::Result<bool> {
        if self.require_core { check_existing_kit(&self.kit) }
        else { check_ftp_destination(&self.kit) }
    }

    fn allowed(&self, current: Option<&Path>, local: Option<&grid::Grid>) -> bool {
        current == Some(self.kit.as_path()) &&
            offer_kind(self.manifest.counts(), self.manifest.compare_grid(local)).can_fetch()
    }
}

struct FtpImport {
    kit: PathBuf,
    paths: Vec<PathBuf>,
}

impl FtpImport {
    fn matches_kit(&self, current: Option<&Path>) -> bool {
        current == Some(self.kit.as_path()) && !self.paths.is_empty()
    }
}

#[derive(Default)]
enum Stage {
    #[default]
    Closed,
    ImportSource(PathBuf),
    Input,
    Checking(Job, Scope),
    Ready(Plan, Scope),
    Downloading(Job),
    Finished(Outcome),
    ProfileLoading(CredentialTask<Option<Profile>>),
    ProfileEditing(Option<Profile>),
    ProfileSaving(CredentialTask<()>, Option<Profile>),
    FtpLoading(CredentialTask<Option<Profile>>, PathBuf, String, Option<grid::Grid>),
    FtpChecking(Job, PathBuf, Profile, Option<grid::Grid>),
    FtpOffer(Option<FtpOffer>),
    FtpFetching(Job, ftp::Job, PathBuf),
    FtpFinished(Option<FtpImport>),
}

#[derive(Default)]
pub(crate) struct DownloadDisplay {
    stage: Stage,
    check_ftp: bool,
    // Process-local developer option. Never persisted, never a fallback to
    // real HTTPS, and never enables FTP without the normal checkbox.
    simulated_kit: Option<PathBuf>,
}

impl DownloadDisplay {
    pub(crate) fn new(simulated_kit: Option<PathBuf>) -> Self {
        Self { simulated_kit, ..Self::default() }
    }

    pub(crate) fn shutdown(&mut self) { self.stage = Stage::Closed; }

    pub(crate) fn open(&mut self, ui: &DesktopWindow) {
        if !matches!(self.stage, Stage::Closed) { return; }
        ui.set_kit_download_input(self.simulated_kit.as_deref().map_or_else(String::new, |path| path.to_string_lossy().into_owned()).into());
        ui.set_kit_download_check_ftp(false);
        self.check_ftp = false;
        self.input(ui, String::new());
    }

    fn input(&mut self, ui: &DesktopWindow, message: String) {
        self.stage = Stage::Input;
        clear_profile_fields(ui);
        clear_ftp_actions(ui);
        ui.set_kit_download_can_open(false);
        ui.set_kit_download_message(message.into());
        ui.set_kit_download_stage(1);
    }

    fn can_check(&self) -> bool {
        matches!(self.stage, Stage::Input)
    }

    pub(crate) fn check(&mut self, ui: &DesktopWindow) {
        if !self.can_check() { return; }
        self.check_ftp = ui.get_kit_download_check_ftp();
        if let Some(path) = self.simulated_kit.as_deref() {
            // Exactly the same explicit Open kit/after_open path as a real
            // result; no Request::Check or Request::Download is constructed.
            let result = Outcome::simulated(ui.get_english(), path);
            match result {
                Ok(outcome) => self.finish(ui, outcome),
                Err(error) => self.input(ui, format!("{}: {error}", tr(ui.get_english(), "Invalid simulated kit", "Некорректный комплект для имитации"))),
            }
            return;
        }
        let input = ui.get_kit_download_input().trim().to_owned();
        if input.is_empty() { return; }
        let Some(scope) = Scope::from_index(ui.get_kit_download_scope()) else { return; };
        match Job::start(Request::Check(input)) {
            Ok(job) => {
                self.stage = Stage::Checking(job, scope);
                self.publish_progress(ui, ProgressSnapshot::default(), true);
                ui.set_kit_download_stage(2);
            }
            Err(error) => self.input(ui, error_text(ui.get_english(), &Error::Failed(error.to_string()))),
        }
    }

    pub(crate) fn ready_name(&self) -> Option<&str> {
        match &self.stage { Stage::Ready(plan, _) => Some(plan.name()), _ => None }
    }

    pub(crate) fn start_download(&mut self, ui: &DesktopWindow, parent: PathBuf) {
        let Stage::Ready(plan, scope) = &self.stage else { return; };
        // A failed worker launch leaves the checked plan available for retry.
        match Job::start(Request::Download(plan.clone(), parent, *scope)) {
            Ok(job) => {
                self.stage = Stage::Downloading(job);
                self.publish_progress(ui, ProgressSnapshot::default(), false);
                ui.set_kit_download_stage(4);
            }
            Err(error) => ui.set_kit_download_message(error_text(ui.get_english(), &Error::Failed(error.to_string())).into()),
        }
    }

    pub(crate) fn back(&mut self, ui: &DesktopWindow) {
        if matches!(self.stage, Stage::Ready(_, _) | Stage::Finished(_)) { self.input(ui, String::new()); }
    }

    pub(crate) fn cancel(&mut self, ui: &DesktopWindow) {
        match &self.stage {
            Stage::Checking(job, _) | Stage::Downloading(job) => {
                job.progress.cancel();
                self.publish_progress(ui, job.progress.snapshot(), matches!(&self.stage, Stage::Checking(..)));
            }
            Stage::ProfileLoading(_) | Stage::ProfileEditing(_) => self.input(ui, String::new()),
            Stage::ProfileSaving(..) => {}, // native write cannot be cancelled safely
            Stage::FtpLoading(..) => self.ftp_result(ui, cancelled_ftp(ui.get_english()).into()),
            Stage::FtpChecking(job, ..) => {
                job.progress.cancel();
                ui.set_kit_download_cancelling(true);
                ui.set_kit_download_message(tr(ui.get_english(), "Cancelling FTP check…", "Отмена проверки FTP…").into());
            }
            Stage::FtpFetching(job, ftp_job, _) => {
                // Close registered sockets immediately; also wake the runtime.
                ftp_job.cancel();
                job.progress.cancel();
                Self::publish_ftp_progress(ui, &ftp_job.snapshot());
            }
            _ => self.close(ui),
        }
    }

    pub(crate) fn close(&mut self, ui: &DesktopWindow) {
        if matches!(self.stage, Stage::Checking(..) | Stage::Downloading(_) | Stage::ProfileSaving(..) | Stage::FtpChecking(..) | Stage::FtpFetching(..)) { return; }
        self.stage = Stage::Closed;
        clear_profile_fields(ui);
        clear_ftp_actions(ui);
        self.check_ftp = false;
        ui.set_kit_download_check_ftp(false);
        ui.set_kit_download_can_open(false);
        ui.set_kit_download_stage(0);
    }

    fn publish_progress(&self, ui: &DesktopWindow, snapshot: ProgressSnapshot, checking: bool) {
        let english = ui.get_english();
        ui.set_kit_download_message(phase_text(english, snapshot, checking).into());
        ui.set_kit_download_cancelling(snapshot.cancelled);
        ui.set_kit_download_percent(snapshot.percent());
        let detail = if checking { String::new() } else {
            format!("{}: {}/{} · {:.1} MiB{}\n{}", tr(english, "Files", "Файлы"), snapshot.completed, snapshot.files,
                snapshot.bytes as f64 / (1024.0 * 1024.0),
                if snapshot.pending_directories > 0 { tr(english, " (more directories to scan)", " (есть непрочитанные каталоги)") } else { "" },
                if snapshot.core_ready { tr(english, "Required files are saved.", "Обязательные файлы сохранены.") } else { tr(english, "Required files are not yet all saved.", "Обязательные файлы ещё не все сохранены.") })
        };
        ui.set_kit_download_detail(detail.into());
    }

    pub(crate) fn poll(&mut self, ui: &DesktopWindow) {
        if self.poll_ftp(ui) { return; }
        let (checking, scope, snapshot, result) = match &mut self.stage {
            Stage::Checking(job, scope) => {
                let result = job.poll();
                (true, *scope, job.progress.snapshot(), result)
            }
            Stage::Downloading(job) => {
                let result = job.poll();
                (false, Scope::Full, job.progress.snapshot(), result)
            }
            _ => return,
        };
        self.publish_progress(ui, snapshot, checking);
        let Some(result) = result else { return; };
        let english = ui.get_english();
        match result {
            Completion::Checked(Ok(plan)) if !snapshot.cancelled => {
                ui.set_kit_download_message(format!("{}: {}\n{}: {}\n{}: {}", tr(english, "Kit", "Комплект"), plan.name(), tr(english, "Contents", "Состав"), scope_text(english, scope), tr(english, "Selected root entries (nested files not counted yet)", "Выбрано файлов и папок верхнего уровня (без вложенных файлов)"), plan.root_entry_count(scope)).into());
                self.stage = Stage::Ready(plan, scope);
                ui.set_kit_download_stage(3);
            }
            Completion::Checked(result) => {
                let error = if snapshot.cancelled { Error::Cancelled } else { result.err().unwrap_or(Error::Cancelled) };
                self.input(ui, error_text(english, &error));
            }
            Completion::Downloaded(result) => {
                let outcome = Outcome::from_result(english, result, snapshot);
                self.finish(ui, outcome);
            }
            Completion::FtpScanned(_) | Completion::FtpFetched(_) => {
                // A completion must match the stage that launched it.
                self.input(ui, error_text(english, &Error::Failed("unexpected worker result".into())));
            }
            Completion::WorkerFailed(detail) => {
                // No trusted terminal path: never offer automatic installation.
                let message = error_text(english, &Error::Failed(detail));
                if checking { self.input(ui, message); }
                else { self.finish(ui, Outcome { path: None, core_ready: false, ftp_allowed: false, message }); }
            }
        }
    }

    fn finish(&mut self, ui: &DesktopWindow, outcome: Outcome) {
        let english = ui.get_english();
        let can_open = outcome.core_ready && outcome.path.is_some();
        let detail = if can_open && self.simulated_kit.is_some() {
            tr(english, "Existing local kit verified. Open it? FTP is real only if you enabled its check.", "Локальный комплект проверен. Открыть? FTP будет настоящим, только если включена его проверка.")
        } else if can_open {
            tr(english, "Required files were published. Open the kit? If it has no Ozi maps, select a downloaded Garmin IMG separately.", "Обязательные файлы сохранены. Открыть комплект? Если в нём нет карт Ozi, скачанную карту Garmin IMG можно открыть отдельно.")
        } else if outcome.path.is_some() {
            tr(english, "The required files are incomplete. The current kit has not changed.", "Обязательные файлы загружены не полностью. Текущий комплект не изменён.")
        } else { "" };
        ui.set_kit_download_message(outcome.message.as_str().into());
        ui.set_kit_download_detail(detail.into());
        ui.set_kit_download_can_open(can_open);
        self.stage = Stage::Finished(outcome);
        ui.set_kit_download_stage(5);
    }

    pub(crate) fn open_path(&self) -> Option<PathBuf> {
        match &self.stage {
            Stage::Finished(outcome) if outcome.core_ready => outcome.path.clone(),
            _ => None,
        }
    }

    pub(crate) fn edit_profile(&mut self, ui: &DesktopWindow) {
        if !matches!(self.stage, Stage::Input) { return; }
        clear_profile_fields(ui);
        let english = ui.get_english();
        match CredentialTask::start(false, desktop_ftp::load_profile) {
            Ok(task) => {
                self.stage = Stage::ProfileLoading(task);
                ui.set_kit_download_message(tr(english, "Reading FTP settings…", "Чтение настроек FTP…").into());
                ui.set_kit_download_cancelling(false);
                ui.set_kit_download_stage(7);
            }
            Err(_) => self.input(ui, StoreError::Worker.text(english).into()),
        }
    }

    fn show_profile(&mut self, ui: &DesktopWindow, existing: Option<Profile>, message: String) {
        clear_profile_fields(ui);
        if let Some(profile) = &existing {
            ui.set_kit_download_ftp_host(profile.host.as_str().into());
            ui.set_kit_download_ftp_port(profile.port.to_string().into());
            ui.set_kit_download_ftp_user(profile.username.as_str().into());
            ui.set_kit_download_ftp_stored(true);
        }
        ui.set_kit_download_message(message.into());
        ui.set_kit_download_stage(6);
        self.stage = Stage::ProfileEditing(existing);
    }

    pub(crate) fn save_profile(&mut self, ui: &DesktopWindow) {
        let Stage::ProfileEditing(existing) = &self.stage else { return; };
        let english = ui.get_english();
        let password = ui.get_kit_download_ftp_password().to_string();
        ui.set_kit_download_ftp_password("".into());
        let profile = desktop_ftp::edited_profile(ui.get_kit_download_ftp_host().as_str(), ui.get_kit_download_ftp_port().as_str(),
            ui.get_kit_download_ftp_user().as_str(), password, existing.as_ref(), english);
        let profile = match profile {
            Ok(profile) => profile,
            Err(error) => { ui.set_kit_download_message(error.into()); return; }
        };
        match CredentialTask::start(true, move || desktop_ftp::save_profile(&profile)) {
            Ok(task) => {
                let existing = existing.clone();
                self.stage = Stage::ProfileSaving(task, existing);
                ui.set_kit_download_message(tr(english, "Saving in the system credential store…", "Сохранение в системном хранилище учётных данных…").into());
                ui.set_kit_download_cancelling(true); // disable Close while saving
                ui.set_kit_download_stage(7);
            }
            Err(_) => ui.set_kit_download_message(StoreError::Worker.text(english).into()),
        }
    }

    // Source choice for the ordinary geodata button. No network request
    // occurs until FTP is explicitly selected.
    pub(crate) fn open_import_source(&mut self, ui: &DesktopWindow, kit: &Path) {
        if !matches!(self.stage, Stage::Closed) { return; }
        self.stage = Stage::ImportSource(kit.to_owned());
        clear_ftp_actions(ui);
        ui.set_kit_download_message(kit.display().to_string().into());
        ui.set_kit_download_stage(12);
    }

    pub(crate) fn choose_local_import(&mut self, ui: &DesktopWindow, current: Option<&Path>) -> bool {
        let Stage::ImportSource(kit) = &self.stage else { return false; };
        let same_kit = current == Some(kit.as_path());
        self.close(ui);
        same_kit
    }

    pub(crate) fn choose_ftp_import(&mut self, ui: &DesktopWindow, current: Option<&Path>, grid: Option<grid::Grid>) {
        let Stage::ImportSource(kit) = &self.stage else { return; };
        if current != Some(kit.as_path()) {
            self.ftp_result(ui, tr(ui.get_english(), "The active kit changed. Check FTP again.", "Текущий комплект изменился. Проверьте FTP заново.").into());
            return;
        }
        let kit = kit.clone();
        self.begin_ftp_check(ui, &kit, grid);
    }

    /// FTP is an independent, opt-in read-only preflight, only after complete
    /// HTTPS success and explicit successful installation. A partial kit may
    /// still open but never starts FTP. The GUI remains modal throughout.
    pub(crate) fn after_open(&mut self, ui: &DesktopWindow, path: &Path, grid: Option<grid::Grid>) {
        let Stage::Finished(outcome) = &self.stage else { return; };
        if outcome.path.as_deref() != Some(path) || !outcome.ftp_allowed || !self.check_ftp {
            self.close(ui);
            return;
        }
        self.begin_ftp_check(ui, path, grid);
    }

    fn begin_ftp_check(&mut self, ui: &DesktopWindow, path: &Path, grid: Option<grid::Grid>) {
        let english = ui.get_english();
        let destination = if self.check_ftp { check_existing_kit(path) } else { check_ftp_destination(path) };
        if let Err(error) = destination {
            self.ftp_result(ui, format!("{}: {error}", tr(english, "Cannot access 10-Tracks", "Нет доступа к 10-Tracks")));
            return;
        }
        let Some(folder) = path.file_name().and_then(|name| name.to_str()).map(str::to_owned) else {
            self.ftp_result(ui, tr(english, "Invalid FTP folder name.", "Некорректное имя папки FTP.").into());
            return;
        };
        if let Err(error) = ftp::validate_folder(&folder, desktop_ftp::translator(english)) {
            self.ftp_result(ui, error);
            return;
        }
        match CredentialTask::start(false, desktop_ftp::load_profile) {
            Ok(task) => {
                self.stage = Stage::FtpLoading(task, path.to_path_buf(), folder, grid);
                ui.set_kit_download_can_open(false);
                ui.set_kit_download_cancelling(false);
                ui.set_kit_download_message(tr(english, "Reading the FTP profile…", "Чтение FTP-профиля…").into());
                ui.set_kit_download_stage(8);
            }
            Err(_) => self.ftp_result(ui, StoreError::Worker.text(english).into()),
        }
    }

    fn ftp_result(&mut self, ui: &DesktopWindow, message: String) {
        let english = ui.get_english();
        self.stage = Stage::FtpOffer(None);
        clear_ftp_actions(ui);
        ui.set_kit_download_can_open(false);
        ui.set_kit_download_cancelling(false);
        ui.set_kit_download_message(message.into());
        ui.set_kit_download_detail(tr(english, "The map kit is open. No FTP tracks or waypoints have been imported.", "Комплект открыт. Треки и точки с FTP не импортированы.").into());
        ui.set_kit_download_stage(9);
    }

    fn show_ftp_offer(&mut self, ui: &DesktopWindow, result: Result<Option<KitManifest>, String>, kit: PathBuf, profile: Profile, local: Option<&grid::Grid>) {
        let english = ui.get_english();
        let mut message = ftp_offer_text(english, &result, local);
        let offer = result.ok().flatten().map(|manifest| FtpOffer { kit, profile, manifest, require_core: self.check_ftp })
            .filter(|offer| offer_kind(offer.manifest.counts(), offer.manifest.compare_grid(local)).can_fetch());
        if let Some(offer) = offer {
            let existing = match local_geodata_names(&offer.kit) {
                Ok(names) => names,
                Err(error) => {
                    self.ftp_result(ui, format!("{message}\n\n{}: {error}", tr(english, "Cannot read 10-Tracks", "Не удалось прочитать 10-Tracks")));
                    return;
                }
            };
            let (tracks, points) = offer.manifest.missing_counts(&existing);
            message.push_str(&format!("\n\n{}: PLT {tracks}, WPT {points}.",
                tr(english, "Missing in 10-Tracks", "Отсутствуют в 10-Tracks")));
            if tracks + points == 0 {
                message.push_str(tr(english, "\nAll names are already present.", "\nВсе имена уже есть."));
            }
            self.ftp_result(ui, message);
            ui.set_kit_download_ftp_can_fetch(true);
            ui.set_kit_download_ftp_can_fetch_missing(tracks + points > 0);
            self.stage = Stage::FtpOffer(Some(offer));
            ui.set_kit_download_detail(tr(ui.get_english(),
                "Compared by filename only, not by content. Files are saved in 10-Tracks without overwriting: repeated downloads receive suffixes.",
                "Сравнение только по имени, без проверки содержимого. Файлы сохраняются в 10-Tracks без перезаписи: повторно скачанные получают суффиксы.").into());
        } else {
            self.ftp_result(ui, message);
        }
    }

    pub(crate) fn start_ftp_fetch(&mut self, ui: &DesktopWindow, current: Option<&Path>, local: Option<&grid::Grid>, missing_only: bool) {
        let Stage::FtpOffer(Some(offer)) = &self.stage else { return; };
        let english = ui.get_english();
        if !offer.allowed(current, local) {
            self.ftp_result(ui, tr(english, "The active kit or grid changed. Check FTP again.", "Текущий комплект или сетка изменились. Проверьте FTP заново.").into());
            return;
        }
        // Consume confirmation once, including on launch failure. Never retry
        // a stale manifest automatically. A fresh check is always possible.
        let Stage::FtpOffer(Some(offer)) = std::mem::take(&mut self.stage) else { unreachable!() };
        let kit = offer.kit.clone();
        let existing = if missing_only {
            match local_geodata_names(&kit) {
                Ok(names) => names,
                Err(error) => {
                    self.ftp_result(ui, format!("{}: {error}", tr(english, "Cannot read 10-Tracks", "Не удалось прочитать 10-Tracks")));
                    return;
                }
            }
        } else { Vec::new() };
        let (tracks, points) = offer.manifest.missing_counts(&existing);
        if tracks + points == 0 {
            self.ftp_result(ui, tr(english, "All files are already present in 10-Tracks.", "Все файлы уже присутствуют в 10-Tracks.").into());
            return;
        }
        let ftp_job = ftp::Job::new(tracks + points, desktop_ftp::translator(english));
        match Job::start(Request::FetchFtp(offer, ftp_job.clone(), missing_only)) {
            Ok(job) => {
                Self::publish_ftp_progress(ui, &ftp_job.snapshot());
                self.stage = Stage::FtpFetching(job, ftp_job, kit);
                ui.set_kit_download_ftp_can_fetch(false);
                ui.set_kit_download_ftp_can_fetch_missing(false);
                ui.set_kit_download_stage(10);
            }
            Err(_) => self.ftp_result(ui, StoreError::Worker.text(english).into()),
        }
    }

    fn publish_ftp_progress(ui: &DesktopWindow, snapshot: &ftp::Snapshot) {
        let english = ui.get_english();
        ui.set_kit_download_cancelling(snapshot.cancelled);
        ui.set_kit_download_message(if snapshot.cancelled {
            tr(english, "Cancelling FTP retrieval…", "Отмена скачивания с FTP…")
        } else { tr(english, "Retrieving tracks and waypoints from FTP…", "Скачивание треков и точек с FTP…") }.into());
        ui.set_kit_download_detail(format!("{}: {}/{} · {} {}", tr(english, "Transferred files", "Передано файлов"), snapshot.completed, snapshot.total, snapshot.elapsed.as_secs(), tr(english, "s", "с")).into());
        let percent = if snapshot.total == 0 { 0.0 } else { (100.0 * snapshot.completed as f32 / snapshot.total as f32).min(100.0) };
        ui.set_kit_download_percent(percent);
        let log = snapshot.log.join("\n");
        if ui.get_kit_download_ftp_log().as_str() != log.as_str() {
            ui.set_kit_download_ftp_log(log.into());
        }
    }

    fn finish_ftp_fetch(&mut self, ui: &DesktopWindow, kit: PathBuf, result: Completion, snapshot: ftp::Snapshot) {
        let english = ui.get_english();
        let cancelled = snapshot.cancelled;
        let (message, import) = match result {
            Completion::FtpFetched(Ok(paths)) if !paths.is_empty() => {
                let message = format!("{}: {}\n{}", tr(english, "Files saved in 10-Tracks", "Сохранено файлов в 10-Tracks"), paths.len(),
                    if cancelled { tr(english, "Cancellation arrived after saving. No import was started.", "Отмена поступила после сохранения. Импорт не запущен.") }
                    else { tr(english, "Import the saved files into the current session?", "Импортировать сохранённые файлы в текущую сессию?") });
                (message, (!cancelled).then_some(FtpImport { kit, paths }))
            }
            Completion::FtpFetched(Err(error)) => (format!("{}: {error}", if cancelled {
                tr(english, "FTP retrieval cancelled", "Скачивание с FTP отменено")
            } else { tr(english, "FTP retrieval failed", "Ошибка скачивания с FTP") }), None),
            Completion::FtpFetched(Ok(_)) => (tr(english, "No files saved.", "Нет сохранённых файлов.").into(), None),
            _ => (tr(english, "FTP worker failed. Check 10-Tracks before retrying.", "Ошибка FTP-задачи. Проверьте 10-Tracks перед повтором.").into(), None),
        };
        ui.set_kit_download_ftp_can_import(import.is_some());
        ui.set_kit_download_cancelling(false);
        ui.set_kit_download_message(message.into());
        ui.set_kit_download_detail(tr(english, "The kit is open. No FTP files have been imported yet.", "Комплект открыт. Файлы с FTP ещё не импортированы.").into());
        self.stage = Stage::FtpFinished(import);
        ui.set_kit_download_stage(11);
    }

    /// Transfer only this batch's published files to the existing importer.
    /// Closing/declining here never deletes files or imports them silently.
    pub(crate) fn take_ftp_import(&mut self, ui: &DesktopWindow, current: Option<&Path>) -> Option<Vec<PathBuf>> {
        let Stage::FtpFinished(Some(import)) = &self.stage else { return None; };
        if !import.matches_kit(current) {
            ui.set_kit_download_ftp_can_import(false);
            ui.set_kit_download_message(tr(ui.get_english(), "The active kit changed. Import the saved files manually.", "Текущий комплект изменился. Импортируйте сохранённые файлы вручную.").into());
            self.stage = Stage::FtpFinished(None);
            return None;
        }
        let Stage::FtpFinished(Some(import)) = std::mem::take(&mut self.stage) else { unreachable!() };
        self.close(ui);
        Some(import.paths)
    }

    fn poll_ftp(&mut self, ui: &DesktopWindow) -> bool {
        let english = ui.get_english();
        match &mut self.stage {
            Stage::ProfileLoading(task) => {
                let Some(result) = task.poll() else { return true; };
                match result {
                    Ok(existing) => self.show_profile(ui, existing, String::new()),
                    Err(StoreError::Invalid) => self.show_profile(ui, None, StoreError::Invalid.text(english).into()),
                    Err(error) => self.input(ui, error.text(english).into()),
                }
            }
            Stage::ProfileSaving(task, existing) => {
                let Some(result) = task.poll() else { return true; };
                match result {
                    Ok(()) => self.input(ui, tr(english, "FTP profile saved in the system credential store.", "FTP-профиль сохранён в системном хранилище учётных данных.").into()),
                    Err(error) => {
                        let existing = existing.take();
                        self.stage = Stage::ProfileEditing(existing);
                        ui.set_kit_download_message(error.text(english).into());
                        ui.set_kit_download_stage(6);
                    }
                }
            }
            Stage::FtpLoading(task, kit, folder, grid) => {
                let Some(result) = task.poll() else { return true; };
                match result {
                    Ok(Some(profile)) => match Job::start(Request::ScanFtp(profile.clone(), folder.clone(), english)) {
                        Ok(job) => {
                            let grid = grid.take();
                            self.stage = Stage::FtpChecking(job, kit.clone(), profile, grid);
                            ui.set_kit_download_message(tr(english, "Checking the FTP folder and reference grid…", "Проверка папки FTP и сетки привязки…").into());
                        }
                        Err(_) => self.ftp_result(ui, StoreError::Worker.text(english).into()),
                    },
                    Ok(None) => self.ftp_result(ui, tr(english, "No FTP profile. Configure it in the download dialog.", "FTP-профиль не настроен. Настройте его в диалоге скачивания.").into()),
                    Err(error) => self.ftp_result(ui, error.text(english).into()),
                }
            }
            Stage::FtpChecking(job, kit, profile, grid) => {
                let Some(result) = job.poll() else { return true; };
                if job.progress.snapshot().cancelled {
                    self.ftp_result(ui, cancelled_ftp(english).into());
                } else {
                    match result {
                        Completion::FtpScanned(result) => {
                            let kit = kit.clone();
                            let profile = profile.clone();
                            let grid = grid.take();
                            self.show_ftp_offer(ui, result, kit, profile, grid.as_ref());
                        }
                        _ => self.ftp_result(ui, tr(english, "FTP check failed.", "Ошибка проверки FTP.").into()),
                    }
                }
            }
            Stage::FtpFetching(job, ftp_job, kit) => {
                let result = job.poll();
                let snapshot = ftp_job.snapshot();
                let kit = kit.clone();
                Self::publish_ftp_progress(ui, &snapshot);
                if let Some(result) = result {
                    self.finish_ftp_fetch(ui, kit, result, snapshot);
                }
            }
            _ => return false,
        }
        true
    }
}

fn clear_ftp_actions(ui: &DesktopWindow) {
    ui.set_kit_download_ftp_can_fetch(false);
    ui.set_kit_download_ftp_can_fetch_missing(false);
    ui.set_kit_download_ftp_can_import(false);
    ui.set_kit_download_ftp_log("".into());
}

fn clear_profile_fields(ui: &DesktopWindow) {
    ui.set_kit_download_ftp_host("".into());
    ui.set_kit_download_ftp_port("21".into());
    ui.set_kit_download_ftp_user("".into());
    ui.set_kit_download_ftp_password("".into());
    ui.set_kit_download_ftp_stored(false);
}

fn cancelled_ftp(english: bool) -> &'static str {
    tr(english, "FTP check cancelled.", "Проверка FTP отменена.")
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Offer { Empty, Different, Matches, MissingGrid }

impl Offer {
    fn can_fetch(self) -> bool { matches!(self, Self::Matches | Self::MissingGrid) }
}

fn offer_kind(counts: (usize, usize), grid: GridMatch) -> Offer {
    match (counts, grid) {
        (_, GridMatch::Different) => Offer::Different,
        ((0, 0), _) => Offer::Empty,
        (_, GridMatch::Matches) => Offer::Matches,
        (_, GridMatch::Missing) => Offer::MissingGrid,
    }
}

fn ftp_offer_text(english: bool, result: &Result<Option<KitManifest>, String>, local: Option<&grid::Grid>) -> String {
    let manifest = match result {
        Err(error) => return format!("{}: {error}", tr(english, "FTP check failed", "Ошибка проверки FTP")),
        Ok(None) => return tr(english, "The corresponding FTP folder was not found. It was not created.", "Соответствующая папка FTP не найдена. Папка не создавалась.").into(),
        Ok(Some(manifest)) => manifest,
    };
    let counts = manifest.counts();
    let reason = match offer_kind(counts, manifest.compare_grid(local)) {
        Offer::Different => tr(english, "The remote reference grid is different or cannot be verified. Retrieval is blocked.", "Сетка привязки на FTP отличается или не проверена. Скачивание заблокировано."),
        Offer::Empty => tr(english, "No PLT or WPT files are available.", "Файлов PLT или WPT нет."),
        Offer::Matches => tr(english, "The reference grids match. Retrieve the tracks and waypoints?", "Сетки привязки совпадают. Скачать треки и точки?"),
        Offer::MissingGrid => tr(english, "WARNING: No reference grid on FTP. Only retrieve files if you have verified that the remote folder belongs to this kit.", "ВНИМАНИЕ: На FTP нет сетки привязки. Скачивайте файлы только после проверки, что удалённая папка соответствует этому комплекту."),
    };
    let local_note = if local.is_none() {
        tr(english, "\nNo usable local reference grid was found in 3-Points.zip.", "\nВ 3-Points.zip не найдена пригодная локальная сетка привязки.")
    } else { "" };
    format!("{}: {}\n{}: {}\n\n{reason}{local_note}", tr(english, "Track files (PLT)", "Файлы треков (PLT)"), counts.0,
        tr(english, "Waypoint files (WPT)", "Файлы точек (WPT)"), counts.1)
}

/// The downloader only promises published archives, not decoded maps. Recheck
/// those root files, and prepare the local work directory for a mapless kit.
/// Never replace a file or follow a 10-Tracks symlink. This is called ONLY for
/// an explicitly accepted result of this operation, never an arbitrary path.
pub(crate) fn prepare_open(path: &Path) -> io::Result<()> {
    if check_existing_kit(path)? { std::fs::create_dir(path.join("10-Tracks"))?; }
    Ok(())
}

// Read-only validation shared by the simulator and the explicit installer.
// Return whether the work directory still has to be created on acceptance.
fn check_existing_kit(path: &Path) -> io::Result<bool> {
    let missing_tracks = check_ftp_destination(path)?;
    for name in service::REQUIRED_FILES {
        let meta = std::fs::symlink_metadata(path.join(name))
            .map_err(|error| io::Error::new(error.kind(), format!("{name}: {error}")))?;
        if !meta.is_file() || meta.file_type().is_symlink() { return Err(io::Error::other(format!("{name}: required file is unsafe"))); }
    }
    Ok(missing_tracks)
}

// An already open local kit need not contain the HTTPS archives (a mapless
// kit is supported as well). Keep the same safe destination checks.
fn check_ftp_destination(path: &Path) -> io::Result<bool> {
    let root = std::fs::symlink_metadata(path)?;
    if !root.is_dir() || root.file_type().is_symlink() { return Err(io::Error::other("not a regular kit directory")); }
    let tracks = path.join("10-Tracks");
    match std::fs::symlink_metadata(&tracks) {
        Ok(meta) if meta.is_dir() && !meta.file_type().is_symlink() => Ok(false),
        Ok(_) => Err(io::Error::other("10-Tracks is not a regular directory")),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(true),
        Err(error) => Err(error),
    }
}

// Match the Android flat 10-Tracks listing: only files, not nested
// directories (including 2OK). The shared manifest performs case-folding.
fn local_geodata_names(kit: &Path) -> io::Result<Vec<String>> {
    if check_ftp_destination(kit)? { return Ok(Vec::new()); }
    let mut names = Vec::new();
    for entry in std::fs::read_dir(kit.join("10-Tracks"))? {
        let entry = entry?;
        if !entry.file_type()?.is_file() { continue; }
        let name = entry.file_name();
        if let Some(name) = name.to_str() {
            if Path::new(name).extension().and_then(|e| e.to_str())
                .is_some_and(|e| e.eq_ignore_ascii_case("plt") || e.eq_ignore_ascii_case("wpt")) {
                names.push(name.to_owned());
            }
        }
    }
    Ok(names)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn kit_check_requires_input_stage() {
        let mut display = DownloadDisplay::default();
        assert!(!display.can_check());
        display.stage = Stage::Input;
        assert!(display.can_check());
        display.stage = Stage::ProfileEditing(None);
        assert!(!display.can_check());
    }

    #[test]
    fn worker_returns_checked_error_without_network_and_joins() {
        // Rejected by the same-origin check before a network request.
        let mut job = Job::start(Request::Check("https://example.invalid/maps/test/".into())).unwrap();
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        loop {
            if let Some(result) = job.poll() {
                assert!(matches!(result, Completion::Checked(Err(Error::NotFound))));
                assert!(job.thread.is_none());
                break;
            }
            assert!(std::time::Instant::now() < deadline, "worker did not return");
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
    }

    #[test]
    fn incomplete_or_cancelled_outcome_requires_published_core_to_open() {
        let path = PathBuf::from("kit");
        let partial = || Error::Partial { path: path.clone(), cause: Box::new(Error::Cancelled) };
        let no = Outcome::from_result(true, Err(partial()), ProgressSnapshot::default());
        assert_eq!(no.path.as_deref(), Some(path.as_path()));
        assert!(!no.core_ready);
        let ready = ProgressSnapshot { core_ready: true, ..Default::default() };
        let yes = Outcome::from_result(false, Err(partial()), ready);
        assert!(yes.core_ready);
        assert!(!yes.ftp_allowed);
        assert!(!no.ftp_allowed);
        assert!(Outcome::from_result(true, Ok(path.clone()), ready).ftp_allowed);
        assert!(!Outcome::from_result(true, Ok(path.clone()), ProgressSnapshot { cancelled: true, ..ready }).ftp_allowed);
        assert!(yes.message.contains("отменена"));
        assert!(!Outcome::from_result(true, Err(Error::AlreadyExists), ready).core_ready);
    }

    #[test]
    fn ftp_offer_classification_fails_closed_and_distinguishes_empty() {
        assert_eq!(offer_kind((2, 1), GridMatch::Matches), Offer::Matches);
        assert_eq!(offer_kind((2, 1), GridMatch::Missing), Offer::MissingGrid);
        assert_eq!(offer_kind((2, 1), GridMatch::Different), Offer::Different);
        assert_eq!(offer_kind((0, 0), GridMatch::Different), Offer::Different);
        assert_eq!(offer_kind((0, 0), GridMatch::Matches), Offer::Empty);
        assert_eq!(offer_kind((0, 0), GridMatch::Missing), Offer::Empty);
        assert!(Offer::Matches.can_fetch() && Offer::MissingGrid.can_fetch());
        assert!(!Offer::Different.can_fetch() && !Offer::Empty.can_fetch());
        assert!(ftp_offer_text(true, &Ok(None), None).contains("not found"));
        assert!(ftp_offer_text(false, &Err("FTP 530".into()), None).contains("FTP 530"));
    }

    #[derive(Clone, Copy, PartialEq, Eq, Debug)]
    enum Scenario { Success, MissingOnly, MissingGrid, ChangedBefore, ChangedAfter, Cancel }

    fn wait_completion(job: &mut Job) -> Completion {
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(8);
        loop {
            if let Some(result) = job.poll() {
                assert!(job.thread.is_none());
                return result;
            }
            assert!(std::time::Instant::now() < deadline, "FTP worker did not finish");
            thread::sleep(std::time::Duration::from_millis(5));
        }
    }

    // Exercise the same worker requests as the GUI, with two distinct
    // connections. The first is strictly a preflight: even an accepted
    // manifest cannot write a file until the separate FetchFtp request.
    fn exercise_ftp(scenario: Scenario) {
        use std::{io::{BufRead, BufReader, Read, Write}, net::TcpListener, time::Duration};
        use foxy_services::{geodata_import, wpt_import::Resolution};
        const GRID: &str = r#"<gpx><wpt lat="55" lon="83"><name>A1</name></wpt></gpx>"#;
        const PLT: &[u8] = b"OziExplorer Track Point File Version 2.1\nWGS 84\nAltitude is in Feet\nReserved 3\n0,2,255,Test\n2\n55,83,1,-777,0\n55.01,83.01,0,-777,0\n";
        const WPT: &[u8] = b"OziExplorer Waypoint File Version 1.1\nWGS 84\nReserved 2\ngarmin\n1,Test,55.02,83.02,0\n";
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let profile = Profile { host: "127.0.0.1".into(), port: listener.local_addr().unwrap().port(),
            username: "fixture-user".into(), password: "fixture-password".into() };
        let (ready_tx, ready_rx) = mpsc::channel();
        let server = thread::spawn(move || {
            let mut requests = [Vec::new(), Vec::new()];
            for (connection, requests) in requests.iter_mut().enumerate() {
                let (mut stream, _) = listener.accept().unwrap();
                stream.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
                stream.set_write_timeout(Some(Duration::from_secs(5))).unwrap();
                let mut reader = BufReader::new(stream.try_clone().unwrap());
                stream.write_all(b"220 Ready\r\n").unwrap();
                let mut passive: Option<TcpListener> = None;
                let mut listings = 0;
                loop {
                    let mut line = String::new();
                    match reader.read_line(&mut line) {
                        Ok(0) if connection == 1 => break, // rejection or cancellation
                        Ok(n) => assert!(n > 0),
                        Err(error) if connection == 1 && error.kind() == io::ErrorKind::ConnectionReset => break,
                        Err(error) => panic!("FTP fixture read: {error}"),
                    }
                    let cmd = line.trim_end();
                    match cmd {
                        "USER fixture-user" => stream.write_all(b"331 fixture-user accepted\r\n").unwrap(),
                        "PASS fixture-password" => stream.write_all(b"230 fixture-password accepted\r\n").unwrap(),
                        "TYPE I" => stream.write_all(b"200 Binary\r\n").unwrap(),
                        "CWD kit" => stream.write_all(b"250 OK\r\n").unwrap(),
                        "EPSV" => {
                            let data = TcpListener::bind("127.0.0.1:0").unwrap();
                            write!(stream, "229 (|||{}|)\r\n", data.local_addr().unwrap().port()).unwrap();
                            passive = Some(data);
                        }
                        "MLSD" | "RETR grid.gpx" | "RETR points.wpt" | "RETR track.plt" => {
                            requests.push(cmd.to_owned());
                            let mut listing = b"type=file; track.plt\r\ntype=file; points.wpt\r\n".to_vec();
                            if scenario != Scenario::MissingGrid { listing.extend_from_slice(b"type=file; grid.gpx\r\n"); }
                            if cmd == "MLSD" {
                                listings += 1;
                                if connection == 1 && (scenario == Scenario::ChangedBefore || (scenario == Scenario::ChangedAfter && listings == 2)) {
                                    listing.extend_from_slice(b"type=file; unexpected.plt\r\n");
                                }
                            }
                            let bytes: &[u8] = match cmd {
                                "MLSD" => &listing,
                                "RETR grid.gpx" => GRID.as_bytes(),
                                "RETR points.wpt" => { assert_eq!(connection, 1); WPT }
                                "RETR track.plt" => { assert_eq!(connection, 1); PLT }
                                _ => unreachable!(),
                            };
                            stream.write_all(b"150 Opening\r\n").unwrap();
                            let (mut data, _) = passive.take().unwrap().accept().unwrap();
                            data.set_write_timeout(Some(Duration::from_secs(5))).unwrap();
                            if scenario == Scenario::Cancel && cmd == "RETR track.plt" {
                                // points.wpt has already been staged. Stall the
                                // second transfer and await closure of its socket.
                                data.write_all(&bytes[..8]).unwrap();
                                data.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
                                ready_tx.send(()).unwrap();
                                let mut byte = [0u8; 1];
                                assert!(match data.read(&mut byte) {
                                    Ok(0) => true,
                                    Err(error) if error.kind() == io::ErrorKind::ConnectionReset => true,
                                    _ => false,
                                });
                                break;
                            }
                            data.write_all(bytes).unwrap();
                            drop(data);
                            stream.write_all(b"226 Complete\r\n").unwrap();
                        }
                        "QUIT" => { stream.write_all(b"221 Bye\r\n").unwrap(); break; }
                        _ => panic!("unexpected FTP read-only command"),
                    }
                }
            }
            requests
        });
        let dir = tempfile::tempdir().unwrap();
        let kit = dir.path().join("kit");
        std::fs::create_dir(&kit).unwrap();
        let tracks = kit.join("10-Tracks");
        let missing_only = scenario == Scenario::MissingOnly;
        if missing_only {
            // Local mapless kit: no required HTTPS archives.
            std::fs::create_dir(&tracks).unwrap();
        } else {
            for name in service::REQUIRED_FILES { std::fs::write(kit.join(name), b"published").unwrap(); }
            prepare_open(&kit).unwrap();
        }
        let existing_track = tracks.join(if missing_only { "TRACK.PLT" } else { "track.plt" });
        std::fs::write(&existing_track, b"existing track").unwrap();
        let mut job = Job::start(Request::ScanFtp(profile.clone(), "kit".into(), true)).unwrap();
        let Completion::FtpScanned(Ok(Some(manifest))) = wait_completion(&mut job) else { panic!("unexpected FTP scan result"); };
        assert_eq!(std::fs::read_dir(&tracks).unwrap().count(), 1);
        assert_eq!(manifest.counts(), (1, 1));
        let local = grid::Grid::from_gpx(GRID).unwrap();
        let mut shifted = local.clone();
        shifted.nodes[0].lat += 0.00001;
        if scenario == Scenario::MissingGrid {
            assert!(ftp_offer_text(true, &Ok(Some(manifest.clone())), Some(&local)).contains("WARNING"));
        } else {
            assert!(ftp_offer_text(true, &Ok(Some(manifest.clone())), Some(&local)).contains("grids match"));
            assert!(ftp_offer_text(true, &Ok(Some(manifest.clone())), None).contains("Retrieval is blocked"));
            assert!(ftp_offer_text(true, &Ok(Some(manifest.clone())), Some(&shifted)).contains("Retrieval is blocked"));
        }
        let offer = FtpOffer { kit: kit.clone(), profile, manifest, require_core: !missing_only };
        assert!(!offer.allowed(None, Some(&local)));
        assert!(!offer.allowed(Some(dir.path()), Some(&local)));
        assert!(offer.allowed(Some(kit.as_path()), Some(&local)));
        if scenario != Scenario::MissingGrid { assert!(!offer.allowed(Some(kit.as_path()), Some(&shifted))); }
        assert_eq!(offer.manifest.missing_counts(&local_geodata_names(&kit).unwrap()), (0, 1));
        let ftp_job = ftp::Job::new(if missing_only { 1 } else { 2 }, desktop_ftp::translator(true));
        let mut job = Job::start(Request::FetchFtp(offer, ftp_job.clone(), missing_only)).unwrap();
        if scenario == Scenario::Cancel {
            ready_rx.recv_timeout(Duration::from_secs(8)).unwrap();
            ftp_job.cancel();
            job.progress.cancel();
        }
        let result = wait_completion(&mut job);
        let snapshot = ftp_job.snapshot();
        assert!(snapshot.log.iter().any(|line| line.contains("> USER ***")));
        assert!(snapshot.log.iter().any(|line| line.contains("> PASS ***")));
        assert!(snapshot.log.iter().all(|line| !line.contains("fixture-user") && !line.contains("fixture-password")));
        let requests = server.join().unwrap();
        assert!(requests[0].iter().all(|cmd| cmd == "MLSD" || cmd == "RETR grid.gpx"));
        assert_eq!(std::fs::read(&existing_track).unwrap().as_slice(), b"existing track");
        assert!(!tracks.join("grid.gpx").exists());
        match scenario {
            Scenario::MissingOnly => {
                let Completion::FtpFetched(Ok(paths)) = result else { panic!("unexpected FTP fetch result"); };
                assert_eq!((snapshot.completed, snapshot.total), (1, 1));
                assert_eq!(paths, vec![tracks.join("points.wpt")]);
                assert_eq!(std::fs::read(tracks.join("points.wpt")).unwrap().as_slice(), WPT);
                assert_eq!(std::fs::read_dir(&tracks).unwrap().count(), 2);
                assert!(!requests[1].iter().any(|cmd| cmd == "RETR track.plt"));
                assert_eq!(requests[1].iter().filter(|cmd| cmd.as_str() == "MLSD").count(), 2);
            }
            Scenario::Success | Scenario::MissingGrid => {
                let Completion::FtpFetched(Ok(paths)) = result else { panic!("unexpected FTP fetch result"); };
                assert_eq!((snapshot.completed, snapshot.total), (2, 2));
                assert!(!snapshot.cancelled);
                assert!(paths.contains(&tracks.join("points.wpt")));
                assert!(paths.contains(&tracks.join("track (1).plt")));
                assert_eq!(paths.len(), 2);
                assert_eq!(std::fs::read(tracks.join("points.wpt")).unwrap().as_slice(), WPT);
                assert_eq!(std::fs::read(tracks.join("track (1).plt")).unwrap().as_slice(), PLT);
                assert_eq!(std::fs::read_dir(&tracks).unwrap().count(), 3);
                let handoff = FtpImport { kit: kit.clone(), paths };
                assert!(handoff.matches_kit(Some(kit.as_path())));
                assert!(!handoff.matches_kit(Some(dir.path())));
                let parse_job = geodata_import::Job::new(2);
                assert!(parse_job.start());
                let parsed = geodata_import::parse(handoff.paths.clone(), Some(&local), &parse_job).unwrap();
                assert_eq!(parsed.failed, 0);
                let mut state = crate::PreviewState { next_id: 40, ..Default::default() };
                assert_eq!(state.apply_batch(parsed.batch, Resolution::LoadAll).unwrap().added, 2);
                assert_eq!((state.tracks.len(), state.waypoints.len()), (1, 1));
                let parse_job = geodata_import::Job::new(2);
                assert!(parse_job.start());
                let parsed = geodata_import::parse(handoff.paths, Some(&local), &parse_job).unwrap();
                assert_eq!(parsed.batch.find_conflicts(&state.waypoints).total, 1);
                let stats = state.apply_batch(parsed.batch, Resolution::Skip).unwrap();
                assert_eq!((stats.added, stats.skipped), (1, 1));
                assert_eq!(state.waypoints.len(), 1);
                assert_eq!(requests[1].iter().filter(|cmd| cmd.as_str() == "MLSD").count(), 2);
            }
            Scenario::ChangedBefore | Scenario::ChangedAfter | Scenario::Cancel => {
                let Completion::FtpFetched(Err(error)) = result else { panic!("FTP failure expected"); };
                assert_eq!(std::fs::read_dir(&tracks).unwrap().count(), 1, "no new files or staging may remain");
                if scenario == Scenario::Cancel {
                    assert!(snapshot.cancelled);
                    assert_eq!(snapshot.completed, 1);
                } else {
                    assert!(!snapshot.cancelled);
                    assert!(error.contains("changed after the check"));
                    assert_eq!(snapshot.completed, if scenario == Scenario::ChangedBefore { 0 } else { 2 });
                }
            }
        }
    }

    #[test]
    fn ftp_worker_fetch_and_import_confirmed_batch() { exercise_ftp(Scenario::Success); }

    #[test]
    fn ftp_worker_downloads_only_missing_names_for_open_local_kit() { exercise_ftp(Scenario::MissingOnly); }

    #[test]
    fn ftp_local_names_use_only_direct_geodata_files() {
        let tmp = tempfile::tempdir().unwrap();
        let kit = tmp.path();
        assert!(local_geodata_names(kit).unwrap().is_empty());
        let tracks = kit.join("10-Tracks");
        assert!(!tracks.exists());
        std::fs::create_dir_all(tracks.join("2OK")).unwrap();
        std::fs::write(tracks.join("2OK").join("nested.plt"), b"nested").unwrap();
        std::fs::write(tracks.join("TRACK.PLT"), b"track").unwrap();
        std::fs::write(tracks.join("points.wpt"), b"points").unwrap();
        std::fs::write(tracks.join("notes.txt"), b"notes").unwrap();
        std::fs::create_dir(tracks.join("folder.wpt")).unwrap();
        let mut names = local_geodata_names(kit).unwrap();
        names.sort();
        assert_eq!(names, vec!["TRACK.PLT".to_owned(), "points.wpt".to_owned()]);
    }

    #[test]
    fn ftp_worker_missing_grid_can_be_confirmed() { exercise_ftp(Scenario::MissingGrid); }

    #[test]
    fn ftp_worker_rejects_changed_manifest_before_and_after_transfer() {
        exercise_ftp(Scenario::ChangedBefore);
        exercise_ftp(Scenario::ChangedAfter);
    }

    #[test]
    fn ftp_worker_cancel_rolls_back_staged_batch() { exercise_ftp(Scenario::Cancel); }

    #[test]
    fn simulated_outcome_is_local_read_only_until_explicit_open() {
        let tmp = tempfile::tempdir().unwrap();
        let kit = tmp.path();
        assert!(Outcome::simulated(true, kit).is_err());
        assert!(!kit.join("10-Tracks").exists());
        for name in service::REQUIRED_FILES { std::fs::write(kit.join(name), b"published").unwrap(); }
        let outcome = Outcome::simulated(true, kit).unwrap();
        assert_eq!(outcome.path.as_deref(), Some(kit));
        assert!(outcome.core_ready && outcome.ftp_allowed && outcome.message.contains("no HTTPS requests"));
        assert!(!kit.join("10-Tracks").exists());
        prepare_open(kit).unwrap();
        std::fs::write(kit.join("10-Tracks/keep.plt"), b"keep").unwrap();
        assert!(Outcome::simulated(true, kit).is_ok());
        assert_eq!(std::fs::read(kit.join("10-Tracks/keep.plt")).unwrap(), b"keep");
    }

    #[test]
    fn prepare_open_checks_required_files_and_preserves_existing_tracks() {
        let tmp = tempfile::tempdir().unwrap();
        let kit = tmp.path();
        assert!(prepare_open(kit).is_err());
        assert!(!kit.join("10-Tracks").exists());
        for file in service::REQUIRED_FILES { std::fs::write(kit.join(file), b"published").unwrap(); }
        prepare_open(kit).unwrap();
        let track = kit.join("10-Tracks/track.plt");
        std::fs::write(&track, b"existing track").unwrap();
        prepare_open(kit).unwrap();
        assert_eq!(std::fs::read(track).unwrap(), b"existing track");
        std::fs::remove_dir_all(kit.join("10-Tracks")).unwrap();
        std::fs::write(kit.join("10-Tracks"), b"collision").unwrap();
        assert!(prepare_open(kit).is_err());
        assert_eq!(std::fs::read(kit.join("10-Tracks")).unwrap(), b"collision");
    }
}
