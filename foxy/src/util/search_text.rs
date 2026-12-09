//! Shared name matching for the sidebar and the live objects in global search.
//! Transliteration is an additional, deliberately lower-priority comparison;
//! it never changes the stored spelling or the IMG index.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) enum TextMatch {
    Exact, Prefix, Substring, LatinExact, LatinPrefix, LatinSubstring,
}

fn fold(text: &str) -> String {
    text.chars().flat_map(char::to_lowercase)
        .map(|c| if c == '\u{451}' { '\u{435}' } else { c }).collect()
}

fn latin(text: &str, soft_e: bool) -> String {
    let mut result = String::with_capacity(text.len());
    let mut chars = text.chars().flat_map(char::to_lowercase).peekable();
    while let Some(c) = chars.next() {
        let letters = match c {
            'а' => "a", 'б' => "b", 'в' => "v", 'г' => "g", 'д' => "d",
            'е' => "e", 'ё' => "yo", 'ж' => "zh", 'з' => "z", 'и' => "i",
            'й' => "y", 'к' => "k", 'л' => "l", 'м' => "m", 'н' => "n",
            'о' => "o", 'п' => "p", 'р' => "r", 'с' => "s", 'т' => "t",
            'у' => "u", 'ф' => "f", 'х' => "kh", 'ц' => "ts", 'ч' => "ch",
            'ш' => "sh", 'щ' => "shch",
            // Common informal spelling: счастье -> schastie. Keep the
            // original sign-dropping form as another accepted spelling.
            'ь' if soft_e && chars.peek() == Some(&'е') => "i",
            'ъ' | 'ь' => "", 'ы' => "y",
            'э' => "e", 'ю' => "yu", 'я' => "ya",
            _ => { result.push(c); continue; }
        };
        result.push_str(letters);
    }
    result
}

fn compare(haystack: &str, needle: &str) -> Option<usize> {
    if haystack == needle { Some(0) }
    else if haystack.starts_with(needle) { Some(1) }
    else if haystack.contains(needle) { Some(2) }
    else { None }
}

pub(crate) struct NameQuery {
    direct: String,
    latin: String,
    soft_e: Option<String>,
    has_ascii_letters: bool,
}

impl NameQuery {
    pub(crate) fn new(query: &str) -> Self {
        let direct = fold(query);
        let latin_base = latin(query, false);
        let soft_e = direct.contains("ье").then(|| latin(query, true))
            .filter(|alt| *alt != latin_base);
        Self { direct, latin: latin_base, soft_e,
            has_ascii_letters: query.bytes().any(|b| b.is_ascii_alphabetic()) }
    }
    pub(crate) fn is_empty(&self) -> bool { self.direct.is_empty() }
    fn compare_latin(&self, name: &str) -> Option<usize> {
        compare(name, &self.latin).into_iter()
            .chain(self.soft_e.as_deref().and_then(|alt| compare(name, alt)))
            .min()
    }
    pub(crate) fn rank(&self, name: &str) -> Option<TextMatch> {
        if self.is_empty() { return Some(TextMatch::Prefix); }
        let normalized = fold(name);
        if let Some(i) = compare(&normalized, &self.direct) {
            return Some([TextMatch::Exact, TextMatch::Prefix, TextMatch::Substring][i]);
        }
        // The extra comparison is for Latin/Cyrillic spelling, not for
        // conflating distinct all-Cyrillic words (e.g. after dropping ь).
        if self.latin.is_empty() || (!self.has_ascii_letters && !normalized.bytes().any(|b|b.is_ascii_alphabetic())) {
            return None;
        }
        let matched = if normalized.is_ascii() {
            if self.latin == self.direct { return None; }
            self.compare_latin(&normalized)
        } else {
            let base = self.compare_latin(&latin(name, false));
            let alternative = if normalized.contains("ье") {
                self.compare_latin(&latin(name, true))
            } else { None };
            base.into_iter().chain(alternative).min()
        };
        matched.map(|i| [TextMatch::LatinExact, TextMatch::LatinPrefix, TextMatch::LatinSubstring][i])
    }
    pub(crate) fn matches(&self, name: &str) -> bool { self.rank(name).is_some() }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn case_and_transliteration_work_in_both_directions() {
        assert_eq!(NameQuery::new("Фантом").rank("20261208_Lisa2_Fantom"), Some(TextMatch::LatinSubstring));
        assert_eq!(NameQuery::new("fantom").rank("Фантом"), Some(TextMatch::LatinExact));
        assert_eq!(NameQuery::new("фантом").rank("ФАНТОМ"), Some(TextMatch::Exact));
        assert!(NameQuery::new("елка").matches("Ёлка"));
        assert!(NameQuery::new("shchuka").matches("Щука"));
        assert!(!NameQuery::new("ьъ").matches("Fantom"));
        assert!(NameQuery::new("угол").matches("уголь")); // native substring remains valid
        assert!(!NameQuery::new("уголь").matches("угол"));
        assert!(!NameQuery::new("Фантом").matches("20261208_Lisa2_Veter"));
    }
    #[test]
    fn soft_sign_before_e_accepts_common_latin_variant() {
        let q = NameQuery::new("Счастье");
        assert_eq!(q.rank("20261208_Schastie"), Some(TextMatch::LatinSubstring));
        assert_eq!(q.rank("Schaste"), Some(TextMatch::LatinExact));
        assert_eq!(NameQuery::new("Schastie").rank("Счастье"), Some(TextMatch::LatinExact));
        assert!(NameQuery::new("Schastie").matches("20261208_СЧАСТЬЕ"));
        assert!(!NameQuery::new("Счастье").matches("Счастие"));
    }
    #[test]
    fn ordinary_spelling_precedes_transliteration() {
        let q = NameQuery::new("Фантом");
        assert!(q.rank("отряд Фантом") < q.rank("Fantom"));
        assert!(NameQuery::new("").matches("any name"));
    }
}
