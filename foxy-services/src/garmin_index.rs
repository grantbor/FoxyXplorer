//! GUI-independent preparation of a Garmin IMG search index.
use garminimg::index::{IndexOptions, SearchIndex, cache::Source};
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
    let mut source = Source::open_cancellable(&request.path, cancel)?;
    let fingerprint = started.elapsed();
    let stage = Instant::now();
    let mut save = Duration::ZERO;
    let mut save_error = None;
    let (index, origin, prepare) = match source.load_cancellable(request.options, cancel) {
        Ok(index) => (index, Origin::Loaded, stage.elapsed()),
        Err(_) => {
            // A missing, obsolete or invalid sidecar is normal. But never
            // start another scan after a cancelled load.
            check(cancel)?;
            let stage = Instant::now();
            let index = SearchIndex::build_cancellable(&mut source.reader()?, request.options, cancel)?;
            let prepare = stage.elapsed();
            let stage = Instant::now();
            let origin = match source.save_cancellable(request.options, &index, cancel) {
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
    let family = if request.options.liza_water_codes { garminimg::index::classification::MapFamily::LizaAlert }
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
