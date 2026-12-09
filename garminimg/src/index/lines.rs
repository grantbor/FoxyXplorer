//! Join named lines at unambiguous endpoints before inter-level matching.
//! Each name association is treated independently: aliases cannot disappear
//! merely because a neighbor lacks that alias. No road routing is inferred.
use super::{check_cancelled, DedupStatistics, Entry, LineStatistics, bounds, dedup::{self, SectionGeometry}};
use std::{io, sync::atomic::AtomicBool};
use crate::Coord;
use std::time::Instant;

// Only named lines are kept across TRE boundaries. On exhaustion we retain
// the raw lines; points and polygons still get their section-local dedup.
const MAX_LINE_VERTICES: usize = 24_000_000;
const MAX_LINE_RECORDS: usize = 2_000_000;
const MAX_LINE_ASSOCIATIONS: usize = 4_000_000;
const MAX_GROUP_ASSOCIATIONS: usize = 32_768;
const MAX_GROUP_VERTICES: usize = 1_000_000;
const MAX_ENDPOINT_CANDIDATES: usize = 128;

#[derive(Default)]
pub(super) struct LineCollector {
    entries: Vec<Entry>,
    geometry: SectionGeometry,
    input_vertices: u64,
}

impl LineCollector {
    pub(super) fn record(&mut self, vertices: &[Coord], entries: &[Entry]) {
        self.input_vertices += vertices.len() as u64;
        self.geometry.record_bounded(vertices, entries.len(), MAX_LINE_VERTICES,
            MAX_LINE_RECORDS, MAX_LINE_ASSOCIATIONS);
        self.entries.extend_from_slice(entries);
    }

    pub(super) fn finish(self, output: &mut Vec<Entry>, liza: bool, generalized: bool,
        stats: &mut LineStatistics, dedup_stats: &mut DedupStatistics, cancel: Option<&AtomicBool>) -> io::Result<()> {
        check_cancelled(cancel)?;
        let Self { entries, geometry, input_vertices } = self;
        stats.input_vertices = input_vertices;
        if geometry.exceeded() {
            stats.geometry_limit = true;
            stats.skipped_associations += entries.len() as u64;
            output.extend(entries);
            return Ok(());
        }
        let mut order: Vec<usize> = (0..entries.len()).collect();
        // Same-level joining requires identical code, level AND precision.
        // The opt-in LizaAlert mapping is used only for inter-level matching.
        let level_key = |i: usize| (entries[i].bits, entries[i].level, entries[i].type_code);
        order.sort_unstable_by_key(|&i| (dedup::key(&entries[i], liza), level_key(i), i));
        let mut offset = 0;
        while offset < order.len() {
            check_cancelled(cancel)?;
            let key = dedup::key(&entries[order[offset]], liza);
            let end = offset + order[offset..].partition_point(|&i| dedup::key(&entries[i], liza) == key);
            let group = &order[offset..end];
            if group.len() == 1 {
                output.push(entries[group[0]]);
            } else if group.len() > MAX_GROUP_ASSOCIATIONS ||
                group.iter().map(|&i| geometry.vertices_for(i).len()).sum::<usize>() > MAX_GROUP_VERTICES {
                stats.limited_groups += 1;
                stats.skipped_associations += group.len() as u64;
                output.extend(group.iter().map(|&i| entries[i]));
            } else {
                let mut joined = Vec::with_capacity(group.len());
                let mut shapes = SectionGeometry::default();
                let mut pos = 0;
                while pos < group.len() {
                    check_cancelled(cancel)?;
                    let key = level_key(group[pos]);
                    let stop = pos + group[pos..].partition_point(|&i| level_key(i) == key);
                    join_level(&entries, &geometry, &group[pos..stop], &mut joined, &mut shapes, stats, None);
                    pos = stop;
                }
                // The group limits also bound the temporary joined geometry.
                debug_assert!(!shapes.exceeded());
                let started = Instant::now();
                shapes.compact_lines(&mut joined, liza, generalized, dedup_stats, cancel)?;
                dedup_stats.matching_time += started.elapsed();
                output.extend(joined);
            }
            offset = end;
        }
        check_cancelled(cancel)
    }
}

/// Reconstruct same-level entries and their original pieces without adding
/// artificial segments across approximate endpoint joins.
pub(super) fn replay(entries: &[Entry], geometry: &SectionGeometry) -> Vec<(Entry,Vec<usize>)> {
    if entries.len() > MAX_GROUP_ASSOCIATIONS || geometry.exceeded()
        || (0..entries.len()).map(|i| geometry.vertices_for(i).len()).sum::<usize>() > MAX_GROUP_VERTICES {
        return Vec::new();
    }
    let mut joined=Vec::new(); let mut shapes=SectionGeometry::default(); let mut sources=Vec::new();
    let ids:Vec<_>=(0..entries.len()).collect();
    join_level(entries,geometry,&ids,&mut joined,&mut shapes,&mut LineStatistics::default(),Some(&mut sources));
    joined.into_iter().zip(sources).collect()
}

fn canonical(e: &Entry) -> bool {
    e.bounds[0] >= -8_388_608 && e.bounds[2] < 8_388_608 &&
        e.bounds[2] - e.bounds[0] < 8_388_608
}

fn keep(i: usize, entries: &[Entry], geometry: &SectionGeometry,
    output: &mut Vec<Entry>, shapes: &mut SectionGeometry) {
    output.push(entries[i]);
    shapes.record(geometry.vertices_for(i), 1);
}

/// The two endpoint IDs of fragment i are 2*i and 2*i+1. A join is
/// permitted only when each endpoint has exactly one possible neighbor.
/// Closed/degenerate fragments and ambiguous junctions are never joined.
fn join_level(entries: &[Entry], geometry: &SectionGeometry, group: &[usize],
    output: &mut Vec<Entry>, shapes: &mut SectionGeometry, stats: &mut LineStatistics,
    mut sources: Option<&mut Vec<Vec<usize>>>) {
    // The optional provenance is only used during on-demand replay.
    let keep = |i, output: &mut Vec<Entry>, shapes: &mut SectionGeometry, sources: &mut Option<&mut Vec<Vec<usize>>>| {
        self::keep(i, entries, geometry, output, shapes);
        if let Some(s) = sources.as_deref_mut() { s.push(vec![i]); }
    };
    if group.len() == 1 {
        keep(group[0], output, shapes, &mut sources);
        return;
    }
    let vertices = |i: usize| geometry.vertices_for(group[i]);
    let point = |end: usize| {
        let v = vertices(end / 2);
        if end % 2 == 0 { v[0] } else { v[v.len()-1] }
    };
    let eligible = |i: usize| {
        let v = vertices(i);
        canonical(&entries[group[i]]) && v.len() >= 2 && v.first() != v.last()
    };
    // Finest geometry needs an exact endpoint match. Coarse geometry may
    // use at most one quantization step, capped to four Garmin units.
    let bits = entries[group[0]].bits;
    let tol = if bits >= 24 { 0 } else { (1i32 << (24-bits).min(15)).min(4) };
    let mut order: Vec<usize> = (0..2*group.len())
        .filter(|&e| canonical(&entries[group[e/2]])).collect();
    order.sort_unstable_by_key(|&e| (point(e).lon, point(e).lat, e));
    let mut candidates = vec![None; 2*group.len()];
    for &e in &order {
        let p = point(e);
        let lo = order.partition_point(|&n| point(n).lon < p.lon - tol);
        let hi = order.partition_point(|&n| point(n).lon <= p.lon + tol);
        if hi-lo > MAX_ENDPOINT_CANDIDATES {
            stats.limited_groups += 1;
            stats.skipped_associations += group.len() as u64;
            for &i in group { keep(i, output, shapes, &mut sources); }
            return;
        }
        if !eligible(e/2) { continue; }
        let mut count = 0;
        let mut only = 0;
        for &n in &order[lo..hi] {
            if n/2 == e/2 || !dedup::near(p, point(n), tol) { continue; }
            // Count even closed or otherwise ineligible neighbors: a
            // non-unique junction must not turn into a false unique join.
            count += 1;
            only = n;
        }
        if count == 1 { candidates[e] = Some(only); }
        if count > 1 { stats.ambiguous_endpoints += 1; }
    }
    let mut links = vec![None; candidates.len()];
    for (e, candidate) in candidates.iter().enumerate() {
        let Some(n) = *candidate else { continue; };
        if e >= n || candidates[n] != Some(e) { continue; }
        if compatible_directions(vertices(e/2), e%2, vertices(n/2), n%2) {
            links[e] = Some(n);
            links[n] = Some(e);
        }
    }

    // Every fragment has degree at most two and links are symmetric.
    // Walk open chains from their free endpoints; preserve any remaining
    // cycles as individual records (e.g. duplicated/reversed geometries).
    let mut visited = vec![false; group.len()];
    for start in 0..links.len() {
        if links[start].is_some() || visited[start/2] { continue; }
        if links[start^1].is_none() {
            visited[start/2] = true;
            keep(group[start/2], output, shapes, &mut sources);
            continue;
        }
        let mut path = Vec::new();
        let mut owners = Vec::new();
        let mut end = start;
        loop {
            let i = end/2;
            debug_assert!(!visited[i]);
            visited[i] = true;
            let v = vertices(i);
            if end%2 == 0 {
                let skip = usize::from(path.last() == v.first());
                path.extend_from_slice(&v[skip..]);
            } else {
                let skip = usize::from(path.last() == v.last());
                path.extend(v.iter().rev().skip(skip).copied());
            }
            owners.push((path.len(), group[i]));
            let Some(next) = links[end^1] else { break; };
            stats.removed += 1;
            if entries[group[i]].section_id != entries[group[next/2]].section_id {
                stats.cross_section_joins += 1;
            }
            if point(end^1) != point(next) { stats.approximate_joins += 1; }
            end = next;
        }
        // Use a real vertex nearest half the accumulated path length. Do
        // not use a bounding-box center or a synthetic point in a small gap.
        let mid = midpoint_vertex(&path);
        let owner = owners.iter().find(|&&(stop, _)| mid < stop).unwrap().1;
        let mut entry = entries[owner];
        entry.position = path[mid];
        entry.bounds = bounds(&path);
        output.push(entry);
        shapes.record(&path, 1);
        if let Some(s) = sources.as_deref_mut() { s.push(owners.iter().map(|&(_,i)| i).collect()); }
        stats.merged_paths += 1;
    }
    for (i, &done) in visited.iter().enumerate() {
        if !done {
            stats.cycle_fragments += 1;
            keep(group[i], output, shapes, &mut sources);
        }
    }
}

/// Opposite-going or angled fragments can form a chain; strongly parallel
/// outgoing tangents suggest overlapping copies or an ambiguous hairpin.
/// For a nonzero endpoint gap require both tangents to face away from it.
fn compatible_directions(a: &[Coord], a_side: usize, b: &[Coord], b_side: usize) -> bool {
    let tangent = |v: &[Coord], side: usize| {
        let (p,q) = if side == 0 { (v[0],v[1]) } else { (v[v.len()-1],v[v.len()-2]) };
        (p, f64::from(q.lon-p.lon), f64::from(q.lat-p.lat))
    };
    let (a, ax, ay) = tangent(a, a_side);
    let (b, bx, by) = tangent(b, b_side);
    let aa = ax*ax+ay*ay;
    let bb = bx*bx+by*by;
    let dot = ax*bx+ay*by;
    if aa == 0.0 || bb == 0.0 || (dot > 0.0 && dot*dot > 0.81*aa*bb) { return false; }
    let dx = f64::from(b.lon-a.lon);
    let dy = f64::from(b.lat-a.lat);
    ax*dx+ay*dy <= 0.0 && bx*dx+by*dy >= 0.0
}

fn midpoint_vertex(path: &[Coord]) -> usize {
    let length = |p: &[Coord]| f64::from(p[1].lon-p[0].lon).hypot(f64::from(p[1].lat-p[0].lat));
    let half = path.windows(2).map(length).sum::<f64>()*0.5;
    let mut distance = 0.0;
    for (i,p) in path.windows(2).enumerate() {
        let step = length(p);
        if distance+step >= half { return i+usize::from(half-distance > step*0.5); }
        distance += step;
    }
    path.len()-1
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Kind;

    fn p(lon: i32, lat: i32) -> Coord { Coord { lon, lat } }
    fn add(c: &mut LineCollector, names: &[u32], section: u32, code: u32,
        level: u8, bits: u8, v: &[Coord]) {
        let entries: Vec<_> = names.iter().map(|&name_id| Entry { name_id,
            section_id: section, position: v[v.len()/2], bounds: bounds(v),
            type_code: code, kind: Kind::Line, level, bits }).collect();
        c.record(v, &entries);
    }
    fn finish(c: LineCollector, liza: bool) -> (Vec<Entry>, LineStatistics, DedupStatistics) {
        let raw = c.entries.len();
        let mut output = Vec::new();
        let mut m = LineStatistics::default();
        let mut d = DedupStatistics::default();
        c.finish(&mut output, liza, true, &mut m, &mut d, None).unwrap();
        assert_eq!(raw as u64, output.len() as u64+m.removed+d.removed());
        (output,m,d)
    }

    #[test]
    fn reversed_fragments_join_across_sections_and_keep_real_anchor_and_bounds() {
        let mut c = LineCollector::default();
        add(&mut c,&[1],0,0x18,0,24,&[p(0,0),p(50,10),p(100,0)]);
        add(&mut c,&[1],1,0x18,0,24,&[p(200,0),p(150,-10),p(100,0)]);
        add(&mut c,&[1],2,0x18,0,24,&[p(500,0),p(600,0)]);
        let (e,m,d) = finish(c,false);
        assert_eq!(e.len(),2);
        assert_eq!(m.removed,1);
        assert_eq!(m.merged_paths,1);
        assert_eq!(m.cross_section_joins,1);
        assert_eq!(d.removed(),0);
        let joined = e.iter().find(|e| e.bounds==[0,-10,200,10]).unwrap();
        assert_eq!(joined.position,p(100,0));
        assert!(e.iter().any(|e| e.bounds==[500,0,600,0]));
    }

    #[test]
    fn aliases_are_preserved_and_have_independent_extents() {
        let mut c = LineCollector::default();
        add(&mut c,&[1,2],0,0x18,0,24,&[p(0,0),p(100,0)]);
        add(&mut c,&[1],0,0x18,0,24,&[p(100,0),p(200,0)]);
        add(&mut c,&[2],0,0x18,0,24,&[p(0,0),p(-100,0)]);
        let (e,m,_) = finish(c,false);
        assert_eq!(e.len(),2);
        assert_eq!(m.removed,2);
        assert!(e.iter().any(|e| e.name_id==1 && e.bounds==[0,0,200,0]));
        assert!(e.iter().any(|e| e.name_id==2 && e.bounds==[-100,0,100,0]));
    }

    #[test]
    fn branches_cycles_and_overlapping_parallel_copies_survive() {
        let mut c = LineCollector::default();
        // Three-way branch, none of the three endpoints has a unique mate.
        for v in [[p(0,0),p(100,0)],[p(100,0),p(200,0)],[p(100,0),p(100,100)]] {
            add(&mut c,&[1],0,0x18,0,24,&v);
        }
        // A triangular cycle has no free endpoint; preserve the fragments.
        for v in [[p(0,0),p(100,0)],[p(100,0),p(50,100)],[p(50,100),p(0,0)]] {
            add(&mut c,&[2],0,0x18,0,24,&v);
        }
        // Shared endpoint but overlapping outgoing direction.
        for v in [[p(0,0),p(100,0)],[p(0,0),p(200,0)]] {
            add(&mut c,&[3],0,0x18,0,24,&v);
        }
        let (e,m,_) = finish(c,false);
        assert_eq!(e.len(),8);
        assert_eq!(m.removed,0);
        assert_eq!(m.ambiguous_endpoints,3);
        assert_eq!(m.cycle_fragments,3);
    }

    #[test]
    fn coarser_quantization_gap_is_bounded_and_fine_gap_is_not_joined() {
        for (bits, expected) in [(24,0),(22,1)] {
            let mut c = LineCollector::default();
            add(&mut c,&[1],0,0x18,1,bits,&[p(0,0),p(100,0)]);
            add(&mut c,&[1],1,0x18,1,bits,&[p(104,0),p(200,0)]);
            add(&mut c,&[1],2,0x18,1,bits,&[p(210,0),p(300,0)]);
            let (e,m,_) = finish(c,false);
            assert_eq!(m.removed,expected);
            assert_eq!(m.approximate_joins,expected);
            assert_eq!(e.len(),3-expected as usize);
        }
    }

    #[test]
    fn split_levels_are_joined_before_inter_level_matching() {
        for liza in [false,true] {
            let mut c = LineCollector::default();
            add(&mut c,&[1],0,0x18,0,24,&[p(0,0),p(100,0)]);
            add(&mut c,&[1],1,0x18,0,24,&[p(100,0),p(300,0)]);
            add(&mut c,&[1],2,0x11508,2,22,&[p(0,0),p(200,0)]);
            add(&mut c,&[1],2,0x11508,2,22,&[p(200,0),p(300,0)]);
            let (e,m,d) = finish(c,liza);
            assert_eq!(m.removed,2);
            assert_eq!(d.lines,u64::from(liza));
            assert_eq!(d.cross_type,u64::from(liza));
            assert_eq!(e.len(),2-usize::from(liza));
            assert!(e.iter().any(|e| e.bits==24 && e.bounds==[0,0,300,0]));
        }
    }

    #[test]
    fn different_codes_and_precisions_are_not_joined_and_equal_precision_is_not_deduped() {
        let mut c = LineCollector::default();
        add(&mut c,&[1],0,0x18,0,24,&[p(0,0),p(100,0)]);
        add(&mut c,&[1],1,0x11508,0,24,&[p(100,0),p(200,0)]);
        add(&mut c,&[1],2,0x18,1,24,&[p(0,0),p(100,0)]);
        add(&mut c,&[1],3,0x18,0,22,&[p(100,0),p(200,0)]);
        let (e,m,d) = finish(c,true);
        assert_eq!(m.removed,0);
        // The equal-precision identical copies must both survive; the
        // 22-bit line matches only the extended 24-bit representation.
        assert_eq!(d.lines,1);
        assert_eq!(e.len(),3);
        assert_eq!(e.iter().filter(|e| e.bounds==[0,0,100,0]).count(),2);
    }

    #[test]
    fn limits_keep_unexamined_lines() {
        let mut c = LineCollector::default();
        for i in 0..MAX_ENDPOINT_CANDIDATES {
            add(&mut c,&[1],0,0x18,0,24,&[p(0,i as i32*100),p(100,i as i32*100)]);
        }
        // All these endpoints share a longitude, so the candidate window
        // is intentionally overfull even though most latitudes differ.
        add(&mut c,&[1],0,0x18,0,24,&[p(0,50),p(100,50)]);
        let (e,m,_) = finish(c,false);
        assert_eq!(e.len(),MAX_ENDPOINT_CANDIDATES+1);
        assert_eq!(m.removed,0);
        assert_eq!(m.limited_groups,1);
        assert_eq!(m.skipped_associations,e.len() as u64);
        let mut c = LineCollector::default();
        add(&mut c,&[1],0,0x18,0,24,&[p(0,0),p(100,0)]);
        // Simulate collector exhaustion using the same bounded recorder.
        c.geometry.record_bounded(&[p(0,0)],1,2,1,1);
        let (e,m,_) = finish(c,false);
        assert_eq!(e.len(),1);
        assert!(m.geometry_limit);
        assert_eq!(m.skipped_associations,1);
    }

    #[test]
    fn closed_degenerate_and_dateline_fragments_remain_separate() {
        let mut c = LineCollector::default();
        add(&mut c,&[1],0,0x18,0,24,&[p(0,0),p(50,20),p(0,0)]);
        add(&mut c,&[1],0,0x18,0,24,&[p(0,0),p(100,0)]);
        add(&mut c,&[2],0,0x18,0,24,&[p(8_388_600,0),p(8_388_610,0)]);
        add(&mut c,&[2],1,0x18,0,24,&[p(8_388_610,0),p(8_388_620,0)]);
        add(&mut c,&[3],0,0x18,0,24,&[p(0,0)]);
        let (e,m,_) = finish(c,false);
        assert_eq!(m.removed,0);
        assert_eq!(e.len(),5);
    }
}
