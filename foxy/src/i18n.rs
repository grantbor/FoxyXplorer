//! Минимальная локализация на основе встроенного translations.json.
//! Формат: { "msg_0001": { "ru": "...", "en": "..." }, ... }

use std::collections::HashMap;
use std::sync::{LazyLock, RwLock};

/// Текущий язык. `ru` по умолчанию, меняется через `set_lang`.
/// Используем `&'static str`, чтобы можно было инициализировать static без LazyLock.
static LANG: RwLock<&'static str> = RwLock::new("ru");

/// Разобранные переводы: ключ → (язык → текст).
static TRANSLATIONS: LazyLock<HashMap<String, HashMap<String, String>>> =
    LazyLock::new(|| {
        let json = include_str!("../assets/translations.json");
        let mut map: HashMap<String, HashMap<String, String>> =
            serde_json::from_str(json).expect("translations.json: invalid translations");
        for languages in map.values_mut() {
            for text in languages.values_mut() {
                *text = decode_escapes(text);
            }
        }
        map
    });

// Only these two languages are supported. Static codes avoid leaking a new
// String every time settings are saved. Invalid config values use the default.
fn supported_lang(lang: &str) -> &'static str {
    match lang {
        "en" => "en",
        _ => "ru",
    }
}

pub fn set_lang(lang: &str) {
    *LANG.write().unwrap() = supported_lang(lang);
}

/// Текущий язык.
pub fn current_lang() -> &'static str {
    *LANG.read().unwrap()
}

/// Перевод по ключу. Если ключа или языка нет — возвращает сам ключ.
pub fn translate(key: &'static str) -> &'static str {
    let lang = *LANG.read().unwrap();
    TRANSLATIONS
        .get(key)
        .and_then(|m| m.get(lang))
        .map(String::as_str)
        .unwrap_or(key)
}

/// Format a localized template by replacing its named {placeholders}.
/// Each language can use its own word order and punctuation.
pub fn interpolate(key: &'static str, vars: &[(&str, String)]) -> String {
    let mut result = translate(key).to_string();
    for (name, value) in vars {
        result = result.replace(&format!("{{{name}}}"), value);
    }
    result
}

/// Декодирует escape-последовательности: \n, \t, \r, \\, \", \', \0, \xNN, \u{NNNN}.
fn decode_escapes(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut chars = s.chars().peekable();
    while let Some(c) = chars.next() {
        if c == '\\' {
            match chars.next() {
                Some('n') => out.push('\n'),
                Some('t') => out.push('\t'),
                Some('r') => out.push('\r'),
                Some('\\') => out.push('\\'),
                Some('"') => out.push('"'),
                Some('\'') => out.push('\''),
                Some('0') => out.push('\0'),
                Some('x') => {
                    let mut hex = String::new();
                    for _ in 0..2 {
                        if let Some(&h) = chars.peek() {
                            if h.is_ascii_hexdigit() { hex.push(h); chars.next(); } else { break; }
                        }
                    }
                    if let Ok(code) = u32::from_str_radix(&hex, 16) {
                        if let Some(ch) = char::from_u32(code) { out.push(ch); }
                    }
                }
                Some('u') => {
                    if chars.peek() == Some(&'{') {
                        chars.next();
                        let mut hex = String::new();
                        while let Some(&h) = chars.peek() {
                            if h == '}' { chars.next(); break; }
                            if h.is_ascii_hexdigit() { hex.push(h); chars.next(); } else { break; }
                        }
                        if let Ok(code) = u32::from_str_radix(&hex, 16) {
                            if let Some(ch) = char::from_u32(code) { out.push(ch); }
                        }
                    }
                }
                Some(other) => { out.push('\\'); out.push(other); }
                None => out.push('\\'),
            }
        } else {
            out.push(c);
        }
    }
    out
}

/// Макрос для краткости: `t!("msg_0001")`.
#[macro_export]
macro_rules! t {
    ($key:literal) => {
        $crate::i18n::translate($key)  // БЕЗ .to_string()
    };
}

/// Interpolate a translation with named arguments: tf!("msg_NNNN", count = n).
#[macro_export]
macro_rules! tf {
    ($key:literal $(, $name:ident = $value:expr)* $(,)?) => {{
        $crate::i18n::interpolate($key, &[
            $((stringify!($name), ($value).to_string()),)*
        ])
    }};
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn supported_languages_use_static_codes_and_invalid_values_use_default() {
        assert_eq!(supported_lang(&String::from("en")), "en");
        assert_eq!(supported_lang(&String::from("ru")), "ru");
        assert_eq!(supported_lang(""), "ru");
        assert_eq!(supported_lang("unknown"), "ru");
    }

    #[test]
    fn all_translation_keys_have_both_languages() {
        for (key, languages) in TRANSLATIONS.iter() {
            for lang in ["ru", "en"] {
                assert!(languages.get(lang).is_some_and(|text| !text.is_empty()),
                    "missing {lang} translation for {key}");
            }
        }
    }

    #[test]
    fn interpolated_strings_resolve_named_parameters() {
        let result = interpolate("msg_0374", &[
            ("tracks", "10".into()),
            ("waypoints", "24".into()),
        ]);
        assert!(result.contains("10"));
        assert!(result.contains("24"));
        assert!(!result.contains("{tracks}"));
        assert!(!result.contains("{waypoints}"));
    }
}
