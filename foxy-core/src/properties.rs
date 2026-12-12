//! Property editing rules shared by desktop and mobile adapters.
//!
//! The adapter owns the draft, original object, modal lifecycle, Undo commit,
//! coordinate text parsing, category lookup and render invalidation.
use std::sync::Arc;

use crate::domain::{FileSource, FillType, LineStyle, PolyType, Track, TrackProps, Waypoint};
use crate::track_style::{
    apply_callsign_style, build_template, enforce_named_track_style_if_changed,
    parse_named_track, requested_track_color,
};

fn sync_template_fields(draft: &mut TrackProps) {
    if let Some(named) = parse_named_track(&draft.description) {
        draft.date_str = named.date_str;
        draft.callsign = named.callsign;
        draft.num1 = named.num1;
        draft.num2 = named.num2;
        draft.suffix = named.suffix;
    }
}

/// Imported names may contain template fields not present in the stored props.
/// Opening a dialog must not change the live object or its legacy style.
pub fn track_draft(track: &Track) -> TrackProps {
    let mut draft = track.props.clone();
    sync_template_fields(&mut draft);
    draft
}

#[derive(Debug, Clone)]
pub enum TrackPropertyEdit {
    Description(String),
    Date(String),
    Callsign(String),
    Num1(String),
    Num2(String),
    Suffix(String),
    LineColor([u8; 3]),
    FillColor([u8; 3]),
    Width(String),
    LineStyle(LineStyle),
    PolyType(PolyType),
    FillType(FillType),
}

/// True means the input was accepted and the adapter should update the preview.
/// Preserve the original treatment of invalid numeric input and optional Num2.
pub fn edit_track_draft(draft: &mut TrackProps, edit: TrackPropertyEdit) -> bool {
    use TrackPropertyEdit::*;
    match edit {
        Description(value) => {
            draft.description = value;
            sync_template_fields(draft);
        }
        Date(value) => {
            draft.date_str = value;
            draft.description = build_template(draft);
        }
        Callsign(value) => {
            draft.callsign = value.clone();
            apply_callsign_style(draft, &value);
            draft.description = build_template(draft);
        }
        Num1(value) => {
            let Ok(number) = value.parse::<u32>() else { return false; };
            draft.num1 = number;
            draft.description = build_template(draft);
        }
        Num2(value) => {
            draft.num2 = value.parse::<u32>().ok();
            draft.description = build_template(draft);
        }
        Suffix(value) => {
            draft.suffix = value;
            draft.description = build_template(draft);
        }
        LineColor(value) => {
            draft.line_color = requested_track_color(&draft.description, draft.line_color, value);
        }
        FillColor(value) => draft.fill_color = value,
        Width(value) => {
            let Ok(width) = value.parse::<f32>() else { return false; };
            draft.line_width = width;
        }
        LineStyle(value) => draft.line_style = value,
        PolyType(value) => draft.poly_type = value,
        FillType(value) => draft.fill_type = value,
    }
    true
}

/// Apply a live preview without changing geometry, source, ID or visibility.
/// Returns false for a missing or FoxySync-protected object.
pub fn preview_track(tracks: &mut [Arc<Track>], id: u64, draft: &mut TrackProps) -> bool {
    let Some(track) = tracks.iter_mut().find(|t| t.id == id) else { return false; };
    if matches!(&track.source, FileSource::Synced { .. }) { return false; }
    // Do not silently migrate legacy tracks on unrelated property changes.
    enforce_named_track_style_if_changed(draft, &track.props);
    if track.area.is_some() { draft.poly_type = PolyType::Polygon; }
    let track = Arc::make_mut(track);
    track.props = draft.clone();
    track.name = draft.description.clone();
    track.color = draft.line_color;
    true
}

/// Update the model only after the properties exporter has succeeded.
/// FileSource records provenance, not the last export destination.
/// Preserve it for imported, new and special-area tracks alike.
pub fn finish_track_save(track: &mut Track) {
    if matches!(&track.source, FileSource::Synced { .. }) { return; }
    track.name = track.props.description.clone();
}

#[derive(Debug, Clone)]
pub enum WaypointPropertyEdit {
    Name(String),
    Description(String),
    Elevation(String),
    Category { code: Option<String>, color: Option<[u8; 3]> },
    Azimuth(String),
    BackgroundColor([u8; 3]),
    TextColor([u8; 3]),
    Coordinates { lat: f64, lon: f64 },
}

/// The adapter resolves category names and parses coordinate text in its
/// current grid/declination context. The model enforces the edit semantics.
pub fn edit_waypoint_draft(draft: &mut Waypoint, edit: WaypointPropertyEdit) -> bool {
    use WaypointPropertyEdit::*;
    match edit {
        Name(value) => draft.name = value,
        Description(value) => draft.description = Some(value),
        Elevation(value) => draft.ele = value.parse::<f64>().ok(),
        Category { code, color } => {
            draft.category_code = code;
            if let Some(color) = color { draft.bg_color = color; }
        }
        Azimuth(value) => {
            let value = value.trim();
            if value.is_empty() {
                draft.azimuth = None;
            } else if let Some(azimuth) = value.parse::<u16>().ok().filter(|v| *v <= 359) {
                draft.azimuth = Some(azimuth);
            } else {
                return false;
            }
        }
        BackgroundColor(value) => draft.bg_color = value,
        TextColor(value) => draft.text_color = value,
        Coordinates { lat, lon } => {
            if !(lat.abs() <= 90.0 && lon.abs() <= 180.0) { return false; }
            if draft.lat != lat || draft.lon != lon {
                draft.timezone_id = None;
                draft.utc_offset_minutes = None;
            }
            draft.lat = lat;
            draft.lon = lon;
            draft.ele = None;
        }
    }
    true
}

/// Replace only the matching waypoint with its preview, never a protected
/// object or a draft belonging to another ID.
pub fn preview_waypoint(waypoints: &mut [Arc<Waypoint>], id: u64, draft: &Waypoint) -> bool {
    if draft.id != id || matches!(&draft.source, FileSource::Synced { .. }) { return false; }
    let Some(waypoint) = waypoints.iter_mut().find(|w| w.id == id) else { return false; };
    if matches!(&waypoint.source, FileSource::Synced { .. }) { return false; }
    *waypoint = Arc::new(draft.clone());
    true
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::domain::{AreaKind, TrackPoint, TrackSegment};
    use crate::undo::{track_properties_before, waypoint_properties_before};

    fn track(id: u64) -> Arc<Track> {
        let props = TrackProps { description: "20261122_Lisa7_3_A".into(),
            line_width: 5.0, line_color: [255, 255, 255], ..Default::default() };
        Arc::new(Track {
            id, name: props.description.clone(), color: props.line_color, props,
            visible: true, source: FileSource::New, area: None,
            segments: vec![TrackSegment { points: vec![TrackPoint {
                lon: 37.0, lat: 55.0, ele: None, time: None, hdop: None, speed_m_s: None,
            }] }].into(), needs_simplification: false, cached_points: 1, cached_distance_m: 0.0,
        })
    }

    fn waypoint(id: u64) -> Arc<Waypoint> {
        Arc::new(Waypoint {
            id, name: "Point".into(), lon: 37.0, lat: 55.0, ele: Some(12.0), time: Some(1000.0),
            symbol: None, description: None, visible: true, source: FileSource::New,
            text_color: [0, 0, 0], bg_color: [0, 255, 255], category_code: None,
            azimuth: Some(45), timezone_id: Some("Europe/Moscow".into()), utc_offset_minutes: Some(180),
        })
    }

    #[test]
    fn successful_save_preserves_provenance_and_updates_name() {
        for source in [FileSource::New,
            FileSource::File { path: "navigator/original.plt".into(), read_only: false },
            FileSource::File { path: "tracker/original.fit".into(), read_only: true },
            FileSource::Synced { path: "remote.plt".into() },
        ] {
            let mut item = track(1).as_ref().clone();
            item.source = source.clone();
            let old_name = item.name.clone();
            item.props.description = "edited".into();
            finish_track_save(&mut item);
            assert_eq!(item.source, source);
            if matches!(source, FileSource::Synced { .. }) {
                assert_eq!(item.name, old_name);
            } else {
                assert_eq!(item.name, "edited");
            }
        }
    }

    #[test]
    fn opening_draft_parses_name_without_migrating_legacy_style() {
        let original = track(1);
        let draft = track_draft(&original);
        assert_eq!(draft.date_str, "2026-11-22");
        assert_eq!(draft.callsign, "Lisa");
        assert_eq!(draft.num1, 7);
        assert_eq!(draft.num2, Some(3));
        assert_eq!(draft.suffix, "A");
        assert_eq!(draft.line_width, 5.0);
        assert_eq!(draft.line_color, [255, 255, 255]);
        assert!(original.props.date_str.is_empty());
    }

    #[test]
    fn track_draft_preserves_template_and_invalid_input_rules() {
        use TrackPropertyEdit::*;
        let mut draft = track_draft(&track(1));
        assert!(!edit_track_draft(&mut draft, Num1("bad".into())));
        assert_eq!(draft.num1, 7);
        assert!(!edit_track_draft(&mut draft, Width("bad".into())));
        assert_eq!(draft.line_width, 5.0);
        assert!(edit_track_draft(&mut draft, Num2("bad".into())));
        assert_eq!(draft.description, "20261122_Lisa7_A");
        assert!(edit_track_draft(&mut draft, Callsign("Zadacha".into())));
        assert_eq!(draft.description, "Zadacha7_20261122");
        assert_eq!(draft.line_color, [0, 0, 0]);
        assert_eq!(draft.line_width, 2.0);
        assert!(edit_track_draft(&mut draft, Description("20261123_BPLA2".into())));
        assert_eq!(draft.callsign, "BPLA");
        assert_eq!(draft.num1, 2);
    }

    #[test]
    fn ordinary_names_allow_manual_styles_but_named_tracks_reserve_colors() {
        use TrackPropertyEdit::*;
        let original = track(1);
        let mut draft = track_draft(&original);
        assert!(edit_track_draft(&mut draft, LineColor([255, 0, 255])));
        assert_eq!(draft.line_color, original.props.line_color);
        assert!(edit_track_draft(&mut draft, Description("ordinary track".into())));
        assert!(edit_track_draft(&mut draft, LineColor([0, 0, 0])));
        assert!(edit_track_draft(&mut draft, Width("4.5".into())));
        assert!(edit_track_draft(&mut draft, LineStyle(crate::domain::LineStyle::DashDot)));
        assert!(edit_track_draft(&mut draft, FillType(crate::domain::FillType::CrossHatch)));
        let mut live = vec![original];
        assert!(preview_track(&mut live, 1, &mut draft));
        assert_eq!(live[0].color, [0, 0, 0]);
        assert_eq!(live[0].props.line_width, 4.5);
        assert_eq!(live[0].props.line_style, crate::domain::LineStyle::DashDot);
        assert_eq!(live[0].props.fill_type, crate::domain::FillType::CrossHatch);
    }

    #[test]
    fn preview_shares_geometry_and_preserves_legacy_style_on_fill_edit() {
        let original = track(1);
        let other = track(2);
        let mut live = vec![original.clone(), other.clone()];
        let mut draft = track_draft(&original);
        edit_track_draft(&mut draft, TrackPropertyEdit::FillColor([3, 4, 5]));
        assert!(preview_track(&mut live, 1, &mut draft));
        assert_eq!(live[0].props.line_color, original.props.line_color);
        assert_eq!(live[0].props.line_width, original.props.line_width);
        assert_eq!(live[0].props.fill_color, [3, 4, 5]);
        assert_eq!(live[0].segments.identity(), original.segments.identity());
        assert!(Arc::ptr_eq(&live[1], &other));
        let before = track_properties_before(&live, original.as_ref().clone()).unwrap();
        assert_eq!(before[0].props, original.props);
        assert!(Arc::ptr_eq(&before[1], &other));
    }

    #[test]
    fn preview_enforces_named_styles_and_keeps_area_polygon() {
        let mut original = track(1);
        Arc::make_mut(&mut original).area = Some(AreaKind::Polygon);
        let mut draft = track_draft(&original);
        edit_track_draft(&mut draft, TrackPropertyEdit::Description("20261122_BPLA2".into()));
        edit_track_draft(&mut draft, TrackPropertyEdit::PolyType(PolyType::Line));
        let mut live = vec![original];
        assert!(preview_track(&mut live, 1, &mut draft));
        assert_eq!(draft.poly_type, PolyType::Polygon);
        assert_eq!(live[0].name, "20261122_BPLA2");
        assert_eq!(live[0].color, [255, 255, 255]);
        assert_eq!(live[0].props.line_width, 1.0);
    }

    #[test]
    fn waypoint_rules_keep_category_color_and_validate_azimuth() {
        use WaypointPropertyEdit::*;
        let mut draft = waypoint(1).as_ref().clone();
        assert!(!edit_waypoint_draft(&mut draft, Azimuth("360".into())));
        assert_eq!(draft.azimuth, Some(45));
        assert!(edit_waypoint_draft(&mut draft, Azimuth(" 359 ".into())));
        assert_eq!(draft.azimuth, Some(359));
        assert!(edit_waypoint_draft(&mut draft, Azimuth(" ".into())));
        assert_eq!(draft.azimuth, None);
        edit_waypoint_draft(&mut draft, Category { code: Some("a".into()), color: Some([1, 2, 3]) });
        assert_eq!(draft.bg_color, [1, 2, 3]);
        edit_waypoint_draft(&mut draft, BackgroundColor([4, 5, 6]));
        edit_waypoint_draft(&mut draft, Category { code: None, color: None });
        assert_eq!(draft.category_code, None);
        assert_eq!(draft.bg_color, [4, 5, 6]);
    }

    #[test]
    fn coordinate_preview_resets_elevation_and_only_moved_timezone() {
        let original = waypoint(1);
        let mut draft = original.as_ref().clone();
        assert!(!edit_waypoint_draft(&mut draft, WaypointPropertyEdit::Coordinates { lat: f64::NAN, lon: 37.0 }));
        assert_eq!(&draft, original.as_ref());
        assert!(edit_waypoint_draft(&mut draft, WaypointPropertyEdit::Coordinates { lat: 55.0, lon: 37.0 }));
        assert_eq!(draft.ele, None);
        assert_eq!(draft.utc_offset_minutes, Some(180));
        assert!(edit_waypoint_draft(&mut draft, WaypointPropertyEdit::Coordinates { lat: 56.0, lon: 38.0 }));
        assert_eq!(draft.timezone_id, None);
        assert_eq!(draft.utc_offset_minutes, None);
        assert_eq!(draft.time, original.time);
        let mut live = vec![original.clone(), waypoint(2)];
        assert!(preview_waypoint(&mut live, 1, &draft));
        let before = waypoint_properties_before(&live, original.as_ref().clone()).unwrap();
        assert_eq!(before[0].as_ref(), original.as_ref());
        assert!(Arc::ptr_eq(&before[1], &live[1]));
    }

    #[test]
    fn preview_rejects_protected_missing_and_wrong_id_objects() {
        let mut t = track(1);
        Arc::make_mut(&mut t).source = FileSource::Synced { path: "remote.plt".into() };
        let mut draft = track_draft(&t);
        draft.description = "Changed".into();
        let mut live = vec![t.clone()];
        assert!(!preview_track(&mut live, 1, &mut draft));
        assert!(!preview_track(&mut live, 2, &mut draft));
        assert!(Arc::ptr_eq(&live[0], &t));
        let mut w = waypoint(1);
        let draft = w.as_ref().clone();
        Arc::make_mut(&mut w).source = FileSource::Synced { path: "remote.wpt".into() };
        let mut live = vec![w.clone(), waypoint(2)];
        assert!(!preview_waypoint(&mut live, 1, &draft));
        assert!(!preview_waypoint(&mut live, 2, &draft));
        assert!(Arc::ptr_eq(&live[0], &w));
    }
}
