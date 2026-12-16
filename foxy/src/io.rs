//! Iced adapter for production geodata I/O. Preserve localized status messages.
use std::path::Path;
use crate::domain::{Track, Waypoint};
use foxy_services::geodata::{self, Error};

pub use foxy_services::geodata::LoadedContent;
pub(crate) use foxy_core::track_style::detect_callsign;

pub(crate) fn localized(error: Error) -> String {
    match error {
        Error::Message(message) => message,
        Error::UnsupportedInput(path) => crate::tf!("msg_0402", path = path.display()),
        Error::UnsupportedOutput(ext) => crate::tf!("msg_0406", format = ext),
        Error::WptRowCount => crate::t!("msg_0403").to_owned(),
        Error::WptCategory(category) => crate::tf!("msg_0404", category = category),
        Error::WptExportCount { expected, actual } => crate::tf!("msg_0405", expected = expected, actual = actual),
        Error::FitTrackCount => crate::t!("msg_0628").to_owned(),
        Error::PltWaypoints => crate::t!("msg_0009").to_owned(),
        Error::PltTrackCount => crate::t!("msg_0010").to_owned(),
        Error::WptTracks => crate::t!("msg_0011").to_owned(),
    }
}

#[cfg(test)]
pub fn load_user_file(path: &Path, next_id: &mut u64) -> Result<LoadedContent, String> {
    geodata::load_user_file(path, next_id).map_err(localized)
}

pub fn save_plt(track: &Track, path: &Path) -> Result<(), String> {
    geodata::save_plt(track, path).map_err(localized)
}

pub fn save_fit(tracks: &[&Track], waypoints: &[&Waypoint], path: &Path) -> Result<(), String> {
    geodata::save_fit(tracks, waypoints, path).map_err(localized)
}

pub(crate) fn save_track_from_properties(track: &Track, path: &Path) -> Result<(), String> {
    geodata::save_track_from_properties(track, path).map_err(localized)
}

pub fn save_any(tracks: &[&Track], waypoints: &[&Waypoint], path: &Path) -> Result<(), String> {
    geodata::save_any(tracks, waypoints, path).map_err(localized)
}
