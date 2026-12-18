//! Iced and Slint use the same release metadata and numeric comparison.
pub(crate) use foxy_services::update_check::{RELEASES_URL, Status};

pub(crate) async fn fetch_latest_release() -> Result<Option<String>, ()> {
    foxy_services::update_check::fetch_latest_release(env!("CARGO_PKG_VERSION")).await
}
