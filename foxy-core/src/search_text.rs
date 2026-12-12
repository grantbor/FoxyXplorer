//! Shared name matching for the sidebar and the live objects in global search.
//! Transliteration is an additional, deliberately lower-priority comparison;
//! it never changes the stored spelling or the IMG index.
//! Ozi-compatible mixed-script spelling is also matched without editing data.
use std::borrow::Cow;
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum TextMatch {
    Exact, Prefix, Substring,
    OziExact, OziPrefix, OziSubstring,
    LatinExact, LatinPrefix, LatinSubstring,
}

fn fold(text: &str) -> String {
    text.chars().flat_map(char::to_lowercase)
        .map(|c| if c == '\u{451}' { '\u{435}' } else { c }).collect()
}

fn russian_letter(c: char) -> bool {
    matches!(c, 'а'..='я' | 'А'..='Я' | 'ё' | 'Ё')
}

/// Ozi WPT export can substitute ASCII C/c for Cyrillic С/с. Only repair
/// alphabetic runs that contain Russian letters and no other Latin (or
/// foreign) letters. Keep separators, case, and the original data intact.
fn ozi_spelling(text: &str) -> Cow<'_, str> {
    if !(text.contains('c') || text.contains('C')) || !text.chars().any(russian_letter) {
        return Cow::Borrowed(text);
    }
    let mut repaired: Option<String> = None;
    let mut offset = 0;
    for part in text.split_inclusive(|c: char| !c.is_alphabetic()) {
        let replace = (part.contains('c') || part.contains('C'))
            && part.chars().any(russian_letter)
            && part.chars().all(|c| !c.is_alphabetic() || russian_letter(c) || c == 'c' || c == 'C');
        if replace {
            let out = repaired.get_or_insert_with(|| {
                let mut out = String::with_capacity(text.len());
                out.push_str(&text[..offset]);
                out
            });
            out.extend(part.chars().map(|c| match c { 'c' => 'с', 'C' => 'С', _ => c }));
        } else if let Some(out) = &mut repaired {
            out.push_str(part);
        }
        offset += part.len();
    }
    repaired.map_or(Cow::Borrowed(text), Cow::Owned)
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

pub struct NameQuery {
    direct: String,
    latin: String,
    ozi_direct: Option<String>,
    latin_alternatives: Vec<String>,
    has_ascii_letters: bool,
}

impl NameQuery {
    pub fn new(query: &str) -> Self {
        let direct = fold(query);
        let latin_base = latin(query, false);
        let mut latin_alternatives = Vec::new();
        if direct.contains("ье") {
            let alt = latin(query, true);
            if alt != latin_base { latin_alternatives.push(alt); }
        }
        let repaired = ozi_spelling(query);
        let ozi_direct = if let Cow::Owned(ref spelling) = repaired {
            let folded = fold(spelling);
            for soft_e in [false, true] {
                let alt = latin(spelling, soft_e);
                if !alt.is_empty() && alt != latin_base && !latin_alternatives.contains(&alt) {
                    latin_alternatives.push(alt);
                }
            }
            Some(folded)
        } else { None };
        Self { direct, latin: latin_base, ozi_direct, latin_alternatives,
            has_ascii_letters: query.bytes().any(|b| b.is_ascii_alphabetic()) }
    }
    pub fn is_empty(&self) -> bool { self.direct.is_empty() }
    fn compare_latin(&self, name: &str) -> Option<usize> {
        compare(name, &self.latin).into_iter()
            .chain(self.latin_alternatives.iter().filter_map(|alt| compare(name, alt)))
            .min()
    }
    pub fn rank(&self, name: &str) -> Option<TextMatch> {
        if self.is_empty() { return Some(TextMatch::Prefix); }
        let normalized = fold(name);
        if let Some(i) = compare(&normalized, &self.direct) {
            return Some([TextMatch::Exact, TextMatch::Prefix, TextMatch::Substring][i]);
        }
        let repaired = ozi_spelling(name);
        let ozi_name = if let Cow::Owned(ref spelling) = repaired { Some(fold(spelling)) } else { None };
        if self.ozi_direct.is_some() || ozi_name.is_some() {
            if let Some(i) = compare(ozi_name.as_deref().unwrap_or(&normalized),
                self.ozi_direct.as_deref().unwrap_or(&self.direct)) {
                return Some([TextMatch::OziExact, TextMatch::OziPrefix, TextMatch::OziSubstring][i]);
            }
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
            let repaired_latin = ozi_name.as_ref().and_then(|_| {
                let base = self.compare_latin(&latin(&repaired, false));
                let soft = self.compare_latin(&latin(&repaired, true));
                base.into_iter().chain(soft).min()
            });
            base.into_iter().chain(alternative).chain(repaired_latin).min()
        };
        matched.map(|i| [TextMatch::LatinExact, TextMatch::LatinPrefix, TextMatch::LatinSubstring][i])
    }
    pub fn matches(&self, name: &str) -> bool { self.rank(name).is_some() }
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
    fn ozi_c_matches_contextually_in_both_directions() {
        let q = NameQuery::new("Сосна");
        assert_eq!(q.rank("Сосна"), Some(TextMatch::Exact));
        assert_eq!(q.rank("CОCНА"), Some(TextMatch::OziExact));
        assert_eq!(q.rank("Cосна 2"), Some(TextMatch::OziPrefix));
        assert_eq!(q.rank("GPS_Cосна"), Some(TextMatch::OziSubstring));
        assert_eq!(q.rank("Sosna"), Some(TextMatch::LatinExact));
        assert!(NameQuery::new("Cосна").matches("Сосна"));
        assert!(NameQuery::new("Лесная").matches("Леcная"));
        assert!(NameQuery::new("GPS_Сосна").matches("GPS_Cосна"));
        assert!(NameQuery::new("сосн").matches("Cоcна"));
        assert!(NameQuery::new("сосна").matches("Маршрут: Cосна"));
        assert!(NameQuery::new("sosna").matches("Cоcна"));
        assert!(NameQuery::new("Cоcна").matches("Sosna"));
        assert!(NameQuery::new("sosna").matches("Сосна"));
        assert!(q.rank("Сосна") < q.rank("Cосна"));
        assert!(q.rank("Cосна") < q.rank("Sosna"));
    }
    #[test]
    fn ozi_c_does_not_rewrite_latin_words_or_other_homoglyphs() {
        assert_eq!(ozi_spelling("CAMP GPS Cосна, Леcная!"), "CAMP GPS Сосна, Лесная!");
        assert_eq!(ozi_spelling("C-1 CABCосна C CAMP Cосна2"), "C-1 CABCосна C CAMP Сосна2");
        assert!(!NameQuery::new("СAMP").matches("CAMP"));
        assert!(!NameQuery::new("Сосна").matches("CAMP"));
        assert!(!NameQuery::new("Сосна").matches("Cоcнa"));
        assert!(!NameQuery::new("Счастье").matches("Счастие"));
        assert!(NameQuery::new("CAMP").matches("camp"));
        // Existing Latin transliteration with a mixed spelling still works.
        assert!(NameQuery::new("cosna").matches("Cосна"));
    }
    #[test]
    fn ordinary_spelling_precedes_transliteration() {
        let q = NameQuery::new("Фантом");
        assert!(q.rank("отряд Фантом") < q.rank("Fantom"));
        assert!(NameQuery::new("").matches("any name"));
    }
}
