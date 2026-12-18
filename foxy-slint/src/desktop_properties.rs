//! Transactional Slint track properties. Only the renderer sees the preview;
//! the committed session, exports and recovery snapshots keep the original.
use std::sync::Arc;
use foxy_core::{domain::{AreaKind, FileSource, FillType, LineStyle, PolyType, Track, TrackProps}, properties::{self, TrackPropertyEdit}};
use crate::{DesktopWaypointSwatch, TrackPropertiesWindow};

pub(crate) const CALLSIGNS: [&str; 8] = ["Lisa", "Veter", "Kinolog", "BPLA", "Bort", "Zadacha", "Avtonom", "Pegas"];

const BASIC_COLORS: [[u8; 3]; 9] = [
    [255, 0, 0], [0, 0, 255], [0, 128, 0], [255, 255, 255], [0, 255, 255],
    [255, 255, 0], [255, 0, 255], [0, 255, 0], [0, 0, 0],
];

// Reuse the two-field Slint swatch model and the existing HEX edit path.
// Model construction happens once, not on each edit or palette expansion.
pub(crate) fn property_swatches(colors: &[[u8; 3]]) -> Vec<DesktopWaypointSwatch> {
    colors.iter().map(|&[r, g, b]| DesktopWaypointSwatch {
        shade: slint::Color::from_rgb_u8(r, g, b),
        code: format!("#{r:02X}{g:02X}{b:02X}").into(),
    }).collect()
}

fn basic_colors(bytes: &[u8]) -> [[u8; 3]; 9] {
    serde_json::from_slice(bytes).unwrap_or(BASIC_COLORS)
}

pub(crate) fn install_track_palettes(ui: &TrackPropertiesWindow) {
    use foxy_core::track_style::EXTENDED_TRACK_PALETTE;
    use slint::VecModel;
    use std::rc::Rc;
    let colors = track_colors();
    ui.set_track_basic_colors(Rc::new(VecModel::from(property_swatches(&colors))).into());
    ui.set_track_more_colors(Rc::new(VecModel::from(property_swatches(&EXTENDED_TRACK_PALETTE))).into());
}

pub(crate) fn track_colors() -> [[u8; 3]; 9] {
    dirs::config_dir()
        .and_then(|dir| std::fs::read(dir.join("foxy").join("palette.json")).ok())
        .map_or(BASIC_COLORS, |bytes| basic_colors(&bytes))
}

pub(crate) struct TrackEdit {
    original: Arc<Track>,
    preview: Arc<Track>,
    draft: TrackProps,
    managed_slot: bool,
}

impl TrackEdit {
    pub(crate) fn new(track: Arc<Track>) -> Self {
        let draft = properties::track_draft(&track);
        Self { original: track.clone(), preview: track, draft, managed_slot: false }
    }

    pub(crate) fn id(&self) -> u64 { self.original.id }
    pub(crate) fn with_managed_slot(mut self, managed_slot: bool) -> Self {
        self.managed_slot = managed_slot;
        self
    }
    pub(crate) fn readonly(&self) -> bool {
        self.managed_slot || matches!(&self.original.source, FileSource::Synced { .. })
    }

    pub(crate) fn edit(&mut self, edit: TrackPropertyEdit) -> bool {
        if self.readonly() { return false; }
        if self.original.area.is_some() && matches!(&edit, TrackPropertyEdit::PolyType(PolyType::Line)) {
            return false;
        }
        // Match the renderer's finite supported range; imported styles are
        // preserved unchanged unless the user explicitly edits the width.
        if let TrackPropertyEdit::Width(ref text) = edit {
            if !text.parse::<f32>().is_ok_and(|v| (1.0..=foxy_render::scene::MAX_LINE_WIDTH).contains(&v)) { return false; }
        }
        if !properties::edit_track_draft(&mut self.draft, edit) { return false; }
        let id = self.id();
        properties::preview_track(std::slice::from_mut(&mut self.preview), id, &mut self.draft)
    }

    pub(crate) fn render_track(&self) -> &Arc<Track> { &self.preview }
    pub(crate) fn render_style(&self) -> ([u8; 3], f32, LineStyle, PolyType, Option<([u8; 3], u8)>) {
        Self::style_of(&self.preview)
    }
    fn style_of(track: &Track) -> ([u8; 3], f32, LineStyle, PolyType, Option<([u8; 3], u8)>) {
        let p = &track.props;
        let poly_type = if track.area.is_some() { PolyType::Polygon } else { p.poly_type.clone() };
        let fill = (poly_type == PolyType::Polygon && p.fill_type != FillType::None)
            .then(|| (p.fill_color, (p.fill_type.opacity() * 255.0).round() as u8));
        (p.line_color, p.line_width, p.line_style.clone(), poly_type, fill)
    }
    pub(crate) fn visual_change(&self) -> bool {
        self.render_style() != Self::style_of(&self.original)
    }

    // Compare by identity as well as ID: never overwrite an object replaced
    // while the editor was open. No edit / rejected edit is not a transaction.
    pub(crate) fn commit(self, tracks: &mut [Arc<Track>]) -> bool {
        if self.readonly() || self.original.props == self.preview.props
            && self.original.name == self.preview.name && self.original.color == self.preview.color { return false; }
        let Some(current) = tracks.iter_mut().find(|t| t.id == self.id()) else { return false; };
        if !Arc::ptr_eq(current, &self.original) { return false; }
        *current = self.preview;
        true
    }

    pub(crate) fn save_snapshot(&self, tracks: &[Arc<Track>]) -> Option<Arc<Track>> {
        if self.readonly() || !tracks.iter().any(|t| Arc::ptr_eq(t, &self.original)) {
            return None;
        }
        Some(self.preview.clone())
    }

    /// Called only on successful file write, even for an unchanged draft.
    /// The original source is provenance, independent of the export path.
    pub(crate) fn commit_saved(mut self, tracks: &mut [Arc<Track>]) -> bool {
        if self.save_snapshot(tracks).is_none() { return false; }
        let Some(current) = tracks.iter_mut().find(|t| Arc::ptr_eq(t, &self.original)) else { return false; };
        properties::finish_track_save(Arc::make_mut(&mut self.preview));
        if current.props != self.preview.props || current.name != self.preview.name
            || current.color != self.preview.color {
            *current = self.preview;
        }
        true
    }

    pub(crate) fn publish(&self, ui: &TrackPropertiesWindow, edited_width: Option<&str>) {
        let p = &self.draft;
        ui.set_prop_name(p.description.as_str().into());
        ui.set_prop_date(p.date_str.as_str().into());
        ui.set_prop_callsign(p.callsign.as_str().into());
        ui.set_prop_callsign_index(CALLSIGNS.iter().position(|s| *s == p.callsign.as_str()).map_or(-1, |i| i as i32));
        ui.set_prop_num1(p.num1.to_string().into());
        ui.set_prop_num2(p.num2.map(|n| n.to_string()).unwrap_or_default().into());
        ui.set_prop_suffix(p.suffix.as_str().into());
        // Preserve a valid in-progress decimal (e.g. "2.") so that typing
        // "2.5" works. If naming rules changed the width, display that result.
        if !edited_width.is_some_and(|text| text.parse::<f32>().ok() == Some(p.line_width)) {
            ui.set_prop_width(p.line_width.to_string().into());
        }
        ui.set_prop_line_style_index(match &p.line_style {
            LineStyle::Solid => 0, LineStyle::Dash => 1, LineStyle::Dot => 2,
            LineStyle::DashDot => 3, LineStyle::DashDotDot => 4,
        });
        ui.set_prop_polygon(self.preview.area.is_some() || p.poly_type == PolyType::Polygon);
        ui.set_prop_area_kind(match &self.original.area {
            None => 0, Some(AreaKind::Circle { .. }) => 1, Some(AreaKind::Polygon) => 2,
        });
        ui.set_prop_fill_index(match &p.fill_type {
            FillType::None => 0, FillType::Solid => 1, FillType::Diagonal1 => 2,
            FillType::Diagonal2 => 3, FillType::CrossHatch => 4, FillType::DiagCross => 5,
            FillType::Horizontal => 6, FillType::Vertical => 7,
        });
        let [fr,fg,fb] = p.fill_color;
        ui.set_prop_fill_color(slint::Color::from_rgb_u8(fr,fg,fb));
        ui.set_prop_fill_hex(format!("#{fr:02X}{fg:02X}{fb:02X}").into());
        let [r,g,b] = p.line_color;
        ui.set_prop_color(slint::Color::from_rgb_u8(r,g,b));
        ui.set_prop_hex(format!("#{r:02X}{g:02X}{b:02X}").into());
        ui.set_prop_readonly(self.readonly());
        let (name, path) = source_display(&self.original.source);
        ui.set_prop_source_name(name.into());
        ui.set_prop_source(path.into());
    }
}

/// The field shows only the filename; the tooltip shows the stored path.
pub(crate) fn source_display(source: &FileSource) -> (String, String) {
    match source {
        FileSource::File { path, .. } | FileSource::Synced { path } => (
            path.file_name().unwrap_or(path.as_os_str()).to_string_lossy().into_owned(),
            path.to_string_lossy().into_owned(),
        ),
        FileSource::New => (String::new(), String::new()),
    }
}

pub(crate) fn parse_rgb(text: &str) -> Option<[u8; 3]> {
    let text = text.trim();
    let text = text.strip_prefix('#').unwrap_or(text);
    if text.len() != 6 || !text.bytes().all(|b| b.is_ascii_hexdigit()) { return None; }
    Some([u8::from_str_radix(&text[..2],16).ok()?, u8::from_str_radix(&text[2..4],16).ok()?, u8::from_str_radix(&text[4..],16).ok()?])
}

pub(crate) fn input(field: i32, value: &str) -> Option<TrackPropertyEdit> {
    use TrackPropertyEdit::*;
    Some(match field {
        0 => Description(value.into()),
        1 => Date(value.into()),
        2 if CALLSIGNS.contains(&value) => Callsign(value.into()),
        3 => Num1(value.into()),
        4 => Num2(value.into()),
        5 => Suffix(value.into()),
        6 => Width(value.into()),
        7 => LineColor(parse_rgb(value)?),
        8 => Date(foxy_services::calendar::local_date_offset(0)),
        9 => Date(foxy_services::calendar::local_date_offset(-1)),
        10 => LineStyle(match value {
            "0" => foxy_core::domain::LineStyle::Solid,
            "1" => foxy_core::domain::LineStyle::Dash,
            "2" => foxy_core::domain::LineStyle::Dot,
            "3" => foxy_core::domain::LineStyle::DashDot,
            "4" => foxy_core::domain::LineStyle::DashDotDot,
            _ => return None,
        }),
        11 => PolyType(match value {
            "0" => foxy_core::domain::PolyType::Line,
            "1" => foxy_core::domain::PolyType::Polygon,
            _ => return None,
        }),
        12 => FillColor(parse_rgb(value)?),
        13 => FillType(match value {
            "0" => foxy_core::domain::FillType::None,
            "1" => foxy_core::domain::FillType::Solid,
            "2" => foxy_core::domain::FillType::Diagonal1,
            "3" => foxy_core::domain::FillType::Diagonal2,
            "4" => foxy_core::domain::FillType::CrossHatch,
            "5" => foxy_core::domain::FillType::DiagCross,
            "6" => foxy_core::domain::FillType::Horizontal,
            "7" => foxy_core::domain::FillType::Vertical,
            _ => return None,
        }),
        _ => return None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    fn track() -> Arc<Track> {
        Arc::new(Track { id: 7, name: "ordinary".into(), color: [255,0,0], visible: true,
            segments: vec![].into(), source: FileSource::New,
            props: TrackProps { description: "ordinary".into(), ..Default::default() }, area: None,
            needs_simplification: false, cached_points: 0, cached_distance_m: 0.0 })
    }
    #[test]
    fn track_palette_preserves_order_hex_and_custom_defaults() {
        use foxy_core::track_style::EXTENDED_TRACK_PALETTE;
        let mut custom = BASIC_COLORS;
        custom[0] = [1, 2, 15];
        assert_eq!(basic_colors(&serde_json::to_vec(&custom).unwrap()), custom);
        assert_eq!(basic_colors(b"[]"), BASIC_COLORS);
        assert_eq!(basic_colors(b"malformed"), BASIC_COLORS);
        assert_eq!(property_swatches(&custom)[0].code.as_str(), "#01020F");
        let extended = property_swatches(&EXTENDED_TRACK_PALETTE);
        assert_eq!(extended.len(), 6 * 10);
        for (swatch, rgb) in extended.iter().zip(EXTENDED_TRACK_PALETTE) {
            assert_eq!(parse_rgb(swatch.code.as_str()), Some(rgb));
        }
    }

    #[test]
    fn track_palette_separates_line_and_fill_and_cancel_discards_preview() {
        use foxy_core::track_style::EXTENDED_TRACK_PALETTE;
        let source = track();
        let original = source.props.clone();
        let mut edit = TrackEdit::new(source.clone());
        let colors = property_swatches(&EXTENDED_TRACK_PALETTE);
        for (field, index) in [(7, 0usize), (12, 59)] {
            assert!(edit.edit(input(field, colors[index].code.as_str()).unwrap()));
        }
        assert!(edit.edit(input(11, "1").unwrap()));
        assert_eq!(edit.render_track().props.line_color, EXTENDED_TRACK_PALETTE[0]);
        assert_eq!(edit.render_track().props.fill_color, EXTENDED_TRACK_PALETTE[59]);
        assert!(edit.edit(input(11, "0").unwrap()));
        assert!(edit.render_style().4.is_none());
        drop(edit);
        assert_eq!(source.props, original);
    }

    #[test]
    fn track_palette_respects_named_line_color_without_locking_fill() {
        let mut edit = TrackEdit::new(track());
        assert!(edit.edit(input(0, "20261204_Veter2").unwrap()));
        assert!(edit.edit(input(11, "1").unwrap()));
        assert!(edit.edit(input(7, "#0000FF").unwrap()));
        assert!(edit.edit(input(12, "#0000FF").unwrap()));
        assert_eq!(edit.render_track().props.line_color, [255, 0, 255]);
        assert_eq!(edit.render_track().props.fill_color, [0, 0, 255]);
    }

    #[test]
    fn properties_save_commits_name_but_keeps_original_source() {
        for read_only in [false, true] {
            let source = FileSource::File { path: "navigator/original.plt".into(), read_only };
            let mut tracks = vec![track()];
            Arc::make_mut(&mut tracks[0]).source = source.clone();
            let mut edit = TrackEdit::new(tracks[0].clone());
            assert!(edit.edit(TrackPropertyEdit::Description("saved".into())));
            let snapshot = edit.save_snapshot(&tracks).unwrap();
            assert_eq!(snapshot.name, "saved");
            assert_eq!(snapshot.source, source);
            assert_eq!(tracks[0].name, "ordinary");
            assert!(edit.commit_saved(&mut tracks));
            assert_eq!(tracks[0].name, "saved");
            assert_eq!(tracks[0].source, source);
            assert_eq!(tracks[0].id, 7);
        }
    }

    #[test]
    fn properties_save_unchanged_new_and_area_source() {
        let mut tracks = vec![track()];
        let before = tracks[0].clone();
        assert!(TrackEdit::new(tracks[0].clone()).commit_saved(&mut tracks));
        assert!(Arc::ptr_eq(&before, &tracks[0]));
        assert_eq!(tracks[0].source, FileSource::New);
        let source = FileSource::File { path: "original.plt".into(), read_only: true };
        Arc::make_mut(&mut tracks[0]).source = source.clone();
        Arc::make_mut(&mut tracks[0]).area = Some(AreaKind::Polygon);
        assert!(TrackEdit::new(tracks[0].clone()).commit_saved(&mut tracks));
        assert_eq!(tracks[0].source, source);
        assert!(matches!(&tracks[0].area, Some(AreaKind::Polygon)));
    }

    #[test]
    fn properties_save_rejects_stale_and_protected_objects() {
        let mut tracks = vec![track()];
        let edit = TrackEdit::new(tracks[0].clone());
        Arc::make_mut(&mut tracks[0]).name = "replacement".into();
        assert!(edit.save_snapshot(&tracks).is_none());
        assert!(!edit.commit_saved(&mut tracks));
        Arc::make_mut(&mut tracks[0]).source = FileSource::Synced { path: "remote.gpx".into() };
        let edit = TrackEdit::new(tracks[0].clone());
        assert!(edit.save_snapshot(&tracks).is_none());
        assert!(!edit.commit_saved(&mut tracks));
    }

    #[test]
    fn source_field_separates_filename_and_stored_path() {
        let path = std::path::PathBuf::from("navigator").join("original.plt");
        let expected = ("original.plt".to_string(), path.to_string_lossy().into_owned());
        assert_eq!(source_display(&FileSource::File { path: path.clone(), read_only: true }), expected);
        assert_eq!(source_display(&FileSource::Synced { path }), expected);
        assert_eq!(source_display(&FileSource::New), (String::new(), String::new()));
    }

    #[test]
    fn preview_is_isolated_and_commit_is_explicit() {
        let mut tracks = vec![track()];
        let mut edit = TrackEdit::new(tracks[0].clone());
        assert!(edit.edit(TrackPropertyEdit::Description("new".into())));
        assert_eq!(edit.render_track().name, "new");
        assert_eq!(tracks[0].name, "ordinary");
        drop(edit);
        assert_eq!(tracks[0].name, "ordinary");
        let mut edit = TrackEdit::new(tracks[0].clone());
        assert!(edit.edit(TrackPropertyEdit::Description("new".into())));
        assert!(edit.commit(&mut tracks));
        assert_eq!(tracks[0].name, "new");
        assert_eq!(tracks[0].id, 7);
    }
    #[test]
    fn line_style_preview_and_commit_are_separate() {
        let mut tracks = vec![track()];
        let original = tracks[0].props.line_style.clone();
        let mut edit = TrackEdit::new(tracks[0].clone());
        assert!(edit.edit(input(10,"3").unwrap()));
        assert!(edit.visual_change());
        assert_eq!(edit.render_track().props.line_style, LineStyle::DashDot);
        assert_eq!(tracks[0].props.line_style, original);
        drop(edit);
        assert_eq!(tracks[0].props.line_style, original);
        let mut edit = TrackEdit::new(tracks[0].clone());
        assert!(edit.edit(input(10,"4").unwrap()));
        assert!(edit.commit(&mut tracks));
        assert_eq!(tracks[0].props.line_style, LineStyle::DashDotDot);
        assert!(input(10,"5").is_none());
    }
    #[test]
    fn polygon_fill_preview_preserves_geometry_and_original() {
        let mut tracks = vec![track()];
        let identity = tracks[0].segments.identity();
        let mut edit = TrackEdit::new(tracks[0].clone());
        assert!(edit.edit(input(11,"1").unwrap()));
        assert!(edit.edit(input(12,"#123456").unwrap()));
        assert!(edit.edit(input(13,"4").unwrap()));
        assert!(edit.visual_change());
        assert_eq!(edit.render_track().props.fill_type, FillType::CrossHatch);
        assert_eq!(tracks[0].props.poly_type, PolyType::Line);
        assert_eq!(edit.render_track().segments.identity(), identity);
        drop(edit);
        assert_eq!(tracks[0].props.fill_type, FillType::None);
        let mut edit = TrackEdit::new(tracks[0].clone());
        assert!(edit.edit(input(11,"1").unwrap()));
        assert!(edit.edit(input(12,"#123456").unwrap()));
        assert!(edit.edit(input(13,"7").unwrap()));
        assert!(edit.commit(&mut tracks));
        assert_eq!(tracks[0].props.fill_type, FillType::Vertical);
        assert_eq!(tracks[0].props.fill_color, [18,52,86]);
        assert_eq!(tracks[0].segments.identity(), identity);
    }
    #[test]
    fn area_cannot_be_converted_to_line_in_properties() {
        let mut t = track();
        Arc::make_mut(&mut t).area = Some(AreaKind::Circle { center_lon: 0.0, center_lat: 0.0, radius_m: 100.0 });
        Arc::make_mut(&mut t).props.poly_type = PolyType::Polygon;
        let mut edit = TrackEdit::new(t.clone());
        assert!(!edit.edit(input(11,"0").unwrap()));
        assert!(edit.edit(input(13,"1").unwrap()));
        let mut tracks = vec![t];
        assert!(edit.commit(&mut tracks));
        assert_eq!(tracks[0].props.poly_type, PolyType::Polygon);
        assert!(matches!(&tracks[0].area, Some(AreaKind::Circle { radius_m, .. }) if *radius_m == 100.0));
        assert!(input(13,"8").is_none());
        assert!(input(12,"bad").is_none());
    }
    #[test]
    fn no_op_and_stale_editor_do_not_overwrite() {
        let mut tracks = vec![track()];
        assert!(!TrackEdit::new(tracks[0].clone()).commit(&mut tracks));
        let mut edit = TrackEdit::new(tracks[0].clone());
        assert!(edit.edit(TrackPropertyEdit::Description("new".into())));
        tracks[0] = track();
        assert!(!edit.commit(&mut tracks));
    }
    #[test]
    fn wide_width_preview_commits_without_touching_source_geometry() {
        let mut tracks=vec![track()];
        let original=tracks[0].clone();
        let mut edit=TrackEdit::new(original.clone());
        for width in ["9", "12.5", "64", "256"] {
            assert!(edit.edit(TrackPropertyEdit::Width(width.into())));
            assert_eq!(edit.render_track().props.line_width,width.parse::<f32>().unwrap());
            assert_eq!(edit.render_track().segments.identity(),original.segments.identity());
            assert!(Arc::ptr_eq(&tracks[0],&original));
        }
        assert!(!edit.edit(TrackPropertyEdit::Width("256.1".into())));
        assert!(edit.commit(&mut tracks));
        assert_eq!(tracks[0].props.line_width,256.0);
        assert_eq!(tracks[0].segments.identity(),original.segments.identity());
        assert_eq!(tracks[0].source,original.source);
    }

    #[test]
    fn managed_slot_properties_are_read_only_even_with_local_source() {
        let original=track();
        let mut tracks=vec![original.clone()];
        let mut edit=TrackEdit::new(original.clone()).with_managed_slot(true);
        assert!(edit.readonly());
        assert!(!edit.edit(TrackPropertyEdit::Width("12.5".into())));
        assert!(!edit.edit(TrackPropertyEdit::Description("changed".into())));
        assert!(edit.save_snapshot(&tracks).is_none());
        assert!(!edit.commit(&mut tracks));
        assert!(!TrackEdit::new(original.clone()).with_managed_slot(true).commit_saved(&mut tracks));
        assert!(Arc::ptr_eq(&tracks[0],&original));
    }

    #[test]
    fn protected_and_invalid_inputs_are_rejected() {
        let mut t = track();
        Arc::make_mut(&mut t).source = FileSource::Synced { path: "test.plt".into() };
        let mut edit = TrackEdit::new(t.clone());
        assert!(!edit.edit(TrackPropertyEdit::Description("new".into())));
        assert!(!edit.commit(&mut [t]));
        let mut edit = TrackEdit::new(track());
        for width in ["NaN", "inf", "0", "257", "bad"] {
            assert!(!edit.edit(TrackPropertyEdit::Width(width.into())));
        }
        assert!(edit.edit(TrackPropertyEdit::Width("4.5".into())));
        assert_eq!(edit.render_track().props.line_width,4.5);
        assert_eq!(parse_rgb("#12abFF"), Some([18,171,255]));
        for value in ["#fff", "12345x", "\u{0430}1234", "#12345678"] { assert_eq!(parse_rgb(value), None); }
    }
}
