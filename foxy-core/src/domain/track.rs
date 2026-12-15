use serde::{Deserialize, Serialize};
use std::collections::HashSet;
use std::ops::{Deref, DerefMut};
use std::sync::{Arc, Weak};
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

/// Geometry shared by track versions, copies, session snapshots and Undo.
/// Mutating through this wrapper always detaches shared data first. The
/// transparent representation preserves the existing JSON and MessagePack
/// sequence of segments, including empty segments and exact point values.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(transparent)]
pub struct SharedSegments(Arc<Vec<TrackSegment>>);

impl From<Vec<TrackSegment>> for SharedSegments {
    fn from(segments: Vec<TrackSegment>) -> Self {
        Self(Arc::new(segments))
    }
}

impl FromIterator<TrackSegment> for SharedSegments {
    fn from_iter<I: IntoIterator<Item = TrackSegment>>(iter: I) -> Self {
        Self::from(iter.into_iter().collect::<Vec<_>>())
    }
}

impl Deref for SharedSegments {
    type Target = Vec<TrackSegment>;

    fn deref(&self) -> &Self::Target { self.0.as_ref() }
}

impl DerefMut for SharedSegments {
    fn deref_mut(&mut self) -> &mut Self::Target { Arc::make_mut(&mut self.0) }
}

impl<'a> IntoIterator for &'a SharedSegments {
    type Item = &'a TrackSegment;
    type IntoIter = std::slice::Iter<'a, TrackSegment>;

    fn into_iter(self) -> Self::IntoIter { self.iter() }
}

impl<'a> IntoIterator for &'a mut SharedSegments {
    type Item = &'a mut TrackSegment;
    type IntoIter = std::slice::IterMut<'a, TrackSegment>;

    fn into_iter(self) -> Self::IntoIter { self.iter_mut() }
}

impl SharedSegments {
    /// Identity of the allocation, not the first vertex (also for empty tracks).
    pub fn identity(&self) -> *const Vec<TrackSegment> { Arc::as_ptr(&self.0) }

    /// A weak identity lets derived caches detect edits without retaining the
    /// geometry or forcing a deep copy when there are no other strong owners.
    pub fn downgrade(&self) -> Weak<Vec<TrackSegment>> { Arc::downgrade(&self.0) }

    pub fn allocated_bytes(&self) -> usize {
        let mut bytes = std::mem::size_of::<Vec<TrackSegment>>()
            .saturating_add(self.capacity().saturating_mul(std::mem::size_of::<TrackSegment>()));
        for segment in self {
            bytes = bytes.saturating_add(segment.points.capacity()
                .saturating_mul(std::mem::size_of::<TrackPoint>()));
        }
        bytes
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub enum LineStyle { Solid, Dash, Dot, DashDot, DashDotDot }
impl LineStyle {
    /// Alternating dash and gap lengths in logical pixels, as in Iced.
    /// Each original edge starts a new pattern; clipping must preserve its phase.
    pub fn dash_pattern(&self) -> &'static [f32] {
        match self {
            Self::Solid => &[],
            Self::Dash => &[10.0, 8.0],
            Self::Dot => &[2.0, 6.0],
            Self::DashDot => &[10.0, 6.0, 2.0, 6.0],
            Self::DashDotDot => &[10.0, 6.0, 2.0, 6.0, 2.0, 6.0],
        }
    }
}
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

impl FillType {
    /// Existing Foxy polygon rendering: hatch styles are stored unchanged,
    /// but are displayed as a translucent solid color, not a hatch pattern.
    pub fn opacity(&self) -> f32 {
        match self { Self::None => 0.0, Self::Solid => 1.0, _ => 0.3 }
    }
}

#[cfg(test)]
#[test]
fn fill_opacity_matches_existing_display_policy() {
    assert_eq!(FillType::None.opacity(), 0.0);
    assert_eq!(FillType::Solid.opacity(), 1.0);
    for style in [FillType::Diagonal1, FillType::Diagonal2, FillType::CrossHatch,
        FillType::DiagCross, FillType::Horizontal, FillType::Vertical] {
        assert_eq!(style.opacity(), 0.3);
    }
}

impl Default for FillType { fn default() -> Self { Self::None } }
impl std::fmt::Display for FillType {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result { write!(f, "{:?}", self) }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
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
    pub segments: SharedSegments,
    pub source: FileSource,
    pub props: TrackProps,
    // Compact MessagePack encodes struct fields in order; an absent area
    // must occupy its own slot (nil), just like other optional fields.
    #[serde(default)]
    pub area: Option<AreaKind>,
    /// Imported geometry that has not been explicitly simplified in Foxy.
    /// Keep this last in the serialized positional schema.
    #[serde(default)]
    pub needs_simplification: bool,
    
    #[serde(skip)]
    pub cached_points: usize,
    #[serde(skip)]
    pub cached_distance_m: f64,
}


/// A completed, locally drawn line has no receiver metadata. The caller
/// supplies the session ID and localized name; the default style is shared
/// by Iced and Slint, including the description and line color.
pub fn new_drawn_track(id: u64, name: String, color: [u8; 3], points: Vec<TrackPoint>) -> Track {
    let mut track = Track {
        id, name: name.clone(), color, visible: true,
        segments: vec![TrackSegment { points }].into(), source: FileSource::New,
        props: TrackProps { description: name, line_color: color, ..Default::default() },
        area: None, needs_simplification: false, cached_points: 0, cached_distance_m: 0.0,
    };
    recompute_track_stats(&mut track);
    track
}

/// Install the existing Area representation: analytic kind plus a closed
/// contour for ordinary rendering and export. The editor owns validation,
/// permissions, closure and the history transaction.
pub fn install_area_geometry(track: &mut Track, kind: AreaKind, ring: Vec<(f64, f64)>) {
    track.area = Some(kind);
    track.props.poly_type = PolyType::Polygon;
    track.segments = vec![TrackSegment { points: ring.into_iter().map(|(lon, lat)| TrackPoint {
        lon, lat, ele: None, time: None, hdop: None, speed_m_s: None,
    }).collect() }].into();
    recompute_track_stats(track);
}

/// Default style and provenance of a newly drawn Area, shared with Iced.
pub fn new_area_track(id: u64, name: String, kind: AreaKind, ring: Vec<(f64, f64)>) -> Track {
    let color = match &kind {
        AreaKind::Circle { .. } => [0x2a, 0x7f, 0xff],
        AreaKind::Polygon => [255, 140, 0],
    };
    let mut track = Track {
        id, name: name.clone(), color, visible: true, segments: Default::default(),
        source: FileSource::New,
        props: TrackProps { description: name, line_color: color,
            poly_type: PolyType::Polygon, fill_color: color, fill_type: FillType::Diagonal1,
            ..Default::default() },
        area: None, needs_simplification: false, cached_points: 0, cached_distance_m: 0.0,
    };
    install_area_geometry(&mut track, kind, ring);
    track
}

/// The established DrawTrack/Freehand continuation rule: extend the last
/// segment and invalidate all old elevation/time values. Other receiver
/// fields, segment boundaries, ID, style and provenance are preserved.
/// The caller checks source protection, validity and minimum point count,
/// and owns the history transaction; this helper does not write any files.
pub fn append_drawn_points(track: &mut Track, points: Vec<TrackPoint>) {
    for segment in &mut track.segments {
        for point in &mut segment.points {
            point.ele = None;
            point.time = None;
        }
    }
    if let Some(last) = track.segments.last_mut() {
        last.points.extend(points);
    } else {
        track.segments.push(TrackSegment { points });
    }
    recompute_track_stats(track);
}

#[cfg(test)]
#[test]
fn drawn_track_constructor_and_empty_segment_continuation() {
    let fix=|lon| TrackPoint { lon,lat:55.0,ele:None,time:None,hdop:None,speed_m_s:None };
    let points=vec![fix(82.0),fix(82.01)];
    let mut track=new_drawn_track(10,"New track #10".into(),[30,90,180],points.clone());
    assert_eq!(track.cached_points,2); assert!(track.cached_distance_m>0.0);
    assert_eq!(track.props.description,track.name); assert_eq!(track.props.line_width,2.0);
    assert_eq!(track.props.line_style,LineStyle::Solid); assert_eq!(track.source,FileSource::New);
    track.segments=SharedSegments::default();
    append_drawn_points(&mut track,points.clone());
    assert_eq!(track.segments.len(),1); assert_eq!(track.cached_points,2);
    track.segments.push(TrackSegment{points:Vec::new()});
    append_drawn_points(&mut track,points);
    assert_eq!(track.segments.len(),2); assert_eq!(track.cached_points,4);
    assert_eq!(track.segments[0].points.len(),2); assert_eq!(track.segments[1].points.len(),2);
}

#[cfg(test)]
#[test]
fn new_circle_area_uses_legacy_style_and_exact_closed_contour() {
    let center_lon=11.4;let center_lat=47.2;let radius_m=1250.0;
    let kind=AreaKind::Circle {center_lon,center_lat,radius_m};
    let ring=crate::map::hit::circle_ring(center_lon,center_lat,radius_m);
    let track=new_area_track(42,"Circle 42".into(),kind.clone(),ring.clone());
    assert_eq!(track.area,Some(kind));assert_eq!(track.id,42);
    assert_eq!(track.props.description,track.name);
    assert_eq!(track.props.line_color,[0x2a,0x7f,0xff]);
    assert_eq!(track.props.fill_color,track.props.line_color);
    assert_eq!(track.props.fill_type,FillType::Diagonal1);assert_eq!(track.props.poly_type,PolyType::Polygon);
    assert_eq!(track.source,FileSource::New);assert!(track.visible && !track.needs_simplification);
    assert_eq!(track.segments.len(),1);assert_eq!(track.cached_points,129);
    let points=&track.segments[0].points;
    assert_eq!(points.iter().map(|p|(p.lon,p.lat)).collect::<Vec<_>>(),ring);
    assert_eq!(ring.first(),ring.last());
    assert!(points.iter().all(|p|p.ele.is_none()&&p.time.is_none()&&p.hdop.is_none()&&p.speed_m_s.is_none()));
}

/// Imported PLT is considered already prepared; locally created geometry is not marked.
pub fn source_needs_simplification(source: &FileSource) -> bool {
    match source {
        FileSource::New => false,
        FileSource::File { path, .. } | FileSource::Synced { path } =>
            !path.extension().and_then(|ext| ext.to_str())
                .is_some_and(|ext| ext.eq_ignore_ascii_case("plt")),
    }
}

/// Only interior points can split a segment into two with a shared fix.
pub fn can_split_segment_at_shared_point(segments: &[TrackSegment], seg: usize, point: usize) -> bool {
    segments.get(seg).is_some_and(|s| point > 0 && point < s.points.len().saturating_sub(1))
}

/// Split one segment, preserving the complete original boundary fix on both
/// sides (including time and receiver measurements). Other segments are untouched.
pub fn split_segment_at_shared_point(segments: &mut Vec<TrackSegment>, seg: usize, point: usize) -> bool {
    if !can_split_segment_at_shared_point(segments, seg, point) { return false; }
    let segment = &mut segments[seg];
    let boundary = segment.points[point].clone();
    let mut right = segment.points.split_off(point + 1);
    right.insert(0, boundary);
    segments.insert(seg + 1, TrackSegment { points: right });
    true
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SegmentStitchError {
    NotAdjacent,
    MissingSegment,
    NotLastPoint,
    NotFirstPoint,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct SegmentStitch {
    pub distance_m: f64,
    pub deduplicated: bool,
}

/// Validate two selected endpoints in source order. Never jump across empty
/// segments. Preserve the legacy strict 1.5 m deduplication threshold.
pub fn inspect_segment_stitch(segments: &[TrackSegment], a: (usize, usize), b: (usize, usize))
    -> Result<SegmentStitch, SegmentStitchError>
{
    use SegmentStitchError::*;
    if a.0.checked_add(1) != Some(b.0) { return Err(NotAdjacent); }
    let left = segments.get(a.0).ok_or(MissingSegment)?;
    let right = segments.get(b.0).ok_or(MissingSegment)?;
    if left.points.len().checked_sub(1) != Some(a.1) { return Err(NotLastPoint); }
    if b.1 != 0 { return Err(NotFirstPoint); }
    let first = right.points.first().ok_or(MissingSegment)?;
    let last = &left.points[a.1];
    let distance_m = haversine_m(last.lat, last.lon, first.lat, first.lon);
    Ok(SegmentStitch { distance_m, deduplicated: distance_m < 1.5 })
}

/// Stitch differs from Join: only the second boundary fix is removed if
/// the endpoints are close enough. The first fix is retained unchanged.
pub fn stitch_segments_at_points(segments: &mut Vec<TrackSegment>, a: (usize, usize), b: (usize, usize))
    -> Result<SegmentStitch, SegmentStitchError>
{
    let result = inspect_segment_stitch(segments, a, b)?;
    let right = segments.remove(b.0);
    segments[a.0].points.extend(right.points.into_iter().skip(if result.deduplicated { 1 } else { 0 }));
    Ok(result)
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

/// A join is the boundary between two immediately adjacent nonempty segments.
/// Both endpoints must be selected; unlike Stitch, this never drops a fix.
pub fn selected_segment_joins(segments: &[TrackSegment], selected: &HashSet<(usize, usize)>) -> Vec<usize> {
    segments.windows(2).enumerate().filter_map(|(i, pair)| {
        let last = pair[0].points.len().checked_sub(1)?;
        (!pair[1].points.is_empty() && selected.contains(&(i, last))
            && selected.contains(&(i + 1, 0))).then_some(i)
    }).collect()
}

/// Join original boundaries in one linear pass, so earlier joins cannot shift
/// later boundary indices. Preserve empty segments and every original fix.
pub fn join_segment_links(segments: &mut Vec<TrackSegment>, links: &[usize]) -> usize {
    let links: HashSet<_> = links.iter().copied().filter(|&i| {
        i.checked_add(1).and_then(|next| segments.get(next)).is_some_and(|s| !s.points.is_empty())
            && segments.get(i).is_some_and(|s| !s.points.is_empty())
    }).collect();
    if links.is_empty() { return 0; }
    let mut output: Vec<TrackSegment> = Vec::with_capacity(segments.len() - links.len());
    for (i, segment) in std::mem::take(segments).into_iter().enumerate() {
        if i > 0 && links.contains(&(i - 1)) {
            output.last_mut().expect("validated join boundary").points.extend(segment.points);
        } else {
            output.push(segment);
        }
    }
    *segments = output;
    links.len()
}

fn timed_step(a: &TrackPoint, b: &TrackPoint) -> Option<(f64, f64)> {
    let dt = b.time? - a.time?;
    let d = haversine_m(a.lat, a.lon, b.lat, b.lon);
    (dt.is_finite() && dt > 0.0 && d.is_finite()).then_some((d, dt))
}

/// Conservative proposals only: genuine long pauses, missing time and
/// implausible motion never become automatic joins. Infer cadence from
/// existing recorded links when possible, otherwise from short boundaries.
pub fn segment_join_candidates(track: &Track) -> Vec<usize> {
    if track.segments.len() < 2 || track.area.is_some() || track.props.poly_type != PolyType::Line {
        return Vec::new();
    }
    let boundaries: Vec<_> = track.segments.windows(2).map(|p| {
        timed_step(p[0].points.last()?, p[1].points.first()?)
    }).collect();
    let mut samples: Vec<_> = track.segments.iter().flat_map(|s| s.points.windows(2))
        .filter_map(|p| timed_step(&p[0], &p[1]))
        .filter(|&(_, dt)| dt <= 30.0).collect();
    if samples.len() < 8 {
        samples.extend(boundaries.iter().flatten().copied().filter(|&(_, dt)| dt <= 30.0));
    }
    // With little reference data, use conservative floors for review.
    let median = |mut v: Vec<f64>, fallback: f64| {
        v.sort_by(f64::total_cmp);
        v.get(v.len() / 2).copied().unwrap_or(fallback)
    };
    let dt = median(samples.iter().map(|s| s.1).collect(), 5.0);
    let step = median(samples.iter().map(|s| s.0).collect(), 5.0);
    let speed = median(samples.iter().map(|s| s.0 / s.1).collect(), 1.0);
    boundaries.iter().enumerate().filter_map(|(i, s)| {
        let (d, t) = (*s)?;
        (t <= (2.0 * dt).clamp(2.0, 30.0)
            && d <= (4.0 * step).clamp(30.0, 200.0)
            && d / t <= (3.0 * speed).clamp(6.0, 70.0)).then_some(i)
    }).collect()
}

/// Automatic repair is reserved for overwhelming singleton fragmentation.
/// Ordinary multi-segment tracks, especially reviewed UAV transfers, are not
/// automatically joined. The 90% test still permits a real gap to survive.
pub fn automatic_segment_joins(track: &Track) -> Vec<usize> {
    let n = track.segments.len();
    if n < 20 || track.segments.iter().filter(|s| s.points.len() == 1).count() * 5 < n * 4
        || track.segments.iter().any(|s| s.points.is_empty()
            || s.points.iter().any(|p| !p.time.is_some_and(f64::is_finite))
            || s.points.windows(2).any(|p| timed_step(&p[0], &p[1]).is_none())) {
        return Vec::new();
    }
    let candidates: Vec<_> = segment_join_candidates(track).into_iter().filter(|&i| {
        timed_step(track.segments[i].points.last().unwrap(), &track.segments[i+1].points[0])
            .is_some_and(|(d, dt)| d / dt <= 12.0)
    }).collect();
    if candidates.len() * 10 >= (n - 1) * 9 { candidates } else { Vec::new() }
}

/// Select only endpoints that cannot implicitly select a rejected boundary.
/// Two singleton segments between candidates could otherwise bridge a real
/// gap. Defer the later candidate in that exceptional case to another pass.
pub fn segment_join_review_points(track: &Track, links: &[usize]) -> HashSet<(usize, usize)> {
    let mut selected = HashSet::new();
    let allowed: HashSet<_> = links.iter().copied().collect();
    let mut ordered: Vec<_> = allowed.iter().copied().collect();
    ordered.sort_unstable();
    for i in ordered {
        let Some(last) = track.segments.get(i).and_then(|s| s.points.len().checked_sub(1)) else { continue; };
        if track.segments.get(i + 1).is_none_or(|s| s.points.is_empty()) { continue; }
        if i > 0 && last == 0 && !allowed.contains(&(i - 1))
            && track.segments[i - 1].points.len().checked_sub(1)
                .is_some_and(|p| selected.contains(&(i - 1, p))) { continue; }
        selected.insert((i, last));
        selected.insert((i + 1, 0));
    }
    selected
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

    fn fragmented_track(count: usize) -> Track {
        let segments = (0..count).map(|i| {
            let mut s = segment(&[i]);
            s.points[0].lon = i as f64 * 0.00002;
            s.points[0].time = Some(i as f64 * 5.0);
            s
        }).collect();
        Track {
            id: 1, name: "fragmented".into(), color: [0; 3], visible: true,
            segments, source: FileSource::New, props: TrackProps::default(),
            area: None, needs_simplification: false, cached_points: count, cached_distance_m: 0.0,
        }
    }

    #[test]
    fn joins_multiple_boundaries_in_original_order_without_deduplication() {
        let mut segments = vec![segment(&[0, 1]), segment(&[1, 2]),
            segment(&[3]), segment(&[4, 5]), segment(&[6])];
        let selected = HashSet::from([(0, 1), (1, 0), (1, 1), (2, 0), (3, 1), (4, 0)]);
        let links = selected_segment_joins(&segments, &selected);
        assert_eq!(links, vec![0, 1, 3]);
        assert_eq!(join_segment_links(&mut segments, &links), 3);
        assert_eq!(ids(&segments), vec![vec![0, 1, 1, 2, 3], vec![4, 5, 6]]);
        assert_eq!(segments.iter().map(|s| s.points.len()).sum::<usize>(), 8);
    }

    #[test]
    fn pathological_singletons_are_joined_but_long_pause_is_preserved() {
        let mut track = fragmented_track(100);
        // A genuine gap inside otherwise pathological fragmentation.
        for seg in &mut track.segments[50..] {
            seg.points[0].time = seg.points[0].time.map(|t| t + 600.0);
        }
        let links = automatic_segment_joins(&track);
        assert_eq!(links.len(), 98);
        assert!(!links.contains(&49));
        assert_eq!(join_segment_links(&mut track.segments, &links), 98);
        assert_eq!(track.segments.iter().map(|s| s.points.len()).collect::<Vec<_>>(), vec![50, 50]);
        assert!(automatic_segment_joins(&track).is_empty());
        assert!(segment_join_candidates(&track).is_empty());
    }

    #[test]
    fn small_fragmentation_requires_manual_review_and_missing_time_never_auto_joins() {
        let mut track = fragmented_track(4);
        assert_eq!(segment_join_candidates(&track), vec![0, 1, 2]);
        assert!(automatic_segment_joins(&track).is_empty());
        track = fragmented_track(30);
        track.segments[10].points[0].time = None;
        assert!(automatic_segment_joins(&track).is_empty());
        let candidates = segment_join_candidates(&track);
        assert!(!candidates.contains(&9) && !candidates.contains(&10));
    }

    #[test]
    fn review_selection_never_implicitly_joins_a_rejected_boundary() {
        let track = fragmented_track(4);
        let selected = segment_join_review_points(&track, &[2, 0]);
        assert_eq!(selected_segment_joins(&track.segments, &selected), vec![0]);
        let selected = segment_join_review_points(&track, &[0, 1, 2]);
        assert_eq!(selected_segment_joins(&track.segments, &selected), vec![0, 1, 2]);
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
                segments: vec![seg].into(), source: FileSource::New, props: TrackProps::default(),
                area: None, needs_simplification: false, cached_points: 0, cached_distance_m: 0.0 }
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
                segments: vec![seg].into(), source: FileSource::New, props: TrackProps::default(),
                area: None, needs_simplification: false, cached_points: 0, cached_distance_m: 0.0 }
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

/// Combine whole tracks in caller-supplied list order. The first source
/// determines the resulting ID, name, visibility and properties. Segment
/// boundaries (including empty segments) and every original fix survive.
/// The result is not associated with an original file. Callers must
/// validate explicit selection, managed slots and own the transaction.
pub fn merge_tracks_in_order<'a>(tracks: impl IntoIterator<Item = &'a Track>) -> Option<Track> {
    let mut tracks = tracks.into_iter();
    let first = tracks.next()?;
    if first.area.is_some() || matches!(&first.source, FileSource::Synced { .. }) { return None; }
    let mut merged = first.clone();
    let mut count = 1;
    for track in tracks {
        if track.area.is_some() || matches!(&track.source, FileSource::Synced { .. }) { return None; }
        merged.segments.extend(track.segments.iter().cloned());
        merged.needs_simplification |= track.needs_simplification;
        count += 1;
    }
    if count < 2 { return None; }
    merged.source = FileSource::New;
    recompute_track_stats(&mut merged);
    Some(merged)
}

/// Separate each original segment into a whole track, in source order.
/// Preserve the original ID on the first result and use a reserved range
/// for the rest. The caller must ensure the range is session-wide unique.
/// Return the advanced counter only on successful preparation.
pub fn split_track_by_segments(source: &Track, first_new_id: u64) -> Option<(Vec<Track>, u64)> {
    if source.area.is_some() || matches!(&source.source, FileSource::Synced { .. })
        || source.segments.len() <= 1 || first_new_id <= source.id { return None; }
    let count = u64::try_from(source.segments.len() - 1).ok()?;
    let next = first_new_id.checked_add(count)?;
    let tracks = source.segments.iter().enumerate().map(|(i, segment)| {
        let mut track = source.clone();
        track.id = if i == 0 { source.id } else { first_new_id + (i - 1) as u64 };
        track.name = format!("{}_Segment_{}", source.name, i + 1);
        track.props.description = track.name.clone();
        track.segments = vec![segment.clone()].into();
        track.source = FileSource::New;
        recompute_track_stats(&mut track);
        track
    }).collect();
    Some((tracks, next))
}

/// Whole-track split at an original vertex, not a projected edge point.
/// Endpoints of the complete track cannot be split. Empty segments do not
/// count as preceding/following fixes. An internal segment endpoint is valid.
pub fn can_split_track_at_vertex(source: &Track, segment: usize, point: usize) -> bool {
    if source.area.is_some() || matches!(&source.source, FileSource::Synced { .. }) { return false; }
    let Some(points) = source.segments.get(segment).map(|s| &s.points) else { return false; };
    if point >= points.len() { return false; }
    (point > 0 || source.segments[..segment].iter().any(|s| !s.points.is_empty()))
        && (point + 1 < points.len() || source.segments[segment + 1..].iter().any(|s| !s.points.is_empty()))
}

/// Split into two objects, sharing exactly the split fix. Preserve every
/// original segment boundary, including empty segments, rather than flattening
/// the source (which would invent edges across recording gaps). Keep the first
/// object's identity and file association; the second is a new local object.
/// The caller reserves a session-wide ID and supplies the legacy localized name.
pub fn split_track_at_vertex(source: &Track, segment: usize, point: usize,
    new_id: u64, new_name: String) -> Option<(Track, Track, u64)> {
    if new_id <= source.id || !can_split_track_at_vertex(source, segment, point) { return None; }
    let next = new_id.checked_add(1)?;
    let original = &source.segments[segment].points;
    let mut left = source.segments[..segment].to_vec();
    left.push(TrackSegment { points: original[..=point].to_vec() });
    let mut right = vec![TrackSegment { points: original[point..].to_vec() }];
    right.extend(source.segments[segment + 1..].iter().cloned());
    let mut first = source.clone();
    first.segments = left.into();
    let mut second = source.clone();
    second.id = new_id;
    second.name = new_name;
    second.visible = true;
    second.source = FileSource::New;
    second.segments = right.into();
    recompute_track_stats(&mut first);
    recompute_track_stats(&mut second);
    Some((first, second, next))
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

#[cfg(test)]
mod whole_track_structure_tests {
    use super::*;

    fn fixture(id: u64) -> Track {
        let point = |n: f64| TrackPoint { lon: 82.123456789 + n * 0.001, lat: 55.123456789,
            ele: Some(n), time: Some(1000.25 + n), hdop: Some(0.75), speed_m_s: Some(2.5) };
        let mut track = new_drawn_track(id, format!("Track {id}"), [1,2,3], vec![point(0.0),point(1.0)]);
        track.segments.push(TrackSegment { points: vec![] });
        track.segments.push(TrackSegment { points: vec![point(3.0)] });
        track.source = FileSource::File { path: "original.plt".into(), read_only: false };
        track.props.line_width = 12.5;
        recompute_track_stats(&mut track);
        track
    }

    #[test]
    fn whole_track_merge_preserves_all_fixes_and_segment_boundaries_in_input_order() {
        let mut a = fixture(8); let mut b = fixture(2);
        a.visible = false; b.needs_simplification = true; b.color = [4,5,6];
        let mut expected = a.segments.to_vec(); expected.extend(b.segments.iter().cloned());
        let merged = merge_tracks_in_order([&a,&b]).unwrap();
        assert_eq!(merged.id,8); assert_eq!(merged.name,a.name); assert_eq!(merged.props,a.props);
        assert_eq!(merged.color,a.color); assert!(!merged.visible); assert!(merged.needs_simplification);
        assert!(matches!(&merged.source,FileSource::New));
        assert_eq!(serde_json::to_value(&merged.segments).unwrap(),serde_json::to_value(expected).unwrap());
        assert_eq!(merged.cached_points,a.cached_points+b.cached_points);
        assert!((merged.cached_distance_m-a.cached_distance_m-b.cached_distance_m).abs()<1e-8);
        assert_eq!(a.segments.len(),3); assert_eq!(b.segments.len(),3);
    }

    #[test]
    fn whole_track_split_preserves_empty_segments_properties_and_reserved_ids() {
        let mut a = fixture(8); a.visible=false; a.needs_simplification=true;
        let (parts,next)=split_track_by_segments(&a,30).unwrap();
        assert_eq!(next,32);
        assert_eq!(parts.iter().map(|t|t.id).collect::<Vec<_>>(),vec![8,30,31]);
        for (i,t) in parts.iter().enumerate() {
            assert_eq!(t.name,format!("Track 8_Segment_{}",i+1));
            let mut props=a.props.clone();props.description=t.name.clone();
            assert_eq!(t.props,props); assert_eq!(t.color,a.color); assert!(!t.visible);
            assert!(t.needs_simplification); assert!(matches!(&t.source,FileSource::New));
            assert_eq!(t.segments.len(),1);
            assert_eq!(serde_json::to_value(&t.segments[0]).unwrap(),serde_json::to_value(&a.segments[i]).unwrap());
            assert_eq!(t.cached_points,a.segments[i].points.len());
        }
        assert_eq!(parts[1].cached_points,0);
        assert!((parts.iter().map(|t|t.cached_distance_m).sum::<f64>()-a.cached_distance_m).abs()<1e-8);
        assert_eq!(a.name,"Track 8"); assert_eq!(a.segments.len(),3);
    }

    #[test]
    fn whole_track_vertex_split_preserves_every_original_gap_and_metadata() {
        let mut a = fixture(8);
        // Split a segment with three points between earlier and later gaps.
        let segment = a.segments[0].clone();
        let mut middle = segment.clone();
        middle.points.push(a.segments[2].points[0].clone());
        a.segments.insert(2,middle);
        a.segments.insert(3,TrackSegment {points:vec![]});
        a.needs_simplification = true;
        recompute_track_stats(&mut a);
        let (first,second,next)=split_track_at_vertex(&a,2,1,30,"second".into()).unwrap();
        assert_eq!(next,31); assert_eq!(first.id,8); assert_eq!(second.id,30);
        assert_eq!(first.name,a.name); assert_eq!(second.name,"second");
        assert_eq!(first.source,a.source); assert!(matches!(&second.source,FileSource::New));
        for t in [&first,&second] {
            assert_eq!(t.props,a.props); assert_eq!(t.color,a.color);
            assert!(t.visible && t.needs_simplification);
        }
        let mut left=a.segments[..2].to_vec();
        left.push(TrackSegment {points:a.segments[2].points[..=1].to_vec()});
        let mut right=vec![TrackSegment {points:a.segments[2].points[1..].to_vec()}];
        right.extend(a.segments[3..].iter().cloned());
        assert_eq!(serde_json::to_value(&first.segments).unwrap(),serde_json::to_value(left).unwrap());
        assert_eq!(serde_json::to_value(&second.segments).unwrap(),serde_json::to_value(right).unwrap());
        assert_eq!(first.cached_points+second.cached_points,a.cached_points+1);
        assert!((first.cached_distance_m+second.cached_distance_m-a.cached_distance_m).abs()<1e-8);
        assert_eq!(a.segments.len(),5);
    }

    #[test]
    fn whole_track_vertex_split_accepts_internal_boundaries_not_global_endpoints() {
        let mut a=fixture(8);
        a.segments.insert(0,TrackSegment {points:vec![]});
        a.segments.push(TrackSegment {points:vec![]});
        recompute_track_stats(&mut a);
        assert!(!can_split_track_at_vertex(&a,1,0));
        assert!(!can_split_track_at_vertex(&a,3,0));
        assert!(!can_split_track_at_vertex(&a,0,0));
        assert!(!can_split_track_at_vertex(&a,1,usize::MAX));
        assert!(!can_split_track_at_vertex(&a,usize::MAX,0));
        let (first,second,_)=split_track_at_vertex(&a,1,1,30,"second".into()).unwrap();
        assert_eq!(first.segments.len(),2); assert_eq!(second.segments.len(),4);
        assert_eq!(second.segments[0].points.len(),1);
        assert_eq!(second.segments[1].points.len(),0);
        assert_eq!(second.segments[2].points.len(),1);
        assert!((first.cached_distance_m+second.cached_distance_m-a.cached_distance_m).abs()<1e-8);
        // The first point of a later segment is also a valid interior fix.
        let later=a.segments[1].clone();
        a.segments[3]=later;
        let (first,second,_)=split_track_at_vertex(&a,3,0,30,"second".into()).unwrap();
        assert_eq!(first.segments.last().unwrap().points.len(),1);
        assert_eq!(second.segments[0].points.len(),2);
    }

    #[test]
    fn whole_track_vertex_split_rejects_protection_empty_geometry_and_exhausted_ids() {
        let mut a=fixture(8);
        assert!(split_track_at_vertex(&a,0,1,8,"second".into()).is_none());
        assert!(split_track_at_vertex(&a,0,1,u64::MAX,"second".into()).is_none());
        a.source=FileSource::Synced {path:"remote.plt".into()};
        assert!(!can_split_track_at_vertex(&a,0,1));
        a.source=FileSource::New;
        a.area=Some(AreaKind::Polygon);
        assert!(!can_split_track_at_vertex(&a,0,1));
        a.area=None; a.segments.clear();
        assert!(!can_split_track_at_vertex(&a,0,0));
    }

    #[test]
    fn whole_track_structure_rejects_bad_count_protection_and_exhausted_ids() {
        let a=fixture(8); let mut b=fixture(2);
        assert!(merge_tracks_in_order([&a]).is_none());
        assert!(split_track_by_segments(&a,8).is_none());
        assert!(split_track_by_segments(&a,u64::MAX-1).is_none());
        b.area=Some(AreaKind::Polygon);
        assert!(merge_tracks_in_order([&a,&b]).is_none());
        assert!(split_track_by_segments(&b,30).is_none());
        b.area=None; b.source=FileSource::Synced {path:"remote.plt".into()};
        assert!(merge_tracks_in_order([&b,&a]).is_none());
        assert!(split_track_by_segments(&b,30).is_none());
        b.source=FileSource::New; b.segments.truncate(1);
        assert!(split_track_by_segments(&b,30).is_none());
    }
}

#[cfg(test)]
mod shared_geometry_tests {
    use super::*;

    #[test]
    fn shared_segments_have_the_same_wire_format_as_a_plain_vec() {
        let original = vec![TrackSegment { points: vec![TrackPoint {
            lon: f64::from_bits(0x4054_c123_4567_89ab), lat: 55.0,
            ele: Some(12.5), time: Some(1_700_000_000.123),
            hdop: Some(0.7), speed_m_s: None,
        }] }, TrackSegment { points: vec![] }];
        let shared = SharedSegments::from(original.clone());
        let json = serde_json::to_vec(&original).unwrap();
        assert_eq!(serde_json::to_vec(&shared).unwrap(), json);
        let json_restored: SharedSegments = serde_json::from_slice(&json).unwrap();
        let plain_json: Vec<TrackSegment> = serde_json::from_slice(&json).unwrap();
        assert_eq!(serde_json::to_vec(&json_restored).unwrap(), serde_json::to_vec(&plain_json).unwrap());
        let mut binary = Vec::new();
        rmp_serde::encode::write(&mut binary, &original).unwrap();
        let mut shared_binary = Vec::new();
        rmp_serde::encode::write(&mut shared_binary, &shared).unwrap();
        assert_eq!(shared_binary, binary);
        let restored: SharedSegments = rmp_serde::decode::from_read(binary.as_slice()).unwrap();
        assert_eq!(restored.len(), 2);
        assert!(restored[1].points.is_empty());
        assert_eq!(restored[0].points[0].lon.to_bits(), original[0].points[0].lon.to_bits());
        let legacy: Vec<TrackSegment> = rmp_serde::decode::from_read(shared_binary.as_slice()).unwrap();
        assert_eq!(legacy[0].points[0].lon.to_bits(), original[0].points[0].lon.to_bits());
    }
}
