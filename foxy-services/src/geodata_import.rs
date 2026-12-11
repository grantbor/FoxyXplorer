//! Read a complete batch off the UI thread. Only the UI installs objects.
use std::{path::PathBuf, sync::{Arc, Mutex}};
use crate::wpt_import::{Batch, ImportedFile};
use crate::geodata::{self, Error};

#[derive(Debug, Clone, Default)]
pub struct Snapshot {
    pub total: usize,
    pub completed: usize,
    pub current: String,
    pub cancelled: bool,
    pub started: bool,
    progress_visible: bool,
}

#[derive(Debug, Clone)]
pub struct Job(Arc<Mutex<Snapshot>>);

impl Job {
    pub fn new(total: usize) -> Self {
        Self(Arc::new(Mutex::new(Snapshot { total, ..Snapshot::default() })))
    }
    pub fn snapshot(&self) -> Snapshot {
        self.0.lock().unwrap_or_else(|e| e.into_inner()).clone()
    }
    pub fn cancel(&self) {
        self.0.lock().unwrap_or_else(|e| e.into_inner()).cancelled = true;
    }
    pub fn same(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.0, &other.0)
    }
    /// Claim the pending job once, unless the user cancelled before launch.
    pub fn start(&self) -> bool {
        let mut p = self.0.lock().unwrap_or_else(|e| e.into_inner());
        if p.cancelled || p.started { return false; }
        p.started = true;
        true
    }
    /// Called by the UI after the grace period, never by the worker.
    /// A fast or already cancelled job must not flash a progress dialog.
    pub fn show_progress(&self) {
        let mut p = self.0.lock().unwrap_or_else(|e| e.into_inner());
        if p.started && !p.cancelled && p.completed < p.total {
            p.progress_visible = true;
        }
    }
    pub fn progress_visible(&self) -> bool {
        self.0.lock().unwrap_or_else(|e| e.into_inner()).progress_visible
    }
    fn begin_file(&self, path: &std::path::Path) -> bool {
        let mut p = self.0.lock().unwrap_or_else(|e| e.into_inner());
        if p.cancelled { return false; }
        p.current = path.file_name().unwrap_or_default().to_string_lossy().into_owned();
        true
    }
    fn finish_file(&self) {
        self.0.lock().unwrap_or_else(|e| e.into_inner()).completed += 1;
    }
}

/// Last processed file, before any UI-specific translation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Notice {
    Loaded { file: String, notes: Vec<String> },
    Failed(Error),
}

#[derive(Debug, Clone)]
pub struct Parsed {
    pub batch: Batch,
    pub notice: Option<Notice>,
    pub failed: usize,
    pub last_error: Option<Error>,
}

/// IDs are provisional. The session may receive FoxySync objects while we read.
/// Cancellation discards the entire batch, never a partial import.
pub fn parse(paths: Vec<PathBuf>, grid: Option<&grid::Grid>, job: &Job) -> Option<Parsed> {
    let mut result = Parsed {
        batch: Batch { files: Vec::new(), next_id: 0 },
        notice: None, failed: 0, last_error: None,
    };
    for path in paths {
        if !job.begin_file(&path) { return None; }
        let mut next = result.batch.next_id;
        match geodata::load_user_file(&path, &mut next) {
            Ok(mut content) => {
                content.strip_locations_grid_nodes(grid);
                result.notice = Some(Notice::Loaded {
                    file: path.file_name().unwrap_or_default().to_string_lossy().into_owned(),
                    notes: content.notes.clone(),
                });
                if !content.tracks.is_empty() || !content.waypoints.is_empty() {
                    result.batch.next_id = next;
                    result.batch.files.push(ImportedFile { path, content });
                }
            }
            Err(error) => {
                result.failed += 1;
                result.last_error = Some(error.clone());
                result.notice = Some(Notice::Failed(error));
            }
        }
        job.finish_file();
    }
    if job.snapshot().cancelled { None } else { Some(result) }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cancelled_batch_is_not_returned() {
        let job = Job::new(1);
        job.cancel();
        assert!(parse(vec![PathBuf::from("unused.gpx")], None, &job).is_none());
        assert_eq!(job.snapshot().completed, 0);
        assert!(job.same(&job.clone()));
        assert!(!job.same(&Job::new(1)));
    }

    #[test]
    fn job_starts_once_and_respects_early_cancellation() {
        let job = Job::new(2);
        assert!(!job.snapshot().started);
        assert!(job.start());
        assert!(job.snapshot().started);
        assert!(!job.clone().start());
        let cancelled = Job::new(2);
        cancelled.cancel();
        assert!(!cancelled.start());
        assert!(!cancelled.snapshot().started);
    }

    #[test]
    fn progress_is_hidden_until_grace_period_and_stays_visible_during_cancel() {
        let job = Job::new(2);
        job.show_progress(); // A pending job cannot display progress.
        assert!(!job.progress_visible());
        assert!(job.start());
        assert!(!job.progress_visible());
        job.finish_file();
        job.show_progress();
        assert!(job.progress_visible());
        job.cancel();
        assert!(job.progress_visible()); // Show the cancelling status until completion.
    }

    #[test]
    fn completed_or_cancelled_job_does_not_flash_progress() {
        let fast = Job::new(1);
        assert!(fast.start());
        fast.finish_file();
        fast.show_progress();
        assert!(!fast.progress_visible());
        let cancelled = Job::new(2);
        assert!(cancelled.start());
        cancelled.cancel();
        cancelled.show_progress();
        assert!(!cancelled.progress_visible());
    }

    #[test]
    fn mixed_batch_keeps_valid_files_and_counts_errors() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("valid.gpx");
        std::fs::write(&path, r#"<?xml version="1.0"?><gpx version="1.1" creator="test" xmlns="http://www.topografix.com/GPX/1/1"><wpt lat="50" lon="40"><name>Test</name></wpt></gpx>"#).unwrap();
        let job = Job::new(2);
        let parsed = parse(vec![dir.path().join("missing.gpx"), path], None, &job).unwrap();
        assert_eq!(parsed.failed, 1);
        assert_eq!(parsed.batch.files.len(), 1);
        assert_eq!(parsed.batch.files[0].content.waypoints.len(), 1);
        assert_eq!(job.snapshot().completed, 2);
        assert_eq!(parsed.notice, Some(Notice::Loaded { file: "valid.gpx".into(), notes: vec![] }));
        assert!(matches!(parsed.last_error, Some(Error::Message(_))));
    }

    #[test]
    fn final_failure_retains_the_successful_batch_and_typed_error() {
        let dir = tempfile::tempdir().unwrap();
        let valid = dir.path().join("valid.gpx");
        let unsupported = dir.path().join("other.xyz");
        std::fs::write(&valid, r#"<?xml version="1.0"?><gpx version="1.1" creator="test" xmlns="http://www.topografix.com/GPX/1/1"><wpt lat="50" lon="40"><name>Test</name></wpt></gpx>"#).unwrap();
        std::fs::write(&unsupported, b"not a geodata format").unwrap();
        let job = Job::new(2);
        assert!(job.start());
        let parsed = parse(vec![valid, unsupported.clone()], None, &job).unwrap();
        assert_eq!(parsed.batch.files.len(), 1);
        assert_eq!(parsed.batch.files[0].content.waypoints.len(), 1);
        assert_eq!(parsed.failed, 1);
        let error = Error::UnsupportedInput(unsupported);
        assert_eq!(parsed.last_error, Some(error.clone()));
        assert_eq!(parsed.notice, Some(Notice::Failed(error)));
        assert_eq!(job.snapshot().completed, 2);
        job.show_progress();
        assert!(!job.progress_visible());
    }

    #[test]
    fn empty_batch_has_no_notice_or_error() {
        let job = Job::new(0);
        assert!(job.start());
        let parsed = parse(vec![], None, &job).unwrap();
        assert!(parsed.batch.files.is_empty());
        assert_eq!(parsed.batch.next_id, 0);
        assert_eq!(parsed.notice, None);
        assert_eq!(parsed.failed, 0);
        assert_eq!(parsed.last_error, None);
        job.show_progress();
        assert!(!job.progress_visible());
    }
}
