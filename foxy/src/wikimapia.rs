//! Iced adapter: platform credentials, localization and application context.
//! The network, cache, parser and request state live in foxy-services.
pub use foxy_services::wikimapia::{Bbox, DetailRefresh, DetailStatus, Details, Page, Place, State, place_url};
use foxy_core::map::MercatorView;

fn entry() -> Result<keyring::Entry, &'static str> {
    keyring::Entry::new("FoxyXplorer.Wikimapia", "api-key")
        .map_err(|_| crate::t!("wm_key_error"))
}
pub fn save_key(key: &str) -> Result<(), &'static str> {
    entry()?.set_password(key).map_err(|_| crate::t!("wm_key_error"))
}
/// Build-time application credential. It is not secret in the distributed
/// executable. Never commit the value or include it in diagnostic messages.
fn application_key() -> Option<&'static str> {
    option_env!("FOXY_WIKIMAPIA_API_KEY").map(str::trim).filter(|key| !key.is_empty())
}

pub fn has_application_key() -> bool { application_key().is_some() }

fn personal_key() -> Result<Option<String>, &'static str> {
    match entry()?.get_password() {
        Ok(key) if !key.trim().is_empty() => Ok(Some(key)),
        Ok(_) | Err(keyring::Error::NoEntry) => Ok(None),
        Err(_) => Err(crate::t!("wm_key_error")),
    }
}

// None migrates existing installations: prefer their saved personal key.
// A new installation (or one without a working keyring) can use the app key.
pub fn prefer_application_key(preference: Option<bool>) -> bool {
    has_application_key() && preference.unwrap_or_else(||
        !matches!(personal_key(), Ok(Some(_))))
}

pub fn load_key(preference: Option<bool>) -> Result<String, &'static str> {
    if let Some(key) = application_key() {
        match preference {
            Some(true) => return Ok(key.to_owned()),
            None => return Ok(personal_key().ok().flatten().unwrap_or_else(|| key.to_owned())),
            Some(false) => {}
        }
    }
    personal_key()?.ok_or_else(|| crate::t!("wm_key_missing"))
}

pub fn has_personal_key() -> Result<bool, &'static str> {
    personal_key().map(|key| key.is_some())
}

pub fn new_state() -> State {
    let root = if cfg!(test) { None } else { dirs::cache_dir().map(|p| p.join("foxy/wikimapia/v1")) };
    State::with_cache_root(root)
}

pub fn viewport(app: &crate::App) -> Option<Bbox> {
    let size = app.last_bounds.get();
    foxy_services::wikimapia::viewport(MercatorView { cx: app.cx, cy: app.cy, scale: app.scale }, size.width, size.height)
}

pub async fn fetch(key: String, bbox: Bbox, page: usize, lang: &'static str) -> Result<Page, &'static str> {
    foxy_services::wikimapia::fetch(key, bbox, page, lang, concat!("FoxyXplorer/", env!("CARGO_PKG_VERSION"))).await
}

pub async fn fetch_details(key: String, id: u64, lang: &'static str) -> Result<Details, &'static str> {
    foxy_services::wikimapia::fetch_details(key, id, lang, concat!("FoxyXplorer/", env!("CARGO_PKG_VERSION"))).await
}

pub fn age_label(days:u64) -> String {
    crate::i18n::interpolate("wm_cache_age", &[("days",days.to_string())])
}
