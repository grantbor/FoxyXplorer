#[cfg(test)]
use chrono::NaiveDate;
#[cfg(test)]
use foxy_services::calendar::date_offset_from;


// Compatibility facade for the shared domain naming/style rules.
pub(crate) use foxy_core::track_style::parse_named_track;
#[cfg(test)]
pub(crate) use foxy_core::track_style::exclusive_track_color;

/// Return the current year and ordinal day in the computer's local timezone.
/// Resolve the clock on every call, rather than at application startup.
pub fn today() -> (i32, u16) {
    foxy_services::calendar::local_today()
}

/// Work with calendar dates, not 24-hour intervals: "yesterday" should
/// remain yesterday even across a daylight-saving time transition.
pub fn date_offset(days: i64) -> String {
    foxy_services::calendar::local_date_offset(days)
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

// Keep the existing Iced entry points and legacy input semantics.
pub(crate) use foxy_core::coordinates::{format_coordinate_menu_pair, parse_coords, parse_search_coords};
