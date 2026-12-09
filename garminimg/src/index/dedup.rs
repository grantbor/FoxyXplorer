//! Conservative, section-local matching of different TRE levels.
//! Also used to compare assembled lines across TRE sections by precision.
//! Ambiguous matches survive.
use super::{DedupStatistics, Entry, check_cancelled};
use crate::{Coord, Kind};
use std::{collections::BTreeMap, io, sync::atomic::AtomicBool};

// Bound temporary geometry per section. If a section exceeds a budget,
// retain all its raw associations rather than dropping unexamined objects.
const MAX_VERTICES: usize = 8_000_000;
const MAX_RECORDS: usize = 1_000_000;
const MAX_ASSOCIATIONS: usize = 2_000_000;
const MAX_CANDIDATES: usize = 128;
const MAX_SEGMENT_CHECKS: usize = 32_768;
// Additional coverage work is bounded both per pair/chain and per name group.
// A budget failure retains the affected coarse level, never just a subset of
// its candidates (which could manufacture an apparently unique match).
const MAX_COVERAGE_SAMPLES: usize = 32_768;
const MAX_COVERAGE_WORK: usize = 2_000_000;
const MAX_CHAIN_FRAGMENTS: usize = 32;

#[derive(Clone, Copy, Debug)]
struct Shape {
    start: usize,
    end: usize,
    bounds: [i32; 4], // west, south, east, north; continuous Garmin units
}

#[derive(Default)]
pub(super) struct SectionGeometry {
    vertices: Vec<Coord>,
    shapes: Vec<Shape>,
    associations: Vec<u32>,
    exceeded: bool,
}

impl SectionGeometry {
    pub(super) fn record(&mut self, vertices: &[Coord], count: usize) {
        self.record_bounded(vertices, count, MAX_VERTICES, MAX_RECORDS, MAX_ASSOCIATIONS);
    }

    pub(super) fn record_bounded(&mut self, vertices: &[Coord], count: usize,
        max_vertices: usize, max_records: usize, max_associations: usize) {
        if count == 0 || self.exceeded { return; }
        if vertices.len() > max_vertices - self.vertices.len()
            || self.shapes.len() >= max_records
            || count > max_associations - self.associations.len()
        {
            *self = Self { exceeded: true, ..Self::default() };
            return;
        }
        let Some(p) = vertices.first() else { return; }; // checked by Builder
        let mut bounds = [p.lon, p.lat, p.lon, p.lat];
        for p in &vertices[1..] {
            bounds[0] = bounds[0].min(p.lon);
            bounds[1] = bounds[1].min(p.lat);
            bounds[2] = bounds[2].max(p.lon);
            bounds[3] = bounds[3].max(p.lat);
        }
        let start = self.vertices.len();
        self.vertices.extend_from_slice(vertices);
        self.associations.resize(self.associations.len() + count, self.shapes.len() as u32);
        self.shapes.push(Shape { start, end: self.vertices.len(), bounds });
    }

    pub(super) fn exceeded(&self) -> bool { self.exceeded }
    pub(super) fn vertices_for(&self, i: usize) -> &[Coord] { self.points(self.shape(i)) }

    fn shape(&self, i: usize) -> Shape { self.shapes[self.associations[i] as usize] }
    fn points(&self, s: Shape) -> &[Coord] { &self.vertices[s.start..s.end] }

    /// Compact only the just-read section, in original scan order.
    pub(super) fn compact(self, entries: &mut Vec<Entry>, start: usize, liza: bool, stats: &mut DedupStatistics, cancel: Option<&AtomicBool>) -> io::Result<()> {
        self.compact_impl(entries, start, liza, false, false, stats, cancel)
    }

    /// Across TRE sections, level numbers alone are not comparable. Only
    /// suppress a coarser line in favor of strictly greater precision.
    pub(super) fn compact_lines(self, entries: &mut Vec<Entry>, liza: bool, generalized: bool, stats: &mut DedupStatistics, cancel: Option<&AtomicBool>) -> io::Result<()> {
        self.compact_impl(entries, 0, liza, true, generalized, stats, cancel)
    }

    /// Match already assembled polygons within a single TRE, permitting
    /// bounded comparison of generalized boundaries.
    pub(super) fn compact_polygons(self, entries: &mut Vec<Entry>, stats: &mut DedupStatistics, cancel: Option<&AtomicBool>) -> io::Result<()> {
        self.compact_impl(entries, 0, false, false, true, stats, cancel)
    }

    fn compact_impl(self, entries: &mut Vec<Entry>, start: usize, liza: bool, by_precision: bool, generalized: bool, stats: &mut DedupStatistics, cancel: Option<&AtomicBool>) -> io::Result<()> {
        check_cancelled(cancel)?;
        let section = &entries[start..];
        if self.exceeded {
            stats.skipped_sections += 1;
            stats.skipped_associations += section.len() as u64;
            return Ok(());
        }
        assert_eq!(section.len(), self.associations.len());
        let mut order: Vec<usize> = (0..section.len()).collect();
        order.sort_unstable_by_key(|&i| (key(&section[i], liza), self.shape(i).bounds[0], i));
        let mut removed = vec![false; section.len()];
        let mut offset = 0;
        while offset < order.len() {
            check_cancelled(cancel)?;
            let k = key(&section[order[offset]], liza);
            let end = offset + order[offset..].partition_point(|&i| key(&section[i], liza) == k);
            if end - offset > 1 {
                self.match_group(section, &order[offset..end], &mut removed, by_precision, generalized, stats, cancel)?;
            }
            offset = end;
        }
        check_cancelled(cancel)?;
        let mut write = start;
        for (i, drop) in removed.into_iter().enumerate() {
            if !drop {
                entries[write] = entries[start+i];
                write += 1;
            }
        }
        entries.truncate(write);
        check_cancelled(cancel)
    }

    fn match_group(&self, entries: &[Entry], group: &[usize], removed: &mut [bool], by_precision: bool, generalized: bool, stats: &mut DedupStatistics, cancel: Option<&AtomicBool>) -> io::Result<()> {
        let rank = |e: &Entry| if by_precision { 24u8.saturating_sub(e.bits) } else { e.level };
        let first = group.iter().map(|&i| rank(&entries[i])).min().unwrap();
        let last = group.iter().map(|&i| rank(&entries[i])).max().unwrap();
        if first == last { return Ok(()); }
        // A proposal must be unique in both directions within this coarse
        // level. Keep all candidates if any comparison is indeterminate.
        let mut hits = vec![0u32; group.len()];
        let mut proposals: Vec<(usize, Targets, bool)> = Vec::new();
        let mut coverage_work = MAX_COVERAGE_WORK;
        for level in first+1..=last {
            check_cancelled(cancel)?;
            hits.fill(0);
            proposals.clear();
            let mut uncertain = false;
            for &i in group {
                check_cancelled(cancel)?;
                let a = &entries[i];
                if rank(a) != level { continue; }
                let s = self.shape(i);
                let av = self.points(s);
                let tol = tolerance(a);
                let line_coverage = generalized && a.kind == Kind::Line;
                let polygon_coverage = generalized && a.kind == Kind::Polygon;
                let coverage = line_coverage || polygon_coverage;
                let window = if coverage { coverage_radius(a).max(tol) } else { tol };
                let west = s.bounds[0];
                let lo = group.partition_point(|&j| self.shape(j).bounds[0] < west - window);
                let hi = group.partition_point(|&j| self.shape(j).bounds[0] <= west + window);
                if hi-lo > MAX_CANDIDATES {
                    uncertain = true;
                    if line_coverage { stats.coverage_limited_groups += 1; }
                    if polygon_coverage { stats.polygon_coverage_limited_groups += 1; }
                    break;
                }
                let mut count = 0;
                let mut target = None;
                let finer = |j: usize| {
                    let b = group[j];
                    !removed[b] && rank(&entries[b]) < level && entries[b].bits >= a.bits
                };
                for j in lo..hi {
                    check_cancelled(cancel)?;
                    if !finer(j) { continue; }
                    let t = self.shape(group[j]);
                    let bv = self.points(t);
                    let matched = match equivalent(a.kind, s, av, t, bv, tol) {
                        Some(true) => Some((true, false)),
                        Some(false) if line_coverage => generalized_equivalent(a, s, av, t, bv, &mut coverage_work)
                            .map(|yes| (yes, true)),
                        Some(false) if polygon_coverage && canonical(s) && canonical(t) =>
                            super::polygons::generalized_equivalent(a, s.bounds, av, t.bounds, bv, &mut coverage_work)
                                .map(|yes| (yes, true)),
                        Some(false) => Some((false, false)),
                        None => None,
                    };
                    match matched {
                        Some((true, relaxed)) => {
                            hits[j] += 1;
                            count += 1;
                            target = Some((Targets::Single(j), relaxed));
                        },
                        Some((false, _)) => {},
                        None => {
                            uncertain = true;
                            if line_coverage { stats.coverage_limited_groups += 1; }
                            if polygon_coverage { stats.polygon_coverage_limited_groups += 1; }
                            break;
                        },
                    }
                }
                if uncertain { break; }
                if line_coverage && canonical(s) && open_path(av) {
                    // A more detailed representation may be split. Only
                    // accept a whole, exact-endpoint chain at one precision.
                    // No artificial bridges or removal of finer fragments.
                    let end = group.partition_point(|&j| self.shape(j).bounds[0] <= s.bounds[2]+window);
                    if end-lo > MAX_CANDIDATES {
                        // Bound the broad scan, even if a single match exists.
                        uncertain = true;
                        stats.coverage_limited_groups += 1;
                        break;
                    }
                    let mut levels: BTreeMap<u8, Vec<usize>> = BTreeMap::new();
                    for j in lo..end {
                        if !finer(j) { continue; }
                        let b = self.shape(group[j]);
                        if canonical(b) && contains_bounds(s, b, window) {
                            levels.entry(entries[group[j]].bits).or_default().push(j);
                        }
                    }
                    for candidates in levels.values().filter(|v| v.len() >= 2) {
                        match self.chain_cover(a, s, av, group, candidates, &mut coverage_work) {
                            Some(Some(chain)) => {
                                for &j in &chain { hits[j] += 1; }
                                count += 1;
                                target = Some((Targets::Chain(chain), true));
                            },
                            Some(None) => {},
                            None => {
                                uncertain = true;
                                stats.coverage_limited_groups += 1;
                                break;
                            },
                        }
                    }
                }
                if uncertain { break; }
                if count == 1 {
                    let (target, relaxed) = target.unwrap();
                    proposals.push((i, target, relaxed));
                }
                if count > 1 { stats.ambiguous += 1; }
            }
            if uncertain { stats.limited_groups += 1; continue; }
            for (i, target, relaxed) in &proposals {
                check_cancelled(cancel)?;
                if target.indices().iter().any(|&j| hits[j] != 1) {
                    stats.ambiguous += 1;
                    continue;
                }
                let a = &entries[*i];
                removed[*i] = true;
                match a.kind {
                    Kind::Point | Kind::IndexedPoint => stats.points += 1,
                    Kind::Line => stats.lines += 1,
                    Kind::Polygon => stats.polygons += 1,
                }
                if *relaxed {
                    if a.kind == Kind::Polygon { stats.generalized_polygons += 1; }
                    else {
                        stats.generalized_lines += 1;
                        if matches!(target, Targets::Chain(_)) { stats.multi_fragment_lines += 1; }
                    }
                }
                if target.indices().iter().any(|&j| a.type_code != entries[group[j]].type_code) {
                    stats.cross_type += 1;
                }
            }
        }
        check_cancelled(cancel)
    }

    /// All nearby candidates of this precision must form one simple open
    /// chain. A competing branch, gap, loop or disconnected namesake blocks
    /// the chain match. Returns None on a resource limit.
    fn chain_cover(&self, a: &Entry, s: Shape, av: &[Coord], group: &[usize],
        candidates: &[usize], work: &mut usize) -> Option<Option<Vec<usize>>> {
        if candidates.len() > MAX_CHAIN_FRAGMENTS { return None; }
        let vertices = |i: usize| self.points(self.shape(group[candidates[i]]));
        let total: usize = (0..candidates.len()).map(|i| vertices(i).len()).sum();
        if total > MAX_COVERAGE_SAMPLES { return None; }
        spend(work, total + 4*candidates.len()*candidates.len())?;
        if (0..candidates.len()).any(|i| !open_path(vertices(i))) { return Some(None); }
        let point = |end: usize| {
            let v = vertices(end/2);
            if end%2 == 0 { v[0] } else { v[v.len()-1] }
        };
        let n = 2*candidates.len();
        let mut links = vec![None; n];
        for i in 0..n {
            for j in 0..n {
                if i/2 == j/2 || point(i) != point(j) { continue; }
                if links[i].is_some() { return Some(None); }
                links[i] = Some(j);
            }
        }
        let mut ends = (0..n).filter(|&i| links[i].is_none());
        let Some(mut end) = ends.next() else { return Some(None); };
        if ends.next().is_none() || ends.next().is_some() { return Some(None); }
        let mut path = Vec::with_capacity(total);
        let mut used = vec![false; candidates.len()];
        loop {
            let i = end/2;
            if used[i] { return Some(None); }
            used[i] = true;
            let v = vertices(i);
            let skip = usize::from(!path.is_empty());
            if end%2 == 0 { path.extend_from_slice(&v[skip..]); }
            else { path.extend(v.iter().rev().skip(skip).copied()); }
            let Some(next) = links[end^1] else { break; };
            end = next;
        }
        if used.iter().any(|&done| !done) { return Some(None); }
        let t = Shape { start: 0, end: path.len(), bounds: super::bounds(&path) };
        generalized_equivalent(a, s, av, t, &path, work)
            .map(|yes| yes.then(|| candidates.to_vec()))
    }
}

/// Indices in the sorted name/type group, not indices in the entry vector.
enum Targets { Single(usize), Chain(Vec<usize>) }
impl Targets {
    fn indices(&self) -> &[usize] {
        match self { Self::Single(i) => std::slice::from_ref(i), Self::Chain(v) => v }
    }
}

pub(super) fn key(e: &Entry, liza: bool) -> (u32, u8, u32) {
    let kind = match e.kind { Kind::Point | Kind::IndexedPoint => 0, Kind::Line => 1, Kind::Polygon => 2 };
    // Opt-in pair observed in the tested LizaAlert maps. Extended type
    // codes are not globally standardized; do not infer other mappings.
    let code = if liza && e.kind == Kind::Line && e.type_code == 0x11508 { 0x18 } else { e.type_code };
    (e.name_id, kind, code)
}

fn tolerance(e: &Entry) -> i32 {
    // One quantization step of the coarser representation, capped to
    // avoid treating widely separated namesakes as the same object.
    let step = 1i32 << 24u8.saturating_sub(e.bits).min(15);
    step.min(if e.kind == Kind::Line { 32 } else { 4 })
}

pub(super) fn near(a: Coord, b: Coord, tol: i32) -> bool {
    let dx = i64::from(a.lon)-i64::from(b.lon);
    let dy = i64::from(a.lat)-i64::from(b.lat);
    dx*dx+dy*dy <= i64::from(tol)*i64::from(tol)
}
fn canonical(s: Shape) -> bool {
    s.bounds[0] >= -8_388_608 && s.bounds[2] < 8_388_608 && s.bounds[2]-s.bounds[0] < 8_388_608
}
fn extent(s: Shape) -> i32 { (s.bounds[2]-s.bounds[0]).max(s.bounds[3]-s.bounds[1]) }

fn equivalent(kind: Kind, a: Shape, av: &[Coord], b: Shape, bv: &[Coord], tol: i32) -> Option<bool> {
    // Do not guess equivalence across the antimeridian in this prototype.
    if !canonical(a) || !canonical(b) || a.bounds.iter().zip(b.bounds).any(|(&x,y)| (x-y).abs() > tol) {
        return Some(false);
    }
    match kind {
        Kind::Point | Kind::IndexedPoint => Some(near(av[0], bv[0], tol)),
        Kind::Line => {
            if av == bv || av.iter().eq(bv.iter().rev()) { return Some(true); }
            if av.len() < 2 || bv.len() < 2 || extent(a).min(extent(b)) <= 4*tol { return Some(false); }
            let (a0,a1) = (av[0], *av.last().unwrap());
            let (b0,b1) = (bv[0], *bv.last().unwrap());
            let forward = near(a0,b0,tol) && near(a1,b1,tol);
            let backward = near(a0,b1,tol) && near(a1,b0,tol);
            if !forward && !backward { return Some(false); }
            // Similar endpoints and bounds alone do not identify a path.
            // Reject substantial length changes, then check every vertex
            // and segment midpoint in path order, in both directions.
            let al = path_length(av); let bl = path_length(bv);
            if (al-bl).abs() > 0.1*al.max(bl) + 2.0*f64::from(tol) { return Some(false); }
            Some((forward && on_path(av,bv,false,tol) && on_path(bv,av,false,tol)) ||
                 (backward && on_path(av,bv,true,tol) && on_path(bv,av,true,tol)))
        },
        Kind::Polygon => {
            let small = thickness(a).min(thickness(b)) <= 4*tol;
            let a = ring(av); let b = ring(bv);
            // Only match corresponding boundary vertices, including cyclic
            // start shifts and reversed winding. Simplified or split rings
            // remain for a later stage; bounding box overlap is insufficient.
            if a.len() != b.len() || a.len() < 3 { return Some(false); }
            ring_matches(a,b,if small { 0 } else { tol })
        },
    }
}
/// The coarse endpoint quantization and shape simplification are separate
/// effects. Widen only the shape corridor, with absolute and relative caps.
/// Garmin units are angular units, not meters.
fn coverage_radius(e: &Entry) -> i32 {
    (2 * (1i32 << 24u8.saturating_sub(e.bits).min(15))).min(64)
}
fn open_path(v: &[Coord]) -> bool { v.len() >= 2 && v.first() != v.last() }
fn contains_bounds(outer: Shape, inner: Shape, tol: i32) -> bool {
    inner.bounds[0] >= outer.bounds[0]-tol && inner.bounds[1] >= outer.bounds[1]-tol &&
    inner.bounds[2] <= outer.bounds[2]+tol && inner.bounds[3] <= outer.bounds[3]+tol
}
fn spend(work: &mut usize, amount: usize) -> Option<()> {
    *work = work.checked_sub(amount)?;
    Some(())
}

/// Additional match for an open generalized line. Both paths must follow
/// each other in order, not merely intersect or have similar extents.
/// Sampling is bounded; this is evidence of equivalence, not a feature ID.
fn generalized_equivalent(coarse: &Entry, a: Shape, av: &[Coord], b: Shape,
    bv: &[Coord], work: &mut usize) -> Option<bool> {
    let radius = coverage_radius(coarse);
    let endpoint = tolerance(coarse);
    if !canonical(a) || !canonical(b) || !open_path(av) || !open_path(bv) ||
        a.bounds.iter().zip(b.bounds).any(|(&x,y)| (x-y).abs() > radius) {
        return Some(false);
    }
    let (a0,a1) = (av[0], *av.last().unwrap());
    let (b0,b1) = (bv[0], *bv.last().unwrap());
    if !(near(a0,b0,endpoint) && near(a1,b1,endpoint) ||
         near(a0,b1,endpoint) && near(a1,b0,endpoint)) { return Some(false); }
    if av.len() + bv.len() > MAX_COVERAGE_SAMPLES { return None; }
    spend(work, av.len() + bv.len())?;
    let al = path_length(av); let bl = path_length(bv);
    let short = al.min(bl);
    // Do not identify tiny coarse records just because their uncertainty
    // is larger than the object. Allow a simplified path to be shorter.
    if short < 2.0*f64::from(endpoint) || al < 0.65*bl ||
        al > 1.15*bl + f64::from(endpoint) { return Some(false); }
    let endpoint = endpoint.min((short/3.0).floor() as i32).max(1);
    let radius = radius.min((short/2.0).floor() as i32).max(1);
    if a.bounds.iter().zip(b.bounds).any(|(&x,y)| (x-y).abs() > radius) {
        return Some(false);
    }
    let forward = near(a0,b0,endpoint) && near(a1,b1,endpoint);
    let backward = near(a0,b1,endpoint) && near(a1,b0,endpoint);
    if forward && sampled_on_path(av,bv,false,radius,Some(radius),work)? &&
        sampled_on_path(bv,av,false,radius,Some(radius),work)? { return Some(true); }
    if backward && sampled_on_path(av,bv,true,radius,Some(radius),work)? &&
        sampled_on_path(bv,av,true,radius,Some(radius),work)? { return Some(true); }
    Some(false)
}

fn thickness(s: Shape) -> i32 { (s.bounds[2]-s.bounds[0]).min(s.bounds[3]-s.bounds[1]) }
fn ring(v: &[Coord]) -> &[Coord] {
    if v.len()>1 && v.first()==v.last() { &v[..v.len()-1] } else { v }
}
fn ring_matches(a: &[Coord], b: &[Coord], tol: i32) -> Option<bool> {
    if a == b { return Some(true); }
    let n=a.len();
    let mut budget=MAX_SEGMENT_CHECKS;
    for (j,&p) in b.iter().enumerate() {
        if !near(a[0],p,tol) { continue; }
        if n>budget { return None; }
        budget-=n;
        if a.iter().enumerate().all(|(i,&p)| near(p,b[(j+i)%n],tol)) { return Some(true); }
        if n>budget { return None; }
        budget-=n;
        if a.iter().enumerate().all(|(i,&p)| near(p,b[(j+n-i)%n],tol)) { return Some(true); }
    }
    Some(false)
}
fn path_length(v: &[Coord]) -> f64 {
    v.windows(2).map(|p| f64::from(p[1].lon-p[0].lon).hypot(f64::from(p[1].lat-p[0].lat))).sum()
}

/// Greedily find the earliest point on the target path within tolerance of
/// each successive source sample. A monotonically advancing segment cursor
/// prevents matching a rearranged path merely because it has the same vertices.
/// This is a conservative sampled comparison, not a proof of object identity.
fn on_path(source: &[Coord], path: &[Coord], reverse: bool, tol: i32) -> bool {
    let mut unlimited = usize::MAX;
    sampled_on_path(source, path, reverse, tol, None, &mut unlimited).unwrap_or(false)
}

/// In strict mode keep the original vertex/midpoint sampling. The relaxed
/// mode also samples long segments at intervals no greater than the radius.
fn sampled_on_path(source: &[Coord], path: &[Coord], reverse: bool, tol: i32,
    spacing: Option<i32>, work: &mut usize) -> Option<bool> {
    let n = path.len();
    let mut samples = 1usize;
    if spacing.is_some() { spend(work, n+1)?; }
    let at = |i: usize| path[if reverse { n-1-i } else { i }];
    let radius2 = f64::from(tol).powi(2);
    let mut segment = 0;
    let mut previous = 0.0f64;
    let mut accept = |px: f64, py: f64| {
        while segment+1 < n {
            let (a,b) = (at(segment),at(segment+1));
            let (dx,dy) = (f64::from(b.lon-a.lon),f64::from(b.lat-a.lat));
            let (x,y) = (px-f64::from(a.lon),py-f64::from(a.lat));
            let len2 = dx*dx+dy*dy;
            if len2 == 0.0 {
                if x*x+y*y <= radius2 { return true; }
            } else {
                let projection = (x*dx+y*dy)/len2;
                // Compute perpendicular distance using the cross product to
                // avoid subtracting nearly equal large squared distances.
                let perpendicular2 = (x*dy-y*dx).powi(2)/len2;
                if perpendicular2 <= radius2 {
                    let delta = ((radius2-perpendicular2)/len2).sqrt();
                    let low = (projection-delta).max(previous);
                    let high = (projection+delta).min(1.0);
                    if low <= high {
                        previous = low;
                        return true;
                    }
                }
            }
            segment += 1;
            previous = 0.0;
        }
        false
    };
    if !accept(f64::from(source[0].lon),f64::from(source[0].lat)) { return Some(false); }
    for p in source.windows(2) {
        let divisions = if let Some(step) = spacing {
            let distance = f64::from(p[1].lon-p[0].lon).hypot(f64::from(p[1].lat-p[0].lat));
            (distance/f64::from(step)).ceil().max(2.0) as usize
        } else { 2 };
        if spacing.is_some() {
            if divisions > MAX_COVERAGE_SAMPLES-samples { return None; }
            samples += divisions;
            spend(work, divisions)?;
        }
        let (x,y) = (f64::from(p[0].lon), f64::from(p[0].lat));
        let (dx,dy) = (f64::from(p[1].lon-p[0].lon), f64::from(p[1].lat-p[0].lat));
        for k in 1..=divisions {
            let t = k as f64 / divisions as f64;
            if !accept(x+t*dx,y+t*dy) { return Some(false); }
        }
    }
    Some(true)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn p(lon: i32, lat: i32) -> Coord { Coord { lon, lat } }
    fn add(g: &mut SectionGeometry, entries: &mut Vec<Entry>, name: u32, kind: Kind, code: u32, level: u8, vertices: &[Coord]) {
        g.record(vertices, 1);
        entries.push(Entry { name_id: name, section_id: 0, position: vertices[0], bounds: super::super::bounds(vertices), type_code: code, kind, level, bits: 24-2*level });
    }

    #[test]
    fn unique_point_match_preserves_namesakes_and_same_level_records() {
        let mut g = SectionGeometry::default(); let mut entries = Vec::new();
        add(&mut g,&mut entries,0,Kind::Point,0x100,1,&[p(101,100)]);
        add(&mut g,&mut entries,0,Kind::IndexedPoint,0x100,0,&[p(100,100)]);
        add(&mut g,&mut entries,0,Kind::Point,0x100,0,&[p(500,500)]);
        add(&mut g,&mut entries,0,Kind::Point,0x100,1,&[p(900,900)]);
        add(&mut g,&mut entries,0,Kind::Point,0x200,1,&[p(100,100)]);
        add(&mut g,&mut entries,1,Kind::Point,0x100,1,&[p(100,100)]);
        let mut stats=DedupStatistics::default();
        g.compact(&mut entries,0,false,&mut stats,None).unwrap();
        assert_eq!(stats.points,1);
        assert_eq!(entries.len(),5);
        assert!(entries.iter().any(|e| e.position==p(900,900)));
        assert!(entries.iter().any(|e| e.name_id==1));
        assert!(entries.iter().any(|e| e.type_code==0x200));
    }

    #[test]
    fn ambiguous_matches_in_either_direction_are_not_removed() {
        for (coarse,fine) in [(2,1),(1,2),(2,2)] {
            let mut g=SectionGeometry::default(); let mut entries=Vec::new();
            for i in 0..coarse { add(&mut g,&mut entries,0,Kind::Point,1,1,&[p(i,0)]); }
            for i in 0..fine { add(&mut g,&mut entries,0,Kind::Point,1,0,&[p(i,0)]); }
            let mut stats=DedupStatistics::default();
            g.compact(&mut entries,0,false,&mut stats,None).unwrap();
            assert_eq!(stats.removed(),0);
            assert!(stats.ambiguous>0);
            assert_eq!(entries.len(),(coarse+fine) as usize);
        }
    }

    #[test]
    fn water_code_equivalence_is_opt_in_and_requires_matching_path() {
        for enabled in [false,true] {
            let mut g=SectionGeometry::default(); let mut entries=Vec::new();
            let coarse=[p(100,100),p(50,50),p(0,0)];
            let fine=[p(0,0),p(25,26),p(50,50),p(75,74),p(100,100)];
            add(&mut g,&mut entries,0,Kind::Line,0x11508,1,&coarse);
            add(&mut g,&mut entries,0,Kind::Line,0x18,0,&fine);
            // Same bounding box and endpoints, different route.
            add(&mut g,&mut entries,0,Kind::Line,0x11508,1,&[p(0,0),p(100,0),p(100,100)]);
            // Separate same-level fragment with a common endpoint.
            add(&mut g,&mut entries,0,Kind::Line,0x18,0,&[p(100,100),p(200,100)]);
            let mut stats=DedupStatistics::default();
            g.compact(&mut entries,0,enabled,&mut stats,None).unwrap();
            assert_eq!(stats.lines,enabled as u64);
            assert_eq!(stats.cross_type,enabled as u64);
            assert_eq!(entries.len(),4-enabled as usize);
        }
    }

    #[test]
    fn polygons_match_rotated_reversed_rings_but_not_overlapping_boxes() {
        let mut g=SectionGeometry::default(); let mut entries=Vec::new();
        let a=[p(0,0),p(100,0),p(100,100),p(0,100),p(0,0)];
        let b=[p(100,100),p(100,0),p(0,0),p(0,100)];
        let other=[p(0,0),p(100,0),p(50,50),p(100,100),p(0,100)];
        add(&mut g,&mut entries,0,Kind::Polygon,3,1,&a);
        add(&mut g,&mut entries,0,Kind::Polygon,3,0,&b);
        add(&mut g,&mut entries,0,Kind::Polygon,3,1,&other);
        let mut stats=DedupStatistics::default();
        g.compact(&mut entries,0,false,&mut stats,None).unwrap();
        assert_eq!(stats.polygons,1);
        assert_eq!(entries.len(),2);
    }

    #[test]
    fn earlier_sections_are_untouched_and_budget_failure_keeps_records() {
        let mut g=SectionGeometry::default(); let mut entries=Vec::new();
        add(&mut g,&mut entries,0,Kind::Point,1,0,&[p(0,0)]);
        let mut stats=DedupStatistics::default();
        g.compact(&mut entries,0,false,&mut stats,None).unwrap();
        let mut g=SectionGeometry::default();
        add(&mut g,&mut entries,0,Kind::Point,1,1,&[p(0,0)]);
        entries[1].section_id=1;
        g.compact(&mut entries,1,false,&mut stats,None).unwrap();
        assert_eq!(entries.len(),2);
        let g=SectionGeometry { exceeded:true, ..SectionGeometry::default() };
        g.compact(&mut entries,1,false,&mut stats,None).unwrap();
        assert_eq!(entries.len(),2);
        assert_eq!(stats.skipped_sections,1);
        assert_eq!(stats.skipped_associations,1);
    }

    #[test]
    fn many_candidates_do_not_turn_into_a_false_unique_match() {
        let mut g=SectionGeometry::default(); let mut entries=Vec::new();
        add(&mut g,&mut entries,0,Kind::Point,1,1,&[p(0,0)]);
        for i in 0..MAX_CANDIDATES { add(&mut g,&mut entries,0,Kind::Point,1,0,&[p(0,i as i32*100)]); }
        let mut stats=DedupStatistics::default();
        g.compact(&mut entries,0,false,&mut stats,None).unwrap();
        assert_eq!(stats.removed(),0);
        assert_eq!(stats.limited_groups,1);
    }

    #[test]
    fn all_levels_are_matched_to_a_retained_finer_record() {
        let mut g=SectionGeometry::default(); let mut entries=Vec::new();
        for level in [3,2,1,0] { add(&mut g,&mut entries,0,Kind::Point,1,level,&[p(0,0)]); }
        let mut stats=DedupStatistics::default();
        g.compact(&mut entries,0,false,&mut stats,None).unwrap();
        assert_eq!(stats.points,3);
        assert_eq!(entries.len(),1);
        assert_eq!(entries[0].level,0);
    }

    fn add_line(g: &mut SectionGeometry, entries: &mut Vec<Entry>, name: u32,
        code: u32, level: u8, bits: u8, v: &[Coord]) {
        g.record(v, 1);
        entries.push(Entry { name_id: name, section_id: 0, position: v[0],
            bounds: super::super::bounds(v), type_code: code, kind: Kind::Line, level, bits });
    }

    #[test]
    fn generalized_path_uses_ordered_coverage_not_only_ends_and_bounds() {
        let fine = [p(0,0),p(50,7),p(100,0)];
        let coarse = [p(0,0),p(100,0)];
        let separate = [p(0,0),p(50,-7),p(100,0)];
        // Both finer lines are within the relaxed corridor; neither may
        // manufacture a unique correspondence when the other is present.
        for (relaxed, ambiguous) in [(false,false),(true,false),(true,true)] {
            let mut g = SectionGeometry::default(); let mut entries = Vec::new();
            add_line(&mut g,&mut entries,0,0x18,1,22,&coarse);
            add_line(&mut g,&mut entries,0,0x18,0,24,&fine);
            if ambiguous { add_line(&mut g,&mut entries,0,0x18,0,24,&separate); }
            // Same name and endpoints but the detour is outside the corridor.
            add_line(&mut g,&mut entries,0,0x18,0,24,&[p(0,0),p(50,50),p(100,0)]);
            let mut stats=DedupStatistics::default();
            g.compact_lines(&mut entries,false,relaxed,&mut stats,None).unwrap();
            assert_eq!(stats.lines,u64::from(relaxed && !ambiguous));
            assert_eq!(stats.generalized_lines,stats.lines);
            assert_eq!(entries.len(),3+usize::from(ambiguous)-stats.lines as usize);
            assert!(entries.iter().any(|e| e.bounds==[0,0,100,50]));
        }
    }

    #[test]
    fn exact_finer_chain_covers_coarse_but_gaps_and_branches_do_not() {
        for (gap,branch) in [(false,false),(true,false),(false,true)] {
            let mut g=SectionGeometry::default(); let mut entries=Vec::new();
            add_line(&mut g,&mut entries,0,0x18,1,22,&[p(0,0),p(200,0)]);
            add_line(&mut g,&mut entries,0,0x18,0,24,&[p(0,0),p(50,7),p(100,0)]);
            // Reversed second fragment; an intentional gap cannot be bridged.
            add_line(&mut g,&mut entries,0,0x18,0,24,&[p(200,0),p(150,-7),p(if gap {101} else {100},0)]);
            if branch { add_line(&mut g,&mut entries,0,0x18,0,24,&[p(100,0),p(125,2)]); }
            let mut stats=DedupStatistics::default();
            g.compact_lines(&mut entries,false,true,&mut stats,None).unwrap();
            assert_eq!(stats.multi_fragment_lines,u64::from(!gap && !branch));
            assert_eq!(stats.generalized_lines,stats.multi_fragment_lines);
            assert_eq!(entries.iter().filter(|e| e.bits==24).count(),2+usize::from(branch));
            assert_eq!(entries.iter().any(|e| e.bits==22),gap || branch);
        }
    }

    #[test]
    fn two_coarse_paths_sharing_a_finer_chain_remain_ambiguous() {
        let mut g=SectionGeometry::default(); let mut entries=Vec::new();
        for coarse in [[p(0,0),p(200,0)],[p(200,0),p(0,0)]] {
            add_line(&mut g,&mut entries,0,0x18,1,22,&coarse);
        }
        add_line(&mut g,&mut entries,0,0x18,0,24,&[p(0,0),p(100,0)]);
        add_line(&mut g,&mut entries,0,0x18,0,24,&[p(100,0),p(200,0)]);
        let mut stats=DedupStatistics::default();
        g.compact_lines(&mut entries,false,true,&mut stats,None).unwrap();
        assert_eq!(entries.len(),4);
        assert_eq!(stats.removed(),0);
        assert!(stats.ambiguous>0);
    }

    #[test]
    fn coverage_budget_exhaustion_is_indeterminate() {
        let mut g=SectionGeometry::default(); let mut entries=Vec::new();
        add_line(&mut g,&mut entries,0,0x18,1,22,&[p(0,0),p(1_000_000,0)]);
        add_line(&mut g,&mut entries,0,0x18,0,24,&[p(0,0),p(500_000,7),p(1_000_000,0)]);
        let mut stats=DedupStatistics::default();
        g.compact_lines(&mut entries,false,true,&mut stats,None).unwrap();
        assert_eq!(entries.len(),2);
        assert_eq!(stats.removed(),0);
        assert_eq!(stats.coverage_limited_groups,1);
        assert_eq!(stats.limited_groups,1);
    }

    #[test]
    fn equal_precision_and_unrelated_codes_are_not_relaxed_matches() {
        let mut g=SectionGeometry::default(); let mut entries=Vec::new();
        add_line(&mut g,&mut entries,0,0x18,1,22,&[p(0,0),p(100,0)]);
        add_line(&mut g,&mut entries,0,0x18,2,22,&[p(0,0),p(50,7),p(100,0)]);
        add_line(&mut g,&mut entries,0,0x19,0,24,&[p(0,0),p(100,0)]);
        let mut stats=DedupStatistics::default();
        g.compact_lines(&mut entries,false,true,&mut stats,None).unwrap();
        assert_eq!(entries.len(),3);
        assert_eq!(stats.removed(),0);
    }

    #[test]
    fn generalized_water_and_collector_fixture() {
        // The 15 named records of the supplied Novosibirsk test map, with
        // the same constant origin subtracted from all coordinates. Name
        // IDs separate the watercourse from its differently named collector.
        // Preserve the five genuinely disconnected detailed water fragments.
        for relaxed in [false,true] {
            let mut g=SectionGeometry::default(); let mut entries=Vec::new();
            add_line(&mut g,&mut entries,1,0x28,4,18,&[p(928,228),p(480,228)]);
            add_line(&mut g,&mut entries,1,0x28,3,19,&[p(960,228),p(480,196)]);
            add_line(&mut g,&mut entries,1,0x28,2,21,&[p(952,220),p(688,196),p(488,204)]);
            add_line(&mut g,&mut entries,0,0x11508,1,22,&[p(404,128),p(400,116)]);
            add_line(&mut g,&mut entries,0,0x11508,1,22,&[p(368,100),p(172,24),p(108,16),p(72,28),p(48,32)]);
            add_line(&mut g,&mut entries,0,0x11508,1,22,&[p(488,204),p(472,128)]);
            add_line(&mut g,&mut entries,0,0x11508,1,22,&[p(452,128),p(432,128)]);
            add_line(&mut g,&mut entries,1,0x28,1,22,&[p(956,220),p(920,208),p(728,204),p(692,192),p(612,196),p(612,212),p(588,216),p(488,204)]);
            add_line(&mut g,&mut entries,0,0x11508,1,22,&[p(1176,236),p(1076,256),p(956,220)]);
            add_line(&mut g,&mut entries,0,0x18,0,24,&[p(402,127),p(399,126),p(398,114)]);
            add_line(&mut g,&mut entries,0,0x18,0,24,&[p(367,100),p(357,93),p(335,89),p(307,79),p(273,68),p(256,50),p(231,39),p(206,30),p(173,25),p(150,22),p(137,22),p(126,20),p(119,18),p(111,18),p(107,17),p(71,29),p(48,31)]);
            add_line(&mut g,&mut entries,0,0x18,0,24,&[p(486,204),p(483,203),p(476,134),p(473,127)]);
            add_line(&mut g,&mut entries,0,0x18,0,24,&[p(451,127),p(432,127)]);
            add_line(&mut g,&mut entries,1,0x28,0,24,&[p(955,218),p(921,208),p(729,203),p(691,193),p(612,194),p(612,213),p(586,214),p(486,204)]);
            add_line(&mut g,&mut entries,0,0x18,0,24,&[p(1176,235),p(1142,246),p(1117,251),p(1091,254),p(1076,254),p(1072,252),p(1066,247),p(1060,244),p(1039,241),p(1012,236),p(993,232),p(971,226),p(955,218)]);
            let mut stats=DedupStatistics::default();
            g.compact_lines(&mut entries,true,relaxed,&mut stats,None).unwrap();
            assert_eq!(entries.len(),if relaxed {6} else {13});
            assert_eq!(stats.lines,if relaxed {9} else {2});
            // Removing the L2 collector resolves a formerly ambiguous L3
            // strict match; six removals require the new corridor directly.
            assert_eq!(stats.generalized_lines,if relaxed {6} else {0});
            assert_eq!(stats.multi_fragment_lines,0);
            if relaxed {
                assert_eq!(entries.iter().filter(|e| e.name_id==0).count(),5);
                assert_eq!(entries.iter().filter(|e| e.name_id==1).count(),1);
                assert!(entries.iter().all(|e| e.bits==24));
            }
        }
    }

}
