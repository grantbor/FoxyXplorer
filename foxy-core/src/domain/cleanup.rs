//! Ordinary one-click cleanup, extracted from the Iced recovery adapter.
//! No GUI, session mutation, file writes or new diagnostic heuristics.
use std::collections::HashSet;
use crate::domain::{self, recovery::{self, Diagnosis, MovementMode}};
use domain::Track;

/// Select every found coordinate candidate, including manual-review episodes.
/// Unpaired impossible transitions select BOTH endpoints because their bad
/// side is unknown. Only the operator can choose which points to delete.
pub fn cleanup_point_selection(
    track: &domain::Track, report: &recovery::Report,
) -> HashSet<(u64, usize, usize)> {
    let mut selected = HashSet::new();
    let mut add_interval = |seg_idx: usize, start: usize, end: usize| {
        let Some(segment) = track.segments.get(seg_idx) else { return; };
        if start > end || start >= segment.points.len() { return; }
        for point in start..=end.min(segment.points.len() - 1) {
            selected.insert((track.id, seg_idx, point));
        }
    };
    for range in &report.ranges {
        add_interval(range.segment, range.start, range.end);
    }
    for episode in &report.quality.episodes {
        add_interval(episode.segment, episode.start, episode.end);
    }
    // Once a concrete range explains a jump, do not also select its healthy
    // neighbouring fix. Both endpoints are needed only for unresolved jumps.
    for index in report.unresolved_jump_indices_with_reviews(
        0..report.ranges.len(), 0..report.quality.episodes.len(),
    ) {
        let jump = &report.severe_jumps[index];
        if jump.to_index > 0 {
            add_interval(jump.segment, jump.to_index - 1, jump.to_index);
        }
    }
    selected
}


/// Infer from a safe chronological ordering when a repair is possible.
/// Without such a repair, never fabricate timestamps or merge segments.
pub fn one_click_auto_profile(
    track: &domain::Track, chronology: &recovery::Report,
) -> recovery::MovementMode {
    if chronology.can_reorder {
        recovery::restored_segments(track, chronology)
            .map(|ordered| domain::profile::infer_movement_mode(
                &recovery::with_segments(track, ordered)))
            .unwrap_or(recovery::MovementMode::Unknown)
    } else {
        domain::profile::infer_movement_mode(track)
    }
}

/// There is no reliable UAV-vs-car classifier in the GPS movement profile.
/// Use the same named-track/callsign convention as imports, not speed alone.
pub fn is_uav_track(track: &domain::Track) -> bool {
    let named = crate::track_style::parse_named_track(&track.props.description)
        .or_else(|| crate::track_style::parse_named_track(&track.name))
        .map(|named| named.callsign)
        .or_else(|| crate::track_style::detect_callsign(&track.name))
        .or_else(|| crate::track_style::detect_callsign(&track.props.description))
        .unwrap_or_else(|| track.props.callsign.clone());
    // Legacy copter exports may have no GPX name or callsign; recognize their
    // explicit filename suffix without classifying an arbitrary fast track.
    let copter_name = |name: &str| {
        let lower = name.trim().to_ascii_lowercase();
        // Empty GPX names are imported as "<file stem>: trk#<n>".
        let stem = lower.split_once(": trk#").filter(|(_, suffix)|
            !suffix.is_empty() && suffix.bytes().all(|b| b.is_ascii_digit()))
            .map_or(lower.as_str(), |(stem, _)| stem);
        let lower = stem;
        lower == "copter" || lower.ends_with("_copter")
            || lower.strip_suffix("copter").is_some_and(|prefix| {
                prefix.len() == 8 && prefix.bytes().all(|b| b.is_ascii_digit())
            })
    };
    named.eq_ignore_ascii_case("BPLA") || (named.is_empty()
        && (copter_name(&track.name) || copter_name(&track.props.description)))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CleanupHistory { Join, Restore, Untangle, Duplicates }

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CleanupReview { Transfers, Suspects, Joins }

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CleanupNotice {
    Healthy, ChronologyRestored, ChronologyUnavailable, Untangled, Partial,
    Duplicates(usize), AutoJoins(usize), Transfers(usize), ResidualReview(usize),
    Suspects { count: usize, extensive: bool }, JoinReview(usize), JoinDeferred(usize),
}

/// Review indices belong ONLY to the final geometry, never to the source if
/// it was reordered. Callers must commit replacement, rebuild dependent
/// caches and only then publish review_points. None means preserve selection
/// unless there was an actual edit (which invalidates old indices).
#[derive(Debug)]
pub struct CleanupPlan {
    pub replacement: Option<Track>,
    pub history: Option<CleanupHistory>,
    pub review: Option<CleanupReview>,
    pub review_points: HashSet<(u64, usize, usize)>,
    pub notices: Vec<CleanupNotice>,
    pub mode: MovementMode,
    pub uav: bool,
}

/// Exactly the ordinary Iced pipeline: conservative automatic joins (not
/// UAV), existing chronology/duplicate plan, then one kind of manual review.
/// The caller checks Area/FoxySync/session permissions before invoking this.
/// A clone shares segments until an actual repair needs a new allocation.
pub fn prepare_cleanup(original: &Track) -> CleanupPlan {
    use CleanupNotice as N;
    use CleanupReview as R;
    let uav = is_uav_track(original);
    let mut track = original.clone();
    let automatic_links = if uav { Vec::new() } else { domain::automatic_segment_joins(&track) };
    let joined = if automatic_links.is_empty() { 0 } else {
        let count = domain::join_segment_links(&mut track.segments, &automatic_links);
        domain::recompute_track_stats(&mut track);
        count
    };
    let vehicle_report = recovery::analyze_with_mode(&track, MovementMode::Vehicle);
    let mode = if uav { MovementMode::Vehicle } else { one_click_auto_profile(&track, &vehicle_report) };
    let report = if mode == MovementMode::Vehicle { vehicle_report }
        else { recovery::analyze_with_mode(&track, mode) };
    let mut plan = CleanupPlan { replacement: None,
        history: (joined > 0).then_some(CleanupHistory::Join), review: None,
        review_points: HashSet::new(), notices: Vec::new(), mode, uav };
    let mut transfers = if uav && !report.can_reorder { domain::potential_uav_transfer_links(&track) }
        else { Vec::new() };
    let mut residual = HashSet::new();
    let mut extensive = false;
    if report.can_reorder {
        let Some(ordered) = recovery::restored_segments(&track, &report) else {
            plan.notices.push(N::ChronologyUnavailable);
            if joined > 0 { plan.replacement = Some(track); }
            return plan;
        };
        let untangled = report.diagnosis == Diagnosis::InterleavedSequences;
        let only_duplicates = report.diagnosis == Diagnosis::DuplicateFixes;
        if plan.history.is_none() {
            plan.history = Some(if report.duplicates_removed > 0 { CleanupHistory::Duplicates }
                else if untangled { CleanupHistory::Untangle } else { CleanupHistory::Restore });
        }
        track.segments = ordered.into();
        domain::recompute_track_stats(&mut track);
        if !only_duplicates {
            plan.notices.push(if untangled { N::Untangled }
                else if report.chronology_unresolved { N::Partial } else { N::ChronologyRestored });
        }
        if report.duplicates_removed > 0 { plan.notices.push(N::Duplicates(report.duplicates_removed)); }
        if only_duplicates && report.chronology_unresolved { plan.notices.push(N::ChronologyUnavailable); }
        let final_report = recovery::analyze_with_mode(&track, mode);
        if !final_report.can_reorder {
            residual = cleanup_point_selection(&track, &final_report);
            extensive = final_report.extensive_damage;
        }
        if uav { transfers = domain::potential_uav_transfer_links(&track); }
    } else {
        residual = cleanup_point_selection(&track, &report);
        extensive = report.extensive_damage;
        if report.chronology_unresolved { plan.notices.push(N::ChronologyUnavailable); }
        else if joined == 0 && residual.is_empty() && transfers.is_empty() { plan.notices.push(N::Healthy); }
    }
    let links = domain::segment_join_candidates(&track);
    let join_points = domain::segment_join_review_points(&track, &links);
    let join_count = domain::selected_segment_joins(&track.segments, &join_points).len();
    if !transfers.is_empty() {
        plan.review = Some(R::Transfers);
        plan.review_points = transfers.iter().flat_map(|&(seg, right)| {
            [(track.id, seg, right - 1), (track.id, seg, right)]
        }).collect();
        plan.notices.push(N::Transfers(transfers.len()));
        if !residual.is_empty() { plan.notices.push(N::ResidualReview(residual.len())); }
    } else if !residual.is_empty() {
        plan.review = Some(R::Suspects);
        plan.notices.push(N::Suspects { count: residual.len(), extensive });
        plan.review_points = residual;
    }
    if join_count > 0 {
        if plan.review.is_some() { plan.notices.push(N::JoinDeferred(join_count)); }
        else {
            plan.review = Some(R::Joins);
            plan.review_points = join_points.into_iter().map(|(seg, point)| (track.id, seg, point)).collect();
            plan.notices.retain(|n| *n != N::Healthy);
            plan.notices.push(N::JoinReview(join_count));
        }
    }
    if joined > 0 { plan.notices.insert(0, N::AutoJoins(joined)); }
    if plan.history.is_some() { plan.replacement = Some(track); }
    plan
}

#[cfg(test)]
mod tests {
    use super::*;
    use domain::{FileSource, TrackPoint, TrackSegment, TrackProps};

    fn point(i: usize) -> TrackPoint {
        TrackPoint { lat: 55.0, lon: 37.0 + i as f64 * 0.00001,
            ele: Some(i as f64 + 0.125), time: Some(i as f64), hdop: Some(0.75), speed_m_s: Some(1.0) }
    }
    fn source(segments: Vec<TrackSegment>) -> Track {
        let mut t = Track { id: 12, name: "ordinary".into(), color: [1,2,3], visible: true,
            segments: segments.into(), source: FileSource::New, props: TrackProps::default(),
            area: None, needs_simplification: false, cached_points: 0, cached_distance_m: 0.0 };
        domain::recompute_track_stats(&mut t);
        t
    }
    fn line(n: usize) -> Track { source(vec![TrackSegment { points: (0..n).map(point).collect() }]) }

    #[test]
    fn healthy_cleanup_has_no_replacement_or_review() {
        let t = line(12);
        let plan = prepare_cleanup(&t);
        assert!(plan.replacement.is_none() && plan.history.is_none() && plan.review.is_none());
        assert!(plan.review_points.is_empty());
        assert_eq!(plan.notices,vec![CleanupNotice::Healthy]);
    }

    #[test]
    fn exact_duplicate_removal_preserves_unique_fixes_and_source() {
        let mut t = line(12);
        let duplicate = t.segments[0].points[4].clone();
        t.segments[0].points.insert(5,duplicate);
        let plan = prepare_cleanup(&t);
        assert_eq!(plan.history,Some(CleanupHistory::Duplicates));
        assert!(plan.notices.contains(&CleanupNotice::Duplicates(1)));
        let repaired = plan.replacement.unwrap();
        assert_eq!(t.segments[0].points.len(),13);
        assert_eq!(repaired.cached_points,12);
        for (i,p) in repaired.segments[0].points.iter().enumerate() {
            let expected = point(i);
            assert_eq!((p.lat,p.lon,p.ele,p.time,p.hdop,p.speed_m_s),
                (expected.lat,expected.lon,expected.ele,expected.time,expected.hdop,expected.speed_m_s));
        }
    }

    #[test]
    fn safe_chronology_is_restored_and_profile_inferred_from_ordered_points() {
        let mut t = line(301);
        for (i,p) in t.segments[0].points.iter_mut().enumerate() {
            p.lon = 37.0 + i as f64 * 14.0 / 63_770.0;
            p.speed_m_s = Some(14.0);
            p.hdop = Some(5.0);
        }
        t.segments[0].points.swap(50,250);
        let plan = prepare_cleanup(&t);
        assert_eq!(plan.mode,MovementMode::Vehicle);
        assert_eq!(plan.history,Some(CleanupHistory::Restore));
        let fixed = plan.replacement.unwrap();
        assert_eq!(fixed.cached_points,301);
        assert!(fixed.segments[0].points.windows(2).all(|p| p[0].time < p[1].time));
        assert_eq!(t.segments[0].points[50].time,Some(250.0));
        assert!(plan.review_points.iter().all(|&(id,s,p)| id == fixed.id && p < fixed.segments[s].points.len()));
    }

    fn fragmented(n: usize) -> Track {
        source((0..n).map(|i| TrackSegment { points: vec![TrackPoint {
            lat: 0.0, lon: i as f64 * 0.00002, ele: None, time: Some(i as f64 * 5.0), hdop: None, speed_m_s: None,
        }] }).collect())
    }
    #[test]
    fn automatic_fragmentation_repair_is_conservative_and_not_used_for_uav() {
        let mut t = fragmented(100);
        for seg in &mut t.segments[50..] { seg.points[0].time = seg.points[0].time.map(|v| v + 600.0); }
        let plan = prepare_cleanup(&t);
        assert_eq!(plan.history,Some(CleanupHistory::Join));
        assert!(plan.notices.contains(&CleanupNotice::AutoJoins(98)));
        let repaired = plan.replacement.unwrap();
        assert_eq!(repaired.segments.iter().map(|s| s.points.len()).collect::<Vec<_>>(),vec![50,50]);
        assert_eq!(t.segments.len(),100);
        t.name = "20240727copter: trk#1".into();
        t.props.callsign.clear();
        let uav = prepare_cleanup(&t);
        assert!(uav.uav && uav.replacement.is_none());
        assert_eq!(uav.mode,MovementMode::Vehicle);
    }

    #[test]
    fn ordinary_small_segment_gaps_require_explicit_review() {
        let t = fragmented(4);
        let plan = prepare_cleanup(&t);
        assert_eq!(plan.review,Some(CleanupReview::Joins));
        assert_eq!(plan.review_points,HashSet::from([(12,0,0),(12,1,0),(12,2,0),(12,3,0)]));
        assert_eq!(plan.notices,vec![CleanupNotice::JoinReview(3)]);
        assert!(plan.replacement.is_none() && plan.history.is_none());
    }

    #[test]
    fn suspect_fixes_are_not_deleted_and_join_review_is_deferred() {
        let mut t = source(vec![TrackSegment { points: (0..12).map(point).collect() },
            TrackSegment { points: (12..24).map(point).collect() }]);
        t.segments[0].points[5].lat += 0.1;
        let plan = prepare_cleanup(&t);
        assert_eq!(plan.review,Some(CleanupReview::Suspects));
        let report = recovery::analyze_with_mode(&t, plan.mode);
        assert_eq!(plan.review_points,cleanup_point_selection(&t,&report));
        assert!(plan.review_points.contains(&(12,0,5)));
        assert!(plan.notices.contains(&CleanupNotice::JoinDeferred(1)));
        assert!(plan.replacement.is_none() && plan.history.is_none());
        assert_eq!(t.segments[0].points[5].lat,55.1);
    }

    #[test]
    fn uav_transfer_review_uses_only_original_link_endpoints() {
        let steps = [18.0,18.0,16.0,8.0,2.0,100.0,2.0,8.0,16.0,18.0,18.0];
        let mut p0 = point(0); p0.lat=0.0; p0.lon=0.0; p0.ele=None; p0.hdop=None; p0.speed_m_s=None;
        let (mut x,mut time) = (0.0,0.0);
        let mut points = vec![p0];
        for (i,d) in steps.into_iter().enumerate() {
            x+=d; time+=if i==5 {300.0} else {1.0};
            points.push(TrackPoint { lat:0.0,lon:x/111_194.9266,ele:None,time:Some(time),hdop:None,speed_m_s:None });
        }
        let mut t = source(vec![TrackSegment {points}]); t.name="BPLA".into();
        let plan = prepare_cleanup(&t);
        assert!(plan.uav);
        assert_eq!(plan.review,Some(CleanupReview::Transfers));
        assert_eq!(plan.review_points,HashSet::from([(12,0,5),(12,0,6)]));
        assert!(plan.replacement.is_none() && plan.history.is_none());
    }
}
