use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub enum FileSource {
    File { path: std::path::PathBuf, read_only: bool },
    /// A file managed by FoxySync on the Coordinator. Never edit in place.
    Synced { path: std::path::PathBuf },
    New,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct Waypoint {
    pub id: u64,
    pub name: String,
    pub lon: f64,
    pub lat: f64,
    pub ele: Option<f64>,
    pub time: Option<f64>,
    pub symbol: Option<String>,
    pub description: Option<String>,
    pub visible: bool,
    pub source: FileSource,
    
    #[serde(default = "default_text_color")]
    pub text_color: [u8; 3],
    #[serde(default = "default_bg_color")]
    pub bg_color: [u8; 3],
    /// Код категории из waypoints.csv; WPT: поле 23 (индекс 22).
    #[serde(default)]
    pub category_code: Option<String>,
    /// Азимут в градусах 0..359; WPT: поле 24 (индекс 23), например :35.
    #[serde(default)]
    pub azimuth: Option<u16>,
    /// IANA time zone of the recording location (e.g. Asia/Novosibirsk).
    /// UTC timestamp is always stored independently in `time`.
    #[serde(default)]
    pub timezone_id: Option<String>,
    /// UTC offset of the recording location in minutes at the recording instant.
    /// Preserved exactly when importing an existing WPT, including during Append.
    #[serde(default)]
    pub utc_offset_minutes: Option<i32>,
}

fn default_text_color() -> [u8; 3] { [0, 0, 0] }
fn default_bg_color() -> [u8; 3] { [0, 255, 255] }

/// Construct an ordinary, editable waypoint (the same defaults as AddWaypointAt).
pub fn new_user_waypoint(id: u64, name: String, lon: f64, lat: f64) -> Waypoint {
    Waypoint {
        id,
        name,
        lon,
        lat,
        ele: None,
        time: None,
        symbol: None,
        description: None,
        visible: true,
        source: FileSource::New,
        text_color: [0, 0, 0],
        bg_color: [0, 255, 255],
        category_code: None,
        azimuth: None,
        timezone_id: None,
        utc_offset_minutes: None,
    }
}

/// Iced's spherical direct projection. The bearing is magnetic, corrected
/// using the current map-centre declination (east-positive, degrees).
/// The user-supplied magnetic bearing must be in [0, 360) degrees.
/// The corrected true bearing may cross either boundary.
/// This creates an independent local WPT, not a copy of source metadata.
pub fn project_waypoint(source: &Waypoint, id: u64, azimuth: f64,
    distance_m: f64, declination: f64) -> Option<Waypoint> {
    if !(source.lat.abs() <= 90.0 && source.lon.abs() <= 180.0)
        || !(0.0..360.0).contains(&azimuth) || !distance_m.is_finite() || distance_m < 0.0
        || !declination.is_finite() { return None; }
    const EARTH_RADIUS: f64 = 6_371_008.8;
    let bearing = (azimuth + declination).to_radians();
    let lat1 = source.lat.to_radians();
    let lon1 = source.lon.to_radians();
    let angular_distance = distance_m / EARTH_RADIUS;
    let lat2 = (lat1.sin() * angular_distance.cos()
        + lat1.cos() * angular_distance.sin() * bearing.cos()).clamp(-1.0, 1.0).asin();
    let lon2 = lon1 + (bearing.sin() * angular_distance.sin() * lat1.cos()).atan2(
        angular_distance.cos() - lat1.sin() * lat2.sin());
    let new_lat = lat2.to_degrees();
    let new_lon = (lon2.to_degrees() + 540.0).rem_euclid(360.0) - 180.0;
    if !(new_lat.abs() <= 90.0 && new_lon.abs() <= 180.0) { return None; }
    let mut point = new_user_waypoint(id, format!("{}_proj", source.name), new_lon, new_lat);
    point.text_color = source.text_color;
    point.bg_color = source.bg_color;
    Some(point)
}

#[cfg(test)]
mod projection_tests {
    use super::*;

    #[test]
    fn magnetic_projection_has_legacy_radius_and_wraps_longitude() {
        let source = new_user_waypoint(1, "Origin".into(), 179.99, 0.0);
        let east = project_waypoint(&source, 2, 80.0, 10_000.0, 10.0).unwrap();
        let expected = (179.99 + (10_000.0_f64 / 6_371_008.8).to_degrees() + 540.0)
            .rem_euclid(360.0) - 180.0;
        assert!((east.lon - expected).abs() < 1e-10);
        assert!(east.lat.abs() < 1e-10);
        let north = project_waypoint(&source, 3, 350.0, 10_000.0, 10.0).unwrap();
        assert!((north.lat - (10_000.0_f64 / 6_371_008.8).to_degrees()).abs() < 1e-10);
        let same = project_waypoint(&source, 4, 0.0, 0.0, 10.0).unwrap();
        assert!((same.lon-source.lon).abs() < 1e-10 && same.lat.abs() < 1e-10);
    }

    #[test]
    fn projection_rejects_out_of_range_magnetic_bearing_without_wrapping_input() {
        let source = new_user_waypoint(1, "Origin".into(), 82.0, 55.0);
        for az in [-360.0, -0.01, 360.0, 360.01, 720.0, f64::NAN,
            f64::INFINITY, f64::NEG_INFINITY] {
            for distance in [0.0, 100.0] {
                assert!(project_waypoint(&source, 2, az, distance, 10.0).is_none());
            }
        }
        // Declination is applied only after input validation. Both directions
        // of crossing the true-bearing boundary must still work.
        for az in [0.0, 0.01, 359.0, 359.999] {
            for decl in [-15.0, 15.0] {
                assert!(project_waypoint(&source, 2, az, 100.0, decl).is_some());
            }
        }
        let west_of_north = project_waypoint(&source, 2, 0.0, 100.0, -10.0).unwrap();
        let equivalent = project_waypoint(&source, 2, 350.0, 100.0, 0.0).unwrap();
        assert!((west_of_north.lat - equivalent.lat).abs() < 1e-10);
        assert!((west_of_north.lon - equivalent.lon).abs() < 1e-10);
    }

    #[test]
    fn projection_inherits_only_colors_and_never_modifies_source() {
        let mut source = new_user_waypoint(7, "Origin".into(), 82.123456789, 55.987654321);
        source.source = FileSource::Synced { path: "source.wpt".into() };
        source.ele = Some(123.0); source.time = Some(456.0);
        source.description = Some("description".into()); source.symbol = Some("flag".into());
        source.category_code = Some("category".into()); source.azimuth = Some(45);
        source.timezone_id = Some("Asia/Novosibirsk".into()); source.utc_offset_minutes = Some(420);
        source.visible = false; source.text_color = [255,255,255]; source.bg_color = [4,5,6];
        let before = source.clone();
        let copy = project_waypoint(&source, 8, 40.0, 100.0, -5.0).unwrap();
        let mut expected = new_user_waypoint(8, "Origin_proj".into(), copy.lon, copy.lat);
        expected.text_color = source.text_color; expected.bg_color = source.bg_color;
        assert_eq!(copy, expected);
        assert_eq!(source, before);
        for (az,dist,decl) in [(0.0,-1.0,0.0),(f64::NAN,1.0,0.0),
            (0.0,f64::INFINITY,0.0),(0.0,1.0,f64::NAN),(f64::MAX,1.0,f64::MAX)] {
            assert!(project_waypoint(&source, 8, az, dist, decl).is_none());
        }
        source.lat = f64::NAN;
        assert!(project_waypoint(&source, 8, 0.0, 1.0, 0.0).is_none());
    }
}
