//! Slint adapter for the shared HTTPS kit downloader. The GUI owns one job;
//! no worker ever mutates the session, Slint, or the active kit directly.
use crate::DesktopWindow;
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
}

enum Completion {
    Checked(Result<Plan, Error>),
    Downloaded(Result<PathBuf, Error>),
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
    message: String,
}

impl Outcome {
    fn from_result(english: bool, result: Result<PathBuf, Error>, progress: ProgressSnapshot) -> Self {
        match result {
            Ok(path) => Self { message: format!("{}\n{}", tr(english, "Selected kit contents downloaded.", "Выбранный состав комплекта загружен."), path.display()), path: Some(path), core_ready: progress.core_ready },
            Err(error) => {
                let path = match &error { Error::Partial { path, .. } => Some(path.clone()), _ => None };
                Self { message: error_text(english, &error), core_ready: path.is_some() && progress.core_ready, path }
            }
        }
    }
}

#[derive(Default)]
enum Stage {
    #[default]
    Closed,
    Input,
    Checking(Job, Scope),
    Ready(Plan, Scope),
    Downloading(Job),
    Finished(Outcome),
}

#[derive(Default)]
pub(crate) struct DownloadDisplay {
    stage: Stage,
}

impl DownloadDisplay {
    pub(crate) fn shutdown(&mut self) { self.stage = Stage::Closed; }

    pub(crate) fn open(&mut self, ui: &DesktopWindow) {
        if !matches!(self.stage, Stage::Closed) { return; }
        ui.set_kit_download_input("".into());
        self.input(ui, String::new());
    }

    fn input(&mut self, ui: &DesktopWindow, message: String) {
        self.stage = Stage::Input;
        ui.set_kit_download_can_open(false);
        ui.set_kit_download_message(message.into());
        ui.set_kit_download_stage(1);
    }

    pub(crate) fn check(&mut self, ui: &DesktopWindow) {
        if !matches!(self.stage, Stage::Input) { return; }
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
            _ => self.close(ui),
        }
    }

    pub(crate) fn close(&mut self, ui: &DesktopWindow) {
        if matches!(self.stage, Stage::Checking(..) | Stage::Downloading(_)) { return; }
        self.stage = Stage::Closed;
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
            Completion::WorkerFailed(detail) => {
                // No trusted terminal path: never offer automatic installation.
                let message = error_text(english, &Error::Failed(detail));
                if checking { self.input(ui, message); }
                else { self.finish(ui, Outcome { path: None, core_ready: false, message }); }
            }
        }
    }

    fn finish(&mut self, ui: &DesktopWindow, outcome: Outcome) {
        let english = ui.get_english();
        let can_open = outcome.core_ready && outcome.path.is_some();
        let detail = if can_open {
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
}

/// The downloader only promises published archives, not decoded maps. Recheck
/// those root files, and prepare the local work directory for a mapless kit.
/// Never replace a file or follow a 10-Tracks symlink. This is called ONLY for
/// an explicitly accepted result of this operation, never an arbitrary path.
pub(crate) fn prepare_open(path: &Path) -> io::Result<()> {
    let root = std::fs::symlink_metadata(path)?;
    if !root.is_dir() || root.file_type().is_symlink() { return Err(io::Error::other("not a regular kit directory")); }
    for name in service::REQUIRED_FILES {
        let meta = std::fs::symlink_metadata(path.join(name))?;
        if !meta.is_file() || meta.file_type().is_symlink() { return Err(io::Error::other("required file missing or unsafe")); }
    }
    let tracks = path.join("10-Tracks");
    match std::fs::symlink_metadata(&tracks) {
        Ok(meta) if meta.is_dir() && !meta.file_type().is_symlink() => Ok(()),
        Ok(_) => Err(io::Error::other("10-Tracks is not a regular directory")),
        Err(error) if error.kind() == io::ErrorKind::NotFound => std::fs::create_dir(&tracks),
        Err(error) => Err(error),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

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
        assert!(yes.message.contains("отменена"));
        assert!(!Outcome::from_result(true, Err(Error::AlreadyExists), ready).core_ready);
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
