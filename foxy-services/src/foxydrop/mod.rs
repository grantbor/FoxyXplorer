//! FoxyDrop: локальный сервер приёма файлов (без авторизации и без облачных сервисов).
mod network;
mod page;
mod qr;
mod server;
mod upload;

pub use network::local_ipv4_addresses;
pub use qr::{QrMatrix, qr_matrix};
pub use server::DropService;
pub use upload::MAX_SIZE;

use std::net::SocketAddr;

/// Optional platform storage bridge. Called off the async executor only after
/// the complete upload is synced to private staging. Success means committed.
pub type UploadPublisher = std::sync::Arc<
    dyn Fn(&std::path::Path, &str) -> std::io::Result<()> + Send + Sync,
>;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Phase {
    Stopped,
    Starting,
    Running,
    Stopping,
}

pub fn url(addr: SocketAddr) -> String {
    format!("http://{}", addr)
}

/// Language and translation providers supplied by the owning application.
/// Function pointers retain Iced's live language selection and need no GUI
/// dependency or mutable global locale in the shared service.
#[derive(Clone, Copy)]
pub struct Locale {
    pub language: fn() -> &'static str,
    pub translate: fn(&'static str) -> &'static str,
}

impl Locale {
    fn text(self, key: &'static str) -> &'static str { (self.translate)(key) }

    fn format(self, key: &'static str, name: &str, value: impl std::fmt::Display) -> String {
        self.text(key).replace(&format!("{{{name}}}"), &value.to_string())
    }
}

#[cfg(test)]
fn test_locale() -> Locale {
    Locale {
        language: || "en",
        translate: |key| match key {
            "msg_0409" => "FoxyDrop is already running",
            "msg_0410" => "Upload folder not found: {folder}",
            "msg_0411" => "Upload folder is not writable: {error}",
            "msg_0412" => "Could not open port: {error}",
            "msg_0413" => "Could not start FoxyDrop: {error}",
            "msg_0414" => "Too many matching filenames",
            "msg_0415" => "Upload failed",
            "msg_0416" => "Unsupported file type",
            "msg_0417" => "Uploaded successfully",
            "msg_0418" => "Upload file",
            "msg_0419" => "Uploading...",
            _ => key,
        },
    }
}
