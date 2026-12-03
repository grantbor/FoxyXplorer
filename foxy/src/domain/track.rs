use serde::{Deserialize, Serialize};
use std::collections::HashSet;
use super::FileSource;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TrackPoint {
    pub lon: f64,
    pub lat: f64,
    pub ele: Option<f64>,
    pub time: Option<f64>,
    /// Optional GPS precision indicator. Old sessions omit this field.
    #[serde(default)]
    pub hdop: Option<f64>,
    /// Optional receiver-measured speed (m/s). Old sessions omit this field.
    #[serde(default)]
    pub speed_m_s: Option<f64>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TrackSegment {
    pub points: Vec<TrackPoint>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub enum LineStyle { Solid, Dash, Dot, DashDot, DashDotDot }
impl Default for LineStyle { fn default() -> Self { Self::Solid } }
impl std::fmt::Display for LineStyle {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result { write!(f, "{:?}", self) }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub enum PolyType { Line, Polygon }
impl Default for PolyType { fn default() -> Self { Self::Line } }
impl std::fmt::Display for PolyType {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result { write!(f, "{:?}", self) }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum FillType {
    Solid,
    None,
    Diagonal1,
    Diagonal2,
    CrossHatch,
    DiagCross,
    Horizontal,
    Vertical,
}

impl Default for FillType { fn default() -> Self { Self::None } }
impl std::fmt::Display for FillType {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result { write!(f, "{:?}", self) }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TrackProps {
    pub description: String,
    pub line_color: [u8; 3],
    pub line_width: f32,
    pub line_style: LineStyle,
    pub poly_type: PolyType,
    pub fill_color: [u8; 3],
    pub fill_type: FillType,
    
    pub date_str: String,
    pub callsign: String,
    pub num1: u32,
    pub num2: Option<u32>,
    pub suffix: String,
}

impl Default for TrackProps {
    fn default() -> Self {
        Self {
            description: String::new(),
            line_color: [255, 0, 0],
            line_width: 2.0,
            line_style: LineStyle::Solid,
            poly_type: PolyType::Line,
            fill_color: [0, 128, 0],
            fill_type: FillType::None,
            date_str: String::new(),
            callsign: "Lisa".into(),
            num1: 1,
            num2: None,
            suffix: String::new(),
        }
    }
}

/// Interactive map area. The ordinary closed contour remains in `segments`
/// for existing rendering and geodata exporters. Only Foxy sessions store this
/// metadata; importing an external polygon never manufactures an Area.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum AreaKind {
    Circle { center_lon: f64, center_lat: f64, radius_m: f64 },
    Polygon,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Track {
    pub id: u64,
    pub name: String,
    pub color: [u8; 3],
    pub visible: bool,
    pub segments: Vec<TrackSegment>,
    pub source: FileSource,
    pub props: TrackProps,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub area: Option<AreaKind>,
    
    #[serde(skip)]
    pub cached_points: usize,
    #[serde(skip)]
    pub cached_distance_m: f64,
}


/// Remove zero-based point indices from their original segments.
///
/// With `leave_gap = true`, every contiguous run of retained points becomes a
/// separate segment. This prevents a fictitious line across deleted samples.
/// With `leave_gap = false`, the original segment boundaries are preserved and
/// retained neighbours are connected (the existing deletion behaviour).
/// Empty segments are discarded, but singleton runs are kept: they are still
/// real observations even though they do not draw a line.
/// Returns the number of points actually removed.
pub fn remove_selected_track_points(
    segments: &mut Vec<TrackSegment>,
    selected: &HashSet<(usize, usize)>,
    leave_gap: bool,
) -> usize {
    if selected.is_empty() { return 0; }

    let mut removed = 0;
    let mut output = Vec::with_capacity(segments.len());
    for (seg_idx, segment) in std::mem::take(segments).into_iter().enumerate() {
        let mut retained = Vec::new();
        for (point_idx, point) in segment.points.into_iter().enumerate() {
            if selected.contains(&(seg_idx, point_idx)) {
                removed += 1;
                if leave_gap && !retained.is_empty() {
                    output.push(TrackSegment { points: std::mem::take(&mut retained) });
                }
            } else {
                retained.push(point);
            }
        }
        if !retained.is_empty() {
            output.push(TrackSegment { points: retained });
        }
    }
    *segments = output;
    removed
}

/// Count only existing links with BOTH endpoints selected, within a segment.
pub fn selected_track_link_count(segments: &[TrackSegment], selected: &HashSet<(usize, usize)>) -> usize {
    selected.iter().filter(|&&(seg, point)| {
        point.checked_add(1).is_some_and(|next| {
            segments.get(seg).is_some_and(|s| next < s.points.len())
                && selected.contains(&(seg, next))
        })
    }).count()
}

/// Split at selected links, retaining every original point exactly once.
/// Segment boundaries are never joined; singleton segments are retained.
pub fn break_selected_track_links(
    segments: &mut Vec<TrackSegment>, selected: &HashSet<(usize, usize)>,
) -> usize {
    let count = selected_track_link_count(segments, selected);
    if count == 0 { return 0; }
    let mut output = Vec::with_capacity(segments.len() + count);
    for (seg_idx, segment) in std::mem::take(segments).into_iter().enumerate() {
        if segment.points.is_empty() {
            output.push(segment);
            continue;
        }
        let mut run = Vec::new();
        for (i, point) in segment.points.into_iter().enumerate() {
            if i > 0 && selected.contains(&(seg_idx, i - 1))
                && selected.contains(&(seg_idx, i)) {
                output.push(TrackSegment { points: std::mem::take(&mut run) });
            }
            run.push(point);
        }
        output.push(TrackSegment { points: run });
    }
    *segments = output;
    count
}

/// Potential non-search transfers. This is a conservative review proposal,
/// not a classification of recorded flight activity. Use only within a UAV
/// track, and only on the current (possibly reconstructed) point ordering.
/// Returned indices are the right endpoints of gaps, zero-based.
pub fn potential_uav_transfer_links(track: &Track) -> Vec<(usize, usize)> {
    const MIN_PAUSE: f64 = 120.0;
    const MAX_NORMAL_DT: f64 = 10.0;
    const NEAR_STOP_M_S: f64 = 4.0;
    const FLIGHT_M_S: f64 = 6.0;
    const SIDE_STEPS: usize = 5;
    let mut result: Vec<(usize, usize)> = Vec::new();
    if track.area.is_some() || track.props.poly_type != PolyType::Line { return result; }
    for (seg_idx, seg) in track.segments.iter().enumerate() {
        let steps: Vec<Option<(f64, f64)>> = seg.points.windows(2).map(|p| {
            let dt = p[1].time? - p[0].time?;
            let d = haversine_m(p[0].lat, p[0].lon, p[1].lat, p[1].lon);
            (dt.is_finite() && dt > 0.0 && d.is_finite()).then_some((d, dt))
        }).collect();
        let mut normal: Vec<f64> = steps.iter().filter_map(|s| {
            let (d, dt) = (*s)?;
            (dt <= MAX_NORMAL_DT && d > 0.0).then_some(d)
        }).collect();
        if normal.len() < 2 * SIDE_STEPS { continue; }
        normal.sort_by(f64::total_cmp);
        let typical_step = normal[normal.len() / 2];
        let min_gap = (4.0 * typical_step).max(40.0);
        // Some copter exports record at nearly fixed spatial intervals (e.g.
        // ~20 m every 6 s). They omit most takeoff/landing samples, so a stop
        // cannot be required. Only propose distinctly larger unrecorded gaps
        // for operator review in this independently recognized sampling mode.
        let regular = |step: Option<(f64, f64)>| {
            step.is_some_and(|(d, dt)| dt <= MAX_NORMAL_DT
                && d >= typical_step * 0.6 && d <= typical_step * 1.5)
        };
        let mut regular_dt = Vec::new();
        let mut regular_speeds = Vec::new();
        for step in steps.iter().copied().filter(|s| regular(*s)) {
            if let Some((d, dt)) = step {
                regular_dt.push(dt);
                regular_speeds.push(d / dt);
            }
        }
        regular_dt.sort_by(f64::total_cmp);
        regular_speeds.sort_by(f64::total_cmp);
        let sparse_copter = normal.len() >= 20 && regular_dt.len() * 10 >= normal.len() * 7
            && regular_dt[regular_dt.len() / 2] >= 4.0
            && (1.0..FLIGHT_M_S).contains(&regular_speeds[regular_speeds.len() / 2]);
        let slowing = |side: &[Option<(f64, f64)>], reverse: bool| {
            // Evaluate each side from its distant samples towards the gap.
            let mut speeds = [0.0; SIDE_STEPS];
            for (i, speed) in speeds.iter_mut().enumerate() {
                let j = if reverse { SIDE_STEPS - 1 - i } else { i };
                let Some((d, dt)) = side[j] else { return false; };
                if dt > MAX_NORMAL_DT { return false; }
                *speed = d / dt;
            }
            let flight = speeds[..3].iter().copied().fold(0.0_f64, f64::max);
            flight >= FLIGHT_M_S && speeds[4] <= NEAR_STOP_M_S
                && speeds[4] <= flight * 0.5
        };
        for (i, step) in steps.iter().enumerate() {
            let Some((d, dt)) = *step else { continue; };
            if dt <= MIN_PAUSE || d <= min_gap || i < SIDE_STEPS
                || i + SIDE_STEPS >= steps.len() { continue; }
            let stopped = slowing(&steps[i-SIDE_STEPS..i], false)
                && slowing(&steps[i+1..=i+SIDE_STEPS], true);
            let sparse_gap = sparse_copter && d >= (6.0 * typical_step).max(100.0)
                && d <= 55.0 * dt + 20.0
                && steps[i.saturating_sub(8)..i].iter().filter(|&&s| regular(s)).count() >= 2
                && steps[i+1..(i+9).min(steps.len())].iter().filter(|&&s| regular(s)).count() >= 2;
            if stopped || sparse_gap {
                // Two disjoint pairs separated by a single unselected link
                // would select that intermediate link as well. Defer the
                // second pair to the next review instead of implying a cut.
                let right = i + 1;
                let previous = result.last().copied().filter(|&(seg, _)| seg == seg_idx);
                if previous.is_none_or(|(_, previous)| right != previous + 2) {
                    result.push((seg_idx, right));
                }
            }
        }
    }
    result
}

#[cfg(test)]
mod removal_tests {
    use super::*;

    fn segment(ids: &[usize]) -> TrackSegment {
        TrackSegment { points: ids.iter().map(|&n| TrackPoint {
            lon: n as f64 * 0.001, lat: 0.0, ele: None, time: Some(n as f64),
            hdop: None, speed_m_s: None,
        }).collect() }
    }

    fn ids(segments: &[TrackSegment]) -> Vec<Vec<usize>> {
        segments.iter().map(|s| s.points.iter()
            .map(|p| (p.lon * 1000.0).round() as usize).collect()).collect()
    }

    #[test]
    fn breaks_only_selected_neighbour_links_without_losing_points() {
        let mut segments = vec![segment(&[0, 1, 2, 3, 4, 5]), segment(&[6, 7, 8])];
        let selected = HashSet::from([(0, 1), (0, 2), (0, 4), (0, 5), (1, 0), (1, 99)]);
        assert_eq!(selected_track_link_count(&segments, &selected), 2);
        assert_eq!(break_selected_track_links(&mut segments, &selected), 2);
        assert_eq!(ids(&segments), vec![vec![0, 1], vec![2, 3, 4], vec![5], vec![6, 7, 8]]);
        assert_eq!(segments.iter().flat_map(|s| &s.points).map(|p| p.time.unwrap() as usize)
            .collect::<Vec<_>>(), (0..9).collect::<Vec<_>>());
    }

    #[test]
    fn nonadjacent_selection_and_segment_boundary_are_noops() {
        let mut segments = vec![segment(&[0, 1, 2]), segment(&[3, 4])];
        let selected = HashSet::from([(0, 0), (0, 2), (1, 0), (1, usize::MAX)]);
        assert_eq!(break_selected_track_links(&mut segments, &selected), 0);
        assert_eq!(ids(&segments), vec![vec![0, 1, 2], vec![3, 4]]);
    }

    #[test]
    fn uav_transfer_requires_pause_distance_and_stop_restart() {
        let make = |gap_m: f64, pause: f64, stop: bool| {
            let slow = if stop { 2.0 } else { 18.0 };
            let steps = [18.0, 18.0, 16.0, 8.0, slow, gap_m,
                slow, 8.0, 16.0, 18.0, 18.0];
            let mut seg = segment(&[0]);
            let mut x = 0.0;
            let mut time = 0.0;
            for (i, d) in steps.iter().enumerate() {
                x += d;
                time += if i == 5 { pause } else { 1.0 };
                seg.points.push(TrackPoint { lat: 0.0, lon: x / 111_194.9266,
                    ele: None, time: Some(time), hdop: None, speed_m_s: None });
            }
            Track { id: 1, name: "BPLA".into(), color: [0; 3], visible: true,
                segments: vec![seg], source: FileSource::New, props: TrackProps::default(),
                area: None, cached_points: 0, cached_distance_m: 0.0 }
        };
        assert_eq!(potential_uav_transfer_links(&make(100.0, 300.0, true)), vec![(0, 6)]);
        assert!(potential_uav_transfer_links(&make(20.0, 300.0, true)).is_empty());
        assert!(potential_uav_transfer_links(&make(100.0, 2.0, true)).is_empty());
        assert!(potential_uav_transfer_links(&make(100.0, 300.0, false)).is_empty());
        let mut missing = make(100.0, 300.0, true);
        missing.segments[0].points[5].time = None;
        assert!(potential_uav_transfer_links(&missing).is_empty());
    }

    #[test]
    fn sparse_slow_copter_flags_only_large_unrecorded_gaps() {
        let make = |gap_m: f64, pause: f64, normal_dt: f64| {
            let mut seg = segment(&[0]);
            let mut x = 0.0;
            let mut time = 0.0;
            for i in 0..31 {
                x += if i == 15 { gap_m } else { 20.0 };
                time += if i == 15 { pause } else { normal_dt };
                seg.points.push(TrackPoint { lat: 0.0, lon: x / 111_194.9266,
                    ele: None, time: Some(time), hdop: None, speed_m_s: None });
            }
            Track { id: 1, name: "BPLA".into(), color: [0; 3], visible: true,
                segments: vec![seg], source: FileSource::New, props: TrackProps::default(),
                area: None, cached_points: 0, cached_distance_m: 0.0 }
        };
        assert_eq!(potential_uav_transfer_links(&make(200.0, 400.0, 6.0)), vec![(0, 16)]);
        assert!(potential_uav_transfer_links(&make(90.0, 400.0, 6.0)).is_empty());
        assert!(potential_uav_transfer_links(&make(200.0, 60.0, 6.0)).is_empty());
        assert!(potential_uav_transfer_links(&make(200.0, 400.0, 1.0)).is_empty());
    }

    #[test]
    fn deletes_ranges_and_keeps_their_borders_disconnected() {
        let mut segments = vec![segment(&[0, 1, 2, 3, 4, 5, 6, 7])];
        let selected = HashSet::from([(0, 2), (0, 3), (0, 5)]);
        assert_eq!(remove_selected_track_points(&mut segments, &selected, true), 3);
        assert_eq!(ids(&segments), vec![vec![0, 1], vec![4], vec![6, 7]]);
    }

    #[test]
    fn regular_deletion_still_connects_retained_neighbours() {
        let mut segments = vec![segment(&[0, 1, 2, 3, 4])];
        let selected = HashSet::from([(0, 1), (0, 3)]);
        assert_eq!(remove_selected_track_points(&mut segments, &selected, false), 2);
        assert_eq!(ids(&segments), vec![vec![0, 2, 4]]);
    }

    #[test]
    fn original_segment_boundaries_are_never_joined() {
        let mut segments = vec![segment(&[0, 1, 2]), segment(&[10, 11, 12])];
        let selected = HashSet::from([(0, 1), (1, 0)]);
        assert_eq!(remove_selected_track_points(&mut segments, &selected, true), 2);
        assert_eq!(ids(&segments), vec![vec![0], vec![2], vec![11, 12]]);
    }

    #[test]
    fn deleting_ends_or_every_point_does_not_create_empty_segments() {
        let mut segments = vec![segment(&[0, 1, 2, 3, 4])];
        let selected = HashSet::from([(0, 0), (0, 1), (0, 4)]);
        assert_eq!(remove_selected_track_points(&mut segments, &selected, true), 3);
        assert_eq!(ids(&segments), vec![vec![2, 3]]);

        let all = HashSet::from([(0, 0), (0, 1)]);
        assert_eq!(remove_selected_track_points(&mut segments, &all, true), 2);
        assert!(segments.is_empty());
    }

    #[test]
    fn deleted_region_does_not_contribute_a_bridge_to_length() {
        let mut segments = vec![segment(&[0, 1, 2, 3, 4])];
        let selected = HashSet::from([(0, 2)]);
        remove_selected_track_points(&mut segments, &selected, true);
        assert_eq!(ids(&segments), vec![vec![0, 1], vec![3, 4]]);
        let split_m: f64 = segments.iter().flat_map(|s| s.points.windows(2))
            .map(|p| haversine_m(p[0].lat, p[0].lon, p[1].lat, p[1].lon))
            .sum();
        let stitched: f64 = [0, 1, 3, 4].windows(2).map(|w| {
            haversine_m(0.0, w[0] as f64 * 0.001, 0.0, w[1] as f64 * 0.001)
        }).sum();
        assert!(split_m < stitched);
    }

    #[test]
    fn out_of_range_selection_is_ignored() {
        let mut segments = vec![segment(&[0, 1, 2])];
        assert_eq!(remove_selected_track_points(
            &mut segments, &HashSet::from([(0, 99), (7, 1)]), true,
        ), 0);
        assert_eq!(ids(&segments), vec![vec![0, 1, 2]]);
    }
}

pub fn haversine_m(lat1: f64, lon1: f64, lat2: f64, lon2: f64) -> f64 {
    const R: f64 = 6_371_000.0;
    let (p1, p2) = (lat1.to_radians(), lat2.to_radians());
    let dp = (lat2 - lat1).to_radians();
    let dl = (lon2 - lon1).to_radians();
    let a = (dp / 2.0).sin().powi(2) + p1.cos() * p2.cos() * (dl / 2.0).sin().powi(2);
    2.0 * R * a.sqrt().asin()
}

pub fn recompute_track_stats(track: &mut Track) {
    let mut points = 0usize;
    let mut dist = 0.0f64;
    for seg in &track.segments {
        points += seg.points.len();
        for w in seg.points.windows(2) {
            dist += haversine_m(w[0].lat, w[0].lon, w[1].lat, w[1].lon);
        }
    }
    track.cached_points = points;
    track.cached_distance_m = dist;
}
