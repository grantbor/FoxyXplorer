//! A transient view of session tracks for desktop and mobile. No GUI, DEM,
//! palette, translated labels or serialized folder objects.
use crate::grouped_list::{Folds, toggle_members};
use std::sync::Arc;
use chrono::{DateTime, NaiveDate, Utc};
use foxy_core::{domain::Track, track_style::parse_named_track};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Mode {
    #[default]
    Flat,
    Date,
    Transport,
}

/// Declaration order is display order. Unclassified entries always come last.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Folder {
    Day(NaiveDate), Undated,
    Foot, Car, Air, Horse, Other,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Row {
    Header { folder: Folder, expanded: bool, all_visible: bool, any_visible: bool },
    /// Index into the original slice, even during filtering and grouping.
    Track(usize),
}

#[derive(Default)]
pub struct View {
    pub mode: Mode,
    folds: Folds<Folder>,
}

impl Mode {
    pub fn folder(self, track: &Track) -> Option<Folder> {
        match self {
            Self::Flat => None,
            Self::Date => Some(date(track).map(Folder::Day).unwrap_or(Folder::Undated)),
            Self::Transport => Some(transport(track)),
        }
    }
}

impl View {
    pub fn restart_search(&mut self) { self.folds.restart_search(); }

    pub fn toggle_fold(&mut self, folder: Folder, searching: bool) {
        self.folds.toggle(folder, searching);
    }

    pub fn reveal(&mut self, track: &Track, searching: bool) -> bool {
        self.mode.folder(track).is_some_and(|folder| self.folds.reveal(folder, searching))
    }

    pub fn rows(&self, tracks: &[Arc<Track>], filter: &str) -> Vec<Row> {
        let items = tracks.iter().enumerate().map(|(i, t)|
            (self.mode.folder(t), t.name.as_str(), t.visible, i));
        self.folds.project(filter, items, |folder, expanded, all_visible, any_visible|
            Row::Header { folder, expanded, all_visible, any_visible }, Row::Track)
    }

    pub fn toggle_visibility(&self, tracks: &mut [Arc<Track>], folder: Folder) -> bool {
        toggle_members(tracks, |t| self.mode.folder(t) == Some(folder),
            |t| t.visible, |t, show| t.visible = show)
    }
}

fn classify(token: &str) -> Option<Folder> {
    match token.to_uppercase().as_str() {
        "LISA" | "ЛИСА" | "AVTONOM" | "АВТОНОМ" | "KINOLOG" | "КИНОЛОГ" => Some(Folder::Foot),
        "VETER" | "ВЕТЕР" => Some(Folder::Car),
        "BPLA" | "БПЛА" | "BORT" | "БОРТ" => Some(Folder::Air),
        "PEGAS" | "ПЕГАС" => Some(Folder::Horse),
        _ => None,
    }
}

fn transport(track: &Track) -> Folder {
    if track.area.is_some() { return Folder::Other; }
    let p = &track.props;
    if let Some(named) = parse_named_track(&p.description).or_else(|| parse_named_track(&track.name)) {
        return classify(&named.callsign).unwrap_or(Folder::Other);
    }
    // Accept loose names with numbers and separators, but not substrings
    // such as "Lisa" inside "Elisabeth".
    for text in [&track.name, &p.description] {
        if let Some(group) = text.split(|c: char| !c.is_alphabetic()).find_map(classify) {
            return group;
        }
    }
    // Untemplated imports also receive the editor's Lisa1 placeholder.
    if p.callsign == "Lisa" && p.date_str.is_empty() && p.num1 == 1
        && p.num2.is_none() && p.suffix.is_empty() {
        return Folder::Other;
    }
    classify(p.callsign.trim()).unwrap_or(Folder::Other)
}

// Shared with chronological map colors, including the UTC time fallback.
pub(crate) fn date(track: &Track) -> Option<NaiveDate> {
    for name in [&track.props.description, &track.name] {
        if let Some(day) = parse_named_track(name)
            .and_then(|n| NaiveDate::parse_from_str(&n.date_str, "%Y-%m-%d").ok()) {
            return Some(day);
        }
        // A date prefix also occurs in names outside the full callsign template.
        if let Some(prefix) = name.trim().get(..8) {
            if prefix.bytes().all(|b| b.is_ascii_digit()) {
                if let Ok(day) = NaiveDate::parse_from_str(prefix, "%Y%m%d") { return Some(day); }
            }
        }
    }
    if let Ok(day) = NaiveDate::parse_from_str(&track.props.date_str, "%Y-%m-%d") {
        return Some(day);
    }
    // Use the first valid recorded timestamp (UTC), not the file modification
    // date or current date. Undated tracks retain their stored color.
    track.segments.iter().flat_map(|s| &s.points).filter_map(|p| {
        let time = p.time?;
        if !time.is_finite() || time < i64::MIN as f64 || time >= i64::MAX as f64 { return None; }
        DateTime::<Utc>::from_timestamp(time.floor() as i64, 0).map(|t| t.date_naive())
    }).next()
}

#[cfg(test)]
mod tests {
    use super::*;
    use foxy_core::domain::{TrackPoint, new_drawn_track};

    fn track(id: u64, name: &str) -> Arc<Track> {
        Arc::new(new_drawn_track(id, name.into(), [1, 2, 3], Vec::new()))
    }

    fn indices(rows: &[Row]) -> Vec<usize> {
        rows.iter().filter_map(|row| match row {
            Row::Track(i) => Some(*i), _ => None,
        }).collect()
    }

    #[test]
    fn date_order_keeps_source_indices_and_undated_rows() {
        let tracks = [track(1, "20261023_Lisa3"), track(2, "20261022_Bort1"),
            track(3, "20260230_Bort2"), track(u64::MAX, "20261022_Lisa4")];
        let saved = tracks.clone();
        let mut view = View::default();
        assert_eq!(view.rows(&tracks, ""), (0..4).map(Row::Track).collect::<Vec<_>>());
        view.mode = Mode::Date;
        let rows = view.rows(&tracks, "");
        assert_eq!(indices(&rows), [1, 3, 0, 2]);
        assert!(matches!(rows[0], Row::Header { folder: Folder::Day(d), .. }
            if d == NaiveDate::from_ymd_opt(2026, 10, 22).unwrap()));
        assert!(matches!(rows[5], Row::Header { folder: Folder::Undated, .. }));
        assert!(tracks.iter().zip(&saved).all(|(a, b)| Arc::ptr_eq(a, b)));
    }

    #[test]
    fn date_uses_template_then_properties_then_first_valid_timestamp() {
        let mut t = new_drawn_track(1, "GPS".into(), [1, 2, 3], vec![
            TrackPoint { lon: 55., lat: 60., ele: None, time: Some(0.), hdop: None, speed_m_s: None }
        ]);
        assert_eq!(date(&t), NaiveDate::from_ymd_opt(1970, 1, 1));
        t.props.date_str = "2024-02-29".into();
        assert_eq!(date(&t), NaiveDate::from_ymd_opt(2024, 2, 29));
        t.props.description = "20261204_Veter2".into();
        assert_eq!(date(&t), NaiveDate::from_ymd_opt(2026, 12, 4));
    }

    #[test]
    fn transport_aliases_and_fallbacks() {
        for (name, group) in [
            ("20261022_LiSa2_Bort", Folder::Foot), ("Avtonom7", Folder::Foot),
            ("kinolog", Folder::Foot), ("20261022_VETER_2", Folder::Car),
            ("БПЛА1", Folder::Air), ("Bpla", Folder::Air), ("Bort_2", Folder::Air),
            ("Пегас", Folder::Horse), ("pegas3", Folder::Horse),
            ("Elisabeth", Folder::Other), ("Zadacha1_20261222", Folder::Other),
            ("20261101_Unknown1", Folder::Other),
        ] {
            assert_eq!(transport(&track(1, name)), group, "{name}");
        }
        let mut t = track(1, "GPS");
        Arc::make_mut(&mut t).props.callsign = "Veter".into();
        assert_eq!(transport(&t), Folder::Car);
    }

    #[test]
    fn folds_are_independent_and_search_temporarily_opens_matches() {
        let tracks = [track(1, "20261022_Lisa1"), track(2, "20261022_Veter1")];
        let mut view = View::default();
        view.mode = Mode::Transport;
        view.toggle_fold(Folder::Foot, false);
        assert_eq!(indices(&view.rows(&tracks, "")), [1]);
        assert_eq!(indices(&view.rows(&tracks, "lisa")), [0]);
        assert_eq!(view.rows(&tracks, "lisa").len(), 2);
        view.toggle_fold(Folder::Foot, true);
        assert_eq!(view.rows(&tracks, "lisa").len(), 1);
        view.restart_search();
        assert_eq!(view.rows(&tracks, "lisa").len(), 2);
        view.mode = Mode::Date;
        assert_eq!(indices(&view.rows(&tracks, "")), [0, 1]);
        view.mode = Mode::Transport;
        assert_eq!(indices(&view.rows(&tracks, "")), [1]);
        assert!(view.reveal(&tracks[0], false));
        assert_eq!(indices(&view.rows(&tracks, "")), [0, 1]);
        assert!(view.rows(&tracks, "no results").is_empty());
    }

    #[test]
    fn folder_eye_includes_filtered_members_and_only_changes_visibility() {
        let mut tracks = [track(1, "Bort1"), track(2, "Lisa1"), track(3, "BPLA2")];
        Arc::make_mut(&mut tracks[2]).visible = false;
        let saved = tracks.clone();
        let mut view = View::default();
        view.mode = Mode::Transport;
        assert!(matches!(view.rows(&tracks, "Bort")[0],
            Row::Header { all_visible: false, any_visible: true, .. }));
        view.toggle_fold(Folder::Air, false);
        assert!(view.toggle_visibility(&mut tracks, Folder::Air));
        assert!(tracks.iter().all(|t| t.visible));
        assert!(Arc::ptr_eq(&saved[0], &tracks[0]));
        assert!(view.toggle_visibility(&mut tracks, Folder::Air));
        assert!(!tracks[0].visible && !tracks[2].visible);
        assert!(Arc::ptr_eq(&saved[1], &tracks[1]));
        assert!(!view.toggle_visibility(&mut tracks, Folder::Horse));
        for (t, original) in tracks.iter().zip(&saved) {
            assert_eq!(t.id, original.id);
            assert_eq!(t.name, original.name);
            assert_eq!(t.props.line_color, original.props.line_color);
        }
    }
}
