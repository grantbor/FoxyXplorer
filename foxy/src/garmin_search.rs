//! Iced presentation adapter for the shared IMG index lifecycle.
use crate::t;
use std::ops::{Deref, DerefMut};
pub(crate) use foxy_services::garmin_index::{Ready, prepare};
use foxy_services::garmin_index::{Origin, State as SharedState};

#[derive(Default)]
pub(crate) struct State(SharedState);
impl Deref for State {
    type Target = SharedState;
    fn deref(&self) -> &Self::Target { &self.0 }
}
impl DerefMut for State {
    fn deref_mut(&mut self) -> &mut Self::Target { &mut self.0 }
}
impl State {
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
        } else if let Some((key, elapsed)) = self.running_status() {
            let status = crate::i18n::translate(key);
            Some(format!("IMG: {status} | {:.1} s", elapsed.as_secs_f64()))
        } else {
            self.status_key().map(|key| format!("IMG: {}", crate::i18n::translate(key)))
        }
    }
}
