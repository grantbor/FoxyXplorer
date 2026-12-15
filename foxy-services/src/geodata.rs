//! Production geodata import/export using the shared domain model.
use std::path::Path;
use foxy_core::domain::{
    Track, TrackPoint, TrackSegment, Waypoint, FileSource, TrackProps,
    PolyType, FillType, LineStyle, recompute_track_stats,
};
use foxy_core::track_style::{detect_callsign, parse_named_track, imported_track_color, enforce_named_track_style};
use std::path::PathBuf;


/// Codec and file errors, with typed cases for caller-localized messages.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Error {
    Message(String),
    UnsupportedInput(PathBuf),
    UnsupportedOutput(String),
    WptRowCount,
    WptCategory(String),
    WptExportCount { expected: usize, actual: usize },
    FitTrackCount,
    PltWaypoints,
    PltTrackCount,
    WptTracks,
}

impl From<String> for Error {
    fn from(message: String) -> Self { Self::Message(message) }
}

impl std::fmt::Display for Error {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Message(message) => f.write_str(message),
            Self::UnsupportedInput(path) => write!(f, "Unsupported file format: {}", path.display()),
            Self::UnsupportedOutput(format) => write!(f, "Format {format} is not supported for saving"),
            Self::WptRowCount => f.write_str("WPT row count does not match waypoint count"),
            Self::WptCategory(category) => write!(f, "Unsupported WPT category code: {category}"),
            Self::WptExportCount { expected, actual } => write!(f, "WPT export expected {expected} waypoints, got {actual}"),
            Self::FitTrackCount => f.write_str("FIT export requires exactly one selected track"),
            Self::PltWaypoints => f.write_str("Format PLT does not support waypoints"),
            Self::PltTrackCount => f.write_str("Format PLT support only one track per file"),
            Self::WptTracks => f.write_str("Format WPT does not support tracks"),
        }
    }
}

impl std::error::Error for Error {}

#[derive(Debug, Clone)]
pub struct LoadedContent {
    pub tracks: Vec<Track>,
    pub waypoints: Vec<Waypoint>,
    pub notes: Vec<String>,
    /// Only Locations FIT points may be filtered against the loaded kit grid.
    pub is_fit_locations: bool,
}

impl LoadedContent {
    /// FIT Locations: remove the same grid-node names as Wiki-WPT import.
    /// With no kit grid (or for any other file type), keep all waypoints.
    pub fn strip_locations_grid_nodes(&mut self, grid: Option<&grid::Grid>) -> usize {
        match (self.is_fit_locations, grid) {
            (true, Some(grid)) => crate::wiki::strip_grid_nodes(
                &mut self.waypoints, grid, |waypoint| &waypoint.name,
            ),
            _ => 0,
        }
    }
}



fn next_color(idx: usize) -> [u8; 3] {
    const PALETTE: [[u8; 3]; 8] = [
        [220, 60, 60],   // red
        [60, 120, 220],  // blue
        [60, 180, 80],   // green
        [220, 160, 40],  // orange
        [160, 60, 200],  // purple
        [40, 180, 180],  // teal
        [220, 100, 160], // pink
        [130, 130, 130], // gray
    ];
    PALETTE[idx % PALETTE.len()]
}

fn parse_gpx_color(s: &str) -> Option<[u8; 3]> {
    let s = s.trim().to_lowercase();
    match s.as_str() {
        "red" => Some([255, 0, 0]),
        "green" => Some([0, 255, 0]),
        "blue" => Some([0, 0, 255]),
        "magenta" => Some([255, 0, 255]),
        "cyan" => Some([0, 255, 255]),
        "yellow" => Some([255, 255, 0]),
        "black" => Some([0, 0, 0]),
        "white" => Some([255, 255, 255]),
        _ => {
            if s.starts_with('#') && s.len() == 7 && s.as_bytes()[1..].iter().all(u8::is_ascii_hexdigit) {
                let r = u8::from_str_radix(&s[1..3], 16).ok()?;
                let g = u8::from_str_radix(&s[3..5], 16).ok()?;
                let b = u8::from_str_radix(&s[5..7], 16).ok()?;
                Some([r, g, b])
            } else {
                None
            }
        }
    }
}

/// Ozi BGR -> RGB
fn ozi_to_rgb(c: u32) -> [u8; 3] {
    [(c & 0xFF) as u8, ((c >> 8) & 0xFF) as u8, ((c >> 16) & 0xFF) as u8]
}

/// RGB -> Ozi BGR
fn rgb_to_ozi(c: [u8; 3]) -> u32 {
    (c[0] as u32) | ((c[1] as u32) << 8) | ((c[2] as u32) << 16)
}



// Ozi WPT field 5 is a UTC instant. Field 25 stores the offset (minutes)
// of the RECORDING LOCATION, not the local timezone of this computer.
// For GPX with Z timestamps, coordinates are used to infer the IANA region.
// Explicit field-25 offsets from imported WPTs are retained unchanged.

pub fn load_user_file(path: &Path, next_id: &mut u64) -> Result<LoadedContent, Error> {
    let bytes = std::fs::read(path).map_err(|e| format!("{}: {e}", path.display()))?;
    let ext = path.extension().and_then(|s| s.to_str()).map(|s| s.to_lowercase()).unwrap_or_default();


    let mut wpt_record_lines = Vec::new();
    let (is_read_only, data, is_fit_locations) = match ext.as_str() {
        "gpx" => (true, geoio::gpx::read(&bytes), false),
        "plt" => (false, geoio::plt::read(&bytes), false),
        "ms" => (false, geoio::ms::read(&bytes), false),
        "wpt" => {
            let (data, lines) = geoio::wpt::read_with_record_lines(&bytes)
                .map_err(|e| format!("{}: {e}", path.display()))?;
            wpt_record_lines = lines;
            (false, Ok(data), false)
        }
        "kml" | "klm" => (false, geoio::kml::read(&bytes), false),
        "trk" => (true, geoio::trk::read(&bytes), false),
        "fit" => {
            let (data, kind) = geoio::fit::read_with_kind(&bytes)
                .map_err(|e| format!("{}: {e}", path.display()))?;
            (true, Ok(data), kind == geoio::fit::FileKind::Locations)
        }
        _ => return Err(Error::UnsupportedInput(path.to_path_buf())),
    };

    let gd = data.map_err(|e| format!("{}: {e}", path.display()))?;

    let mut tracks = Vec::new();
    for (i, t) in gd.tracks.into_iter().enumerate() {

        let mut segments = Vec::new();
        for seg in t.segments {
            let points = seg.into_iter().map(|p| TrackPoint {
                lon: p.lon,
                lat: p.lat,
                ele: p.ele_m,
                time: p.time,
                hdop: p.hdop,
                speed_m_s: p.speed_m_s,
            }).collect();
            segments.push(TrackSegment { points });
        }

        let line_style = match t.style.kind {
            0 => LineStyle::Solid,
            1 => LineStyle::Dash,
            2 => LineStyle::Dot,
            3 => LineStyle::DashDot,
            4 => LineStyle::DashDotDot,
            _ => LineStyle::Solid,
        };

        let fill_type = match t.style.fill_style {
            0 => FillType::Solid,
            1 => FillType::None,
            2 => FillType::Diagonal1,
            3 => FillType::Diagonal2,
            4 => FillType::CrossHatch,
            5 => FillType::DiagCross,
            6 => FillType::Horizontal,
            7 => FillType::Vertical,
            _ => FillType::None,
        };

        let poly_type = match t.style.poly_flag {
            10 | 20 => PolyType::Polygon,
            _ => PolyType::Line,
        };

        let fill_color = ozi_to_rgb(t.style.fill_color);

        let name = if t.name.is_empty() && ext == "trk" {
            path.file_stem().unwrap_or_default().to_string_lossy().into_owned()
        } else if t.name.is_empty() {
            format!("{}: trk#{}", path.file_stem().unwrap_or_default().to_string_lossy(), i + 1)
        } else {
            t.name
        };

        let callsign = parse_named_track(&name)
            .map(|named| named.callsign)
            .or_else(|| detect_callsign(&name)).unwrap_or_default();

        let source_color = if let Some(c) = t.gpx_color.as_deref().and_then(parse_gpx_color) {
            c
        } else if t.style.color != 0 {
            ozi_to_rgb(t.style.color)
        } else {
            next_color(i)
        };
        let color = imported_track_color(&callsign, source_color);

        let mut track = Track {
            id: *next_id,
            name: name.clone(),
            color,
            visible: true,
            segments: segments.into(),
            source: FileSource::File { path: path.to_path_buf(), read_only: is_read_only },
            area: None, needs_simplification: ext != "plt", cached_points: 0,
            cached_distance_m: 0.0,
            props: TrackProps {
                description: name,
                callsign,
                line_color: color,
                line_style,
                fill_type,
                fill_color,
                line_width: t.style.width as f32,
                poly_type,
                ..Default::default()
            },
        };
        // Enforce naming-template rules even when the track was never renamed here.
        enforce_named_track_style(&mut track.props);
        track.color = track.props.line_color;
        recompute_track_stats(&mut track);
        tracks.push(track);
        *next_id += 1;
    }

    // geoio читает стандартные WPT-поля. Специальные поля 22/23 (category/:azimuth)
    // восстанавливаем из тех же строк, которые принял основной парсер WPT.
    let wpt_extras = if ext == "wpt" { read_wpt_extras_for_lines(&bytes, &wpt_record_lines) } else { Vec::new() };
    let mut waypoints = Vec::new();
    for (i, mut w) in gd.waypoints.into_iter().enumerate() {
        if w.name.is_empty() {
            w.name = format!("{}: wp#{}", path.file_stem().unwrap_or_default().to_string_lossy(), i + 1);
        }
        waypoints.push(imported_waypoint(w, *next_id,
            FileSource::File { path: path.to_path_buf(), read_only: is_read_only },
            wpt_extras.get(i).cloned().unwrap_or_default()));
        *next_id += 1;
    }

    Ok(LoadedContent {
        tracks,
        waypoints,
        notes: gd.warnings,
        is_fit_locations,
    })
}

// Keep duplicate comparison and actual loading on the same conversion path.
fn imported_waypoint(w: geoio::Waypoint, id: u64, source: FileSource,
    (category_code, azimuth, stored_offset): (Option<String>, Option<u16>, Option<i32>)) -> Waypoint {
    // Region is inferred at the instant of recording, including historical DST.
    // An explicit WPT offset takes precedence; it never shifts the UTC instant.
    let inferred = w.time.and_then(|utc| crate::timezones::at(w.lon, w.lat, utc));
    Waypoint {
        id, name: w.name, lon: w.lon, lat: w.lat, ele: w.ele_m, time: w.time,
        symbol: None,
        description: if w.description.is_empty() { None } else { Some(w.description) },
        visible: true, source, text_color: w.text_color, bg_color: w.bg_color,
        category_code, azimuth,
        timezone_id: inferred.as_ref().map(|(name, _)| name.clone()),
        utc_offset_minutes: stored_offset.or_else(|| inferred.map(|(_, offset)| offset)),
    }
}

// Keep conversion of coordinates and optional measurements identical across
// exporters. Format-specific names, colors and metadata stay in each writer.
fn export_segments(track: &Track) -> Vec<Vec<geoio::TrackPoint>> {
    track.segments.iter().map(|seg| seg.points.iter().map(|p| geoio::TrackPoint {
        lat: p.lat,
        lon: p.lon,
        ele_m: p.ele,
        time: p.time,
        hdop: p.hdop,
        speed_m_s: p.speed_m_s,
    }).collect()).collect()
}

fn export_waypoint(w: &Waypoint) -> geoio::Waypoint {
    geoio::Waypoint {
        name: w.name.clone(),
        lon: w.lon,
        lat: w.lat,
        ele_m: w.ele,
        time: w.time,
        description: w.description.clone().unwrap_or_default(),
        text_color: w.text_color,
        bg_color: w.bg_color,
    }
}

fn export_geodata(tracks: &[&Track], waypoints: &[&Waypoint], include_color: bool) -> geoio::GeoData {
    geoio::GeoData {
        tracks: tracks.iter().map(|t| geoio::Track {
            name: t.name.clone(),
            segments: export_segments(t),
            gpx_color: if include_color && t.color != [0, 0, 0] {
                Some(format!("#{:02X}{:02X}{:02X}", t.color[0], t.color[1], t.color[2]))
            } else { None },
            ..Default::default()
        }).collect(),
        waypoints: waypoints.iter().map(|w| export_waypoint(w)).collect(),
        ..Default::default()
    }
}

pub fn save_gpx(tracks: &[&Track], waypoints: &[&Waypoint], path: &Path) -> Result<(), Error> {
    let gd = export_geodata(tracks, waypoints, true);
    let xml = geoio::gpx::write(&gd);
    crate::atomic_write::write(path, xml).map_err(|e| Error::Message(format!("{}: {e}", path.display())))
}


fn ozi_hack(s: &str) -> String {
    s.replace('С', "C").replace('с', "c")
}

/// Canonical spelling of a WPT name on disk after Ozi translation,
/// CSV field escaping, and the parser's whitespace trimming.
/// Used for WPT duplicate comparison and Append; Save WPT remains unchanged.
pub fn wpt_stored_name(name: &str) -> String {
    ozi_hack(name).chars()
        .map(|c| if c == ',' { ';' } else if c.is_control() { ' ' } else { c })
        .collect::<String>().trim().to_owned()
}

pub fn save_plt(track: &Track, path: &Path) -> Result<(), Error> {
    let mut geo_track = geoio::Track {
        name: ozi_hack(&track.props.description),
        segments: export_segments(track),
        ..Default::default()
    };

    geo_track.style.kind = match track.props.line_style {
        LineStyle::Solid      => 0,
        LineStyle::Dash       => 1,
        LineStyle::Dot        => 2,
        LineStyle::DashDot    => 3,
        LineStyle::DashDotDot => 4,
    };

    geo_track.style.poly_flag = if track.props.poly_type == PolyType::Polygon {
        10
    } else {
        0
    };

    if track.props.poly_type == PolyType::Polygon {
        geo_track.style.fill_style = match track.props.fill_type {
            FillType::Solid       => 0,
            FillType::None        => 1,
            FillType::Diagonal1   => 2,
            FillType::Diagonal2   => 3,
            FillType::CrossHatch  => 4,
            FillType::DiagCross   => 5,
            FillType::Horizontal  => 6,
            FillType::Vertical    => 7,
        };
    } else {
        geo_track.style.fill_style = 1;
    }
    geo_track.style.fill_color = rgb_to_ozi(track.props.fill_color);
    geo_track.style.color = rgb_to_ozi(track.props.line_color);
    geo_track.style.width = track.props.line_width as u32;

    let bytes = geoio::plt::write(&geo_track, geoio::text::Encoding::Cp1251);
    crate::atomic_write::write(path, bytes).map_err(|e| Error::Message(format!("{}: {e}", path.display())))
}

pub fn save_kml(tracks: &[&Track], waypoints: &[&Waypoint], path: &Path) -> Result<(), Error> {
    let gd = export_geodata(tracks, waypoints, true);
    let xml = geoio::kml::write(&gd);
    crate::atomic_write::write(path, xml).map_err(|e| Error::Message(format!("{}: {e}", path.display())))
}


// Дополнительные поля WPT (индексы начинаются с нуля):
// 22 — category code; 23 — :azimuth; 24 — UTC offset in minutes.
// Field 24 is metadata for display and MUST NOT shift timestamp in field 4.
fn read_wpt_extras_for_lines(bytes: &[u8], record_lines: &[usize]) -> Vec<(Option<String>, Option<u16>, Option<i32>)> {
    let text = geoio::text::decode(bytes);
    let mut accepted = record_lines.iter().copied().peekable();
    text.lines().skip(4).enumerate()
        .filter_map(|(index, line)| {
            if accepted.peek().copied() != Some(index) { return None; }
            accepted.next();
            let fields: Vec<&str> = line.split(',').map(str::trim).collect();
            let field = |index: usize| fields.get(index).copied();
            let category = field(22).filter(|s| !s.is_empty()).map(str::to_string);
            let azimuth = field(23)
                .and_then(|s| s.strip_prefix(':'))
                .and_then(|s| s.parse::<u16>().ok())
                .filter(|v| *v <= 359);
            let offset = field(24)
                .and_then(|s| s.parse::<i32>().ok())
                .filter(|minutes| (-840..=840).contains(minutes));
            Some((category, azimuth, offset))
        })
        .collect()
}

#[cfg(test)]
fn read_wpt_extras(bytes: &[u8]) -> Vec<(Option<String>, Option<u16>, Option<i32>)> {
    let (_, lines) = geoio::wpt::read_with_record_lines(bytes).unwrap();
    read_wpt_extras_for_lines(bytes, &lines)
}

/// Дополняем результат стандартного CP1251-экспорта geoio без перекодирования.
/// Не переписываем базовые поля, чтобы не нарушать сохранение WPT и Append.
fn add_wpt_extras(bytes: Vec<u8>, waypoints: &[&Waypoint]) -> Result<Vec<u8>, Error> {
    // Offset in field 25 must be written even when there is no category/azimuth.
    if waypoints.is_empty() { return Ok(bytes); }

    let mut output = Vec::with_capacity(bytes.len() + waypoints.len() * 20);
    let mut count = 0usize;
    for (line_index, raw_line) in bytes.split_inclusive(|b| *b == b'\n').enumerate() {
        if line_index < 4 {
            output.extend_from_slice(raw_line);
            continue;
        }
        let (content, ending): (&[u8], &[u8]) = if let Some(s) = raw_line.strip_suffix(b"\r\n") {
            (s, b"\r\n")
        } else if let Some(s) = raw_line.strip_suffix(b"\n") {
            (s, b"\n")
        } else {
            (raw_line, b"")
        };

        let mut fields: Vec<Vec<u8>> = content.split(|b| *b == b',').map(|s| s.to_vec()).collect();
        let has_record_number = fields.first().and_then(|s| std::str::from_utf8(s).ok())
            .and_then(|s| s.trim().parse::<usize>().ok()).is_some();
        if !has_record_number {
            output.extend_from_slice(raw_line);
            continue;
        }
        let waypoint = waypoints.get(count).ok_or(Error::WptRowCount)?;
        // Standard WPT field 25 holds the timezone offset in minutes.
        // If geoio omitted category/azimuth columns, insert them before field 25.
        if fields.len() < 25 {
            let final_field = fields.pop().unwrap_or_default();
            fields.resize(24, Vec::new());
            fields.push(final_field);
        }
        let category = waypoint.category_code.as_deref().unwrap_or("");
        if !category.is_ascii() || category.contains(',') || category.contains('\r') || category.contains('\n') {
            return Err(Error::WptCategory(category.to_owned()));
        }
        fields[22] = category.as_bytes().to_vec();
        fields[23] = waypoint.azimuth.map(|v| format!(":{v}").into_bytes()).unwrap_or_default();
        // Keep field 5 (UTC datetime) intact. Field 25 is *recording* time zone.
        // Prefer imported metadata (especially when appending to an existing WPT).
        if let Some(utc) = waypoint.time.filter(|t| t.is_finite()) {
            let offset = waypoint.utc_offset_minutes
                .or_else(|| waypoint.timezone_id.as_deref()
                    .and_then(|name| crate::timezones::offset_for_zone(name, utc)))
                .or_else(|| crate::timezones::at(waypoint.lon, waypoint.lat, utc)
                    .map(|(_, minutes)| minutes));
            // Never substitute this computer's local time zone on lookup failure.
            fields[24] = offset.map(|minutes| minutes.to_string().into_bytes())
                .unwrap_or_default();
        }
        for (index, field) in fields.iter().enumerate() {
            if index > 0 { output.push(b','); }
            output.extend_from_slice(field);
        }
        output.extend_from_slice(ending);
        count += 1;
    }
    if count != waypoints.len() {
        return Err(Error::WptExportCount { expected: waypoints.len(), actual: count });
    }
    Ok(output)
}

#[cfg(test)]
mod track_template_import_tests {
    use super::*;

    #[test]
    fn airborne_gpx_and_plt_keep_the_three_allowed_colors() {
        let dir = tempfile::tempdir().unwrap();
        let mut next_id = 1;
        for callsign in ["BPLA", "Bort"] {
            for (name, color) in [("White", [255, 255, 255]),
                ("Cyan", [0, 255, 255]), ("Yellow", [255, 255, 0])]
            {
                let gpx = dir.path().join("track.gpx");
                std::fs::write(&gpx, format!(r#"<gpx version="1.1"><trk><name>20261122_{callsign}7</name><extensions><DisplayColor>{name}</DisplayColor></extensions><trkseg><trkpt lat="55" lon="83"/></trkseg></trk></gpx>"#)).unwrap();
                let plt = dir.path().join("track.plt");
                std::fs::write(&plt, format!("OziExplorer Track Point File Version 2.1\nWGS 84\nAltitude is in Feet\nReserved 3\n0,2,{},20261122_{callsign}7,0,0,2,0,-1,0\n1\n55,83,1,-777,0\n", rgb_to_ozi(color))).unwrap();
                for path in [&gpx, &plt] {
                    let before = std::fs::read(path).unwrap();
                    let content = load_user_file(path, &mut next_id).unwrap();
                    let track = &content.tracks[0];
                    assert_eq!(track.color, color);
                    assert_eq!(track.props.line_color, color);
                    assert_eq!(track.props.line_width, 1.0);
                    assert_eq!(std::fs::read(path).unwrap(), before);
                }
            }
        }
    }
}

#[cfg(test)]
mod fit_locations_grid_tests {
    use super::*;

    fn waypoint(name: &str, id: u64) -> Waypoint {
        Waypoint {
            id, name: name.into(), lon: 83.0, lat: 55.0, ele: None,
            time: None, symbol: None, description: None, visible: true,
            source: FileSource::New, text_color: [0, 0, 0], bg_color: [0, 255, 255],
            category_code: None, azimuth: None, timezone_id: None, utc_offset_minutes: None,
        }
    }

    fn content(is_fit_locations: bool) -> LoadedContent {
        LoadedContent {
            tracks: Vec::new(), notes: Vec::new(), is_fit_locations,
            waypoints: vec![waypoint("A10", 1), waypoint("0001", 2),
                waypoint("h12", 3), waypoint("Лагерь", 4), waypoint("A99", 5)],
        }
    }

    #[test]
    fn filters_locations_only_with_loaded_grid() {
        let grid = grid::Grid { nodes: vec![
            grid::Node { name: "A10".into(), lat: 55.0, lon: 83.0 },
            grid::Node { name: "H12".into(), lat: 55.1, lon: 83.1 },
        ] };
        let mut locations = content(true);
        assert_eq!(locations.strip_locations_grid_nodes(None), 0);
        assert_eq!(locations.waypoints.len(), 5);
        assert_eq!(locations.strip_locations_grid_nodes(Some(&grid)), 2);
        assert_eq!(locations.waypoints.iter().map(|w| w.name.as_str()).collect::<Vec<_>>(),
            ["0001", "Лагерь", "A99"]);

        let mut course = content(false);
        assert_eq!(course.strip_locations_grid_nodes(Some(&grid)), 0);
        assert_eq!(course.waypoints.len(), 5);
    }
}

#[cfg(test)]
mod wpt_timezone_tests {
    use super::*;

    fn sample_waypoint(time: Option<f64>, category_code: Option<&str>) -> Waypoint {
        Waypoint {
            id: 1, name: "Test".to_string(), lon: 39.0, lat: 51.0,
            ele: None, time, symbol: None, description: None,
            visible: true, source: FileSource::New,
            text_color: [0, 0, 0], bg_color: [0, 255, 255],
            category_code: category_code.map(str::to_owned), azimuth: None,
            timezone_id: None, utc_offset_minutes: None,
        }
    }

    fn data_fields(bytes: &[u8]) -> Vec<&[u8]> {
        let record = bytes.split(|&b| b == b'\n')
            .skip(4)
            .find(|line| line.first().map_or(false, |c| c.is_ascii_digit()))
            .expect("WPT data row");
        record.split(|&b| b == b',').collect()
    }

    #[test]
    fn timestamp_unchanged_and_offset_written_without_category() {
        let timestamp = 1_764_000_000.625;
        let w = sample_waypoint(Some(timestamp), None);
        let raw = geoio::wpt::write(&[geoio::Waypoint {
            name: w.name.clone(), lon: w.lon, lat: w.lat,
            ele_m: w.ele, time: w.time, description: String::new(),
            text_color: w.text_color, bg_color: w.bg_color,
        }], geoio::text::Encoding::Cp1251);
        let result = add_wpt_extras(raw.clone(), &[&w]).unwrap();
        let before = data_fields(&raw);
        let after = data_fields(&result);
        assert_eq!(before[4], after[4], "WPT field 5 must not shift");
        assert_eq!(after.len(), 25);
        let expected = crate::timezones::at(w.lon, w.lat, timestamp).unwrap().1;
        assert_eq!(std::str::from_utf8(after[24]).unwrap().trim(), expected.to_string());
        let parsed = geoio::wpt::read(&result).unwrap();
        let got = parsed.waypoints[0].time.unwrap();
        assert!((got - timestamp).abs() < 0.02, "WPT round-trip changed UTC time");
    }

    #[test]
    fn category_and_azimuth_do_not_displace_offset_field() {
        let mut w = sample_waypoint(Some(1_764_000_000.0), Some("cellar"));
        w.azimuth = Some(35);
        let raw = geoio::wpt::write(&[geoio::Waypoint {
            name: w.name.clone(), lon: w.lon, lat: w.lat,
            ele_m: w.ele, time: w.time, description: String::new(),
            text_color: w.text_color, bg_color: w.bg_color,
        }], geoio::text::Encoding::Cp1251);
        let result = add_wpt_extras(raw, &[&w]).unwrap();
        let fields = data_fields(&result);
        assert_eq!(fields[22], b"cellar");
        assert_eq!(fields[23], b":35");
        let expected = crate::timezones::at(w.lon, w.lat, w.time.unwrap()).unwrap().1;
        assert_eq!(std::str::from_utf8(fields[24]).unwrap().trim(), expected.to_string());
    }

    #[test]
    fn imported_wpt_offset_is_preserved_over_geographic_guess() {
        let mut w = sample_waypoint(Some(1_764_000_000.0), Some("cellar"));
        w.azimuth = Some(35);
        // A pre-existing WPT says UTC+5, even though coordinates lie in UTC+7.
        w.lon = 82.922;
        w.lat = 55.507;
        w.utc_offset_minutes = Some(300);
        let raw = geoio::wpt::write(&[geoio::Waypoint {
            name: w.name.clone(), lon: w.lon, lat: w.lat,
            ele_m: w.ele, time: w.time, description: String::new(),
            text_color: w.text_color, bg_color: w.bg_color,
        }], geoio::text::Encoding::Cp1251);
        let result = add_wpt_extras(raw, &[&w]).unwrap();
        let fields = data_fields(&result);
        assert_eq!(std::str::from_utf8(fields[24]).unwrap().trim(), "300");
        assert_eq!(read_wpt_extras(&result)[0].2, Some(300));
    }

    #[test]
    fn no_timestamp_keeps_empty_offset() {
        let w = sample_waypoint(None, None);
        let raw = geoio::wpt::write(&[geoio::Waypoint {
            name: w.name.clone(), lon: w.lon, lat: w.lat,
            ele_m: w.ele, time: None, description: String::new(),
            text_color: w.text_color, bg_color: w.bg_color,
        }], geoio::text::Encoding::Cp1251);
        let result = add_wpt_extras(raw.clone(), &[&w]).unwrap();
        assert_eq!(data_fields(&raw)[4], data_fields(&result)[4]);
    }
}

#[cfg(test)]
mod wpt_extra_tests {
    use super::*;

    #[test]
    fn sample_has_category_and_azimuth() {
        let sample = b"OziExplorer Waypoint File Version 1.1\r\nWGS 84\r\nReserved 2\r\ngarmin\r\n1,Test,  51.669144,  39.099740,46349.7377440,  0, 0, 3,         0,     65535,, 0, 0,    0,   -777, 6, 0,17,0,10.0,2,,cellar,:35,420\r\n";
        assert_eq!(read_wpt_extras(sample), vec![(Some("cellar".to_string()), Some(35), Some(420))]);
    }

    #[test]
    fn save_and_append_metadata_roundtrip() {
        let ordinary = Waypoint {
            id: 1, name: "Обычная".to_string(), lon: 39.0, lat: 51.0,
            ele: None, time: None, symbol: None, description: None,
            visible: true, source: FileSource::New,
            text_color: [0, 0, 0], bg_color: [0, 255, 255],
            category_code: None, azimuth: None,
            timezone_id: None, utc_offset_minutes: None,
        };
        let annotated = Waypoint {
            id: 2, name: "Тест".to_string(), lon: 39.1, lat: 51.1,
            category_code: Some("cellar".to_string()), azimuth: Some(35),
            ..ordinary.clone()
        };
        let refs = [&ordinary, &annotated];
        let geo_wps: Vec<_> = refs.iter().map(|w| geoio::Waypoint {
            name: ozi_hack(&w.name), lon: w.lon, lat: w.lat,
            ele_m: w.ele, time: w.time,
            description: w.description.clone().unwrap_or_default(),
            text_color: w.text_color, bg_color: w.bg_color,
        }).collect();
        let raw = geoio::wpt::write(&geo_wps, geoio::text::Encoding::Cp1251);
        let output = add_wpt_extras(raw, &refs).unwrap();
        let decoded = read_wpt_extras(&output);
        assert_eq!(decoded[0].0, None);
        assert_eq!(decoded[0].1, None);
        assert_eq!(decoded[1].0.as_deref(), Some("cellar"));
        assert_eq!(decoded[1].1, Some(35));
        assert!(output.starts_with(b"OziExplorer Waypoint File Version"));
    }

    #[test]
    fn sample_with_only_category() {
        let sample = b"OziExplorer Waypoint File Version 1.1\r\nWGS 84\r\nReserved 2\r\ngarmin\r\n1,Test,  51.669144,  39.099740,46349.7377440,  0, 0, 3,         0,     65535,, 0, 0,    0,   -777, 6, 0,17,0,10.0,2,,cellar,,420\r\n";
        assert_eq!(read_wpt_extras(sample), vec![(Some("cellar".to_string()), None, Some(420))]);
    }

    #[test]
    fn sample_with_only_azimuth() {
        let sample = b"OziExplorer Waypoint File Version 1.1\r\nWGS 84\r\nReserved 2\r\ngarmin\r\n1,Test,  51.667969,  39.098366,46349.6094044,  0, 0, 3,         0,     65535,, 0, 0,    0,   -777, 6, 0,17,0,10.0,2,,,:222,420\r\n";
        assert_eq!(read_wpt_extras(sample), vec![(None, Some(222), Some(420))]);
    }
}

fn encode_wpt(waypoints: &[&Waypoint]) -> Result<Vec<u8>, Error> {
    let geo_wps: Vec<geoio::Waypoint> = waypoints.iter().map(|w| geoio::Waypoint {
        name: ozi_hack(&w.name),
        lon: w.lon,
        lat: w.lat,
        ele_m: w.ele,
        // Preserve the original timestamp. Ozi's local UTC offset is field 25.
        time: w.time,
        description: ozi_hack(w.description.as_deref().unwrap_or("")),
        text_color: w.text_color,
        bg_color: w.bg_color,
    }).collect();

    let bytes = geoio::wpt::write(&geo_wps, geoio::text::Encoding::Cp1251);
    // Сохраняем оригинальную CP1251-кодировку и остальные поля geoio без изменений.
    add_wpt_extras(bytes, waypoints)
}

pub fn save_wpt(waypoints: &[&Waypoint], path: &Path) -> Result<(), Error> {
    let bytes = encode_wpt(waypoints)?;
    crate::atomic_write::write(path, bytes).map_err(|e| Error::Message(format!("{}: {e}", path.display())))
}

/// The fields a waypoint actually has after Save WPT and re-import. This
/// is an in-memory codec roundtrip, not an export or a session mutation.
/// Compare at the codec's precision instead of guessing tolerances. Do not
/// turn lost data into a duplicate: unsupported CP1251 characters, missing
/// measurements and explicitly supplied metadata must remain distinguishable.
/// Retain session-only fields for the existing full-field duplicate policy.
pub(crate) fn wpt_comparison_record(point: &Waypoint) -> Option<Waypoint> {
    let name = wpt_stored_name(&point.name);
    let description = wpt_stored_name(point.description.as_deref().unwrap_or(""));
    if name.is_empty() || !geoio::text::fits_cp1251(&name)
        || !geoio::text::fits_cp1251(&description) { return None; }
    let bytes = encode_wpt(&[point]).ok()?;
    let (mut data, lines) = geoio::wpt::read_with_record_lines(&bytes).ok()?;
    if !data.warnings.is_empty() || data.waypoints.len() != 1 { return None; }
    let extras = read_wpt_extras_for_lines(&bytes, &lines).into_iter().next()?;
    let mut result = imported_waypoint(data.waypoints.pop()?, 0, FileSource::New, extras);
    if result.name != name || result.description.as_deref().unwrap_or("") != description
        || point.ele.is_some() != result.ele.is_some() || point.time.is_some() != result.time.is_some()
        || point.category_code.as_deref().unwrap_or("") != result.category_code.as_deref().unwrap_or("")
        || point.azimuth != result.azimuth
        || point.timezone_id.as_ref().is_some_and(|zone| result.timezone_id.as_ref() != Some(zone))
        || point.utc_offset_minutes.is_some_and(|offset| result.utc_offset_minutes != Some(offset)) {
        return None;
    }
    result.visible = point.visible;
    result.symbol = point.symbol.clone();
    Some(result)
}

pub fn save_ms(tracks: &[&Track], waypoints: &[&Waypoint], path: &Path) -> Result<(), Error> {
    let gd = export_geodata(tracks, waypoints, false);
    let map_name = path.file_stem().unwrap_or_default().to_string_lossy();
    let xml = geoio::ms::write(&gd, &map_name, &geoio::ms::MsStyle::default());
    crate::atomic_write::write(path, xml).map_err(|e| Error::Message(format!("{}: {e}", path.display())))
}

/// FIT export: one selected track (Course) or standalone waypoints (Locations).
/// The binary encoding and automatic type choice live in geoio::fit.
pub fn save_fit(tracks: &[&Track], waypoints: &[&Waypoint], path: &Path) -> Result<(), Error> {
    if tracks.len() > 1 { return Err(Error::FitTrackCount); }
    let data = export_geodata(tracks, waypoints, false);
    let bytes = geoio::fit::write_auto(&data).map_err(|e| e.to_string())?;
    crate::atomic_write::write(path, bytes).map_err(|e| Error::Message(format!("{}: {e}", path.display())))
}

/// The properties dialog proposes the description as the file name and commits
/// it as the track name after a successful save. Use that same name in every
/// exporter, without changing the live object before the write succeeds.
pub fn save_track_from_properties(track: &Track, path: &Path) -> Result<(), Error> {
    if track.name == track.props.description {
        return save_any(&[track], &[], path);
    }
    let mut named = track.clone();
    named.name = named.props.description.clone();
    save_any(&[&named], &[], path)
}

pub fn save_any(tracks: &[&Track], waypoints: &[&Waypoint], path: &Path) -> Result<(), Error> {
    let ext = path.extension().and_then(|s| s.to_str()).map(|s| s.to_lowercase()).unwrap_or_default();
    match ext.as_str() {
        "gpx" => save_gpx(tracks, waypoints, path),
        "plt" => {
            if !waypoints.is_empty() { return Err(Error::PltWaypoints); }
            if tracks.len() != 1 { return Err(Error::PltTrackCount); }
            save_plt(tracks[0], path)
        },
        "wpt" => {
            if !tracks.is_empty() { return Err(Error::WptTracks); }
            save_wpt(waypoints, path)
        },
        "ms" => save_ms(tracks, waypoints, path),
        "kml" => save_kml(tracks, waypoints, path),
        "fit" => save_fit(tracks, waypoints, path),
        _ => Err(Error::UnsupportedOutput(ext)),
    }
}

#[cfg(test)]
mod track_properties_save_tests {
    use super::*;

    fn sample_track() -> Track {
        Track {
            id: 1,
            name: "Old name".into(),
            color: [255, 0, 0],
            visible: true,
            segments: vec![TrackSegment { points: vec![
                TrackPoint { lat: 55.0, lon: 83.0, ele: Some(100.0),
                    time: Some(1_782_400_000.0), hdop: Some(2.0), speed_m_s: Some(1.0) },
                TrackPoint { lat: 55.0001, lon: 83.0001, ele: Some(101.0),
                    time: Some(1_782_400_015.0), hdop: Some(3.0), speed_m_s: Some(1.0) },
            ] }].into(),
            source: FileSource::New,
            props: TrackProps { description: "New name".into(), ..Default::default() },
            area: None,
            needs_simplification: false, cached_points: 2,
            cached_distance_m: 0.0,
        }
    }

    #[test]
    fn imported_tracks_need_simplification_except_plt() {
        let dir = tempfile::tempdir().unwrap();
        let track = sample_track();
        for extension in ["plt", "PLT", "gpx", "kml", "ms", "fit"] {
            let path = dir.path().join(format!("Route.{extension}"));
            save_track_from_properties(&track, &path).unwrap();
            let mut id = 1;
            let loaded = load_user_file(&path, &mut id).unwrap();
            assert_eq!(loaded.tracks.len(), 1, "{extension}");
            assert_eq!(loaded.tracks[0].needs_simplification,
                !extension.eq_ignore_ascii_case("plt"), "{extension}");
        }
        assert!(!track.needs_simplification);
    }

    #[test]
    fn common_export_preserves_measurements_and_waypoint_fields() {
        let mut track = sample_track();
        track.segments.push(TrackSegment { points: vec![] });
        let waypoint = Waypoint {
            id: 2, name: "Point".into(), lat: 51.0, lon: 39.0,
            ele: Some(42.0), time: Some(123.0), symbol: None,
            description: Some("Description".into()), visible: true,
            source: FileSource::New, text_color: [1, 2, 3], bg_color: [4, 5, 6],
            category_code: None, azimuth: None, timezone_id: None, utc_offset_minutes: None,
        };
        let colored = export_geodata(&[&track], &[&waypoint], true);
        let plain = export_geodata(&[&track], &[&waypoint], false);
        let t = &colored.tracks[0];
        assert_eq!(t.name, "Old name");
        assert_eq!(t.gpx_color.as_deref(), Some("#FF0000"));
        assert_eq!(t.segments.len(), 2);
        assert!(t.segments[1].is_empty());
        assert_eq!(t.segments[0][0], geoio::TrackPoint {
            lat: 55.0, lon: 83.0, ele_m: Some(100.0), time: Some(1_782_400_000.0),
            hdop: Some(2.0), speed_m_s: Some(1.0),
        });
        assert_eq!(colored.waypoints[0], geoio::Waypoint {
            name: "Point".into(), lat: 51.0, lon: 39.0, ele_m: Some(42.0),
            time: Some(123.0), description: "Description".into(),
            text_color: [1, 2, 3], bg_color: [4, 5, 6],
        });
        assert_eq!(plain.tracks[0].segments, t.segments);
        assert_eq!(plain.waypoints, colored.waypoints);
        assert_eq!(plain.tracks[0].gpx_color, None);
        track.color = [0, 0, 0];
        assert_eq!(export_geodata(&[&track], &[], true).tracks[0].gpx_color, None);
    }

    #[test]
    fn properties_export_uses_the_actual_extension_and_existing_writers() {
        let dir = tempfile::tempdir().unwrap();
        let track = sample_track();
        for extension in ["plt", "GPX", "ms", "kml", "fit"] {
            let path = dir.path().join(format!("New name.{extension}"));
            save_track_from_properties(&track, &path).unwrap();
            let bytes = std::fs::read(&path).unwrap();
            let data = match extension {
                "plt" => geoio::plt::read(&bytes),
                "GPX" => geoio::gpx::read(&bytes),
                "ms" => geoio::ms::read(&bytes),
                "kml" => geoio::kml::read(&bytes),
                "fit" => geoio::fit::read(&bytes),
                _ => unreachable!(),
            }.unwrap();
            assert_eq!(data.tracks.len(), 1, "{extension}");
            assert_eq!(data.tracks[0].name, "New name", "{extension}");
            assert_eq!(data.tracks[0].segments.iter().map(Vec::len).sum::<usize>(), 2, "{extension}");
            assert!(data.waypoints.is_empty(), "{extension}");
        }
        assert_eq!(track.name, "Old name");
        assert!(matches!(track.source, FileSource::New));
    }

    #[test]
    fn properties_export_rejects_unsupported_or_missing_extensions_without_writing() {
        let dir = tempfile::tempdir().unwrap();
        let track = sample_track();
        for name in ["track.txt", "track.wpt", "track"] {
            let path = dir.path().join(name);
            std::fs::write(&path, b"existing data").unwrap();
            assert!(save_track_from_properties(&track, &path).is_err());
            assert_eq!(std::fs::read(&path).unwrap(), b"existing data");
        }
    }
}

#[cfg(test)]
mod malformed_geodata_tests {
    use super::*;

    #[test]
    fn invalid_gpx_color_cannot_panic_on_unicode_boundaries() {
        assert_eq!(parse_gpx_color("#\u{20ac}abc"), None);
        assert_eq!(parse_gpx_color("#abcdef"), Some([0xab, 0xcd, 0xef]));
        assert_eq!(parse_gpx_color("Red"), Some([255, 0, 0]));
    }

    #[test]
    fn invalid_wpt_records_do_not_shift_metadata_to_other_points() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("points.wpt");
        let raw = concat!(
            "OziExplorer Waypoint File Version 1.1\r\nWGS 84\r\nReserved 2\r\ngarmin\r\n",
            "1,Invalid,999,39,0,0,0,3,0,65535,,0,0,0,-777,6,0,17,0,10.0,2,,wrong,:12,60\r\n",
            "\r\n",
            "2,First,51,39,0,0,0,3,0,65535,,0,0,0,-777,6,0,17,0,10.0,2,,cellar,:35,300\r\n",
            "-1,Second,52,40,0,0,0,3,0,65535,,0,0,0,-777,6,0,17,0,10.0,2,,other,:222,420\r\n",
        );
        std::fs::write(&path, raw).unwrap();
        let mut next_id = 1;
        let data = load_user_file(&path, &mut next_id).unwrap();
        assert_eq!(data.waypoints.len(), 2);
        assert!(!data.notes.is_empty());
        for (wp, name, category, azimuth, offset) in [
            (&data.waypoints[0], "First", "cellar", 35, 300),
            (&data.waypoints[1], "Second", "other", 222, 420),
        ] {
            assert_eq!(wp.name, name);
            assert_eq!(wp.category_code.as_deref(), Some(category));
            assert_eq!(wp.azimuth, Some(azimuth));
            assert_eq!(wp.utc_offset_minutes, Some(offset));
        }
    }

    #[test]
    fn kml_missing_coordinates_do_not_invent_points_or_shift_timestamps() {
        let data = geoio::kml::read(br#"<kml xmlns:gx="http://www.google.com/kml/ext/2.2"><Placemark><gx:Track>
          <when>2026-01-01T00:00:00Z</when><when>2026-01-01T00:00:01Z</when>
          <when>2026-01-01T00:00:02Z</when><when>2026-01-01T00:00:03Z</when>
          <gx:coord>39 51 10</gx:coord><gx:coord/><gx:coord>40 52 NaN</gx:coord>
        </gx:Track></Placemark></kml>"#).unwrap();
        let points = &data.tracks[0].segments[0];
        assert_eq!(points.len(), 2);
        assert_eq!((points[0].lon, points[0].lat), (39.0, 51.0));
        assert_eq!((points[1].lon, points[1].lat), (40.0, 52.0));
        assert_eq!(points[1].time.unwrap() - points[0].time.unwrap(), 2.0);
        assert_eq!(points[1].ele_m, None);
        assert!(!data.warnings.is_empty());
    }

    #[test]
    fn kml_placemark_timestamp_survives_roundtrip() {
        let data = geoio::kml::read(br#"<kml><Placemark><name>Test</name>
          <TimeStamp><when>2026-01-01T00:00:00Z</when></TimeStamp>
          <Point><coordinates>39,51,inf</coordinates></Point></Placemark></kml>"#).unwrap();
        let wp = &data.waypoints[0];
        assert_eq!(wp.time, geoio::time::parse_iso("2026-01-01T00:00:00Z"));
        assert!(wp.time.is_some());
        assert_eq!(wp.ele_m, None);
        let roundtrip = geoio::kml::read(geoio::kml::write(&data).as_bytes()).unwrap();
        assert_eq!(roundtrip.waypoints[0].time, wp.time);
    }

    #[test]
    fn impossible_dates_and_nonfinite_ozi_values_are_not_imported() {
        for invalid in ["9223372036854775807-01-01T00:00:00Z", "2025-02-29T00:00:00Z",
            "2026-04-31T00:00:00Z", "2026-01-01T00:00:00+05:99", "2026-01-01T00:00:00+0x5"] {
            assert_eq!(geoio::time::parse_iso(invalid), None, "{invalid}");
        }
        assert!(geoio::time::parse_iso("2024-02-29T6:00:00+0530").is_some());
        let plt = geoio::plt::read(b"OziExplorer Track Point File Version 2.1\nWGS 84\nAltitude is in Feet\nReserved 3\n0,2,255,Test\n2\n51,39,1,NaN,inf\n52,40,0,inf,1e300\n").unwrap();
        let points = &plt.tracks[0].segments[0];
        assert_eq!(points.len(), 2);
        assert!(points.iter().all(|p| p.ele_m.is_none() && p.time.is_none()));
        let wpt = geoio::wpt::read(b"OziExplorer Waypoint File Version 1.1\nWGS 84\nReserved 2\ngarmin\n1,Test,51,39,inf\n").unwrap();
        assert_eq!(wpt.waypoints[0].time, None);
    }
}

#[cfg(test)]
mod error_tests {
    use super::*;

    #[test]
    fn unsupported_input_does_not_consume_ids() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("unknown.txt");
        std::fs::write(&path, b"untouched").unwrap();
        let mut next = 9;
        assert_eq!(load_user_file(&path, &mut next).unwrap_err(), Error::UnsupportedInput(path.clone()));
        assert_eq!(next, 9);
        assert_eq!(std::fs::read(path).unwrap(), b"untouched");
    }

    #[test]
    fn unsupported_output_and_invalid_plt_do_not_replace_existing_files() {
        let dir = tempfile::tempdir().unwrap();
        let unsupported = dir.path().join("unknown.txt");
        let plt = dir.path().join("empty.plt");
        for path in [&unsupported, &plt] { std::fs::write(path, b"original").unwrap(); }
        assert_eq!(save_any(&[], &[], &unsupported), Err(Error::UnsupportedOutput("txt".into())));
        assert_eq!(save_any(&[], &[], &plt), Err(Error::PltTrackCount));
        for path in [&unsupported, &plt] { assert_eq!(std::fs::read(path).unwrap(), b"original"); }
    }
}
