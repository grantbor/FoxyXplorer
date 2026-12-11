//! Independent Iced lifecycle for the configured IMG search index.
use garminimg::index::IndexOptions;
use std::{path::PathBuf, sync::{Arc, atomic::{AtomicBool, Ordering}}, time::Instant};
use crate::t;
pub(crate) use foxy_services::garmin_index::{Origin, Ready, Request, prepare};

struct Running {
    generation: u64,
    cancel: Arc<AtomicBool>,
    started: Instant,
}

#[derive(Default)]
pub(crate) struct State {
    generation: u64,
    pending: Option<Request>,
    running: Option<Running>,
    pub ready: Option<Arc<Ready>>,
    error: Option<String>,
}

impl State {
    pub fn generation(&self) -> u64 { self.generation }
    pub fn clear(&mut self) {
        self.generation = self.generation.wrapping_add(1);
        if let Some(job) = &self.running { job.cancel.store(true, Ordering::Relaxed); }
        // Keep the worker slot until its completion message arrives. This
        // prevents two large index builds coexisting after a fast map switch.
        self.pending = None;
        self.ready = None;
        self.error = None;
    }

    pub fn request(&mut self, path: PathBuf, options: IndexOptions) {
        self.clear();
        self.pending = Some(Request { path, options });
    }

    pub fn begin(&mut self) -> Option<(u64, Request, Arc<AtomicBool>)> {
        if self.running.is_some() { return None; }
        let request = self.pending.take()?;
        let cancel = Arc::new(AtomicBool::new(false));
        let generation = self.generation;
        self.running = Some(Running { generation, cancel: cancel.clone(), started: Instant::now() });
        Some((generation, request, cancel))
    }

    /// Returns true only for the current configured map. Even an obsolete
    /// completion releases its own slot; unrelated messages cannot release it.
    pub fn finish(&mut self, generation: u64, result: Result<Arc<Ready>, String>) -> bool {
        if !self.running.as_ref().is_some_and(|job| job.generation == generation) { return false; }
        self.running = None;
        if self.generation != generation { return false; }
        match result {
            Ok(ready) => {
                if let Some(error) = &ready.save_error { eprintln!("IMG index cache not saved: {error}"); }
                self.ready = Some(ready);
            }
            Err(error) => {
                eprintln!("IMG indexing failed: {error}");
                self.error = Some(error);
            }
        }
        true
    }

    pub fn failed(&self) -> bool { self.error.is_some() }
    pub fn status_key(&self) -> Option<&'static str> {
        if self.pending.is_some() || self.running.as_ref().is_some_and(|j| j.generation == self.generation) {
            Some("garmin_index_preparing")
        } else if self.error.is_some() {
            Some("garmin_index_error")
        } else if self.ready.as_ref().is_some_and(|r| r.origin == Origin::MemoryOnly) {
            Some("garmin_index_memory_only")
        } else { None }
    }

    /// No paths, error strings, names or coordinates in the copied report.
    pub fn report(&self) -> Option<String> {
        if let Some(ready) = &self.ready {
            let origin = match ready.origin {
                Origin::Loaded => t!("garmin_index_loaded"),
                Origin::Saved => t!("garmin_index_saved"),
                Origin::MemoryOnly => t!("garmin_index_memory_only"),
            };
            Some(format!("IMG: {origin} | {}: {} / {} | {:.2} MiB\nIMG: {}: {:.3} / {:.3} / {:.3} / {:.3} s",
                t!("perf_img_index_counts"), ready.index.names().len(), ready.index.entries().len(),
                ready.retained_bytes as f64 / 1048576.0, t!("perf_img_index_times"),
                ready.fingerprint.as_secs_f64(), ready.prepare.as_secs_f64(), ready.save.as_secs_f64(), ready.elapsed.as_secs_f64()))
        } else if let Some(job) = &self.running {
            let status = if job.generation == self.generation { t!("garmin_index_preparing") }
                else { t!("garmin_index_cancelling") };
            Some(format!("IMG: {status} | {:.1} s", job.started.elapsed().as_secs_f64()))
        } else {
            self.status_key().map(|key| format!("IMG: {}", crate::i18n::translate(key)))
        }
    }
}

impl Drop for State {
    fn drop(&mut self) {
        if let Some(job) = &self.running { job.cancel.store(true, Ordering::Relaxed); }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn superseded_job_keeps_slot_until_completion_and_cannot_install_error() {
        let mut state = State::default();
        state.request("old.img".into(), IndexOptions::default());
        let (old, _, cancel) = state.begin().unwrap();
        state.request("new.img".into(), IndexOptions::default());
        assert!(cancel.load(Ordering::Relaxed));
        assert!(state.begin().is_none());
        assert!(!state.finish(old, Err("obsolete".into())));
        assert!(!state.failed());
        let (new, request, fresh) = state.begin().unwrap();
        assert_eq!(request.path, PathBuf::from("new.img"));
        assert_ne!(old, new);
        assert!(!fresh.load(Ordering::Relaxed));
        assert!(!state.finish(old, Err("duplicate".into())));
        assert!(state.begin().is_none());
        assert!(state.finish(new, Err("current".into())));
        assert!(state.failed());
        assert!(state.begin().is_none());
    }

    #[test]
    fn clearing_and_dropping_cancel_without_accepting_late_result() {
        let mut state = State::default();
        state.request("map.img".into(), IndexOptions::default());
        let (id, _, cancel) = state.begin().unwrap();
        state.clear();
        assert!(cancel.load(Ordering::Relaxed));
        assert!(state.status_key().is_none());
        assert!(!state.finish(id, Err("obsolete".into())));
        state.request("other.img".into(), IndexOptions::default());
        let (_, _, cancel) = state.begin().unwrap();
        drop(state);
        assert!(cancel.load(Ordering::Relaxed));
    }
}
