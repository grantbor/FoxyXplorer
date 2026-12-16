//! Iced adapter for the shared stable import and source-slot replacement.
//! Keep the existing localized codec errors at the UI boundary.
pub use foxy_services::foxysync::{Inventory, inventory, matches_stamp};
pub use foxy_services::foxysync::auto_import::{ImportJobs, ImportState, LoadError, load_stable};

pub(crate) fn localized(error: LoadError) -> String {
    match error {
        LoadError::Parse(error) => crate::io::localized(error),
        other => other.to_string(),
    }
}
