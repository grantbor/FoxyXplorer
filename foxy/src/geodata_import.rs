//! Read a complete batch off the UI thread. Only the UI installs objects.
use std::{path::PathBuf, sync::{Arc, Mutex}};
use crate::wpt_import::{Batch, ImportedFile};

#[derive(Debug, Clone, Default)]
pub(crate) struct Snapshot {
    pub(crate) total: usize,
    pub(crate) completed: usize,
    pub(crate) current: String,
    pub(crate) cancelled: bool,
    pub(crate) started: bool,
    progress_visible: bool,
}

#[derive(Debug, Clone)]
pub(crate) struct Job(Arc<Mutex<Snapshot>>);

impl Job {
    pub(crate) fn new(total: usize) -> Self {
        Self(Arc::new(Mutex::new(Snapshot { total, ..Snapshot::default() })))
    }
    pub(crate) fn snapshot(&self) -> Snapshot {
        self.0.lock().unwrap_or_else(|e| e.into_inner()).clone()
    }
    pub(crate) fn cancel(&self) {
        self.0.lock().unwrap_or_else(|e| e.into_inner()).cancelled = true;
    }
    pub(crate) fn same(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.0, &other.0)
    }
    /// Claim the pending job once, unless the user cancelled before launch.
    pub(crate) fn start(&self) -> bool {
        let mut p = self.0.lock().unwrap_or_else(|e| e.into_inner());
        if p.cancelled || p.started { return false; }
        p.started = true;
        true
    }
    /// Called by the UI after the grace period, never by the worker.
    /// A fast or already cancelled job must not flash a progress dialog.
    pub(crate) fn show_progress(&self) {
        let mut p = self.0.lock().unwrap_or_else(|e| e.into_inner());
        if p.started && !p.cancelled && p.completed < p.total {
            p.progress_visible = true;
        }
    }
    pub(crate) fn progress_visible(&self) -> bool {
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

#[derive(Debug, Clone)]
pub(crate) struct Parsed {
    pub(crate) batch: Batch,
    pub(crate) notice: Option<String>,
    pub(crate) failed: usize,
    pub(crate) last_error: Option<String>,
}

/// IDs are provisional. The session may receive FoxySync objects while we read.
/// Cancellation discards the entire batch, never a partial import.
pub(crate) fn parse(paths: Vec<PathBuf>, grid: Option<&grid::Grid>, job: &Job) -> Option<Parsed> {
    let mut result = Parsed {
        batch: Batch { files: Vec::new(), next_id: 0 },
        notice: None, failed: 0, last_error: None,
    };
    for path in paths {
        if !job.begin_file(&path) { return None; }
        let mut next = result.batch.next_id;
        match crate::io::load_user_file(&path, &mut next) {
            Ok(mut content) => {
                content.strip_locations_grid_nodes(grid);
                let mut notice = crate::tf!("msg_0393", file = path.file_name().unwrap_or_default().to_string_lossy());
                if !content.notes.is_empty() {
                    notice += &crate::tf!("msg_0394", notes = content.notes.join("; "));
                }
                result.notice = Some(notice);
                if !content.tracks.is_empty() || !content.waypoints.is_empty() {
                    result.batch.next_id = next;
                    result.batch.files.push(ImportedFile { path, content });
                }
            }
            Err(error) => {
                result.failed += 1;
                result.last_error = Some(error.clone());
                result.notice = Some(crate::tf!("msg_0392", error = error));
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
    }
}
