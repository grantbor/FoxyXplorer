//! Transactional waypoint editor. The saved session never sees a draft.
use std::{rc::Rc, sync::Arc};
use foxy_core::{coordinates::{format_decimal_pair, parse_search_coords}, domain::{FileSource, Waypoint}, properties::{self, WaypointPropertyEdit as Edit}, waypoint_categories};
use slint::{SharedString, VecModel};
use crate::{WaypointPropertiesWindow, desktop_properties::{parse_rgb, property_swatches, source_display}};

pub(crate) struct WaypointEdit {
    original: Arc<Waypoint>,
    preview: Arc<Waypoint>,
    invalid: u16,
    is_new: bool,
    managed_slot: bool,
    declination: f64,
}

fn color(rgb: [u8; 3]) -> slint::Color { slint::Color::from_rgb_u8(rgb[0], rgb[1], rgb[2]) }
fn hex([r,g,b]: [u8; 3]) -> SharedString { format!("#{r:02X}{g:02X}{b:02X}").into() }

fn basic_colors() -> Vec<[u8; 3]> {
    let mut colors = waypoint_categories::background_colors();
    if !colors.contains(&[0, 0, 0]) { colors.push([0, 0, 0]); }
    colors
}

pub(crate) fn install_palettes(ui: &WaypointPropertiesWindow) {
    use foxy_core::track_style::EXTENDED_TRACK_PALETTE;
    let text_colors = [[0, 0, 0], [255, 255, 255]];
    ui.set_wprop_text_palette(Rc::new(VecModel::from(property_swatches(&text_colors))).into());
    ui.set_wprop_palette(Rc::new(VecModel::from(property_swatches(&basic_colors()))).into());
    ui.set_wprop_more_colors(Rc::new(VecModel::from(property_swatches(&EXTENDED_TRACK_PALETTE))).into());
}

impl WaypointEdit {
    pub(crate) fn new(original: Arc<Waypoint>, declination: f64) -> Self {
        Self { preview: original.clone(), original, invalid: 0, is_new: false, managed_slot: false, declination }
    }
    pub(crate) fn new_draft(original: Arc<Waypoint>, declination: f64) -> Self {
        let mut edit = Self::new(original, declination);
        edit.is_new = true;
        edit
    }
    pub(crate) fn is_new(&self) -> bool { self.is_new }
    pub(crate) fn into_new(self) -> Option<Arc<Waypoint>> {
        (self.is_new && !self.readonly() && self.valid() && matches!(&self.preview.source, FileSource::New))
            .then_some(self.preview)
    }
    pub(crate) fn id(&self) -> u64 { self.original.id }
    pub(crate) fn with_managed_slot(mut self, managed_slot: bool) -> Self {
        self.managed_slot = managed_slot;
        self
    }
    pub(crate) fn readonly(&self) -> bool {
        self.managed_slot || matches!(&self.original.source, FileSource::Synced { .. })
    }
    pub(crate) fn valid(&self) -> bool { self.invalid == 0 }
    pub(crate) fn render_waypoint(&self) -> &Arc<Waypoint> { &self.preview }
    pub(crate) fn render_style(&self) -> (f64, f64, [u8; 3], [u8; 3], String) {
        (self.preview.lat, self.preview.lon, self.preview.bg_color, self.preview.text_color, self.preview.name.clone())
    }
    pub(crate) fn visual_change(&self) -> bool {
        self.preview.lat != self.original.lat || self.preview.lon != self.original.lon
            || self.preview.bg_color != self.original.bg_color || self.preview.text_color != self.original.text_color
            || self.preview.name != self.original.name
    }
    fn set_valid(&mut self, field: i32, valid: bool) {
        let bit = 1u16 << field;
        if valid { self.invalid &= !bit; } else { self.invalid |= bit; }
    }
    pub(crate) fn edit(&mut self, field: i32, value: &str) -> bool {
        if self.readonly() || !matches!(field, 0 | 1 | 4..=7) { return false; }
        let command = match field {
            0 => Some(Edit::Name(value.into())),
            1 => Some(Edit::Description(value.into())),
            4 => {
                let value = value.trim().replace(',', ".");
                (value.is_empty() || value.parse::<f64>().is_ok_and(f64::is_finite)).then_some(Edit::Elevation(value))
            }
            5 => Some(Edit::Azimuth(value.into())),
            6 => parse_rgb(value).map(Edit::BackgroundColor),
            7 => parse_rgb(value).filter(|c| *c == [0,0,0] || *c == [255,255,255]).map(Edit::TextColor),
            _ => None,
        };
        let accepted = command.is_some_and(|command| {
            properties::edit_waypoint_draft(Arc::make_mut(&mut self.preview), command)
        });
        self.set_valid(field, accepted);
        accepted
    }

    /// Validate the complete coordinate expression. Do not silently accept
    /// an older position after malformed input, or clear elevation on a no-op.
    pub(crate) fn edit_coordinates(&mut self, value: &str, grid: Option<&grid::Grid>) -> bool {
        if self.readonly() { return false; }
        let old = (self.preview.lat, self.preview.lon);
        // Preserve the exact coordinates behind the rounded display. In
        // particular, editing only longitude must not quantize latitude.
        let displayed = parse_search_coords(&format_decimal_pair(old.0, old.1), None, 0.0);
        let accepted = parse_search_coords(value, grid, self.declination)
            .is_some_and(|(mut lat, mut lon)| {
                if let Some((shown_lat, shown_lon)) = displayed {
                    if lat == shown_lat { lat = old.0; }
                    if lon == shown_lon { lon = old.1; }
                }
                if (lat, lon) == old { return true; }
                properties::edit_waypoint_draft(Arc::make_mut(&mut self.preview), Edit::Coordinates { lat, lon })
            });
        self.set_valid(2, accepted);
        if accepted && old != (self.preview.lat, self.preview.lon) {
            self.set_valid(4, true);
        }
        accepted
    }
    // Index 0 is an explicit "no category" choice; never discard an
    // unknown imported code just by opening the editor.
    pub(crate) fn category(&mut self, index: i32) -> bool {
        if self.readonly() { return false; }
        let (code, color) = if index == 0 { (None, None) } else {
            let Some(category) = index.checked_sub(1).and_then(|i| usize::try_from(i).ok())
                .and_then(|i| waypoint_categories::all().get(i)) else { return false; };
            (Some(category.code.clone()), category.color)
        };
        let accepted = properties::edit_waypoint_draft(Arc::make_mut(&mut self.preview), Edit::Category { code, color });
        if accepted && color.is_some() { self.set_valid(6, true); }
        accepted
    }
    pub(crate) fn commit(self, waypoints: &mut [Arc<Waypoint>]) -> bool {
        if self.is_new || self.readonly() || !self.valid() || self.original == self.preview { return false; }
        let Some(current) = waypoints.iter_mut().find(|w| w.id == self.id()) else { return false; };
        if !Arc::ptr_eq(current, &self.original) { return false; }
        *current = self.preview;
        true
    }
    pub(crate) fn publish(&self, ui: &WaypointPropertiesWindow) {
        let w = &self.preview;
        ui.set_prop_readonly(self.readonly());
        ui.set_wprop_new(self.is_new);
        let (name, path) = source_display(&w.source);
        ui.set_prop_source_name(name.into());
        ui.set_prop_source(path.into());
        ui.set_wprop_name(w.name.as_str().into());
        ui.set_wprop_description(w.description.as_deref().unwrap_or("").into());
        ui.set_wprop_coordinates(format_decimal_pair(w.lat, w.lon).into());
        self.publish_elevation(ui);
        ui.set_wprop_azimuth(w.azimuth.map(|v| v.to_string()).unwrap_or_default().into());
        let categories = waypoint_categories::all();
        let mut names: Vec<SharedString> = vec![(if ui.get_english() { "No category" } else { "Без категории" }).into()];
        names.extend(categories.iter().map(|c| c.name.as_str().into()));
        ui.set_wprop_categories(Rc::new(VecModel::from(names)).into());
        let index = w.category_code.as_ref().map_or(0, |code| categories.iter().position(|c| &c.code == code).map_or(-1, |i| i as i32 + 1));
        ui.set_wprop_category_index(index);
        ui.set_wprop_unknown_category(if index == -1 { w.category_code.as_deref().unwrap_or("").into() } else { "".into() });
        ui.set_wprop_bg_hex(hex(w.bg_color));
        self.publish_colors(ui);
        self.publish_error(ui);
    }
    pub(crate) fn publish_elevation(&self, ui: &WaypointPropertiesWindow) {
        ui.set_wprop_elevation(self.preview.ele.map(|v| v.to_string()).unwrap_or_default().into());
    }
    pub(crate) fn publish_colors(&self, ui: &WaypointPropertiesWindow) {
        ui.set_wprop_bg(color(self.preview.bg_color));
        ui.set_wprop_text_color(color(self.preview.text_color));
    }
    pub(crate) fn publish_category(&self, ui: &WaypointPropertiesWindow) {
        ui.set_wprop_unknown_category("".into());
        if self.preview.category_code.as_ref().and_then(|code| waypoint_categories::all().iter().find(|c| &c.code == code)).is_some_and(|c| c.color.is_some()) {
            ui.set_wprop_bg_hex(hex(self.preview.bg_color));
        }
        self.publish_colors(ui);
        self.publish_error(ui);
    }
    pub(crate) fn publish_error(&self, ui: &WaypointPropertiesWindow) {
        ui.set_prop_error(if self.valid() { "" } else if ui.get_english() { "Invalid value; correct it or cancel." } else { "Недопустимое значение; исправьте его или отмените изменения." }.into());
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn waypoint() -> Arc<Waypoint> {
        Arc::new(Waypoint { id: 8, name: "original".into(), lat: 55.0, lon: 37.0,
            ele: Some(12.0), time: Some(1000.0), symbol: Some("flag".into()), description: None,
            visible: true, source: FileSource::New, text_color: [0,0,0], bg_color: [0,255,255],
            category_code: Some("unknown".into()), azimuth: Some(45), timezone_id: Some("Europe/Moscow".into()), utc_offset_minutes: Some(180) })
    }
    #[test]
    fn waypoint_palette_uses_categories_and_shared_extended_colors() {
        use foxy_core::track_style::EXTENDED_TRACK_PALETTE;
        let basic = basic_colors();
        assert_eq!(basic.len(), 9);
        assert!(basic.starts_with(&waypoint_categories::background_colors()));
        assert_eq!(basic.last(), Some(&[0, 0, 0]));
        let original = waypoint();
        let mut edit = WaypointEdit::new(original.clone(), 0.0);
        assert!(edit.edit(7, "#FFFFFF"));
        assert!(!edit.edit(6, "#FF"));
        assert!(!edit.valid());
        for swatch in property_swatches(&EXTENDED_TRACK_PALETTE) {
            assert!(edit.edit(6, swatch.code.as_str()));
            assert!(edit.valid());
            assert_eq!(edit.render_waypoint().bg_color, parse_rgb(swatch.code.as_str()).unwrap());
            assert_eq!(edit.render_waypoint().text_color, [255, 255, 255]);
            assert_eq!(edit.render_waypoint().category_code, original.category_code);
        }
        drop(edit);
        assert_eq!(original.bg_color, [0, 255, 255]);
        assert_eq!(original.text_color, [0, 0, 0]);
    }

    #[test]
    fn new_point_keeps_invalid_coordinates_until_corrected_even_after_color_change() {
        let mut edit = WaypointEdit::new_draft(waypoint(), 0.0);
        assert!(!edit.edit_coordinates("A1 120", None));
        assert!(edit.edit(6, "#FEA305"));
        assert!(!edit.valid());
        assert!(edit.edit_coordinates("55.003099 82.948240", None));
        assert!(edit.valid());
        let created = edit.into_new().unwrap();
        assert_eq!(created.bg_color, [254, 163, 5]);
        assert_eq!(created.ele, None);
    }

    #[test]
    fn isolated_preview_and_commit_preserve_other_metadata() {
        let mut points = vec![waypoint()];
        let original = points[0].clone();
        let mut edit = WaypointEdit::new(original.clone(), 0.0);
        assert!(edit.edit(0,"new"));
        assert!(edit.edit_coordinates("56.25 37", None));
        assert!(edit.visual_change());
        assert_eq!(points[0].lat,55.0);
        assert_eq!(points[0].name,"original");
        assert_eq!(edit.render_waypoint().ele,None);
        assert_eq!(edit.render_waypoint().timezone_id,None);
        assert_eq!(edit.render_waypoint().utc_offset_minutes,None);
        assert!(edit.edit(4,"33.5"));
        assert!(edit.commit(&mut points));
        assert_eq!(points[0].name,"new");
        assert_eq!(points[0].lat,56.25);
        assert_eq!(points[0].ele,Some(33.5));
        assert_eq!(points[0].symbol,original.symbol);
        assert_eq!(points[0].time,original.time);
        assert_eq!(points[0].category_code,original.category_code);
    }
    #[test]
    fn errors_are_independent_and_noop_coordinates_keep_elevation() {
        let mut points = vec![waypoint()];
        let mut edit = WaypointEdit::new(points[0].clone(), 0.0);
        assert!(edit.edit_coordinates("55 37", None));
        assert_eq!(edit.render_waypoint().ele,Some(12.0));
        assert!(!edit.edit_coordinates("91 37", None));
        assert!(!edit.edit(5,"360"));
        assert!(edit.edit(0,"name"));
        assert!(edit.edit(5,"359"));
        assert!(!edit.valid());
        assert!(!edit.commit(&mut points));
        assert_eq!(points[0].name,"original");
        assert_eq!(points[0].azimuth,Some(45));
    }
    #[test]
    fn rounded_display_does_not_move_waypoint_or_clear_metadata() {
        let mut original = waypoint();
        let (lat, lon) = (55.511944444444445, 82.9038888888889);
        Arc::make_mut(&mut original).lat = lat;
        Arc::make_mut(&mut original).lon = lon;
        let mut points = vec![original.clone()];
        let mut edit = WaypointEdit::new(original.clone(), 0.0);
        assert!(edit.edit_coordinates("55.511944 82.903889", None));
        assert!(!edit.visual_change());
        assert!(edit.edit(0, "renamed"));
        assert!(edit.commit(&mut points));
        assert_eq!((points[0].lat, points[0].lon), (lat, lon));
        assert_eq!(points[0].ele, original.ele);
        assert_eq!(points[0].timezone_id, original.timezone_id);
        assert_eq!(points[0].utc_offset_minutes, original.utc_offset_minutes);

        let mut edit = WaypointEdit::new(points[0].clone(), 0.0);
        assert!(edit.edit_coordinates("55.511944 82.903890", None));
        assert_eq!((edit.render_waypoint().lat, edit.render_waypoint().lon), (lat, 82.903890));
        assert_eq!(edit.render_waypoint().ele, None);
        assert_eq!(edit.render_waypoint().timezone_id, None);
    }

    #[test]
    fn coordinate_formats_and_grid_projection_are_transactional() {
        let mut points = vec![waypoint()];
        let mut edit = WaypointEdit::new(points[0].clone(), 8.0);
        assert!(edit.edit_coordinates("N 55°0′ E 37°0′", None));
        assert_eq!(edit.render_waypoint().ele, Some(12.0));
        assert!(edit.edit_coordinates("55,5 37,25", None));
        assert_eq!((edit.render_waypoint().lat, edit.render_waypoint().lon), (55.5, 37.25));
        let node = grid::Node { name: "H12".into(), lat: 54.0, lon: 83.0 };
        let grid = grid::Grid { nodes: vec![node.clone()] };
        assert!(edit.edit_coordinates("h12", Some(&grid)));
        assert_eq!((edit.render_waypoint().lat, edit.render_waypoint().lon), (54.0, 83.0));
        assert!(!edit.edit_coordinates("H12 120", Some(&grid)));
        assert!(!edit.valid());
        assert!(edit.edit_coordinates("H12 120 110", Some(&grid)));
        let expected = grid::locate_observer(&node, 120.0, 110.0, 8.0);
        assert_eq!((edit.render_waypoint().lat, edit.render_waypoint().lon), expected);
        assert_eq!(points[0].lat, 55.0);
        assert!(edit.commit(&mut points));
        assert_eq!((points[0].lat, points[0].lon), expected);
    }

    #[test]
    fn unknown_declination_does_not_fall_back_to_true_bearing() {
        let node = grid::Node { name: "H12".into(), lat: 54.0, lon: 83.0 };
        let grid = grid::Grid { nodes: vec![node] };
        let mut edit = WaypointEdit::new(waypoint(), f64::NAN);
        assert!(edit.edit_coordinates("H12", Some(&grid)));
        assert!(!edit.edit_coordinates("H12 120 110", Some(&grid)));
        assert!(!edit.valid());
    }
    #[test]
    fn category_and_color_use_shared_catalog() {
        let original = waypoint();
        let mut edit = WaypointEdit::new(original.clone(), 0.0);
        let i = waypoint_categories::all().iter().position(|c| c.code == "important").unwrap();
        assert!(edit.category(i as i32 + 1));
        assert_eq!(edit.render_waypoint().category_code.as_deref(),Some("important"));
        assert_eq!(edit.render_waypoint().bg_color,[255,0,0]);
        assert!(edit.edit(6,"#123456"));
        assert!(edit.category(0));
        assert_eq!(edit.render_waypoint().category_code,None);
        assert_eq!(edit.render_waypoint().bg_color,[18,52,86]);
        assert!(edit.edit(7,"#FFFFFF"));
        assert_eq!(edit.render_waypoint().text_color,[255,255,255]);
        drop(edit);
        assert_eq!(original.category_code.as_deref(),Some("unknown"));
    }
    #[test]
    fn managed_local_waypoint_is_readonly_in_every_property_path() {
        let original = waypoint();
        let mut edit = WaypointEdit::new(original.clone(), 0.0).with_managed_slot(true);
        assert!(edit.readonly());
        for (field, value) in [(0, "new"), (1, "description"), (4, "15"),
            (5, "90"), (6, "#123456"), (7, "#FFFFFF")] {
            assert!(!edit.edit(field, value));
        }
        assert!(!edit.edit_coordinates("56 38", None));
        assert!(!edit.category(1));
        assert!(Arc::ptr_eq(edit.render_waypoint(), &original));
        let mut points = vec![original.clone()];
        assert!(!edit.commit(&mut points));
        assert!(Arc::ptr_eq(&points[0], &original));
        assert!(!WaypointEdit::new_draft(original, 0.0).readonly());
    }

    #[test]
    fn protected_and_replaced_objects_cannot_be_committed() {
        let mut protected = waypoint();
        Arc::make_mut(&mut protected).source = FileSource::Synced { path: "test.wpt".into() };
        let mut edit = WaypointEdit::new(protected.clone(), 0.0);
        assert!(edit.readonly());
        assert!(!edit.edit(0,"new"));
        assert!(!edit.category(1));
        assert!(!edit.commit(&mut [protected]));
        let mut points = vec![waypoint()];
        let mut edit = WaypointEdit::new(points[0].clone(), 0.0);
        assert!(edit.edit(0,"new"));
        Arc::make_mut(&mut points[0]).name = "replacement".into();
        assert!(!edit.commit(&mut points));
        assert_eq!(points[0].name,"replacement");
    }
}
