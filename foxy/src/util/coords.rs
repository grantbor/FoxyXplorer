use chrono::{Datelike, Duration, Local, NaiveDate};
use grid::Grid;


// Compatibility facade for the shared domain naming/style rules.
pub(crate) use foxy_core::track_style::{
    parse_named_track, exclusive_track_color,
    requested_track_color, apply_callsign_style,
    enforce_named_track_style_if_changed, build_template,
};

/// Return the current year and ordinal day in the computer's local timezone.
/// Resolve the clock on every call, rather than at application startup.
pub fn today() -> (i32, u16) {
    let date = Local::now().date_naive();
    (date.year(), date.ordinal() as u16)
}

/// Work with calendar dates, not 24-hour intervals: "yesterday" should
/// remain yesterday even across a daylight-saving time transition.
fn date_offset_from(date: NaiveDate, days: i64) -> String {
    (date + Duration::days(days)).format("%Y-%m-%d").to_string()
}

pub fn date_offset(days: i64) -> String {
    date_offset_from(Local::now().date_naive(), days)
}

#[cfg(test)]
mod local_date_tests {
    use super::*;
    use chrono::{FixedOffset, TimeZone, Utc};

    #[test]
    fn yesterday_crosses_year_and_leap_day_correctly() {
        assert_eq!(date_offset_from(NaiveDate::from_ymd_opt(2026, 1, 1).unwrap(), -1), "2025-12-31");
        assert_eq!(date_offset_from(NaiveDate::from_ymd_opt(2024, 3, 1).unwrap(), -1), "2024-02-29");
        assert_eq!(date_offset_from(NaiveDate::from_ymd_opt(2026, 11, 25).unwrap(), 0), "2026-11-25");
    }

    #[test]
    fn local_today_can_differ_from_utc_today() {
        // 02:00 on Nov 25 in UTC+7 is still Nov 24 in UTC.
        let local = FixedOffset::east_opt(7 * 3600).unwrap()
            .with_ymd_and_hms(2026, 11, 25, 2, 0, 0).single().unwrap();
        assert_eq!(local.with_timezone(&Utc).date_naive().to_string(), "2026-11-24");
        assert_eq!(date_offset_from(local.date_naive(), 0), "2026-11-25");
        assert_eq!(date_offset_from(local.date_naive(), -1), "2026-11-24");
    }
}

// Only the waypoint copy menu uses hemisphere-first formatting. Keep the
// shared coordinate formatter unchanged for the other displays and exports.
pub(crate) fn format_coordinate_menu_pair(lat: f64, lon: f64, format: coord::CoordFormat) -> String {
    let prefix = |value, axis| {
        let formatted = coord::format_coord(value, axis, format);
        if format == coord::CoordFormat::Decimal {
            return formatted;
        }
        match formatted.rsplit_once(' ') {
            Some((number, hemisphere)) => format!("{hemisphere} {number}"),
            None => formatted,
        }
    };
    format!("{}  {}", prefix(lat, coord::Axis::Lat), prefix(lon, coord::Axis::Lon))
}

// Match the hemisphere letters understood by the single-coordinate parser.
fn hemisphere_axis(c: char) -> Option<coord::Axis> {
    match c {
        'N' | 'n' | 'S' | 's' | 'С' | 'с' | 'Ю' | 'ю' => Some(coord::Axis::Lat),
        'E' | 'e' | 'W' | 'w' | 'В' | 'в' | 'З' | 'з' => Some(coord::Axis::Lon),
        _ => None,
    }
}

fn parse_hemisphere_pair(input: &str) -> Option<(f64, f64)> {
    let input = input.trim();
    let mut letters = input.char_indices().filter_map(|(i, c)|
        hemisphere_axis(c).map(|axis| (i, c, axis)));
    let (first, first_char, first_axis) = letters.next()?;
    let (second, second_char, second_axis) = letters.next()?;
    if letters.next().is_some() || first_axis != coord::Axis::Lat || second_axis != coord::Axis::Lon {
        return None;
    }
    // Both letters precede their coordinates, or both follow them (our
    // format_pair output). Do not silently drop a hemisphere or a sign.
    let split = if first == 0 {
        second
    } else if second + second_char.len_utf8() == input.len() {
        first + first_char.len_utf8()
    } else {
        return None;
    };
    let (lat, lon) = input.split_at(split);
    let parse = |value: &str, axis: coord::Axis| {
        if !value.chars().all(|c| hemisphere_axis(c).is_some() || c.is_whitespace()
            || c.is_ascii_digit() || matches!(c, '.' | ',' | '°' | 'o' | 'O' | '\'' | '"' | '′' | '″'))
        {
            return None;
        }
        let value = value.replace('o', "°").replace('O', "°");
        coord::parse_coord(&value, axis).ok().filter(|v| v.is_finite())
    };
    Some((parse(lat, coord::Axis::Lat)?, parse(lon, coord::Axis::Lon)?))
}

pub fn parse_coords(input: &str, grid: Option<&Grid>, declination: f64) -> Option<(f64, f64)> {
    parse_coords_impl(input, grid, declination, false)
}

/// Global search must recognize a complete coordinate expression, not just
/// numbers extracted from a track name or description. Share the existing
/// formats and grid calculation without changing the legacy input fields.
pub(crate) fn parse_search_coords(input: &str, grid: Option<&Grid>, declination: f64) -> Option<(f64, f64)> {
    let (lat, lon) = parse_coords_impl(input, grid, declination, true)?;
    ((-90.0..=90.0).contains(&lat) && (-180.0..=180.0).contains(&lon))
        .then_some((lat, lon))
}

fn parse_coords_impl(input: &str, grid: Option<&Grid>, declination: f64, strict: bool) -> Option<(f64, f64)> {
    let trimmed = input.trim();
    if trimmed.is_empty() { return None; }

    // Google and Yandex Maps copy decimal degrees as "latitude, longitude".
    // Recognize a pair of complete numbers before treating commas as decimal
    // separators. The existing "55,123 82,456" form remains unambiguous.
    if let Some((lat, lon)) = trimmed.split_once(',') {
        if let (Ok(lat), Ok(lon)) = (lat.trim().parse::<f64>(), lon.trim().parse::<f64>()) {
            return ((-90.0..=90.0).contains(&lat) && (-180.0..=180.0).contains(&lon))
                .then_some((lat, lon));
        }
    }

    if let Some(pair) = parse_hemisphere_pair(trimmed) {
        return Some(pair);
    }

    if let Some(c) = trimmed.chars().next() {
        if c.is_alphabetic() {
            if let Some(g) = grid {
                let parts: Vec<&str> = trimmed.split_whitespace().collect();
                if parts.is_empty() { return None; }
                
                let node_name = parts[0];
                if let Some(node) = g.find(node_name) {
                    if parts.len() == 1 {
                        return Some((node.lat, node.lon));
                    }
                    if parts.len() >= 3 && (!strict || parts.len() == 3) {
                        if let (Ok(az), Ok(dist)) = (parts[1].parse::<f64>(), parts[2].parse::<f64>()) {
                            if strict && (!az.is_finite() || !dist.is_finite() || dist < 0.0 || !declination.is_finite()) {
                                return None;
                            }
                            return Some(grid::locate_observer(node, az, dist, declination));
                        }
                    }
                }
            }
            return None;
        }
    }

    // An invalid hemisphere-bearing pair must not fall through to the
    // permissive legacy numeric parser. Preserve plain numeric inputs,
    // including scientific notation, which may contain e/E.
    if trimmed.chars().any(|c| hemisphere_axis(c).is_some())
        && !trimmed.split_whitespace().all(|p| p.replace(',', ".").parse::<f64>().is_ok())
    {
        return None;
    }

    // A Latin o/O is a keyboard-friendly alternative to the degree symbol.
    // Apostrophes (including two single quotes for seconds) are handled below.
    let normalized = trimmed
        .replace(',', ".")
        .replace('o', " ")
        .replace('O', " ")
        .replace('°', " ")
        .replace('\'', " ")
        .replace('"', " ")
        .replace('″', " ")
        .replace('′', " ");

    let mut nums = Vec::new();
    for part in normalized.split_whitespace() {
        for sub in part.split(|c| c == ' ' || c == '°' || c == '\'' || c == '"') {
            if sub.is_empty() { continue; }
            if let Ok(v) = sub.parse::<f64>() {
                nums.push(v);
            } else if strict {
                return None;
            }
        }
    }

    if strict {
        if nums.iter().any(|v| !v.is_finite()) { return None; }
        // In DM/DMS, all but the last component must be integral and
        // minutes/seconds must be in [0,60). The degree sign applies to
        // the whole axis, including negative zero degrees.
        let components = match nums.len() { 4 => 2, 6 => 3, _ => 0 };
        if components != 0 {
            for axis in nums.chunks_exact(components) {
                if axis[..components-1].iter().any(|v| v.fract() != 0.0)
                    || axis[1..].iter().any(|v| !(0.0..60.0).contains(v)) {
                    return None;
                }
            }
        }
    }

    match nums.len() {
        2 => Some((nums[0], nums[1])),
        4 => {
            let lat = nums[0].signum() * (nums[0].abs() + nums[1] / 60.0);
            let lon = nums[2].signum() * (nums[2].abs() + nums[3] / 60.0);
            Some((lat, lon))
        }
        6 => {
            let lat = nums[0].signum() * (nums[0].abs() + nums[1] / 60.0 + nums[2] / 3600.0);
            let lon = nums[3].signum() * (nums[3].abs() + nums[4] / 60.0 + nums[5] / 3600.0);
            Some((lat, lon))
        }
        _ => None,
    }
}

#[cfg(test)]
mod coordinate_input_tests {
    use super::*;
    use grid::Node;

    fn assert_pair(input: &str, lat: f64, lon: f64) {
        let (actual_lat, actual_lon) = parse_coords(input, None, 0.0).unwrap();
        assert!((actual_lat - lat).abs() < 1e-9, "latitude for {input}: {actual_lat}");
        assert!((actual_lon - lon).abs() < 1e-9, "longitude for {input}: {actual_lon}");
    }

    #[test]
    fn global_search_coordinates_use_all_existing_formats() {
        let expected = (54.7513, 83.057766);
        for input in ["54.7513, 83.057766", "54,7513 83,057766", "54.7513 83.057766",
            "N 54.7513 E 83.057766", "54.7513 N 83.057766 E", "5e1 8e1"] {
            let legacy = parse_coords(input, None, 0.0).unwrap();
            assert_eq!(parse_search_coords(input, None, 0.0), Some(legacy), "{input}");
        }
        for (lat, lon) in [expected, (-0.5, -0.25), (0.0, 0.0), (-54.5, 179.99)] {
            for format in [coord::CoordFormat::Decimal, coord::CoordFormat::DegMin, coord::CoordFormat::DegMinSec] {
                for input in [coord::format_pair(lat, lon, format), format_coordinate_menu_pair(lat, lon, format)] {
                    let (a,b) = parse_search_coords(&input, None, 0.0).unwrap();
                    assert!((a-lat).abs() <= 2e-6 && (b-lon).abs() <= 2e-6, "{input}");
                }
            }
        }
        for input in ["54o45.078' 83o03.466'", "54o44'40.25'' 83o03'43.75''",
            "54°44′40.25″ 83°03′43.75″", "С 54°44′40,25″ В 83°03′43,75″",
            "-0°30′ -0°15′", "55 26.5 82 12.25", "55 26 34.87 82 12 10.5"] {
            assert_eq!(parse_search_coords(input, None, 0.0), parse_coords(input, None, 0.0), "{input}");
            assert!(parse_search_coords(input, None, 0.0).is_some(), "{input}");
        }
    }

    #[test]
    fn global_search_rejects_partial_and_invalid_coordinate_expressions() {
        for input in ["Фантом", "20261208_Lisa2_Fantom", "55 82 track", "55 82 мусор",
            "55 # 82", "55 82 5", "91 82", "55 181", "55 -181", "55 60 82 0",
            "55 -1 82 0", "55.5 1 82 0", "55 1.5 0 82 0 0", "55 0 60 82 0 0",
            "55 NaN", "NaN 82", "55 inf", "N 54°60′ E 83°3′", "N 54° E 83° garbage"] {
            assert!(parse_search_coords(input, None, 0.0).is_none(), "{input}");
        }
        assert_eq!(parse_search_coords("90 -180", None, 0.0), Some((90.0,-180.0)));
        // Strict recognition does not change the existing coordinate editor.
        assert_eq!(parse_coords("55 # 82", None, 0.0), Some((55.0,82.0)));
    }

    #[test]
    fn global_search_coordinates_resolve_complete_grid_queries() {
        let node = Node { name: "H12".into(), lat: 54.945816, lon: 83.084312 };
        let grid = Grid { nodes: vec![node.clone()] };
        assert_eq!(parse_search_coords("h12", Some(&grid), 8.0), Some((node.lat,node.lon)));
        assert_eq!(parse_search_coords("H12 120 110", Some(&grid), 8.0),
            Some(grid::locate_observer(&node,120.0,110.0,8.0)));
        for input in ["H12 120", "H12 120 110 track", "H12 120 -1", "H12 inf 110", "H12 120 NaN", "H13"] {
            assert!(parse_search_coords(input, Some(&grid), 8.0).is_none(), "{input}");
        }
        assert!(parse_search_coords("H12", None, 0.0).is_none());
    }

    #[test]
    fn accepts_decimal_degrees_minutes_and_seconds() {
        assert_pair("55.443019 82.123456", 55.443019, 82.123456);
        assert_pair("55°26.5' 82°12.25'", 55.0 + 26.5 / 60.0, 82.0 + 12.25 / 60.0);
        assert_pair("55°26'34.87\" 82°12'10.5\"",
            55.0 + 26.0 / 60.0 + 34.87 / 3600.0,
            82.0 + 12.0 / 60.0 + 10.5 / 3600.0);
    }

    #[test]
    fn accepts_decimal_pairs_copied_from_web_maps() {
        for input in ["55.016359, 82.945971", "55.016359,82.945971",
            "  55.016359 ,  82.945971  ", "55.016359,\t82.945971"] {
            assert_pair(input, 55.016359, 82.945971);
        }
        assert_pair("-33.8688, 151.2093", -33.8688, 151.2093);
        assert_pair("40.7128,-74.0060", 40.7128, -74.0060);
        assert_pair("0, 0", 0.0, 0.0);
        assert_pair("55,82", 55.0, 82.0);
        assert_pair("90, -180", 90.0, -180.0);
    }

    #[test]
    fn preserves_decimal_commas_in_whitespace_separated_coordinates() {
        for input in ["55,016359 82,945971", "55,016359 82.945971",
            "55.016359 82,945971"] {
            assert_pair(input, 55.016359, 82.945971);
        }
        assert_pair("55°26,5' 82°12,25'", 55.0 + 26.5 / 60.0, 82.0 + 12.25 / 60.0);
    }

    #[test]
    fn rejects_invalid_comma_separated_decimal_pairs() {
        for input in ["91.0, 82.0", "55.0, -181.0", "NaN, 82.0",
            "55.0, inf", "55.0,", ",82.0", "55.0, 82.0, 3.0"] {
            assert!(parse_coords(input, None, 0.0).is_none(), "{input}");
        }
    }

    #[test]
    fn accepts_keyboard_friendly_degrees_and_double_apostrophes() {
        let lat = 55.0 + 26.0 / 60.0 + 34.87 / 3600.0;
        let lon = 82.0 + 12.0 / 60.0 + 10.5 / 3600.0;
        assert_pair("55o26'34.87'' 82o12'10.5''", lat, lon);
        assert_pair("55O26'34.87'' 82O12'10.5''", lat, lon);
        assert_pair("55°26'34.87\" 82o12'10.5''", lat, lon);
        assert_pair("-55o26.5' 82o12.25'", -(55.0 + 26.5 / 60.0), 82.0 + 12.25 / 60.0);
    }

    #[test]
    fn accepts_hemisphere_prefixes_and_suffixes() {
        let lat = 54.0 + 45.078 / 60.0;
        let lon = 83.0 + 3.466 / 60.0;
        assert_pair("N 54°45.078′ E 083°03.466′", lat, lon);
        assert_pair("54°45.078′ N 083°03.466′ E", lat, lon);
        assert_pair("s54°45,078′ w083°03,466′", -lat, -lon);
        assert_pair("Ю 54°45.078′ З 083°03.466′", -lat, -lon);
        assert_pair("N 54°44′40″ E 083°03′43″",
            54.0 + 44.0 / 60.0 + 40.0 / 3600.0,
            83.0 + 3.0 / 60.0 + 43.0 / 3600.0);
        assert_pair("S 0°30′ W 0°15′", -0.5, -0.25);
    }

    #[test]
    fn accepts_fractional_minutes_and_seconds_with_or_without_hemispheres() {
        let lat = 54.0 + 45.078 / 60.0;
        let lon = 83.0 + 3.466 / 60.0;
        for input in ["N 54°45.078′ E 83°03.466′", "54°45.078′ N 83°03.466′ E",
            "54°45.078′ 83°03.466′"] {
            assert_pair(input, lat, lon);
        }
        for input in ["S 54°45.078′ W 83°03.466′", "54°45.078′ S 83°03.466′ W",
            "-54°45.078′ -83°03.466′"] {
            assert_pair(input, -lat, -lon);
        }
        let lat = 54.0 + 44.0 / 60.0 + 40.25 / 3600.0;
        let lon = 83.0 + 3.0 / 60.0 + 43.75 / 3600.0;
        for input in ["N 54°44′40.25″ E 83°03′43.75″", "54°44′40.25″ N 83°03′43.75″ E",
            "54°44′40.25″ 83°03′43.75″", "С 54°44′40,25″ В 83°03′43,75″"] {
            assert_pair(input, lat, lon);
        }
        for input in ["S 54°44′40.25″ W 83°03′43.75″", "54°44′40.25″ S 83°03′43.75″ W",
            "-54°44′40.25″ -83°03′43.75″", "Ю 54°44′40,25″ З 83°03′43,75″"] {
            assert_pair(input, -lat, -lon);
        }
    }

    #[test]
    fn coordinate_menu_places_hemisphere_first() {
        assert_eq!(format_coordinate_menu_pair(54.5, 83.25, coord::CoordFormat::Decimal),
            "54.500000  83.250000");
        assert_eq!(format_coordinate_menu_pair(54.5, 83.25, coord::CoordFormat::DegMin),
            "N 54°30.0000'  E 83°15.0000'");
        assert_eq!(format_coordinate_menu_pair(-54.5, -83.25, coord::CoordFormat::DegMinSec),
            "S 54°30'00.00\"  W 83°15'00.00\"");
    }

    #[test]
    fn copied_coordinate_formats_roundtrip() {
        for (lat, lon) in [(54.7513, 83.057766), (-0.5, -0.25), (0.0, 0.0), (-54.7513, 179.99999)] {
            for format in [coord::CoordFormat::Decimal, coord::CoordFormat::DegMin, coord::CoordFormat::DegMinSec] {
                for value in [coord::format_pair(lat, lon, format), format_coordinate_menu_pair(lat, lon, format)] {
                    let (actual_lat, actual_lon) = parse_coords(&value, None, 0.0).unwrap();
                    assert!((actual_lat - lat).abs() <= 2e-6, "{value}");
                    assert!((actual_lon - lon).abs() <= 2e-6, "{value}");
                }
            }
        }
    }

    #[test]
    fn rejects_invalid_hemisphere_pairs() {
        for input in ["N 54°60′ E 83°3′", "N 91° E 83°", "N 54° E 181°",
            "54° N 83° N", "54° E 83° N", "N 54° 83°", "54° S 83°",
            "N -54° E 83°", "N 54° E 83° garbage", "N 54°44′60″ E 83°3′43″"] {
            assert!(parse_coords(input, None, 0.0).is_none(), "{input}");
        }
        assert_pair("5e1 8e1", 50.0, 80.0);
    }

    #[test]
    fn preserves_grid_node_and_observer_inputs() {
        let node = Node { name: "H12".into(), lat: 54.945816, lon: 83.084312 };
        let grid = Grid { nodes: vec![node.clone()] };
        for input in ["H12", "h12"] {
            assert_eq!(parse_coords(input, Some(&grid), 8.0), Some((node.lat, node.lon)));
        }
        let expected = grid::locate_observer(&node, 120.0, 110.0, 8.0);
        for input in ["H12 120 110", "h12 120 110"] {
            let actual = parse_coords(input, Some(&grid), 8.0).unwrap();
            assert!((actual.0 - expected.0).abs() < 1e-9);
            assert!((actual.1 - expected.1).abs() < 1e-9);
        }
    }

    #[test]
    fn accepts_mixed_case_grid_node_names() {
        let node = Node { name: "AB12".into(), lat: 54.945816, lon: 83.084312 };
        let grid = Grid { nodes: vec![node.clone()] };
        for input in ["AB12", "ab12", "Ab12", "aB12"] {
            assert_eq!(parse_coords(input, Some(&grid), 0.0), Some((node.lat, node.lon)));
        }
        let expected = grid::locate_observer(&node, 120.0, 110.0, 8.0);
        for input in ["AB12 120 110", "ab12 120 110", "Ab12 120 110", "aB12 120 110"] {
            let actual = parse_coords(input, Some(&grid), 8.0).unwrap();
            assert!((actual.0 - expected.0).abs() < 1e-9);
            assert!((actual.1 - expected.1).abs() < 1e-9);
        }
    }
}
