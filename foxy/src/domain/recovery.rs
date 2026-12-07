//! Conservative diagnosis of GPX chronology and coordinate anomalies.
//!
//! This module does not mutate tracks. The one-click command may safely
//! reorder the original with Undo or select suspect fixes for manual editing.
//! "Not flagged" does NOT mean "verified".
use std::cmp::Ordering;
use std::collections::HashSet;

use super::{haversine_m, recompute_track_stats, quality, Track, TrackPoint, TrackSegment};

// Deliberately conservative, independent of the user's mode of transport.
// Thresholds are screening parameters, NOT a statistical claim of accuracy.
// Small Wi-Fi / network-assisted fixes are best detected with a three-point
// return test. The modes control sensitivity, not how the source was damaged.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MovementMode { Foot, Vehicle, Unknown }

impl std::fmt::Display for MovementMode {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let name = match self {
            Self::Foot => crate::t!("msg_0467"),
            Self::Vehicle => crate::t!("msg_0468"),
            Self::Unknown => crate::t!("msg_0469"),
        };
        write!(f, "{name}")
    }
}

#[derive(Clone, Copy)]
struct Thresholds {
    jump_m: f64,
    jump_speed: f64,
    large_jump_speed: f64,
    single_min_leg_m: f64,
    single_min_speed: f64,
    single_min_saving_m: f64,
    max_bridge_speed: f64,
    block_min_saving_m: f64,
}

impl MovementMode {
    fn thresholds(self) -> Thresholds {
        match self {
            // Walking includes running; these are deliberately *review* limits.
            Self::Foot => Thresholds {
                jump_m: 24.0, jump_speed: 6.0, large_jump_speed: 6.0,
                single_min_leg_m: 12.0, single_min_speed: 3.5,
                single_min_saving_m: 20.0, max_bridge_speed: 5.0,
                block_min_saving_m: 40.0,
            },
            Self::Vehicle => Thresholds {
                jump_m: 80.0, jump_speed: 48.0, large_jump_speed: 30.0,
                single_min_leg_m: 50.0, single_min_speed: 18.0,
                single_min_saving_m: 85.0, max_bridge_speed: 50.0,
                block_min_saving_m: 250.0,
            },
            Self::Unknown => Thresholds {
                jump_m: 3_000.0, jump_speed: 60.0, large_jump_speed: 45.0,
                single_min_leg_m: 70.0, single_min_speed: 25.0,
                single_min_saving_m: 120.0, max_bridge_speed: 55.0,
                block_min_saving_m: 450.0,
            },
        }
    }
}
const MAX_CANDIDATE_SECONDS: f64 = 1_800.0;
const MAX_CANDIDATE_POINTS: usize = 300;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Diagnosis {
    Chronology,
    DuplicateFixes,
    InterleavedSequences,
    SuspectCoordinates,
    InsufficientData,
    NoObviousAnomalies,
}

/// Inclusive zero-based point indices within one original GPX segment.
#[derive(Debug, Clone)]
pub struct SuspectRange {
    pub segment: usize,
    pub start: usize,
    pub end: usize,
    pub entry_m: f64,
    pub exit_m: f64,
    pub bridge_m: f64,
}

impl SuspectRange {
    pub fn count(&self) -> usize { self.end - self.start + 1 }
}

/// A severe step with no automatically inferred side to exclude.
#[derive(Debug, Clone)]
pub struct SevereJump {
    pub segment: usize,
    pub to_index: usize,
    pub distance_m: f64,
    pub speed_m_s: f64,
}

#[derive(Debug, Clone)]
pub struct Report {
    pub diagnosis: Diagnosis,
    pub points: usize,
    pub reversals: usize,
    pub missing_times: usize,
    pub repeated_times: usize,
    pub original_distance_m: f64,
    pub reordered_distance_m: f64,
    pub original_max_step_m: f64,
    pub reordered_max_step_m: f64,
    pub can_reorder: bool,
    pub duplicates_removed: usize,
    pub chronology_unresolved: bool,
    // One source index per retained point, in its final segment/order.
    recovery_order: Option<Vec<Vec<usize>>>,
    pub severe_transitions: usize,
    pub extensive_damage: bool,
    pub severe_jumps: Vec<SevereJump>,
    pub ranges: Vec<SuspectRange>,
    pub quality: quality::QualityReport,
}

impl Report {
    /// All unaddressed impossible steps remain visible until a range is
    /// actually checked. Suggested-but-unchecked cuts do not resolve jumps.
    pub fn unresolved_jump_indices(&self) -> Vec<usize> {
        self.unresolved_jump_indices_for(std::iter::empty())
    }
    pub fn unresolved_jump_indices_for(&self, selected: impl IntoIterator<Item=usize>) -> Vec<usize> {
        self.unresolved_jump_indices_with_reviews(selected, std::iter::empty())
    }
    pub fn unresolved_jump_indices_with_reviews(&self,
        selected: impl IntoIterator<Item=usize>,
        selected_reviews: impl IntoIterator<Item=usize>) -> Vec<usize> {
        let mut intervals: Vec<(usize,usize,usize)> = selected.into_iter()
            .filter_map(|i| self.ranges.get(i))
            .map(|r| (r.segment,r.start,r.end)).collect();
        intervals.extend(selected_reviews.into_iter()
            .filter_map(|i| self.quality.episodes.get(i))
            .filter(|ep| ep.verdict == quality::Verdict::Review)
            .map(|ep| (ep.segment,ep.start,ep.end)));
        self.severe_jumps.iter().enumerate().filter_map(|(i,j)| {
            let removed_endpoint = intervals.iter().any(|&(seg,start,end)| {
                seg == j.segment &&
                ((j.to_index >= start && j.to_index <= end) ||
                 (j.to_index > 0 && j.to_index - 1 >= start && j.to_index - 1 <= end))
            });
            (!removed_endpoint).then_some(i)
        }).collect()
    }
}

fn distance(a: &TrackPoint, b: &TrackPoint) -> f64 {
    haversine_m(a.lat, a.lon, b.lat, b.lon)
}

fn length_and_max(segments: &[TrackSegment]) -> (f64, f64) {
    let mut total: f64 = 0.0;
    let mut max_step: f64 = 0.0;
    for segment in segments {
        for pair in segment.points.windows(2) {
            let d = distance(&pair[0], &pair[1]);
            if d.is_finite() {
                total += d;
                max_step = max_step.max(d);
            }
        }
    }
    (total, max_step)
}

/// Stable, per-segment sort. Never merges segments or invents timestamps.
#[cfg(test)]
pub fn chronological_segments(track: &Track) -> Option<Vec<TrackSegment>> {
    let mut segments = track.segments.to_vec();
    for segment in &mut segments {
        if segment.points.iter().any(|p| p.time.map_or(true, |t| !t.is_finite())) {
            return None;
        }
        segment.points.sort_by(|a, b| {
            // Finite timestamps were checked above.
            a.time.unwrap().total_cmp(&b.time.unwrap())
        });
        if segment.points.windows(2).any(|p| p[0].time == p[1].time) {
            return None;
        }
    }
    Some(segments)
}

/// Recognize a narrow, high-confidence case: two streams interleaved by
/// identical timestamp pairs. This recovers geometry, not chronology. Do not
/// invent timestamps, remove points, cross segment boundaries or reverse a
/// stream. All eight order/orientation hypotheses are checked for ambiguity.
fn untangle_block(points: &[TrackPoint], start: usize, end: usize) -> Option<Vec<usize>> {
    if start < 5 || end + 5 > points.len() || end - start < 12 { return None; }
    let even: Vec<_> = (start..end).step_by(2).collect();
    let odd: Vec<_> = (start + 1..end).step_by(2).collect();
    choose_stream_order(points, start, end, &even, &odd)
}

/// The two streams partition [start, end); neither is allowed to be reversed.
/// Both independent time series and their exterior anchors must be continuous.
fn choose_stream_order(points: &[TrackPoint], start: usize, end: usize,
    first: &[usize], second: &[usize]) -> Option<Vec<usize>> {
    if start < 5 || end + 5 > points.len() || first.len() < 4 || second.len() < 4 {
        return None;
    }
    let time = |i: usize| points[i].time.unwrap();
    // Require uninterrupted samples at both anchors and inside the block.
    let good_dt = |dt: f64| dt > 0.0 && dt <= 10.0;
    if !good_dt(time(start) - time(start - 1))
        || !good_dt(time(end) - time(end - 1))
        || !first.windows(2).chain(second.windows(2))
            .all(|w| good_dt(time(w[1]) - time(w[0]))) {
        return None;
    }
    let samples = |lo: usize, hi: usize| -> Vec<f64> {
        (lo + 1..hi).filter_map(|i| {
            let d = distance(&points[i - 1], &points[i]);
            (good_dt(time(i) - time(i - 1)) && d.is_finite() && d > 0.0).then_some(d)
        }).collect()
    };
    let mut left = samples(start.saturating_sub(13), start);
    let right = samples(end, (end + 13).min(points.len()));
    if left.len() < 4 || right.len() < 4 { return None; }
    left.extend(right);
    left.sort_by(f64::total_cmp);
    let typical = left[left.len() / 2];
    let score = |order: &[usize]| -> Option<(f64, f64)> {
        let mut total = 0.0;
        let mut max: f64 = 0.0;
        let mut prev = start - 1;
        for next in order.iter().copied().chain(std::iter::once(end)) {
            let d = distance(&points[prev], &points[next]);
            if !d.is_finite() { return None; }
            total += d;
            max = max.max(d);
            prev = next;
        }
        Some((total, max))
    };
    let (old_length, old_max) = score(&(start..end).collect::<Vec<_>>())?;
    if old_max < 4.0 * typical { return None; }
    let mut accepted = None;
    for swapped in [false, true] {
        let (a, b) = if swapped { (second, first) } else { (first, second) };
        for reverse_a in [false, true] {
            for reverse_b in [false, true] {
                let mut candidate = a.to_vec();
                let mut tail = b.to_vec();
                if reverse_a { candidate.reverse(); }
                if reverse_b { tail.reverse(); }
                candidate.extend(tail);
                let (length, max) = score(&candidate)?;
                if length > old_length * 0.4 || max > typical * 2.5 { continue; }
                // A reversed stream or more than one plausible path means
                // there is not enough evidence for automatic reconstruction.
                if reverse_a || reverse_b || accepted.is_some() { return None; }
                accepted = Some(candidate);
            }
        }
    }
    accepted
}

/// Paired timestamp runs in a stable chronological order. Record the
/// accepted blocks so the caller can distinguish them from unresolved ties.
fn paired_order(points: &[TrackPoint], order: &mut [usize], certified: &mut [bool]) -> bool {
    let mut changed = false;
    let mut i = 0;
    while i < points.len() {
        let start = i;
        let mut end = i + 1;
        while end < points.len() && points[end].time == points[i].time { end += 1; }
        i = end;
        if end - start != 2 { continue; }
        while i < points.len() {
            end = i + 1;
            while end < points.len() && points[end].time == points[i].time { end += 1; }
            if end - i != 2 { break; }
            i = end;
        }
        if start > 0 && certified[start - 1] { continue; }
        if let Some(candidate) = untangle_block(points, start, i) {
            order[start..i].copy_from_slice(&candidate);
            certified[start..i].fill(true);
            changed = true;
        }
    }
    changed
}

#[cfg(test)]
fn interleaved_indices(track: &Track) -> Option<Vec<Vec<usize>>> {
    let mut changed = false;
    let mut result = Vec::new();
    for seg in &track.segments {
        let points = &seg.points;
        if !complete_times(points) || points.windows(2).any(|p| p[0].time > p[1].time) {
            return None;
        }
        let mut order: Vec<_> = (0..points.len()).collect();
        changed |= paired_order(points, &mut order, &mut vec![false; points.len()]);
        result.push(order);
    }
    changed.then_some(result)
}

fn complete_times(points: &[TrackPoint]) -> bool {
    points.iter().all(|p| p.time.is_some_and(f64::is_finite))
}

/// Only identical, timestamped fixes are removable. In particular, coincident
/// coordinates with different time, height, speed or HDOP are not duplicates.
/// Never deduplicate across a GPX segment boundary or infer identity without time.
fn duplicate_key(p: &TrackPoint) -> Option<[Option<u64>; 6]> {
    p.time?;
    let mut key = [None; 6];
    for (out, value) in key.iter_mut().zip([
        Some(p.lat), Some(p.lon), p.time, p.ele, p.hdop, p.speed_m_s,
    ]) {
        if let Some(v) = value {
            if !v.is_finite() { return None; }
            *out = Some(if v == 0.0 { 0 } else { v.to_bits() });
        }
    }
    Some(key)
}

fn unique_indices(points: &[TrackPoint]) -> Vec<usize> {
    let mut seen = HashSet::new();
    points.iter().enumerate().filter_map(|(i, p)| {
        duplicate_key(p).is_none_or(|key| seen.insert(key)).then_some(i)
    }).collect()
}

/// Detect overlapping clock runs using the original sequence as independent
/// evidence. The sorted interval must contain exactly the two increasing runs,
/// and the local geometric test must admit exactly one forward concatenation.
fn overlapping_order(original: &[TrackPoint], sorted: &[TrackPoint],
    sorted_indices: &[usize], order: &mut [usize], certified: &mut [bool]) -> bool {
    let mut rank = vec![0; original.len()];
    for (i, &source) in sorted_indices.iter().enumerate() { rank[source] = i; }
    let time = |i: usize| original[i].time.unwrap();
    let mut changed = false;
    for right in 1..original.len() {
        let overlap = time(right - 1) - time(right);
        if !(0.0 < overlap && overlap <= 120.0) { continue; }
        let mut lo = right - 1;
        while lo > 0 && right - lo < MAX_CANDIDATE_POINTS
            && time(lo - 1) >= time(right) && time(lo - 1) < time(lo) { lo -= 1; }
        let mut hi = right + 1;
        while hi < original.len() && hi - lo < MAX_CANDIDATE_POINTS
            && time(hi) <= time(right - 1) && time(hi) > time(hi - 1) { hi += 1; }
        if right - lo < 4 || hi - right < 4 || hi - lo >= MAX_CANDIDATE_POINTS { continue; }
        let first = rank[lo..right].to_vec();
        let second = rank[right..hi].to_vec();
        let start = *rank[lo..hi].iter().min().unwrap();
        let end = *rank[lo..hi].iter().max().unwrap() + 1;
        if end - start != hi - lo || certified[start.saturating_sub(1)..(end + 1).min(certified.len())]
            .iter().any(|&v| v) { continue; }
        if let Some(candidate) = choose_stream_order(sorted, start, end, &first, &second) {
            // A clock setback is supported by the recorded local point order,
            // not merely by an arbitrary shorter path through the same points.
            if !candidate.iter().copied().eq(rank[lo..hi].iter().copied()) { continue; }
            order[start..end].copy_from_slice(&candidate);
            certified[start..end].fill(true);
            changed = true;
        }
    }
    changed
}

/// Compare only edges affected by the proposed chronology correction. Long
/// pauses do not veto unrelated repairs. A newly connected edge still has to
/// be reachable in the recorded time, unless its geometry was independently
/// certified by the local two-stream test. Never automatically split a pause.
fn plausible_reorder(original: &[TrackPoint], order: &[usize],
    certified: &[bool]) -> bool {
    let n = original.len();
    let mut kept = vec![false; n];
    let mut old_length = 0.0;
    let mut new_length = 0.0;
    for (position, w) in order.windows(2).enumerate() {
        let (a, b) = (w[0], w[1]);
        if b == a + 1 { kept[a] = true; continue; }
        let d = distance(&original[a], &original[b]);
        if !d.is_finite() { return false; }
        new_length += d;
        // Every edge within a certified block, including its two anchors, was
        // checked against the local sampling distance by choose_stream_order.
        let local = certified[position] || certified[position + 1];
        if !local {
            let dt = original[b].time.unwrap() - original[a].time.unwrap();
            if !dt.is_finite() || dt <= 0.0 || d > 55.0 * dt + 20.0 { return false; }
        }
    }
    for (i, w) in original.windows(2).enumerate() {
        if !kept[i] {
            let d = distance(&w[0], &w[1]);
            if !d.is_finite() { return false; }
            old_length += d;
        }
    }
    old_length > 0.0 && new_length < 0.75 * old_length
}

struct RecoveryPlan {
    order: Vec<Vec<usize>>,
    duplicates: usize,
    reordered: bool,
    untangled: bool,
}

fn recovery_plan(track: &Track) -> RecoveryPlan {
    let mut plan = RecoveryPlan { order: Vec::new(), duplicates: 0,
        reordered: false, untangled: false };
    for segment in &track.segments {
        let unique = unique_indices(&segment.points);
        plan.duplicates += segment.points.len() - unique.len();
        let original: Vec<_> = unique.iter().map(|&i| segment.points[i].clone()).collect();
        if !complete_times(&original) {
            plan.order.push(unique);
            continue;
        }
        let reversals = original.windows(2).any(|w| w[0].time > w[1].time);
        let mut sorted_indices: Vec<_> = (0..original.len()).collect();
        if reversals {
            sorted_indices.sort_by(|&a, &b| original[a].time.unwrap().total_cmp(&original[b].time.unwrap()));
        }
        let sorted: Vec<_> = sorted_indices.iter().map(|&i| original[i].clone()).collect();
        let mut order: Vec<_> = (0..sorted.len()).collect();
        let mut certified = vec![false; order.len()];
        let mut untangled = paired_order(&sorted, &mut order, &mut certified);
        if reversals {
            untangled |= overlapping_order(&original, &sorted, &sorted_indices, &mut order, &mut certified);
            // Unexplained equal timestamps cannot establish an unambiguous sort.
            if sorted.windows(2).enumerate().any(|(i, w)| w[0].time == w[1].time
                && !(certified[i] && certified[i+1])) {
                plan.order.push(unique);
                continue;
            }
        }
        let candidate: Vec<_> = order.iter().map(|&i| sorted_indices[i]).collect();
        let changed = candidate.iter().copied().ne(0..original.len());
        if changed && (!reversals || {
            plausible_reorder(&original, &candidate, &certified)
        }) {
            plan.reordered = true;
            plan.untangled |= untangled;
            plan.order.push(candidate.into_iter().map(|i| unique[i]).collect());
        } else {
            plan.order.push(unique);
        }
    }
    plan
}

fn segments_from_indices(track: &Track, indices: Vec<Vec<usize>>) -> Vec<TrackSegment> {
    track.segments.iter().zip(indices).map(|(seg, order)| TrackSegment {
        points: order.into_iter().map(|i| seg.points[i].clone()).collect(),
    }).collect()
}

/// Shared by the preview, its source-index mapping and the in-place action.
pub fn recovery_indices(track: &Track, report: &Report) -> Option<Vec<Vec<usize>>> {
    let order = report.recovery_order.as_ref()?;
    if order.len() != track.segments.len() || order.iter().zip(&track.segments)
        .any(|(indexes, seg)| indexes.iter().any(|&i| i >= seg.points.len())) {
        return None;
    }
    Some(order.clone())
}

pub fn restored_segments(track: &Track, report: &Report) -> Option<Vec<TrackSegment>> {
    Some(segments_from_indices(track, recovery_indices(track, report)?))
}

/// Prefix count of edges whose timestamps cannot support a speed estimate.
/// A point in a time overlap is ambiguous on BOTH sides of the reversal.
/// Missing timestamps invalidate adjacent edges, but do not invalidate the
/// rest of an otherwise monotone segment. Never modify the source geometry.
pub(super) fn time_barriers(points: &[TrackPoint]) -> Vec<usize> {
    let mut trusted = vec![true; points.len()];
    let mut max_before = f64::NEG_INFINITY;
    for (i, p) in points.iter().enumerate() {
        if let Some(t) = p.time.filter(|t| t.is_finite()) {
            trusted[i] = t > max_before;
            max_before = max_before.max(t);
        } else {
            trusted[i] = false;
        }
    }
    let mut min_after = f64::INFINITY;
    for (i, p) in points.iter().enumerate().rev() {
        if let Some(t) = p.time.filter(|t| t.is_finite()) {
            trusted[i] &= t < min_after;
            min_after = min_after.min(t);
        }
    }
    let mut barriers = vec![0usize; points.len()];
    for i in 1..points.len() {
        barriers[i] = barriers[i-1] + if !trusted[i-1] || !trusted[i] { 1 } else { 0 };
    }
    barriers
}

fn identify_teleports(segments: &[TrackSegment], mode: MovementMode) -> (Vec<SevereJump>, Vec<SuspectRange>) {
    let t = mode.thresholds();
    let mut jumps = Vec::new();
    let mut proposals = Vec::new();
    for (seg_idx, seg) in segments.iter().enumerate() {
        let points = &seg.points;
        if points.len() < 3 { continue; }
        let barriers = time_barriers(points);
        // A boundary is suspicious, but does not tell us which side is false.
        let mut severe = Vec::new();
        for i in 1..points.len() {
            if barriers[i] != barriers[i-1] { continue; }
            let (Some(a), Some(b)) = (points[i-1].time, points[i].time) else { continue; };
            let dt = b - a;
            if !dt.is_finite() || dt <= 0.0 { continue; }
            let dist = distance(&points[i-1], &points[i]);
            let speed = dist / dt;
            // The second rule catches *large* questionable jumps that could be
            // physically possible in a car but deserve manual inspection.
            if (dist >= t.jump_m && speed > t.jump_speed)
                || (dist >= 2_000.0 && speed > t.large_jump_speed)
            {
                jumps.push(SevereJump {
                    segment: seg_idx, to_index: i,
                    distance_m: dist, speed_m_s: speed,
                });
                // Only truly extreme steps may anchor a block proposal.
                if speed > t.jump_speed { severe.push(i); }
            }
        }

        // Independent test for isolated false fixes (typically 20-500 m):
        // both legs are implausibly fast for the selected mode, the two
        // neighbours are mutually reachable, and deleting the middle point
        // saves a large detour. Missing or non-monotone timestamps do not pass.
        for i in 1..points.len()-1 {
            if barriers[i+1] != barriers[i-1] { continue; }
            let (Some(a), Some(b), Some(c)) =
                (points[i-1].time, points[i].time, points[i+1].time) else { continue; };
            let dt1 = b - a;
            let dt2 = c - b;
            if !dt1.is_finite() || !dt2.is_finite() || dt1 <= 0.0 || dt2 <= 0.0
                || dt1 > 60.0 || dt2 > 60.0 { continue; }
            let entry_m = distance(&points[i-1], &points[i]);
            let exit_m = distance(&points[i], &points[i+1]);
            let bridge_m = distance(&points[i-1], &points[i+1]);
            if !entry_m.is_finite() || !exit_m.is_finite() || !bridge_m.is_finite() { continue; }
            if entry_m < t.single_min_leg_m || exit_m < t.single_min_leg_m
                || entry_m / dt1 < t.single_min_speed
                || exit_m / dt2 < t.single_min_speed
                || bridge_m / (dt1 + dt2) > t.max_bridge_speed
                || (entry_m + exit_m) / bridge_m.max(6.0) < 3.5
                || entry_m + exit_m - bridge_m < t.single_min_saving_m
            { continue; }
            proposals.push((entry_m + exit_m - bridge_m, SuspectRange {
                segment: seg_idx, start: i, end: i,
                entry_m, exit_m, bridge_m,
            }));
        }

        // Longer excursions still use a paired-boundary hypothesis. Do not
        // claim certainty: a legitimate detour can also be a long loop.
        for (k, &entry) in severe.iter().enumerate() {
            for &exit in severe.iter().skip(k + 1) {
                if exit <= entry || exit - entry > MAX_CANDIDATE_POINTS { break; }
                if barriers[exit] != barriers[entry-1] { break; }
                let dt = points[exit].time.unwrap() - points[entry-1].time.unwrap();
                if dt > MAX_CANDIDATE_SECONDS { break; }
                if dt <= 0.0 { continue; }

                let entry_m = distance(&points[entry-1], &points[entry]);
                let exit_m = distance(&points[exit-1], &points[exit]);
                let bridge_m = distance(&points[entry-1], &points[exit]);
                if bridge_m / dt > t.max_bridge_speed { continue; }
                if (entry_m + exit_m) / bridge_m.max(200.0) < 2.5 { continue; }
                let saving = entry_m + exit_m - bridge_m;
                if saving < t.block_min_saving_m { continue; }
                proposals.push((saving, SuspectRange {
                    segment: seg_idx,
                    start: entry,
                    end: exit - 1,
                    entry_m,
                    exit_m,
                    bridge_m,
                }));
            }
        }
    }
    // Greedy nonoverlap is only a *suggestion* selection heuristic. All flags
    // begin unchecked in the UI, and leftover transitions remain visible.
    proposals.sort_by(|a, b| b.0.partial_cmp(&a.0).unwrap_or(Ordering::Equal));
    let mut ranges: Vec<SuspectRange> = Vec::new();
    for (_, proposed) in proposals {
        if ranges.iter().any(|existing| {
            existing.segment == proposed.segment
                && proposed.start <= existing.end && proposed.end >= existing.start
        }) { continue; }
        ranges.push(proposed);
    }
    ranges.sort_by_key(|r| (r.segment, r.start));
    (jumps, ranges)
}

pub fn analyze_with_mode(track: &Track, mode: MovementMode) -> Report {
    let points = track.segments.iter().map(|s| s.points.len()).sum();
    let (original_distance_m, original_max_step_m) = length_and_max(&track.segments);
    let mut reversals = 0;
    let mut missing_times = 0;
    let mut repeated_times = 0;
    for seg in &track.segments {
        missing_times += seg.points.iter()
            .filter(|p| p.time.map_or(true, |t| !t.is_finite())).count();
        for pair in seg.points.windows(2) {
            if let (Some(a), Some(b)) = (pair[0].time, pair[1].time) {
                if a.is_finite() && b.is_finite() {
                    if b < a { reversals += 1; }
                    if b == a { repeated_times += 1; }
                }
            }
        }
    }

    let plan = recovery_plan(track);
    let can_reorder = plan.reordered || plan.duplicates > 0;
    let interleaved = plan.untangled;
    let duplicates_removed = plan.duplicates;
    let reordered = plan.reordered;
    let recovery_order = can_reorder.then_some(plan.order);
    let (reordered_distance_m, reordered_max_step_m, chronology_unresolved) =
        if let Some(ref order) = recovery_order {
            let segments = segments_from_indices(track, order.clone());
            let (len, max) = length_and_max(&segments);
            let unresolved = segments.iter().any(|seg| !complete_times(&seg.points)
                || seg.points.windows(2).any(|w| w[0].time >= w[1].time));
            (len, max, unresolved)
        } else { (original_distance_m, original_max_step_m,
            reversals > 0 || repeated_times > 0 || missing_times > 0) };

    // Coordinate suspicion is always measured in the original point order.
    // After a safe reorder the user can inspect the derived copy again.
    let (severe_jumps, mut ranges) = identify_teleports(&track.segments, mode);
    let mut quality = quality::analyze(&track.segments, mode);
    // Motion flags are indexed by the destination of an anomalous edge.
    // A motion-only episode can therefore include the valid return fix just
    // beyond a geometrically bounded excursion. It adds no independent
    // degraded-fix evidence for extending that range. Keep the precise
    // geometric proposal and suppress the redundant, wider episode in both
    // the inspector and ordinary point selection. Actual poor-fix evidence
    // and other independent episodes still use the existing merge rules.
    quality.episodes.retain(|episode| {
        episode.bad_fixes != 0 || !ranges.iter().any(|r| {
            r.segment == episode.segment && r.start <= episode.start
                && episode.start <= r.end && episode.end == r.end.saturating_add(1)
        })
    });
    // A multi-signal episode takes precedence over overlapping isolated
    // geometric guesses. Each is still unchecked until the user confirms it.
    for episode in &quality.episodes {
        if episode.verdict != quality::Verdict::Suggest { continue; }
        let Some(seg) = track.segments.get(episode.segment) else { continue };
        if episode.start == 0 || episode.end+1 >= seg.points.len() { continue; }
        let r = SuspectRange {
            segment: episode.segment,
            start: episode.start, end: episode.end,
            entry_m: distance(&seg.points[episode.start-1],&seg.points[episode.start]),
            exit_m: distance(&seg.points[episode.end],&seg.points[episode.end+1]),
            bridge_m: distance(&seg.points[episode.start-1],&seg.points[episode.end+1]),
        };
        // Preserve a broader geometric hypothesis when a shorter quality
        // episode intersects it. Previous code discarded an entire teleport
        // candidate on ANY overlap, causing v3 to regress on severe tracks.
        if ranges.iter().any(|old| old.segment == r.segment
            && old.start <= r.start && old.end >= r.end) {
            continue;
        }
        ranges.retain(|old| old.segment != r.segment
            || old.start < r.start || old.end > r.end);
        ranges.push(r);
    }
    ranges.sort_by_key(|r| (r.segment, r.start));
    let severe_transitions = severe_jumps.len();
    // Count damage density, not only the total number of jumps. Localized
    // spoofed clusters should not condemn an otherwise long useful recording.
    let speed_samples: Vec<f64> = track.segments.iter()
        .flat_map(|s| s.points.iter()).filter_map(|p| p.speed_m_s)
        .filter(|v| v.is_finite() && *v >= 0.0).collect();
    let plateau = speed_samples.len() >= 100 && severe_transitions >= 2 && {
        let mut ordered = speed_samples.clone();
        ordered.sort_by(|a, b| a.total_cmp(b));
        let typical = ordered[ordered.len() / 2];
        let stable_fast = ordered.iter().filter(|&&v| (v - typical).abs() <= 1.0).count();
        typical >= 50.0 && stable_fast * 10 >= ordered.len() * 7
    };
    let jump_density = points > 0 && severe_transitions >= 10
        && severe_transitions as f64 / points as f64 > 0.02;
    let extensive_damage = !can_reorder && (plateau || jump_density);
    // Extensive damage means the derived geometry is NOT trustworthy. It
    // must never hide concrete findings: keep the individually unchecked
    // hypotheses, but warn the operator not to treat a bulk cut as recovery.
    // Previous v3 cleared every range here, losing v2's useful diagnostics.
    // The preview warns when most points would disappear.
    let diagnosis = if interleaved {
        Diagnosis::InterleavedSequences
    } else if reordered {
        Diagnosis::Chronology
    } else if duplicates_removed > 0 {
        Diagnosis::DuplicateFixes
    } else if !ranges.is_empty() || !quality.episodes.is_empty() || severe_transitions > 0 {
        Diagnosis::SuspectCoordinates
    } else if missing_times > 0 || repeated_times > 0 || reversals > 0 {
        Diagnosis::InsufficientData
    } else {
        Diagnosis::NoObviousAnomalies
    };
    Report {
        diagnosis, points, reversals, missing_times, repeated_times,
        original_distance_m, reordered_distance_m,
        original_max_step_m, reordered_max_step_m,
        can_reorder, duplicates_removed, chronology_unresolved, recovery_order,
        severe_transitions, extensive_damage, severe_jumps, ranges, quality,
    }
}

/// Build independent GPX segments. A removed region never becomes a connecting edge.
/// Single-point segments are retained rather than silently discarded.
pub fn exclude_ranges(track: &Track, ranges: &[SuspectRange]) -> Vec<TrackSegment> {
    let mut result = Vec::new();
    for (seg_idx, seg) in track.segments.iter().enumerate() {
        let mut excluded = vec![false; seg.points.len()];
        for r in ranges.iter().filter(|r| r.segment == seg_idx) {
            for index in r.start..=r.end.min(seg.points.len().saturating_sub(1)) {
                if let Some(mark) = excluded.get_mut(index) { *mark = true; }
            }
        }
        let mut chunk = Vec::new();
        for (index, pt) in seg.points.iter().enumerate() {
            if excluded[index] {
                if !chunk.is_empty() {
                    result.push(TrackSegment { points: std::mem::take(&mut chunk) });
                }
            } else {
                chunk.push(pt.clone());
            }
        }
        if !chunk.is_empty() { result.push(TrackSegment { points: chunk }); }
    }
    result
}

/// Name and metadata are set by the caller. This function does not modify `source`.
pub fn with_segments(original: &Track, segments: Vec<TrackSegment>) -> Track {
    let mut copy = original.clone();
    copy.segments = segments.into();
    recompute_track_stats(&mut copy);
    copy
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::domain::{FileSource, TrackProps};

    fn pt(lat: f64, lon: f64, time: f64) -> TrackPoint {
        TrackPoint { lat, lon, time: Some(time), ele: None, hdop: None, speed_m_s: None }
    }
    fn example(points: Vec<TrackPoint>) -> Track {
        Track {
            id: 7, name: "test".into(), visible: true, color: [255, 0, 0],
            segments: vec![TrackSegment { points }].into(),
            source: FileSource::New, props: TrackProps::default(),
            area: None, needs_simplification: false, cached_points: 0, cached_distance_m: 0.0,
        }
    }

    // Two time-aligned streams with a close turn at one end. Widening
    // towards the other end makes the correct ordering unambiguous.
    fn paired_streams(widen: bool) -> Track {
        let at = |x: f64, y: f64, t: usize| pt(y / 111_195.0, x / 111_195.0, t as f64);
        let mut points = Vec::new();
        for i in 0..12 {
            points.push(at(0.0, -240.0 + i as f64 * 20.0, i));
        }
        for i in 0..12 {
            points.push(at(0.0, i as f64 * 20.0, 12 + i));
            points.push(at(20.0 + if widen { i as f64 * 8.0 } else { 0.0 },
                (11 - i) as f64 * 20.0, 12 + i));
        }
        for i in 0..12 {
            points.push(at(if widen { 108.0 } else { 20.0 },
                -20.0 - i as f64 * 20.0, 24 + i));
        }
        example(points)
    }

    #[test]
    fn untangles_paired_streams_and_preserves_every_original_fix() {
        let mut t = paired_streams(true);
        // An unrelated recording pause must not veto a local repair.
        t.segments[0].points[0].time = Some(-1500.0);
        // Different metadata must travel with the original fix.
        for (i, p) in t.segments[0].points.iter_mut().enumerate() {
            p.ele = Some(i as f64);
        }
        let report = analyze_with_mode(&t, MovementMode::Vehicle);
        assert_eq!(report.diagnosis, Diagnosis::InterleavedSequences);
        assert!(report.can_reorder);
        assert!(report.reordered_distance_m < report.original_distance_m);
        let order = recovery_indices(&t, &report).unwrap();
        let expected: Vec<_> = (0..12).chain((12..36).step_by(2))
            .chain((13..36).step_by(2)).chain(36..48).collect();
        assert_eq!(order, vec![expected.clone()]);
        let restored = restored_segments(&t, &report).unwrap();
        assert_eq!(restored.len(), 1);
        assert_eq!(restored[0].points.len(), 48);
        for (point, idx) in restored[0].points.iter().zip(expected) {
            let original = &t.segments[0].points[idx];
            assert_eq!(point.time, original.time);
            assert_eq!(point.ele, original.ele);
            assert_eq!(point.lat, original.lat);
            assert_eq!(point.lon, original.lon);
        }
        let repaired = with_segments(&t, restored);
        assert!(!analyze_with_mode(&repaired, MovementMode::Vehicle).can_reorder);
    }

    #[test]
    fn untangling_refuses_ambiguous_stream_or_missing_time() {
        assert!(interleaved_indices(&paired_streams(false)).is_none());
        let mut t = paired_streams(true);
        t.segments[0].points[20].time = None;
        assert!(interleaved_indices(&t).is_none());
    }

    #[test]
    fn ordinary_repeated_timestamps_do_not_trigger_untangling() {
        let t = example((0..60).map(|i| pt(0.0, i as f64 * 0.0001,
            (i / 2) as f64)).collect());
        assert!(interleaved_indices(&t).is_none());
        assert!(!analyze_with_mode(&t, MovementMode::Vehicle).can_reorder);
    }

    #[test]
    fn exact_duplicates_require_all_fields_and_preserve_segment_boundaries() {
        let a = pt(55.0, 82.0, 1.0);
        let mut b = a.clone(); b.ele = Some(25.0);
        let mut c = a.clone(); c.hdop = Some(2.0);
        let mut d = a.clone(); d.speed_m_s = Some(4.0);
        let mut e = a.clone(); e.time = Some(2.0);
        let mut untimed = a.clone(); untimed.time = None;
        let mut t = example(vec![a.clone(), b, c, d, e, a.clone(),
            untimed.clone(), untimed]);
        t.segments.push(TrackSegment { points: vec![a.clone(), a] });
        let report = analyze_with_mode(&t, MovementMode::Vehicle);
        assert_eq!(report.diagnosis, Diagnosis::DuplicateFixes);
        assert_eq!(report.duplicates_removed, 2);
        assert!(report.chronology_unresolved);
        assert_eq!(recovery_indices(&t, &report).unwrap(),
            vec![vec![0, 1, 2, 3, 4, 6, 7], vec![0]]);
        let restored = restored_segments(&t, &report).unwrap();
        assert_eq!(restored[0].points.len(), 7);
        assert_eq!(restored[1].points.len(), 1);
        assert_eq!(t.segments[0].points.len(), 8);
        assert!(!analyze_with_mode(&with_segments(&t, restored), MovementMode::Vehicle).can_reorder);
    }

    #[test]
    fn local_sorting_is_not_vetoed_by_an_unrelated_long_pause() {
        let mut points: Vec<_> = (0..100).map(|i| {
            let x = i as f64 * 20.0 + if i >= 60 { 10_000.0 } else { 0.0 };
            let t = i as f64 * 2.0 + if i >= 60 { 1200.0 } else { 0.0 };
            pt(0.0, x / 111_195.0, t)
        }).collect();
        points.swap(20, 25);
        let t = example(points);
        let report = analyze_with_mode(&t, MovementMode::Vehicle);
        assert_eq!(report.diagnosis, Diagnosis::Chronology);
        assert!(report.can_reorder);
        assert!(!report.chronology_unresolved);
        assert!((report.original_max_step_m - report.reordered_max_step_m).abs() < 0.001);
        let restored = restored_segments(&t, &report).unwrap();
        assert_eq!(restored.len(), 1);
        assert_eq!(restored[0].points.len(), 100);
        assert!(restored[0].points.windows(2).all(|p| p[0].time < p[1].time));
    }

    #[test]
    fn combined_duplicate_and_overlap_repair_keeps_original_clock_setback() {
        let points: Vec<_> = (0..80).map(|i| {
            let x = i as f64 * 20.0 + if i >= 60 { 1000.0 } else { 0.0 };
            let t = i as f64 * 6.0 - if i >= 24 { 29.0 } else { 0.0 }
                + if i >= 60 { 1200.0 } else { 0.0 };
            let mut p = pt(0.0, x / 111_195.0, t);
            p.ele = Some(i as f64);
            p
        }).collect();
        let damaged = points[60..].iter().chain(&points[..60])
            .chain(&points[10..20]).cloned().collect();
        let t = example(damaged);
        let report = analyze_with_mode(&t, MovementMode::Vehicle);
        assert_eq!(report.diagnosis, Diagnosis::InterleavedSequences);
        assert_eq!(report.duplicates_removed, 10);
        assert!(report.chronology_unresolved);
        let restored = restored_segments(&t, &report).unwrap();
        assert_eq!(restored[0].points.len(), points.len());
        for (a, b) in restored[0].points.iter().zip(&points) {
            assert_eq!(duplicate_key(a), duplicate_key(b));
        }
        assert!(!analyze_with_mode(&with_segments(&t, restored), MovementMode::Vehicle).can_reorder);
    }

    #[test]
    fn changed_edges_with_impossible_speed_are_not_accepted() {
        let t = example(vec![pt(0.0, 0.0, 0.0), pt(1.0, 1.0, 2.0),
            pt(0.0, 0.001, 1.0), pt(0.0, 0.002, 3.0)]);
        assert!(!analyze_with_mode(&t, MovementMode::Vehicle).can_reorder);
    }

    #[test]
    fn chronology_reconstruction_keeps_every_point() {
        let mut points: Vec<_> = (0..120)
            .map(|i| pt(55.0, 82.0 + i as f64 * 0.00001, i as f64)).collect();
        for i in (20..100).step_by(5) { points.swap(i, i + 2); }
        let t = example(points);
        let report = analyze_with_mode(&t, MovementMode::Unknown);
        assert_eq!(report.diagnosis, Diagnosis::Chronology);
        assert!(report.can_reorder);
        let sorted = chronological_segments(&t).unwrap();
        assert_eq!(sorted[0].points.len(), 120);
        assert!(sorted[0].points.windows(2).all(|p| p[0].time < p[1].time));
    }

    #[test]
    fn teleport_block_is_flagged_without_chronology_change() {
        let mut points = Vec::new();
        for i in 0..40 {
            let lon = 37.0 + i as f64 * 0.00001;
            let lon = if (15..26).contains(&i) { lon + 1.5 } else { lon };
            points.push(pt(56.0, lon, i as f64));
        }
        let t = example(points);
        let report = analyze_with_mode(&t, MovementMode::Unknown);
        assert_eq!(report.reversals, 0);
        assert!(!report.can_reorder);
        assert_eq!(report.diagnosis, Diagnosis::SuspectCoordinates);
        assert!(report.ranges.iter().any(|r| r.start == 15 && r.end == 25));
    }

    #[test]
    fn removal_creates_real_gap_and_keeps_original() {
        let t = example((0..7).map(|i| pt(55.0, 82.0 + i as f64, i as f64)).collect());
        let before = t.segments[0].points.len();
        let chunks = exclude_ranges(&t, &[SuspectRange {
            segment: 0, start: 2, end: 4,
            entry_m: 0.0, exit_m: 0.0, bridge_m: 0.0,
        }]);
        assert_eq!(chunks.len(), 2);
        assert_eq!(chunks[0].points.len(), 2);
        assert_eq!(chunks[1].points.len(), 2);
        assert_eq!(t.segments[0].points.len(), before);
    }

    #[test]
    fn walking_isolated_40_meter_fix_is_proposed() {
        let mut points: Vec<_> = (0..20)
            .map(|i| pt(55.0, 37.0 + i as f64 * 0.000008, i as f64)).collect();
        points[10].lat += 0.0004; // approx 44 m, then returns
        let t = example(points);
        let r = analyze_with_mode(&t, MovementMode::Foot);
        assert!(!r.can_reorder);
        assert_eq!(r.reversals, 0);
        assert!(r.ranges.iter().any(|r| r.start == 10 && r.end == 10));
        let cleaned = exclude_ranges(&t, &r.ranges);
        assert_eq!(cleaned.iter().map(|s| s.points.len()).sum::<usize>(), 19);
        assert_eq!(cleaned.len(), 2); // no false connecting line
    }

    #[test]
    fn vehicle_isolated_150_meter_fix_is_proposed() {
        let mut points: Vec<_> = (0..25)
            .map(|i| pt(55.0, 37.0 + i as f64 * 0.00012, i as f64)).collect();
        points[12].lat += 0.0014; // approx 156 m
        let r = analyze_with_mode(&example(points), MovementMode::Vehicle);
        assert!(r.ranges.iter().any(|r| r.start == 12 && r.end == 12));
    }

    #[test]
    fn genuine_fast_straight_car_motion_is_not_a_spike() {
        let points: Vec<_> = (0..40)
            .map(|i| pt(55.0, 37.0 + i as f64 * 0.00047, i as f64)).collect();
        let r = analyze_with_mode(&example(points), MovementMode::Vehicle);
        assert!(r.ranges.is_empty());
        assert!(r.severe_jumps.is_empty());
    }

    #[test]
    fn unresolved_local_clock_error_does_not_hide_remote_teleport() {
        let mut points: Vec<_> = (0..40)
            .map(|i| pt(55.0, 37.0 + i as f64 * 0.00001, i as f64 * 10.0)).collect();
        // Geometry is already continuous; reordering would make it worse.
        points[5].time = Some(41.0);
        points[4].time = Some(42.0);
        points[25].lat += 0.0008;
        // A much shorter but trustworthy interval around the remote spike.
        points[25].time = Some(241.0);
        points[26].time = Some(242.0);
        points[27].time = Some(243.0);
        let t = example(points);
        let r = analyze_with_mode(&t, MovementMode::Foot);
        assert!(r.chronology_unresolved);
        assert!(!r.can_reorder);
        assert!(r.ranges.iter().any(|r| r.start == 25 && r.end == 25));
        assert!(r.severe_jumps.iter().all(|j| !(4..=6).contains(&j.to_index)));
    }

    #[test]
    fn overlapping_clock_range_masks_both_streams_and_their_anchors() {
        let times = [0.0, 1.0, 4.0, 5.0, 2.0, 3.0, 6.0, 7.0];
        let points: Vec<_> = times.iter().map(|&t| pt(55.0, 37.0, t)).collect();
        let b = time_barriers(&points);
        assert_eq!(b, vec![0, 0, 1, 2, 3, 4, 5, 5]);
    }

    #[test]
    fn missing_time_does_not_create_isolated_candidate() {
        let mut t = example(vec![
            pt(55.0, 37.0, 0.0), pt(55.0004, 37.0, 1.0),
            pt(55.0, 37.00001, 2.0),
        ]);
        t.segments[0].points[1].time = None;
        let r = analyze_with_mode(&t, MovementMode::Foot);
        assert!(r.ranges.is_empty());
    }

    #[test]
    fn isolated_proposal_preserves_neighbours_and_original() {
        let mut points: Vec<_> = (0..10)
            .map(|i| pt(55.0, 37.0 + i as f64 * 0.00001, i as f64)).collect();
        points[5].lat += 0.0004;
        let t = example(points);
        let ranges = analyze_with_mode(&t, MovementMode::Foot).ranges;
        let chunks = exclude_ranges(&t, &ranges);
        assert_eq!(t.segments[0].points.len(), 10);
        assert_eq!(chunks.len(), 2);
        assert_eq!(chunks[0].points.len(), 5);
        assert_eq!(chunks[1].points.len(), 4);
    }

    #[test]
    fn unmatched_jump_is_reported_without_a_deletion_proposal() {
        let t = example(vec![
            pt(55.0, 37.0, 0.0),
            pt(55.4, 37.0, 1.0),
            pt(55.40001, 37.0, 2.0),
        ]);
        let report = analyze_with_mode(&t, MovementMode::Foot);
        assert!(report.ranges.is_empty());
        assert_eq!(report.unresolved_jump_indices(), vec![0]);
    }

    #[test]
    fn duplicate_or_missing_times_never_sort() {
        let mut t = example(vec![pt(55.0, 82.0, 3.0), pt(55.0, 82.0001, 1.0)]);
        t.segments[0].points.push(pt(55.0, 82.0002, 1.0));
        assert!(chronological_segments(&t).is_none());
        t.segments[0].points[2].time = None;
        assert!(chronological_segments(&t).is_none());
        assert!(!analyze_with_mode(&t, MovementMode::Unknown).can_reorder);
    }
    #[test]
    fn proposal_is_not_counted_resolved_until_selected() {
        let mut points: Vec<_> = (0..20)
            .map(|i| pt(55.0,37.0+i as f64*0.00001,i as f64)).collect();
        points[10].lat += 0.0015;
        let r = analyze_with_mode(&example(points), MovementMode::Foot);
        assert!(!r.ranges.is_empty());
        assert!(r.unresolved_jump_indices().len() >= 2);
        assert!(r.unresolved_jump_indices_for([0]).len() < r.unresolved_jump_indices().len());
    }
    #[test]
    fn old_trackpoint_json_can_be_read_without_quality_fields() {
        let point: TrackPoint = serde_json::from_str(
            r#"{"lat":55.0,"lon":37.0,"ele":null,"time":1234.0}"#).unwrap();
        assert_eq!(point.hdop, None);
        assert_eq!(point.speed_m_s, None);
    }
    #[test]
    fn systemic_damage_does_not_hide_detected_ranges() {
        let mut points=Vec::new();
        for i in 0..160 {
            let mut p=pt(55.0,if i%2==0 {37.0} else {38.0},i as f64);
            p.speed_m_s=Some(56.0);
            points.push(p);
        }
        let r=analyze_with_mode(&example(points),MovementMode::Vehicle);
        assert!(r.extensive_damage);
        // Explicitly unchecked in the UI. Warning must NOT erase the
        // underlying geometric diagnosis, as v3 did on GBR-like tracks.
        assert!(!r.ranges.is_empty());
    }

}
