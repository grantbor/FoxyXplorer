//! Iced adapter: retain the existing production profile directory.
//! All networking and identity persistence live in foxy-services now.
use std::path::{Path, PathBuf};
use std::sync::Arc;
use foxy_services::foxysync::network as shared;

pub use shared::Service;

fn identity_dir() -> PathBuf {
    crate::config::path().parent().unwrap_or(Path::new(".")).to_path_buf()
}

pub fn new_service() -> Arc<Service> { Service::new(identity_dir()) }
pub fn has_peer() -> bool { shared::has_peer(&identity_dir()) }
pub fn forget_peer() -> Result<(), String> { shared::forget_peer(&identity_dir()) }
