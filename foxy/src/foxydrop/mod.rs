//! Iced adapter for the shared FoxyDrop service.
pub mod qr;

pub use foxy_services::foxydrop::{DropService, Phase, local_ipv4_addresses, url};

pub const LOCALE: foxy_services::foxydrop::Locale = foxy_services::foxydrop::Locale {
    language: crate::i18n::current_lang,
    translate: crate::i18n::translate,
};
