//! Iced adapter for the shared read-only Wiki WPT reader.
use std::path::Path;
pub(crate) use foxy_services::wiki::{WikiPoint, strip_grid_nodes};

pub(crate) fn load_for_grid(path: &Path) -> Result<Vec<WikiPoint>, String> {
    foxy_services::wiki::load_for_grid(path).map_err(|error| {
        if error == "msg_0248" { crate::t!("msg_0248").to_owned() } else { error }
    })
}
