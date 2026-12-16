//! Iced adapter for the shared FoxySync service.
//! Editor-side integration is still local to Iced.

pub mod network;
pub mod auto_import;
pub mod dismissed;

pub use foxy_services::foxysync::{
    Role, Phase, FileStamp, prepare_kit, tracks_dir,
};
