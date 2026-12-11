//! Iced adapter for shared GPX/WPT batch policy and localized WPT+ errors.
use std::path::Path;
use crate::domain::Waypoint;

pub(crate) use foxy_services::wpt_import::{Batch, Conflicts, Resolution};

pub(crate) fn append_to_wpt_file(
    path: &Path,
    selected: &[&Waypoint],
    next_id: u64,
) -> Result<foxy_services::wpt_import::AppendStats, String> {
    foxy_services::wpt_import::append_to_wpt_file(path, selected, next_id)
        .map_err(crate::io::localized)
}
