//! Shared naming conventions and track color/width rules.
use crate::domain::TrackProps;

pub fn detect_callsign(name: &str) -> Option<String> {
    let upper = name.to_uppercase();
    let table = [
        ("Lisa",    "ЛИСА"),
        ("Veter",   "ВЕТЕР"),
        ("Kinolog", "КИНОЛОГ"),
        ("BPLA",    "БПЛА"),
        ("Bort",    "БОРТ"),
        ("Zadacha", "ЗАДАЧА"),
        ("Avtonom", "АВТОНОМ"),
        ("Pegas",   "ПЕГАС"),
    ];
    for (canonical, cyrillic) in table {
        if upper.contains(&canonical.to_uppercase()) || upper.contains(&cyrillic) {
            return Some(canonical.to_string());
        }
    }
    None
}

/// Components of a valid FoxyXplorer track name, including tracks loaded from files.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NamedTrack {
    pub date_str: String,
    pub callsign: String,
    pub num1: u32,
    pub num2: Option<u32>,
    pub suffix: String,
}

/// Recognize YYYYMMDD_CallsignN[_N][_suffix] and ZadachaN_YYYYMMDD.
/// The former YYYYMMDD_Callsign_N form is also accepted for older tracks.
pub fn parse_named_track(name: &str) -> Option<NamedTrack> {
    fn valid_date(s: &str) -> bool {
        s.len() == 8 && s.bytes().all(|b| b.is_ascii_digit())
    }
    fn display_date(s: &str) -> String {
        format!("{}-{}-{}", &s[..4], &s[4..6], &s[6..8])
    }

    let name = name.trim();
    if let Some(rest) = name.strip_prefix("Zadacha") {
        let (number, date) = rest.split_once('_')?;
        if !valid_date(date) || number.is_empty()
            || !number.bytes().all(|b| b.is_ascii_digit())
        {
            return None;
        }
        return Some(NamedTrack {
            date_str: display_date(date),
            callsign: "Zadacha".to_string(),
            num1: number.parse().ok()?,
            num2: None,
            suffix: String::new(),
        });
    }

    let (date, rest) = name.split_once('_')?;
    if !valid_date(date) { return None; }
    let parts: Vec<&str> = rest.split('_').collect();
    let head = *parts.first()?;
    let (callsign, number, extra_start) = if let Some(i) = head.find(|c: char| c.is_ascii_digit()) {
        let (cs, n) = head.split_at(i);
        (cs, n, 1)
    } else {
        (head, *parts.get(1)?, 2)
    };
    if callsign.is_empty() || callsign == "Zadacha"
        || !callsign.chars().all(|c| c.is_alphabetic())
        || number.is_empty() || !number.bytes().all(|b| b.is_ascii_digit())
    {
        return None;
    }
    let num1 = number.parse::<u32>().ok()?;
    let extras = &parts[extra_start..];
    let (num2, suffix) = if let Some(first) = extras.first() {
        if !first.is_empty() && first.bytes().all(|b| b.is_ascii_digit()) {
            (Some(first.parse::<u32>().ok()?), extras[1..].join("_"))
        } else {
            (None, extras.join("_"))
        }
    } else {
        (None, String::new())
    };
    Some(NamedTrack {
        date_str: display_date(date),
        callsign: callsign.to_string(),
        num1,
        num2,
        suffix,
    })
}

/// Bort and BPLA share the same reserved colors. Keep their former default
/// colors when there is no suitable color to preserve.
fn airborne_default_color(callsign: &str) -> Option<[u8; 3]> {
    if callsign.eq_ignore_ascii_case("BPLA") { Some([0, 255, 255]) }
    else if callsign.eq_ignore_ascii_case("Bort") { Some([255, 255, 255]) }
    else { None }
}

fn airborne_track_color(color: [u8; 3]) -> bool {
    matches!(color, [255, 255, 255] | [0, 255, 255] | [255, 255, 0])
}

pub fn exclusive_track_color(color: [u8; 3]) -> bool {
    airborne_track_color(color) || matches!(color, [255, 0, 255] | [0, 0, 0])
}

pub fn fixed_track_color(callsign: &str) -> Option<[u8; 3]> {
    match callsign {
        "Veter" => Some([255, 0, 255]),
        "Zadacha" => Some([0, 0, 0]),
        _ => None,
    }
}

/// The importer also recognizes loose callsigns outside the naming template.
/// Preserve an explicitly supplied airborne color instead of overwriting it.
pub fn imported_track_color(callsign: &str, color: [u8; 3]) -> [u8; 3] {
    if let Some(default) = airborne_default_color(callsign) {
        if airborne_track_color(color) { color } else { default }
    } else {
        fixed_track_color(callsign).unwrap_or(color)
    }
}

/// A prohibited click keeps the existing color, including on legacy tracks.
pub fn requested_track_color(
    description: &str,
    current: [u8; 3],
    requested: [u8; 3],
) -> [u8; 3] {
    let Some(named) = parse_named_track(description) else { return requested; };
    if airborne_default_color(&named.callsign).is_some() {
        if airborne_track_color(requested) { requested } else { current }
    } else if let Some(fixed) = fixed_track_color(&named.callsign) {
        fixed
    } else if exclusive_track_color(requested) {
        current
    } else {
        requested
    }
}

pub fn apply_callsign_style(props: &mut TrackProps, callsign: &str) {
    props.line_width = if airborne_default_color(callsign).is_some() { 1.0 } else { 2.0 };
    props.line_color = imported_track_color(callsign, props.line_color);
    if airborne_default_color(callsign).is_none() && fixed_track_color(callsign).is_none()
        && exclusive_track_color(props.line_color)
    {
        props.line_color = [255, 0, 0];
    }
}

/// Apply the naming template at import or when the user explicitly edits it.
pub fn enforce_named_track_style(props: &mut TrackProps) {
    let Some(named) = parse_named_track(&props.description) else { return; };
    apply_callsign_style(props, &named.callsign);
}

/// Do not silently migrate legacy tracks when editing unrelated properties.
pub fn enforce_named_track_style_if_changed(props: &mut TrackProps, previous: &TrackProps) {
    if props.description != previous.description || props.line_color != previous.line_color
        || props.line_width != previous.line_width
    {
        enforce_named_track_style(props);
    }
}

#[cfg(test)]
mod named_track_tests {
    use super::*;

    #[test]
    fn recognizes_external_and_legacy_names() {
        let n = parse_named_track("20261122_Lisa7_3_A").unwrap();
        assert_eq!(n.callsign, "Lisa");
        assert_eq!(n.date_str, "2026-11-22");
        assert_eq!(n.num1, 7);
        assert_eq!(n.num2, Some(3));
        assert_eq!(n.suffix, "A");
        assert_eq!(parse_named_track("20261122_Lisa_7_3_A"), Some(n));
        assert_eq!(parse_named_track("Zadacha9_20261122").unwrap().callsign, "Zadacha");
        assert!(parse_named_track("ordinary imported track").is_none());
        assert!(parse_named_track("20261122_Zadacha9").is_none());
    }

    #[test]
    fn enforces_colors_and_line_widths() {
        for (name, color, width) in [
            ("20261122_BPLA7", [0, 255, 255], 1.0),
            ("20261122_Bort7", [255, 255, 255], 1.0),
            ("20261122_Veter7", [255, 0, 255], 2.0),
            ("Zadacha7_20261122", [0, 0, 0], 2.0),
            ("20261122_Lisa7", [255, 0, 0], 2.0),
        ] {
            let mut props = TrackProps::default();
            props.description = name.into();
            props.line_color = [0, 0, 0];
            props.line_width = 7.0;
            enforce_named_track_style(&mut props);
            assert_eq!(props.line_color, color);
            assert_eq!(props.line_width, width);
        }
    }

    #[test]
    fn both_airborne_callsigns_allow_all_three_reserved_colors() {
        for callsign in ["BPLA", "Bort", "bpla", "bort"] {
            let name = format!("20261122_{callsign}7");
            for color in [[255, 255, 255], [0, 255, 255], [255, 255, 0]] {
                let mut props = TrackProps { description: name.clone(), line_color: color,
                    line_width: 2.0, ..Default::default() };
                enforce_named_track_style(&mut props);
                assert_eq!(props.line_width, 1.0);
                assert_eq!(props.line_color, color);
                assert_eq!(imported_track_color(callsign, color), color);
                assert_eq!(requested_track_color(&name, [255, 0, 0], color), color);
                assert_eq!(requested_track_color(&name, color, [255, 0, 0]), color);
                assert_eq!(requested_track_color(&name, color, [0, 0, 0]), color);
                assert_eq!(requested_track_color(&name, color, [255, 0, 255]), color);
            }
        }
    }

    #[test]
    fn ordinary_named_tracks_reject_all_three_airborne_colors() {
        for color in [[255, 255, 255], [0, 255, 255], [255, 255, 0]] {
            let mut props = TrackProps { description: "20261122_Lisa7".into(),
                line_color: color, ..Default::default() };
            enforce_named_track_style(&mut props);
            assert_eq!(props.line_color, [255, 0, 0]);
        }
    }

    #[test]
    fn unrelated_property_edit_does_not_migrate_legacy_tracks() {
        for (name, color) in [("20261122_Bort7", [255, 255, 255]),
            ("20261122_Lisa7", [255, 255, 0])]
        {
            let previous = TrackProps { description: name.into(), line_color: color,
                line_width: 2.0, ..Default::default() };
            let mut draft = previous.clone();
            draft.fill_color = [1, 2, 3];
            enforce_named_track_style_if_changed(&mut draft, &previous);
            assert_eq!(draft.line_width, previous.line_width);
            assert_eq!(draft.line_color, previous.line_color);
            draft.description.push_str("_A");
            enforce_named_track_style_if_changed(&mut draft, &previous);
            if name.contains("Bort") {
                assert_eq!(draft.line_width, 1.0);
                assert_eq!(draft.line_color, color);
            } else {
                assert_eq!(draft.line_color, [255, 0, 0]);
            }
        }
    }

    #[test]
    fn forbidden_click_keeps_the_current_color() {
        let name = "20261122_Lisa7";
        let current = [12, 34, 56];
        assert_eq!(requested_track_color(name, current, [0, 255, 255]), current);
        assert_eq!(requested_track_color(name, current, [0, 0, 0]), current);
        assert_eq!(requested_track_color(name, current, [6, 7, 8]), [6, 7, 8]);
        assert_eq!(requested_track_color(name, current, [255, 255, 255]), current);
        assert_eq!(requested_track_color(name, current, [255, 255, 0]), current);
        assert_eq!(requested_track_color("20261122_BPLA7", current, [6, 7, 8]), current);
    }
}

pub fn build_template(d: &TrackProps) -> String {
    if d.callsign == "Zadacha" {
        format!("Zadacha{}_{}", d.num1, d.date_str.replace("-", ""))
    } else {
        let n2 = d.num2.map(|n| format!("_{}", n)).unwrap_or_default();
        let sfx = if d.suffix.is_empty() { String::new() } else { format!("_{}", d.suffix) };
        format!("{}_{}{}{}{}", d.date_str.replace("-", ""), d.callsign, d.num1, n2, sfx)
    }
}

#[cfg(test)]
mod loose_callsign_tests {
    use super::*;

    #[test]
    fn recognizes_both_spellings_independent_of_ui_language() {
        for (latin, cyrillic) in [
            ("Lisa", "лиса"), ("Veter", "ветер"), ("Kinolog", "кинолог"),
            ("BPLA", "бпла"), ("Bort", "борт"), ("Zadacha", "задача"),
            ("Avtonom", "автоном"), ("Pegas", "пегас"),
        ] {
            for name in [latin.to_lowercase(), cyrillic.to_owned()] {
                assert_eq!(detect_callsign(&format!("route_{name}_7")).as_deref(), Some(latin));
            }
        }
        assert_eq!(detect_callsign("ordinary track"), None);
    }
}

/// Расширенная палитра: 60 цветов (6 строк по 10).
/// Порядок оставшихся цветов из исходной палитры 8×8 сохранён.
/// Белый, чёрный и бывшие позиции 4.5/4.6 в расширенной сетке исключены.
pub const EXTENDED_TRACK_PALETTE: [[u8; 3]; 60] = [
    // 1. Светлые оттенки → жёлтый → оранжевый
    [255, 248, 220], // ivory
    [255, 235,   0], // yellow
    [255, 200,   0], // gold
    [240, 220, 130], // khaki
    [255, 210, 170], // peach
    [255, 165,   0], // orange
    [255, 140,   0], // dark orange

    // 2. Красный → розовый → магента
    [255, 100,  30], // orange-red
    [220,  40,  30], // red
    [180,  30,  20], // firebrick
    [140,  25,  15], // dark red
    [110,  20,  15], // maroon
    [220,  20,  90], // crimson
    [220,  20, 140], // magenta
    [240, 130, 120], // light coral

    // 3. Персиковый → розовый → фиолетовый
    [255, 210, 180], // light peach
    [255, 170, 200], // light pink
    [200, 120, 190], // orchid
    [140,  20, 140], // purple
    [ 90,  20,  90], // dark purple
    [ 60,  15,  60], // very dark purple
    [ 40,  30, 100], // indigo
    [ 80,  40, 180], // blue-violet

    // 4. Синий
    [ 30,  90, 180], // blue
    [ 20,  50, 120], // dark blue
    [ 30,  50,  80], // dark slate
    [ 20,  30,  50], // very dark slate
    [ 30, 140, 220], // dodger blue
    [ 30, 170, 210], // sky blue

    // 5. Бирюзовый → зелёный
    [170, 200, 220], // light blue-gray
    [140, 200, 200], // pale turquoise
    [110, 140, 160], // gray-blue
    [ 20, 140, 150], // teal
    [ 15, 110, 100], // dark teal
    [ 20, 140, 100], // sea green
    [ 30, 150,  80], // green
    [ 20,  80,  50], // forest green

    // 6. Зелёный → жёлто-зелёный
    [ 25, 100,  60], // dark forest green
    [ 50, 160,  70], // medium green
    [120, 190,  70], // yellow-green
    [170, 190,  50], // olive-yellow
    [190, 220,  40], // lime
    [210, 200,  60], // pale yellow
    [ 90, 110,  60], // olive
    [230, 230, 140], // light yellow

    // 7. Коричневый → тёмно-красный
    [180, 140,  20], // goldenrod
    [200, 130,  40], // orange-brown
    [180, 150, 110], // tan
    [120,  80,  60], // brown
    [ 70,  45,  35], // dark brown
    [130,  30,  70], // maroon-pink
    [ 90,  25,  55], // dark maroon
    [ 90,  15,  15], // very dark red

    // 8. Тёмно-коричневый → серый
    [ 50,  25,  15], // very dark brown
    [ 85,  50,  35], // dark reddish brown
    [130,  85,  65], // medium brown
    [220, 130, 100], // salmon
    [240, 180, 150], // light salmon
    [245, 210, 190], // very pale peach
    [190, 190, 190], // light gray
];


/// Candidate colors for a newly drawn ordinary track, excluding reserved
/// callsign colors. The frontend supplies its palette and sampling entropy.
pub fn ordinary_track_colors(palette: &[[u8; 3]]) -> Vec<[u8; 3]> {
    let mut colors: Vec<_> = palette.iter().chain(EXTENDED_TRACK_PALETTE.iter()).copied()
        .filter(|&color| !exclusive_track_color(color)).collect();
    colors.sort_unstable();
    colors.dedup();
    colors
}

#[cfg(test)]
#[test]
fn drawing_palette_filters_exclusive_colors_and_deduplicates() {
    let colors=ordinary_track_colors(&[[255,0,0],[255,0,0],[0,255,255],[255,255,255],[0,0,0]]);
    assert!(colors.contains(&[255,0,0]));
    assert!(colors.windows(2).all(|p|p[0]<p[1]));
    assert!(colors.iter().all(|&c|!exclusive_track_color(c)));
    assert!(EXTENDED_TRACK_PALETTE.iter().all(|&c|exclusive_track_color(c)||colors.contains(&c)));
}
