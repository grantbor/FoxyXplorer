//! GUI-independent preparation of a Garmin IMG search index.
pub use garminimg::index::IndexOptions;
use garminimg::index::{SearchIndex, cache::Source};
use std::{io, path::PathBuf, sync::{Arc, atomic::{AtomicBool, Ordering}}, time::{Duration, Instant}};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Origin { Loaded, Saved, MemoryOnly }

pub struct Ready {
    pub index: SearchIndex,
    pub family: garminimg::index::classification::MapFamily,
    pub origin: Origin,
    pub fingerprint: Duration,
    pub prepare: Duration,
    pub save: Duration,
    pub elapsed: Duration,
    pub retained_bytes: u64,
    pub save_error: Option<String>,
}

// Messages are Clone via Arc, not by cloning a multi-million-entry index.
// Avoid dumping all of the names and coordinates in Debug output.
impl std::fmt::Debug for Ready {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("IMG search index")
            .field("origin", &self.origin)
            .field("entries", &self.index.entries().len())
            .field("elapsed", &self.elapsed).finish()
    }
}

#[derive(Debug)]
pub struct Request {
    pub path: PathBuf,
    pub options: IndexOptions,
}

fn check(cancel: &AtomicBool) -> io::Result<()> {
    if cancel.load(Ordering::Relaxed) {
        Err(io::Error::new(io::ErrorKind::Interrupted, "IMG indexing cancelled"))
    } else { Ok(()) }
}

pub fn prepare(request: Request, cancel: &AtomicBool) -> Result<Arc<Ready>, String> {
    prepare_inner(request, cancel).map(Arc::new).map_err(|e| e.to_string())
}

fn prepare_inner(request: Request, cancel: &AtomicBool) -> io::Result<Ready> {
    let started = Instant::now();
    let source = Source::open_cancellable(&request.path, cancel)?;
    prepare_source(source, request.options, started, cancel)
}

/// Prepare an index from the exact opened SAF document. Only the sidecar
/// is written to app-private storage; no copy of the regional IMG is made.
pub fn prepare_file(file: std::fs::File, sidecar: PathBuf, options: IndexOptions,
    cancel: &AtomicBool) -> Result<Arc<Ready>, String> {
    let started = Instant::now();
    let result = Source::from_file_cancellable(file, sidecar, cancel)
        .and_then(|source| prepare_source(source, options, started, cancel));
    result.map(Arc::new).map_err(|e| e.to_string())
}

fn prepare_source(mut source: Source, options: IndexOptions, started: Instant,
    cancel: &AtomicBool) -> io::Result<Ready> {
    let fingerprint = started.elapsed();
    let stage = Instant::now();
    let mut save = Duration::ZERO;
    let mut save_error = None;
    let (index, origin, prepare) = match source.load_cancellable(options, cancel) {
        Ok(index) => (index, Origin::Loaded, stage.elapsed()),
        Err(_) => {
            // A missing, obsolete or invalid sidecar is normal. But never
            // start another scan after a cancelled load.
            check(cancel)?;
            let stage = Instant::now();
            let index = SearchIndex::build_cancellable(&mut source.reader()?, options, cancel)?;
            let prepare = stage.elapsed();
            let stage = Instant::now();
            let origin = match source.save_cancellable(options, &index, cancel) {
                Ok(()) => Origin::Saved,
                Err(error) => {
                    check(cancel)?;
                    // A read-only directory or a full disk must not prevent
                    // search; a changed IMG, on the other hand, invalidates it.
                    source.check_unchanged_cancellable(cancel)?;
                    save_error = Some(error.to_string());
                    Origin::MemoryOnly
                }
            };
            save = stage.elapsed();
            (index, origin, prepare)
        }
    };
    check(cancel)?;
    let retained_bytes = index.retained_bytes();
    check(cancel)?;
    let family = if options.liza_water_codes { garminimg::index::classification::MapFamily::LizaAlert }
        else { garminimg::index::classification::MapFamily::Standard };
    Ok(Ready { index, family, origin, fingerprint, prepare, save,
        elapsed: started.elapsed(), retained_bytes, save_error })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cancelled_index_does_not_open_source() {
        let request=Request {path: PathBuf::from("unused.img"), options: IndexOptions::default()};
        let result=prepare_inner(request,&AtomicBool::new(true));
        assert_eq!(result.unwrap_err().kind(),io::ErrorKind::Interrupted);
    }
}

// Shared lifecycle: one index preparation slot per configured map client.
struct Running {
    generation: u64,
    cancel: Arc<AtomicBool>,
    started: Instant,
}

pub struct State<R = Request> {
    generation: u64,
    pending: Option<R>,
    running: Option<Running>,
    pub ready: Option<Arc<Ready>>,
    error: Option<String>,
}

impl<R> Default for State<R> {
    fn default() -> Self {
        Self { generation: 0, pending: None, running: None, ready: None, error: None }
    }
}

impl State<Request> {
    pub fn request(&mut self, path: PathBuf, options: IndexOptions) {
        self.request_job(Request { path, options });
    }
}

impl<R> State<R> {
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

    pub fn request_job(&mut self, request: R) {
        self.clear();
        self.pending = Some(request);
    }

    pub fn begin(&mut self) -> Option<(u64, R, Arc<AtomicBool>)> {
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

    /// Current index preparation timing for client diagnostics.
    pub fn running_status(&self) -> Option<(&'static str, std::time::Duration)> {
        let job = self.running.as_ref()?;
        let key = if job.generation == self.generation { "garmin_index_preparing" }
            else { "garmin_index_cancelling" };
        Some((key, job.started.elapsed()))
    }
}

impl<R> Drop for State<R> {
    fn drop(&mut self) {
        if let Some(job) = &self.running { job.cancel.store(true, Ordering::Relaxed); }
    }
}

#[cfg(test)]
mod lifecycle_tests {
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
