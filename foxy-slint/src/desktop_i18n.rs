//! Compiled bilingual text shared by the desktop windows and status bar.
use std::sync::LazyLock;

pub(crate) static TEXT: LazyLock<serde_json::Value> = LazyLock::new(|| {
    serde_json::from_str(include_str!("../assets/translation.json")).expect("Slint translations")
});

pub(crate) fn text(key: &str, english: bool) -> &'static str {
    TEXT[key][if english { "en" } else { "ru" }]
        .as_str()
        .unwrap_or_else(|| panic!("missing translation: {key}"))
}
