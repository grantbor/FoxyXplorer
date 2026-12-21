//! Map-only track colors. Never modify Track or TrackProps for a display mode.
use std::collections::{BTreeSet, HashMap};
use std::hash::{BuildHasher, RandomState};
use std::sync::Arc;

use crate::track_groups::date;
use foxy_core::domain::Track;
use foxy_core::track_style::parse_named_track;

/// Only the presentation mode and a portable rainbow seed are serialized.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Mode {
    #[default]
    Properties,
    Rainbow(u64),
    Chronology,
}

impl From<foxy_core::session::SessionPalette> for Mode {
    fn from(value: foxy_core::session::SessionPalette) -> Self {
        use foxy_core::session::SessionPalette as P;
        match value { P::Properties => Self::Properties, P::Rainbow(seed) => Self::Rainbow(seed), P::Chronology => Self::Chronology }
    }
}
impl From<Mode> for foxy_core::session::SessionPalette {
    fn from(value: Mode) -> Self {
        match value { Mode::Properties => Self::Properties, Mode::Rainbow(seed) => Self::Rainbow(seed), Mode::Chronology => Self::Chronology }
    }
}

impl Mode {
    pub fn next(&self) -> Self {
        match self {
            Self::Properties => Self::Rainbow(RandomState::new().hash_one("rainbow")),
            Self::Rainbow(_) => Self::Chronology,
            Self::Chronology => Self::Properties,
        }
    }

    pub fn colors(&self, tracks: &[Arc<Track>]) -> HashMap<u64, [u8; 3]> {
        match self {
            Self::Properties => HashMap::new(),
            Self::Rainbow(seed) => {
                // Include hidden tracks so toggling visibility does not recolor
                // other tracks. Sort by seeded hash for a stable random order.
                let mut ids: Vec<_> = tracks.iter()
                    .filter(|t| t.area.is_none() && !special(t).protected_in_rainbow())
                    .map(|t| t.id).collect();
                ids.sort_unstable_by_key(|&id| (rainbow_mix(*seed ^ id), id));
                ids.dedup();
                let count = ids.len();
                let phase = (rainbow_mix(*seed ^ 0xd1b5_4a32_d192_ed03) % 3600) as f64 / 10.0;
                ids.into_iter().enumerate().map(|(i, id)| {
                    let hue = phase + 360.0 * i as f64 / count as f64;
                    (id, rainbow_rgb(hue))
                }).collect()
            }
            Self::Chronology => {
                let dated: Vec<_> = tracks.iter()
                    .filter(|t| t.area.is_none() && special(t) != Special::Task)
                    .filter_map(|t| date(t).map(|d| (t.id, d))).collect();
                // Include hidden tracks: hiding or selecting a track must not
                // change the colors of the other tracks. Only distinct days count.
                let days: BTreeSet<_> = dated.iter().map(|&(_, d)| d).collect();
                let last = days.len().saturating_sub(1);
                let by_day: HashMap<_, _> = days.into_iter().enumerate().map(|(i, d)| {
                    let fraction = if last == 0 { 0.0 } else { i as f32 / last as f32 };
                    (d, crate::dem::palette(fraction))
                }).collect();
                dated.into_iter().map(|(id, d)| (id, by_day[&d])).collect()
            }
        }
    }
}

// A fixed 64-bit mixer makes the seeded order and hue independent of
// RandomState's process-local secrets and standard-library hash versions.
fn rainbow_mix(mut value: u64) -> u64 {
    value = value.wrapping_add(0x9e37_79b9_7f4a_7c15);
    value = (value ^ (value >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
    value = (value ^ (value >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
    value ^ (value >> 31)
}

/// Render-only copy. SharedSegments keeps the vertex buffers shared;
/// all provenance, geometry, visibility, and original properties stay intact.
pub fn render_track(source: &Arc<Track>, colors: &HashMap<u64, [u8; 3]>) -> Arc<Track> {
    let Some(&color) = colors.get(&source.id) else { return source.clone(); };
    let mut copy = source.as_ref().clone();
    copy.props.line_color = color;
    Arc::new(copy)
}

// Fixed, vivid HSV saturation/value keep every generated color away from
// the exact reserved RGB colors (white, cyan, yellow, magenta and black).
// Hue is the only varying component, so equal angular spacing is preserved.
fn rainbow_rgb(hue: f64) -> [u8; 3] {
    let h = hue.rem_euclid(360.0) / 60.0;
    let value = 0.96_f64;
    let chroma = value * 0.85;
    let x = chroma * (1.0 - (h.rem_euclid(2.0) - 1.0).abs());
    let rgb = match h as u32 {
        0 => [chroma, x, 0.0],
        1 => [x, chroma, 0.0],
        2 => [0.0, chroma, x],
        3 => [0.0, x, chroma],
        4 => [x, 0.0, chroma],
        _ => [chroma, 0.0, x],
    };
    let m = value - chroma;
    rgb.map(|c| ((c + m) * 255.0).round() as u8)
}

#[derive(Debug, PartialEq, Eq)]
enum Special { Ordinary, Airborne, Task, Veter }

impl Special {
    fn protected_in_rainbow(&self) -> bool { *self != Self::Ordinary }
}

fn special(track: &Track) -> Special {
    fn classify(callsign: &str) -> Special {
        match callsign.to_uppercase().as_str() {
            "BORT" | "BPLA" | "\u{411}\u{41e}\u{420}\u{422}" | "\u{411}\u{41f}\u{41b}\u{410}" => Special::Airborne,
            "ZADACHA" | "\u{417}\u{410}\u{414}\u{410}\u{427}\u{410}" => Special::Task,
            "VETER" | "\u{412}\u{415}\u{422}\u{415}\u{420}" => Special::Veter,
            _ => Special::Ordinary,
        }
    }
    // Prefer the actual template name; fall back to the same loose callsign
    // recognition used by imports, then to the stored callsign for old sessions.
    if let Some(named) = parse_named_track(&track.props.description)
        .or_else(|| parse_named_track(&track.name)) {
        return classify(&named.callsign);
    }
    if let Some(callsign) = foxy_core::track_style::detect_callsign(&track.name)
        .or_else(|| foxy_core::track_style::detect_callsign(&track.props.description)) {
        return classify(&callsign);
    }
    classify(&track.props.callsign)
}

#[cfg(test)]
mod tests {
    use chrono::NaiveDate;
    use super::*;
    use foxy_core::domain::{AreaKind, FileSource, TrackPoint, TrackProps, TrackSegment};

    fn track(id: u64, name: &str) -> Arc<Track> {
        Arc::new(Track {
            id, name: name.into(), color: [15, 20, 25], visible: true,
            segments: Default::default(), source: FileSource::New,
            props: TrackProps { description: name.into(), line_color: [15, 20, 25], ..Default::default() },
            area: None, needs_simplification: false, cached_points: 0, cached_distance_m: 0.0,
        })
    }

    #[test]
    fn rainbow_roundtrip_preserves_palette_and_original_properties() {
        let tracks = vec![track(1, "20261201_Lisa1"), track(2, "20261201_Lisa2"),
            track(3, "20261201_BPLA1"), track(4, "20261201_Kinolog1")];
        let mode = Mode::Rainbow(u64::MAX - 123);
        let before = mode.colors(&tracks);
        let restored: Mode = serde_json::from_slice(&serde_json::to_vec(&mode).unwrap()).unwrap();
        assert_eq!(restored, mode);
        assert_eq!(restored.colors(&tracks), before);
        assert_eq!(before.len(), 3);
        assert_eq!(tracks[0].props.line_color, [15, 20, 25]);
        let mut reversed = tracks.clone();
        reversed.reverse();
        assert_eq!(restored.colors(&reversed), before);
    }

    #[test]
    fn cycle_and_rainbow_preserve_reserved_tracks_and_properties() {
        let tracks = vec![track(1, "20261201_Lisa1"), track(2, "20261201_Bort1"),
            track(3, "20261201_BPLA1"), track(4, "Zadacha1_20261201"),
            track(5, "20261201_Veter1"), track(6, "BPLA")];
        let mode = Mode::default().next();
        let colors = mode.colors(&tracks);
        assert_eq!(colors.len(), 1);
        assert!(!foxy_core::track_style::exclusive_track_color(colors[&1]));
        assert_eq!(mode.colors(&tracks), colors);
        assert_eq!(tracks[0].props.line_color, [15, 20, 25]);
        assert!(matches!(mode.next(), Mode::Chronology));
        assert!(mode.next().next().colors(&tracks).is_empty());
    }

    #[test]
    fn render_only_colors_never_change_original_track() {
        let source = track(1, "20261201_Lisa1");
        let colors = HashMap::from([(1, [12, 34, 56])]);
        let painted = render_track(&source, &colors);
        assert_eq!(painted.props.line_color, [12, 34, 56]);
        assert_eq!(source.props.line_color, [15, 20, 25]);
        assert_eq!(painted.color, source.color);
        assert_eq!(painted.id, source.id);
        assert_eq!(painted.segments.identity(), source.segments.identity());
        assert!(Arc::ptr_eq(&source, &render_track(&source, &HashMap::new())));
    }

    #[test]
    fn rainbow_spans_full_hue_circle_with_even_spacing() {
        fn hue([r, g, b]: [u8; 3]) -> f64 {
            let (r, g, b) = (r as f64, g as f64, b as f64);
            let max = r.max(g).max(b);
            let d = max - r.min(g).min(b);
            let h = if max == r { (g - b) / d }
                else if max == g { (b - r) / d + 2.0 }
                else { (r - g) / d + 4.0 };
            (60.0 * h).rem_euclid(360.0)
        }
        let mode = Mode::default().next();
        assert!(mode.colors(&[]).is_empty());
        for count in [1, 2, 3, 4, 6, 12, 24, 100] {
            let tracks: Vec<_> = (0..count).map(|id| track(id, "ordinary")).collect();
            let colors = mode.colors(&tracks);
            assert_eq!(colors.len(), count as usize);
            assert_eq!(colors.values().copied().collect::<BTreeSet<_>>().len(), count as usize);
            assert!(colors.values().all(|&c| !foxy_core::track_style::exclusive_track_color(c)));
            let mut hues: Vec<_> = colors.values().copied().map(hue).collect();
            hues.sort_by(f64::total_cmp);
            let expected = 360.0 / count as f64;
            for i in 0..hues.len() {
                let next = if i + 1 == hues.len() { hues[0] + 360.0 } else { hues[i + 1] };
                // RGB8 quantization can introduce a small hue error.
                assert!((next - hues[i] - expected).abs() < 0.6);
            }
        }
    }

    #[test]
    fn rainbow_is_stable_when_hidden_or_reordered() {
        let mode = Mode::default().next();
        let mut tracks = vec![track(1, "ordinary"), track(2, "ordinary"), track(3, "ordinary")];
        let colors = mode.colors(&tracks);
        Arc::make_mut(&mut tracks[1]).visible = false;
        tracks.reverse();
        assert_eq!(mode.colors(&tracks), colors);
    }

    #[test]
    fn distinct_days_not_calendar_gaps_and_hidden_tracks_count() {
        let mut hidden = track(2, "20261203_BPLA1");
        Arc::make_mut(&mut hidden).visible = false;
        let tracks = vec![track(1, "20261201_Lisa1"), hidden,
            track(3, "20261203_Bort2"), track(4, "20261220_Veter1"),
            track(5, "Zadacha1_20260101"), track(6, "undated")];
        let c = Mode::Chronology.colors(&tracks);
        assert_eq!(c[&1], crate::dem::palette(0.0));
        assert_eq!(c[&2], crate::dem::palette(0.5));
        assert_eq!(c[&2], c[&3]);
        assert_eq!(c[&4], crate::dem::palette(1.0));
        assert!(!c.contains_key(&5));
        assert!(!c.contains_key(&6));
    }

    #[test]
    fn single_day_timestamp_fallback_and_areas() {
        let mut timed = track(1, "GPS");
        Arc::make_mut(&mut timed).segments.push(TrackSegment { points: vec![TrackPoint {
            lon: 83.0, lat: 55.0, ele: None, time: Some(0.0), hdop: None, speed_m_s: None,
        }] });
        let mut area = track(2, "19700101_Lisa1");
        Arc::make_mut(&mut area).area = Some(AreaKind::Polygon);
        assert_eq!(date(&timed), NaiveDate::from_ymd_opt(1970, 1, 1));
        let tracks = [timed, area];
        assert_eq!(Mode::Chronology.colors(&tracks), HashMap::from([(1, crate::dem::palette(0.0))]));
        assert!(!Mode::default().next().colors(&tracks).contains_key(&2));
    }
}
