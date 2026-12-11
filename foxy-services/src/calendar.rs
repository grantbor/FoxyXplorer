//! Calendar operations using the platform's local timezone (not UTC).
use chrono::{Datelike, Duration, Local, NaiveDate};

/// Local calendar year and ordinal day for the magnetic model.
pub fn local_today() -> (i32, u16) {
    let date = Local::now().date_naive();
    (date.year(), date.ordinal() as u16)
}

pub fn date_offset_from(date: NaiveDate, days: i64) -> String {
    (date + Duration::days(days)).format("%Y-%m-%d").to_string()
}

pub fn local_date_offset(days: i64) -> String {
    date_offset_from(Local::now().date_naive(), days)
}
