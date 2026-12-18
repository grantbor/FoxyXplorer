//! Waypoint list projection shared by desktop and mobile adapters.
//! No changes to the session, category codes, source indices or timestamps.
use crate::grouped_list::{Folds, toggle_members};
use chrono::{DateTime, NaiveDate, Utc};
pub use chrono::NaiveDateTime;
use foxy_core::{domain::Waypoint, waypoint_categories};
use std::sync::Arc;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Mode {
    #[default]
    Flat,
    Date,
    Category,
}

#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Folder {
    Day(NaiveDate),
    Undated,
    /// Position in the same immutable CSV catalog as the properties editor.
    Category(usize),
    Unknown(String),
    Unassigned,
}

#[derive(Debug, PartialEq, Eq)]
pub enum Row {
    Header { folder: Folder, expanded: bool, all_visible: bool, any_visible: bool },
    Point { index: usize, local: Option<NaiveDateTime> },
}

#[derive(Default)]
pub struct View {
    pub mode: Mode,
    folds: Folds<Folder>,
}

/// Use the recorded Ozi offset first. With geodata enabled resolve missing
/// offsets offline at the recording location. Never use the host time zone.
pub fn recording_time(point: &Waypoint) -> Option<NaiveDateTime> {
    let utc = point.time.filter(|t| t.is_finite())?;
    let offset = point.utc_offset_minutes;
    #[cfg(feature = "geodata")]
    let offset = offset
        .or_else(|| point.timezone_id.as_deref().and_then(|zone| crate::timezones::offset_for_zone(zone, utc)))
        .or_else(|| crate::timezones::at(point.lon, point.lat, utc).map(|(_, minutes)| minutes));
    let local = utc + f64::from(offset.unwrap_or(0)) * 60.0;
    // Keep the millisecond rounding used by geoio::time::parts at midnight.
    DateTime::<Utc>::from_timestamp_millis((local * 1000.0).round() as i64)
        .map(|instant| instant.naive_utc())
}

fn category(point: &Waypoint) -> Folder {
    let Some(code) = point.category_code.as_deref().filter(|s| !s.trim().is_empty())
        else { return Folder::Unassigned; };
    waypoint_categories::all().iter().position(|c| c.code == code)
        .map(Folder::Category).unwrap_or_else(|| Folder::Unknown(code.to_owned()))
}

impl Mode {
    fn classify(self, point: &Waypoint, local: Option<NaiveDateTime>) -> Option<Folder> {
        match self {
            Self::Flat => None,
            Self::Date => Some(local.map_or(Folder::Undated, |t| Folder::Day(t.date()))),
            Self::Category => Some(category(point)),
        }
    }

    pub fn folder(self, point: &Waypoint) -> Option<Folder> {
        let local = if self == Self::Date { recording_time(point) } else { None };
        self.classify(point, local)
    }
}

impl View {
    pub fn restart_search(&mut self) { self.folds.restart_search(); }

    pub fn toggle_fold(&mut self, folder: Folder, searching: bool) {
        self.folds.toggle(folder, searching);
    }

    pub fn reveal(&mut self, point: &Waypoint, searching: bool) -> bool {
        self.mode.folder(point).is_some_and(|folder| self.folds.reveal(folder, searching))
    }

    pub fn rows(&self, points: &[Arc<Waypoint>], filter: &str) -> Vec<Row> {
        // In date mode the row reuses the time resolved for its folder. In other
        // modes defer the timezone lookup until a matching row is expanded.
        let items = points.iter().enumerate().map(|(index, point)| {
            let local = if self.mode == Mode::Date { recording_time(point) } else { None };
            (self.mode.classify(point, local), point.name.as_str(), point.visible, (index, local))
        });
        self.folds.project(filter, items, |folder, expanded, all_visible, any_visible|
            Row::Header { folder, expanded, all_visible, any_visible },
            |(index, local)| Row::Point { index, local: if self.mode == Mode::Date {
                local
            } else { recording_time(&points[index]) } })
    }

    pub fn toggle_visibility(&self, points: &mut [Arc<Waypoint>], folder: &Folder) -> bool {
        toggle_members(points, |p| self.mode.folder(p).as_ref() == Some(folder),
            |p| p.visible, |p, show| p.visible = show)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use foxy_core::domain::new_user_waypoint;

    fn point(id: u64, name: &str, code: Option<&str>) -> Arc<Waypoint> {
        let mut p = new_user_waypoint(id, name.into(), 82.92, 55.0);
        p.category_code = code.map(str::to_owned);
        Arc::new(p)
    }

    fn indices(rows: &[Row]) -> Vec<usize> {
        rows.iter().filter_map(|row| match row {
            Row::Point { index, .. } => Some(*index), _ => None,
        }).collect()
    }

    #[test]
    fn catalog_order_does_not_depend_on_color_or_object_order() {
        let points = [point(1, "Camera", Some("cam")), point(2, "Free", None),
            point(3, "Flag", Some("important")), point(4, "Unknown", Some("legacy")),
            point(5, "Camera 2", Some("cam")), point(6, "Trace", Some("trace"))];
        let saved = points.clone();
        let mut view = View::default();
        assert_eq!(indices(&view.rows(&points, "")), [0, 1, 2, 3, 4, 5]);
        view.mode = Mode::Category;
        let rows = view.rows(&points, "");
        assert_eq!(indices(&rows), [2, 5, 0, 4, 3, 1]);
        assert!(matches!(&rows[7], Row::Header { folder: Folder::Unknown(code), .. } if code == "legacy"));
        assert!(matches!(&rows[9], Row::Header { folder: Folder::Unassigned, .. }));
        assert!(points.iter().zip(&saved).all(|(p, q)| Arc::ptr_eq(p, q)));
        assert_eq!(points[3].category_code.as_deref(), Some("legacy"));
    }

    #[test]
    fn day_is_the_local_day_of_the_row_even_at_midnight() {
        let mut points = [point(1, "East", None), point(2, "West", None), point(3, "Missing", None)];
        for (i, offset) in [60, -60].into_iter().enumerate() {
            let p = Arc::make_mut(&mut points[i]);
            p.time = Some(0.0);
            p.timezone_id = Some("UTC".into());
            p.utc_offset_minutes = Some(offset);
        }
        let mut view = View::default();
        view.mode = Mode::Date;
        let rows = view.rows(&points, "");
        assert_eq!(indices(&rows), [1, 0, 2]);
        for (chunk, expected) in rows.chunks_exact(2).zip(["1969-12-31", "1970-01-01", ""]) {
            match chunk {
                [Row::Header { folder: Folder::Day(day), .. }, Row::Point { local: Some(t), .. }] => {
                    assert_eq!(*day, t.date());
                    assert_eq!(day.to_string(), expected);
                }
                [Row::Header { folder: Folder::Undated, .. }, Row::Point { local: None, .. }] =>
                    assert!(expected.is_empty()),
                _ => panic!("inconsistent day group"),
            }
        }
        let p = Arc::make_mut(&mut points[2]);
        p.time = Some(f64::NAN);
        assert_eq!(Mode::Date.folder(p), Some(Folder::Undated));
    }

    #[cfg(feature = "geodata")]
    #[test]
    fn recorded_zone_precedes_location_and_location_precedes_utc() {
        let mut p = new_user_waypoint(1, "GPS".into(), 82.922, 55.507);
        p.time = Some(1_795_529_600.0);
        p.timezone_id = Some("UTC".into());
        let utc = recording_time(&p).unwrap();
        p.timezone_id = None;
        assert_eq!((recording_time(&p).unwrap() - utc).num_hours(), 7);
    }

    #[test]
    fn folder_eye_uses_current_members_including_filtered_and_folded_points() {
        let mut points = [point(1, "Alpha", Some("cam")), point(2, "Beta", Some("cam")),
            point(3, "Gamma", None)];
        Arc::make_mut(&mut points[1]).visible = false;
        let saved = points.clone();
        let mut view = View::default();
        view.mode = Mode::Category;
        let folder = view.mode.folder(&points[0]).unwrap();
        view.toggle_fold(folder.clone(), false);
        assert_eq!(indices(&view.rows(&points, "")), [2]);
        let filtered = view.rows(&points, "Alpha");
        assert_eq!(indices(&filtered), [0]);
        assert!(matches!(filtered.first(), Some(Row::Header { all_visible: false, any_visible: true, .. })));
        view.toggle_fold(folder.clone(), true);
        assert!(indices(&view.rows(&points, "Alpha")).is_empty());
        view.restart_search();
        assert_eq!(indices(&view.rows(&points, "Alpha")), [0]);
        assert!(view.toggle_visibility(&mut points, &folder));
        assert!(points.iter().all(|p| p.visible));
        assert!(Arc::ptr_eq(&points[0], &saved[0]));
        assert!(view.toggle_visibility(&mut points, &folder));
        assert!(!points[0].visible && !points[1].visible && points[2].visible);
        assert!(Arc::ptr_eq(&points[2], &saved[2]));
        Arc::make_mut(&mut points[1]).category_code = None;
        assert!(view.toggle_visibility(&mut points, &folder));
        assert!(points[0].visible && !points[1].visible);
        view.mode = Mode::Date;
        assert_eq!(indices(&view.rows(&points, "")), [0, 1, 2]);
        view.mode = Mode::Category;
        assert_eq!(indices(&view.rows(&points, "")), [1, 2]);
        assert!(view.reveal(&points[0], false));
        assert_eq!(indices(&view.rows(&points, "")), [0, 1, 2]);
    }
}
