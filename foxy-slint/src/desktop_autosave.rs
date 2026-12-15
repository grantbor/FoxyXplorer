//! Profile-local recovery checkpoints. Portable session files are never
//! written by this worker. The core owns serialization and change detection.
use crate::{DesktopWindow, desktop_maps::MapPreferences};
use foxy_core::session::{Autosave, Session, SessionPaths};
use std::{fs::{File, OpenOptions, TryLockError}, io, path::{Path, PathBuf},
    thread::{self, JoinHandle}, time::{Duration, Instant}};

pub(crate) const INTERVAL: Duration = Duration::from_secs(300);
pub(crate) const TEST_INTERVAL: Duration = Duration::from_secs(5);
type Outcome = Option<(Duration, Result<(), String>)>;

// Keep the handle alive until all writers have finished. The persistent lock
// file is never deleted: a crash releases the OS lock, not the file name.
fn lock_profile(profile: &Path) -> io::Result<File> {
    std::fs::create_dir_all(profile)?;
    let file = OpenOptions::new().read(true).write(true).create(true).truncate(false)
        .open(profile.join("session.lock"))?;
    match file.try_lock() {
        Ok(()) => Ok(file),
        Err(TryLockError::WouldBlock) => Err(io::Error::other("another FoxyXplorer Slint instance is using this profile")),
        Err(TryLockError::Error(error)) => Err(error),
    }
}

pub(crate) fn is_internal_session(profile: &Path, path: &Path) -> bool {
    let Some(name) = path.file_name().and_then(|name| name.to_str()) else { return false; };
    if !name.eq_ignore_ascii_case("session.foxy") && !name.eq_ignore_ascii_case("session.json") { return false; }
    let parent = path.parent().filter(|p| !p.as_os_str().is_empty()).unwrap_or_else(|| Path::new("."));
    parent.canonicalize().ok().zip(profile.canonicalize().ok()).is_some_and(|(a,b)| a == b)
}

/// Explicit CLI startup may replace the previous workspace without going
/// through the normal discard dialog. Preserve the previous bytes first.
pub(crate) fn preserve_before_cli_open(profile: &Path) -> io::Result<std::path::PathBuf> {
    let binary = profile.join("session.foxy");
    let source = if binary.is_file() { binary } else { profile.join("session.json") };
    let suffix = if source.extension().is_some_and(|ext| ext == "json") { ".json" } else { ".foxy" };
    let mut backup = tempfile::Builder::new().prefix("session-before-open-").suffix(suffix).tempfile_in(profile)?;
    io::copy(&mut File::open(source)?, backup.as_file_mut())?;
    backup.as_file().sync_all()?;
    let (_, path) = backup.keep().map_err(|error| error.error)?;
    #[cfg(unix)]
    File::open(profile)?.sync_all()?;
    Ok(path)
}

pub(crate) struct DesktopAutosave {
    core: Autosave,
    profile: PathBuf,
    worker: Option<JoinHandle<Outcome>>,
    due: Instant,
    interval: Duration,
    diagnostic: bool,
    _profile_lock: File,
}

impl DesktopAutosave {
    pub(crate) fn open(profile: &Path, diagnostic: bool) -> io::Result<(Self, Option<Session>, Option<String>)> {
        let lock = lock_profile(profile)?;
        let paths = SessionPaths::new(profile);
        let (saved, issue) = paths.load_session();
        let mut notice = None;
        let core = if let Some(issue) = issue {
            let detail = format!("{}: {}", issue.path.display(), issue.error);
            match issue.backup {
                Ok(path) => {
                    notice = Some(format!("{detail}\nRecovery copy / Резервная копия: {}", path.display()));
                    Autosave::new(paths)
                }
                Err(error) => {
                    let reason = format!("{detail}\nAutosave blocked / Автосохранение заблокировано: {error}");
                    notice = Some(reason.clone());
                    Autosave::blocked(paths, reason)
                }
            }
        } else { Autosave::new(paths) };
        let interval = if diagnostic { TEST_INTERVAL } else { INTERVAL };
        Ok((Self { core, profile: profile.to_path_buf(), worker: None, due: Instant::now()+interval, interval,
            diagnostic, _profile_lock: lock }, saved, notice))
    }

    pub(crate) fn request_soon(&mut self) { self.due = Instant::now(); }

    pub(crate) fn ready(&self) -> bool {
        !self.core.is_blocked() && self.worker.is_none() && Instant::now() >= self.due
    }

    fn report(ui: &DesktopWindow, result: Result<(), String>) {
        match result {
            Ok(()) => {
                ui.set_autosave_error("".into());
                ui.set_autosave_status((if ui.get_english() { "Last local autosave saved" } else { "Последняя локальная копия сохранена" }).into());
            }
            Err(error) => {
                eprintln!("[desktop-autosave] failed: {error}");
                ui.set_autosave_status("".into());
                ui.set_autosave_error(error.into());
            }
        }
    }

    fn join_worker(&mut self, ui: &DesktopWindow) {
        let Some(worker) = self.worker.take() else { return; };
        match worker.join() {
            Ok(Some((elapsed, result))) => {
                if result.is_ok() { println!("[desktop-autosave] saved in {:.1} ms", elapsed.as_secs_f64()*1000.0); }
                Self::report(ui, result);
            }
            Ok(None) => {
                if self.diagnostic { println!("[desktop-autosave] unchanged"); }
            }
            Err(_) => Self::report(ui, Err("autosave worker panicked".into())),
        }
    }

    pub(crate) fn poll(&mut self, ui: &DesktopWindow) {
        if self.worker.as_ref().is_some_and(|worker| worker.is_finished()) { self.join_worker(ui); }
    }

    pub(crate) fn start(&mut self, ui: &DesktopWindow, snapshot: io::Result<Session>, maps: MapPreferences) {
        if !self.ready() { return; }
        self.due = Instant::now()+self.interval;
        let snapshot = match snapshot {
            Ok(snapshot) => snapshot,
            Err(error) => { Self::report(ui, Err(error.to_string())); return; }
        };
        let core = self.core.clone();
        let generation = core.begin();
        let profile = self.profile.clone();
        match thread::Builder::new().name("foxy-desktop-autosave".into())
            .spawn(move || save_checkpoint(&core, generation, snapshot, &profile, &maps, false)) {
            Ok(worker) => self.worker = Some(worker),
            Err(error) => Self::report(ui, Err(error.to_string())),
        }
    }

    /// Same final synchronous checkpoint as Iced. Wait for any older writer
    /// first, so that no stale generation can overwrite the closing snapshot.
    pub(crate) fn flush(&mut self, ui: &DesktopWindow, snapshot: io::Result<Session>, maps: MapPreferences) -> Result<(), String> {
        self.join_worker(ui);
        self.due = Instant::now()+self.interval;
        let result = snapshot.map_err(|e| e.to_string()).and_then(|snapshot| {
            save_checkpoint(&self.core, self.core.begin(), snapshot, &self.profile, &maps, true)
                .map(|(_, result)| result).unwrap_or_else(|| Err("autosave superseded".into()))
        });
        if result.is_ok() { println!("[desktop-autosave] saved on close"); }
        Self::report(ui, result.clone());
        result
    }
}

// Both files are independently atomic. The v3 session remains authoritative
// for the kit slot; the profile-local preferences contain only global maps.
// A provider-only change must be saved even if the core session is unchanged.
fn save_checkpoint(core: &Autosave, generation: u64, session: Session, profile: &Path,
    maps: &MapPreferences, force: bool) -> Outcome {
    let started = Instant::now();
    let outcome = core.run(generation, session, force);
    if !core.is_current(generation) || outcome.as_ref().is_some_and(|(_, result)| result.is_err()) {
        return outcome;
    }
    match maps.save(profile) {
        Ok(false) => outcome,
        Ok(true) => Some((started.elapsed(), Ok(()))),
        Err(error) => Some((started.elapsed(), Err(format!("desktop-maps.json: {error}")))),
    }
}

impl Drop for DesktopAutosave {
    fn drop(&mut self) {
        // If the event loop returns unexpectedly, retain the lock until the
        // current write has completed; there is no new snapshot on this path.
        if let Some(worker) = self.worker.take() { let _ = worker.join(); }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn provider_only_change_is_checkpointed_without_rewriting_session() {
        use crate::{PreviewState, default_camera, desktop_session::{self, ViewFlags}};
        let dir = tempfile::tempdir().unwrap();
        let core = Autosave::new(SessionPaths::new(dir.path()));
        let state = PreviewState::default();
        let flags = ViewFlags { grid: true, utm: false, labels: true, wiki: true, area_labels: true, dem: false, dark: false };
        let session = desktop_session::local_snapshot(&state, default_camera(), flags, None, None).unwrap();
        let first = MapPreferences::default();
        save_checkpoint(&core, core.begin(), session.clone(), dir.path(), &first, false).unwrap().1.unwrap();
        let session_path = dir.path().join("session.foxy");
        let before = std::fs::read(&session_path).unwrap();
        let second = MapPreferences { xyz_index: 3, ..Default::default() };
        assert!(core.run(core.begin(), session.clone(), false).is_none());
        save_checkpoint(&core, core.begin(), session.clone(), dir.path(), &second, false).unwrap().1.unwrap();
        assert_eq!(MapPreferences::load(dir.path()), second);
        assert_eq!(std::fs::read(session_path).unwrap(), before);
        assert!(save_checkpoint(&core, core.begin(), session, dir.path(), &second, false).is_none());
    }

    #[test]
    fn profile_lock_can_be_reacquired_after_close() {
        let dir = tempfile::tempdir().unwrap();
        let first = lock_profile(dir.path()).unwrap();
        assert!(lock_profile(dir.path()).is_err());
        drop(first);
        assert!(lock_profile(dir.path()).is_ok());
    }

    #[test]
    fn internal_path_is_distinct_from_portable_files() {
        let dir = tempfile::tempdir().unwrap();
        let profile = dir.path().join("foxy-slint-dev");
        std::fs::create_dir(&profile).unwrap();
        assert!(is_internal_session(&profile, &profile.join("session.foxy")));
        assert!(is_internal_session(&profile, &profile.join("./session.json")));
        assert!(!is_internal_session(&profile, &dir.path().join("session.foxy")));
        assert!(!is_internal_session(&profile, &profile.join("other.foxy")));
    }

    #[test]
    fn explicit_open_backup_preserves_exact_bytes_and_prior_copy() {
        let dir = tempfile::tempdir().unwrap();
        let source = dir.path().join("session.foxy");
        std::fs::write(&source, b"first recovery").unwrap();
        let first = preserve_before_cli_open(dir.path()).unwrap();
        std::fs::write(&source, b"second recovery").unwrap();
        let second = preserve_before_cli_open(dir.path()).unwrap();
        assert_ne!(first, second);
        assert_eq!(std::fs::read(first).unwrap(), b"first recovery");
        assert_eq!(std::fs::read(second).unwrap(), b"second recovery");
        assert_eq!(std::fs::read(source).unwrap(), b"second recovery");
    }

    #[test]
    fn unbackable_startup_entry_blocks_autosave() {
        let dir = tempfile::tempdir().unwrap();
        let source = dir.path().join("session.foxy");
        std::fs::create_dir(&source).unwrap();
        let (saver, saved, notice) = DesktopAutosave::open(dir.path(), false).unwrap();
        assert!(saved.is_none() && notice.is_some() && saver.core.is_blocked());
        assert!(!saver.ready());
        assert!(source.is_dir());
    }

    #[test]
    fn corrupt_startup_file_gets_recovery_copy() {
        let dir = tempfile::tempdir().unwrap();
        let source = dir.path().join("session.foxy");
        std::fs::write(&source, b"damaged session").unwrap();
        let (saver, saved, notice) = DesktopAutosave::open(dir.path(), false).unwrap();
        assert!(saved.is_none() && notice.is_some() && !saver.core.is_blocked());
        assert_eq!(std::fs::read(source).unwrap(), b"damaged session");
        let copy = std::fs::read_dir(dir.path()).unwrap().filter_map(Result::ok)
            .find(|e| e.file_name().to_string_lossy().starts_with("session-recovery-")).unwrap();
        assert_eq!(std::fs::read(copy.path()).unwrap(), b"damaged session");
    }
}
