//! Query-time consolidation of representations and collections of separate objects.
//! No changes to the cache or builder.
//! Rectangles are evidence of proximity, NOT proof of geographic identity.
//! Line gaps are display-only heuristics; all original member IDs survive.
use super::{Entry, SearchIndex, classification::{MapFamily, ObjectClass}};
use crate::Kind;
use std::{collections::BTreeMap, io};

/// Bound per-query allocations; callers can keep the ungrouped results when
/// this limit is exceeded. Never silently group only a prefix of a query.
pub const MAX_GROUPED_MATCHES: usize = 100_000;
const MAX_NAME_MATCHES: usize = 512;
// Large river/road names can have thousands of clipped records, especially
// on regional maps. A latitude sweep avoids testing geographically remote
// pairs. Bound dense buckets separately rather than raising the old quadratic
// limit for every class.
const MAX_LARGE_NAME_MATCHES: usize = 16_384;
const MAX_PAIR_CHECKS: usize = 1_000_000;
const WORLD: i64 = 16_777_216;
// Retain the old compact-area restriction only for the historical 7.1
// diagnostic mode and airport association. General geographic components
// can span the whole map; the only extent bound is one complete revolution.
const MAX_SPAN: i64 = 32_768;
// A coarse settlement label may round by more than the builder's four-unit
// point dedup tolerance. Use its own quantization step, capped at 128 units
// (about 305 m at the equator), and require a unique finer same-section label.
const MAX_SETTLEMENT_LOD_SHIFT: i64 = 128;
const ROAD_SHORT_GAP_M: f64 = 30.0;
const ROAD_LONG_GAP_M: f64 = 100.0;
// A full named route ("A — B — C") can have unmapped stretches or
// differently typed links. Do not apply this tolerance to ordinary streets.
const NAMED_ROUTE_GAP_M: f64 = 1500.0;
const MIN_ROUTE_EVIDENCE_M: f64 = 100.0;
// A named forest can be cut into polygons by roads and narrow clearings.
const FOREST_GAP_M: f64 = 30.0;
// Match culverts to actual indexed member rectangles of a same-name river,
// never to empty space in the river's overall bounding rectangle.
const CULVERT_RIVER_MARGIN_M: f64 = 80.0;
// At most ~19 m on either axis at the equator. Only for point-to-area
// association, not for combining distinct point anchors.
const ANCHOR_MARGIN: i64 = 8;
const METRES_PER_UNIT: f64 = 40_030_228.8 / WORLD as f64;
const MAX_SHORT_GAP_ROUNDS: usize = 8;
const MAX_GAP_CANDIDATES: usize = 8192;
const WATER_SHORT_GAP_M: f64 = 100.0;
const WATER_LONG_GAP_M: f64 = 750.0;
// Display heuristics, not physical identity or routing evidence. A maximum
// pairwise separation prevents a chain of stops from collapsing a whole road.
const STOP_DIAMETER_M: f64 = 300.0;
const AIRPORT_LABEL_DIAMETER_M: f64 = 250.0;
const AIRPORT_MARGIN_M: f64 = 200.0;

/// An ordinary result or a reversible group of same-name entries. Usually
/// members also have the same class; an airport may include associated
/// infrastructure, and a LizaAlert river may include generic water areas
/// and water labels. The representative remains the primary object class.
/// IDs refer to SearchIndex::entries() in the same live index. Bounds are
/// continuous Garmin units, possibly outside the canonical longitude range.
#[derive(Debug, PartialEq, Eq)]
pub struct SearchGroup {
    pub representative: usize,
    pub members: Vec<usize>,
    pub bounds: [i32; 4],
}

impl SearchGroup {
    /// A collection contains independent targets, unlike the multiple map
    /// representations of a single river, settlement, forest or airport.
    /// At present only same-river culvert collections have this meaning.
    /// Member IDs remain available for diagnostics for either kind.
    pub fn is_collection(&self, index: &SearchIndex, family: MapFamily) -> bool {
        self.members.len() > 1
            && index.entries()[self.representative].object_class(family) == ObjectClass::Culvert
    }
}

#[derive(Debug, Default, PartialEq, Eq)]
pub struct GroupStatistics {
    pub settlement_entries: usize,
    pub settlement_groups: usize,
    pub settlement_lod_labels: usize,
    pub settlement_lod_ambiguous: usize,
    pub settlement_limited_pairs: usize,
    pub mixed_groups: usize,
    pub ambiguous_components: usize,
    pub limited_names: usize,
    pub limited_components: usize,
    pub other: ObjectGroupingStatistics,
    pub culverts: CulvertCollectionStatistics,
}

/// Culverts remain individual navigable targets. Only unambiguous groups
/// of two or more culverts associated with a matching watercourse collect.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct CulvertCollectionStatistics {
    pub collections: usize,
    pub collected: usize,
    pub ambiguous: usize,
    pub limited_names: usize,
}

/// Statistics for eligible non-settlement entries. Gap links are counted
/// before the final component/anchor checks, not as proven object identities.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct ObjectGroupingStatistics {
    pub entries: usize,
    pub groups: usize,
    pub mixed_groups: usize,
    pub ambiguous_components: usize,
    pub limited_names: usize,
    pub limited_components: usize,
    pub short_gap_links: usize,
    pub long_gap_links: usize,
    pub limited_gap_names: usize,
    pub limited_pair_names: usize,
    pub settlement_lod_labels: usize,
    pub settlement_lod_ambiguous: usize,
    pub contextual_water_areas: usize,
    pub contextual_water_labels: usize,
    pub contextual_restricted_labels: usize,
    pub contextual_park_labels: usize,
    pub short_area_gap_links: usize,
    pub transport: TransportGroupingStatistics,
}

/// Query-time grouping only. Joined members are not removed from the index.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct TransportGroupingStatistics {
    pub stop_entries: usize,
    pub stop_groups: usize,
    pub airport_entries: usize,
    pub airport_groups: usize,
    pub airport_associated_infrastructure: usize,
    pub ambiguous_assignments: usize,
}

#[derive(Debug, Default, PartialEq, Eq)]
pub struct GroupedMatches {
    pub groups: Vec<SearchGroup>,
    pub statistics: GroupStatistics,
}

#[derive(Clone, Copy)]
struct Rect([i64; 4]);
impl Rect {
    fn from_entry(e: &Entry) -> Self { Self(e.bounds.map(i64::from)) }
    fn middle_lon(self) -> i64 { (self.0[0] + self.0[2]) / 2 }
    fn near(self, lon: i64) -> Self {
        let shift = (lon - self.middle_lon() + WORLD / 2).div_euclid(WORLD) * WORLD;
        let [w,s,e,n] = self.0;
        Self([w + shift, s, e + shift, n])
    }
    fn small(self) -> bool { self.within_span(MAX_SPAN) }
    fn within_span(self, max_span: i64) -> bool {
        let [w,s,e,n] = self.0;
        (0..=max_span).contains(&(e-w)) && (0..=max_span).contains(&(n-s))
    }
    fn usable_polygon(self) -> bool { self.polygon_within(MAX_SPAN) }
    fn polygon_within(self, span: i64) -> bool {
        self.within_span(span) && self.0[0] < self.0[2] && self.0[1] < self.0[3]
    }
    fn union(self, other: Self) -> Self {
        let [w,s,e,n] = self.0;
        let [ow,os,oe,on] = other.near(self.middle_lon()).0;
        let (west,east) = (w.min(ow), e.max(oe));
        if east-west >= WORLD {
            Self([-WORLD/2, s.min(os), WORLD/2, n.max(on)])
        } else {
            Self([west, s.min(os), east, n.max(on)])
        }
    }
    // Overlap or a shared side, not a corner or a gap. Rectangles can overlap
    // without their original polygons touching; membership remains reversible.
    fn adjacent(self, other: Self) -> bool {
        let [w,s,e,n] = self.0;
        let [ow,os,oe,on] = other.near(self.middle_lon()).0;
        let dx = e.min(oe) - w.max(ow);
        let dy = n.min(on) - s.max(os);
        dx >= 0 && dy >= 0 && (dx > 0 || dy > 0)
    }
    fn usable_line(self) -> bool { self.line_within(MAX_SPAN) }
    fn line_within(self, span: i64) -> bool {
        self.within_span(span) && (self.0[0] < self.0[2] || self.0[1] < self.0[3])
    }
    fn intersects(self, other: Self) -> bool {
        let [w,s,e,n] = self.0;
        let [ow,os,oe,on] = other.near(self.middle_lon()).0;
        w <= oe && ow <= e && s <= on && os <= n
    }
    // Local metric approximation, only used for sub-kilometre candidate gaps.
    // At high latitudes longitude units shrink. This is rectangle-to-rectangle
    // distance, not endpoint distance or reconstruction of the shape.
    fn gap_metres(self, other: Self) -> f64 {
        let [w,s,e,n] = self.0;
        let [ow,os,oe,on] = other.near(self.middle_lon()).0;
        let dx = (w.max(ow) - e.min(oe)).max(0) as f64;
        let dy = (s.max(os) - n.min(on)).max(0) as f64;
        let lat = (s + n + os + on) as f64 * 0.25 * 360.0 / WORLD as f64;
        (dx * lat.to_radians().cos()).hypot(dy) * METRES_PER_UNIT
    }
    // Check the entire candidate rectangle, not merely its centre or one
    // intersecting corner. Longitude frames remain continuous at the dateline.
    fn contains_near(self, other: Self, margin_m: f64) -> bool {
        let [w,s,e,n] = self.0;
        let [ow,os,oe,on] = other.near(self.middle_lon()).0;
        let dx = if e-w >= WORLD { 0.0 } else { (w-ow).max(oe-e).max(0) as f64 };
        let dy = (s-os).max(on-n).max(0) as f64;
        let lat = (s+n+os+on) as f64 * 0.25 * 360.0 / WORLD as f64;
        (dx * lat.to_radians().cos()).hypot(dy) * METRES_PER_UNIT <= margin_m
    }
    fn has_anchor(self, point: &Entry) -> bool {
        let x = i64::from(point.position.lon);
        let y = i64::from(point.position.lat);
        let [w,s,e,n] = self.near(x).0;
        (w - ANCHOR_MARGIN..=e + ANCHOR_MARGIN).contains(&x)
            && (s - ANCHOR_MARGIN..=n + ANCHOR_MARGIN).contains(&y)
    }
    fn area(self) -> i64 { (self.0[2]-self.0[0]) * (self.0[3]-self.0[1]) }
    fn span(self) -> i64 { (self.0[2]-self.0[0]) + (self.0[3]-self.0[1]) }
}

fn point(e: &Entry) -> bool { matches!(e.kind, Kind::Point | Kind::IndexedPoint) }

fn representative(entries: &[Entry], ids: &[usize]) -> usize {
    // Prefer a point label, then the most precise representation. Among
    // equally precise shapes prefer a line over a boundary vertex, and a
    // larger extent of the same kind (span for lines, area for polygons).
    *ids.iter().max_by_key(|&&id| {
        let e = &entries[id];
        let rect = Rect::from_entry(e);
        let line = e.kind == Kind::Line;
        (point(e), e.bits, std::cmp::Reverse(e.level), line,
            if line { rect.span() } else { rect.area() }, std::cmp::Reverse(id))
    }).expect("nonempty group")
}

fn group_rect(entries: &[Entry], ids: &[usize], rep: usize) -> Rect {
    // Ordinary regional objects use a common longitude frame near the
    // representative. For wider objects use the complement of the largest
    // uncovered longitude gap, rather than an order-dependent union of
    // shifted intervals. This preserves dateline crossings and global paths.
    let reference = i64::from(entries[rep].position.lon);
    let mut rect = Rect::from_entry(&entries[rep]).near(reference).0;
    for &id in ids {
        let [w,s,e,n] = Rect::from_entry(&entries[id]).near(reference).0;
        rect = [rect[0].min(w), rect[1].min(s), rect[2].max(e), rect[3].max(n)];
    }
    if rect[2]-rect[0] <= WORLD/2 { return Rect(rect); }
    let [_,south,_,north] = rect;
    let world = Rect([-WORLD/2,south,WORLD/2,north]);
    let mut intervals = Vec::<(i64,i64)>::with_capacity(ids.len());
    for &id in ids {
        let [w,_,e,_] = Rect::from_entry(&entries[id]).0;
        let width = e-w;
        if width >= WORLD { return world; }
        let start = w.rem_euclid(WORLD);
        let end = start+width;
        if end > WORLD {
            intervals.push((start,WORLD));
            intervals.push((0,end-WORLD));
        } else {
            intervals.push((start,end));
        }
    }
    intervals.sort_unstable();
    let mut merged = Vec::<(i64,i64)>::new();
    for (start,end) in intervals {
        if let Some(last) = merged.last_mut() {
            if start <= last.1 {
                last.1 = last.1.max(end);
                continue;
            }
        }
        merged.push((start,end));
    }
    let first = merged[0].0;
    let last = merged.last().expect("nonempty group").1;
    let mut best_gap = first+WORLD-last;
    let (mut west,mut east) = (first,last);
    for pair in merged.windows(2) {
        let gap = pair[1].0-pair[0].1;
        if gap > best_gap {
            best_gap = gap;
            west = pair[1].0;
            east = pair[0].1+WORLD;
        }
    }
    if best_gap == 0 { world } else { Rect([west,south,east,north]).near(reference) }
}

fn make_group(entries: &[Entry], mut ids: Vec<usize>) -> SearchGroup {
    ids.sort_unstable();
    let rep = representative(entries, &ids);
    // Individual entries preserve their original bounds. The cyclic union
    // of multiple entries covers at most one revolution and fits in i32.
    let bounds = if ids.len() == 1 { entries[rep].bounds }
        else { group_rect(entries, &ids, rep).0.map(|v| v as i32) };
    SearchGroup { representative: rep, members: ids, bounds }
}

fn singletons(entries: &[Entry], ids: impl IntoIterator<Item = usize>, out: &mut Vec<SearchGroup>) {
    out.extend(ids.into_iter().map(|id| make_group(entries, vec![id])));
}

fn root(parents: &mut [usize], mut i: usize) -> usize {
    while parents[i] != i {
        let p = parents[i];
        parents[i] = parents[p];
        i = parents[i];
    }
    i
}

// Keep the whitelist intentionally narrow. Generic POI, buildings, house
// numbers, culverts, bridges, entrances and unknown types are not collapsed
// by proximity. Some classes need matching type codes as well as names.
#[derive(Clone, Copy)]
struct Policy {
    points: bool,
    areas: bool,
    lines: bool,
    short_gap_m: f64,
    long_gap_m: f64,
    same_code: bool,
    max_span: i64,
    both_long_chains: bool,
    named_route: bool,
    settlement_lods: bool,
}
impl Policy {
    const AREA: Self = Self { points: true, areas: true, lines: false,
        short_gap_m: 0.0, long_gap_m: 0.0, same_code: false, max_span: WORLD,
        both_long_chains: false, named_route: false, settlement_lods: false };
    const COMPACT_AREA: Self = Self { max_span: MAX_SPAN, ..Self::AREA };
    const POINT: Self = Self { areas: false, same_code: true, ..Self::AREA };
    fn line(short_gap_m: f64, same_code: bool) -> Self {
        Self { points: false, areas: false, lines: true, short_gap_m,
            long_gap_m: 0.0, same_code, max_span: WORLD,
            both_long_chains: false, named_route: false, settlement_lods: false }
    }
    fn for_class(class: ObjectClass) -> Option<Self> {
        use ObjectClass::*;
        Some(match class {
            Settlement => Self { settlement_lods: true, ..Self::AREA },
            Neighbourhood | Wetland | Locality | Park | Waterbody => Self::AREA,
            Forest => Self { short_gap_m: FOREST_GAP_M, ..Self::AREA },
            // Same-type areas and lines only. Do not join different kinds of
            // infrastructure by proximity, nor collapse ordinary buildings.
            Infrastructure => Self { points: false, lines: true, same_code: true, ..Self::AREA },
            Terrain => Self { points: false, same_code: true, ..Self::AREA },
            // Watercourses can also have polygon representations. Point
            // water features (mouths etc.) are not treated as river anchors.
            Watercourse => Self { areas: true, long_gap_m: WATER_LONG_GAP_M,
                ..Self::line(WATER_SHORT_GAP_M, false) },
            Road => Self { long_gap_m: ROAD_LONG_GAP_M, both_long_chains: true,
                ..Self::line(ROAD_SHORT_GAP_M, false) },
            Trail => Self::line(12.0, true),
            Railway => Self::line(20.0, true),
            Pipeline | PowerLine => Self::line(12.0, true),
            RailwayStation | MetroStation | TransitStop => Self::POINT,
            _ => return None,
        })
    }
    fn for_name(mut self, class: ObjectClass, name: &str) -> Self {
        // A spaced dash separating named destinations, not a hyphen in a
        // street name or an ordinal number such as 1-я.
        if class == ObjectClass::Road && name.split_whitespace().any(|word|
            word.chars().count() == 1 && word.chars().all(super::is_dash)) {
            self.named_route = true;
            self.long_gap_m = NAMED_ROUTE_GAP_M;
        }
        self
    }
    fn accepts(self, e: &Entry) -> bool {
        (point(e) && self.points) || (e.kind == Kind::Polygon && self.areas)
            || (e.kind == Kind::Line && self.lines)
    }
}

#[derive(Clone, Copy)]
struct Gap { a: usize, b: usize, metres: f64 }

// Collapse candidate edges to the shortest distance between each pair of
// current components. Work only with original member rectangles, never with
// empty space inside their union. Ordinary long gaps are isolated links;
// explicitly named routes have a separate, bounded mutual-nearest policy.
fn component_gaps(parents: &mut [usize], gaps: &[Gap], limit: f64) -> BTreeMap<(usize, usize), f64> {
    let mut pairs = BTreeMap::<(usize, usize), f64>::new();
    for &Gap { a, b, metres } in gaps {
        if metres > limit { continue; }
        let a = root(parents, a);
        let b = root(parents, b);
        if a == b { continue; }
        let key = (a.min(b), a.max(b));
        pairs.entry(key).and_modify(|v| *v = v.min(metres)).or_insert(metres);
    }
    pairs
}

fn choose_gap_links(parents: &mut [usize], gaps: &[Gap], limit: f64, isolated: bool) -> Vec<(usize, usize)> {
    let pairs = component_gaps(parents, gaps, limit);
    let mut candidates = vec![Vec::<(usize, f64)>::new(); parents.len()];
    for ((a,b), metres) in pairs {
        candidates[a].push((b,metres));
        candidates[b].push((a,metres));
    }
    // Short gaps need a mutual, unambiguous nearest neighbour. Treat nearly
    // equal alternatives (within 5 m or 10%) as ambiguous, not as a tie to
    // break arbitrarily. Long gaps require exactly one candidate on each side.
    let best: Vec<_> = candidates.iter_mut().map(|list| {
        list.sort_unstable_by(|a,b| a.1.total_cmp(&b.1).then_with(|| a.0.cmp(&b.0)));
        let &(id, distance) = list.first()?;
        if let Some(&(_, next)) = list.get(1) {
            if isolated || next - distance <= 5.0_f64.max(distance * 0.1) { return None; }
        }
        Some(id)
    }).collect();
    best.iter().enumerate().filter_map(|(a, &b)| {
        let b = b?;
        (a < b && best[b] == Some(a)).then_some((a,b))
    }).collect()
}

fn join_gaps(parents: &mut [usize], rects: &[Rect], shapes: &[usize], entries: &[Entry],
    gaps: &[Gap], policy: Policy, stats: &mut ObjectGroupingStatistics) {
    if gaps.is_empty() { return; }
    // Track component extent when applying links, preserving the valid
    // world-sized longitude frame and any specialized compact limits.
    let mut extents = vec![None::<Rect>; parents.len()];
    for (i,&rect) in rects.iter().enumerate() {
        let r = root(parents,i);
        extents[r] = Some(extents[r].map_or(rect, |old| old.union(rect)));
    }
    let mut apply = |parents: &mut [usize], links: Vec<(usize,usize)>| -> usize {
        let mut joined = 0;
        for (a,b) in links {
            let merged = extents[a].expect("component extent").union(extents[b].expect("component extent"));
            if !merged.within_span(policy.max_span) { continue; }
            parents[b] = a;
            extents[a] = Some(merged);
            extents[b] = None;
            joined += 1;
        }
        joined
    };
    for _ in 0..MAX_SHORT_GAP_ROUNDS {
        let links = choose_gap_links(parents, gaps, policy.short_gap_m, false);
        let joined = apply(parents, links);
        if policy.lines { stats.short_gap_links += joined; }
        else { stats.short_area_gap_links += joined; }
        if joined == 0 { break; }
    }
    if policy.named_route {
        // Named inter-settlement routes can have several unambiguous gaps.
        // Still require mutual nearest components and evidence on both
        // sides, using original member rectangles, never their empty union.
        for _ in 0..MAX_SHORT_GAP_ROUNDS {
            let short = component_gaps(parents, gaps, policy.short_gap_m);
            let mut counts = vec![0usize; parents.len()];
            let mut substantial = vec![false; parents.len()];
            for (i, &id) in shapes.iter().enumerate() {
                if entries[id].kind != Kind::Line { continue; }
                let r = root(parents,i);
                counts[r] += 1;
                let [w,s,e,n] = rects[i].0;
                substantial[r] |= Rect([w,s,w,s]).gap_metres(Rect([e,n,e,n])) >= MIN_ROUTE_EVIDENCE_M;
            }
            let links = choose_gap_links(parents, gaps, policy.long_gap_m, false)
                .into_iter().filter(|&(a,b)| !short.contains_key(&(a,b))
                    && (counts[a]>=2 || substantial[a])
                    && (counts[b]>=2 || substantial[b])).collect();
            let joined = apply(parents, links);
            stats.long_gap_links += joined;
            if joined == 0 { break; }
        }
        return;
    }
    if policy.long_gap_m > policy.short_gap_m {
        let links = choose_gap_links(parents, gaps, policy.long_gap_m, true);
        // If a short link was unresolved after the short phase, do not
        // relabel it as a long link. Long links must actually span a long gap.
        let short = component_gaps(parents, gaps, policy.short_gap_m);
        // Do not infer identity between isolated single-line records solely
        // from a longer gap. Watercourses need a connected chain on at
        // least one side; roads need connected chains on both sides.
        let mut line_counts = vec![0usize; parents.len()];
        for (i,&id) in shapes.iter().enumerate() {
            if entries[id].kind == Kind::Line { line_counts[root(parents,i)] += 1; }
        }
        let links = links.into_iter().filter(|&(a,b)| {
            !short.contains_key(&(a,b)) && (if policy.both_long_chains {
                line_counts[a] >= 2 && line_counts[b] >= 2
            } else { line_counts[a] >= 2 || line_counts[b] >= 2 })
        }).collect();
        stats.long_gap_links += apply(parents, links);
    }
}

// Coarse copies of a settlement point are not competing settlement anchors.
// Only the same type and section, at strictly higher precision, may explain
// a shifted label. Compare to the original finest representative, never to
// the already attached coarse points (no transitive proximity chain).
fn merge_settlement_lods(entries: &[Entry], anchors: Vec<Vec<usize>>,
    stats: &mut ObjectGroupingStatistics) -> Vec<Vec<usize>> {
    if anchors.len() < 2 { return anchors; }
    if anchors.len().saturating_mul(anchors.len()-1)/2 > MAX_PAIR_CHECKS {
        stats.limited_pair_names += 1;
        return anchors;
    }
    let mut ordered: Vec<_> = anchors.into_iter().map(|ids| {
        (representative(entries,&ids),ids)
    }).collect();
    ordered.sort_unstable_by_key(|(id,_)| {
        (std::cmp::Reverse(entries[*id].bits),entries[*id].level,*id)
    });
    let mut roots: Vec<(usize,Vec<usize>)> = Vec::new();
    for (id, ids) in ordered {
        let e = &entries[id];
        let tolerance = (1i64 << 24u8.saturating_sub(e.bits).min(15)).min(MAX_SETTLEMENT_LOD_SHIFT);
        let candidate = {
            let mut candidates = roots.iter().enumerate().filter(|(_, (rep,_))| {
                let finer = &entries[*rep];
                if finer.bits <= e.bits || finer.level == e.level
                    || finer.section_id != e.section_id || finer.type_code != e.type_code { return false; }
                let dx = (i64::from(e.position.lon)-i64::from(finer.position.lon)+WORLD/2)
                    .rem_euclid(WORLD)-WORLD/2;
                let dy = i64::from(e.position.lat)-i64::from(finer.position.lat);
                dx*dx+dy*dy <= tolerance*tolerance
            });
            match (candidates.next(),candidates.next()) {
                (Some((i,_)),None) => Some(i),
                (Some(_),Some(_)) => { stats.settlement_lod_ambiguous += ids.len(); None }
                _ => None,
            }
        };
        if let Some(i) = candidate {
            stats.settlement_lod_labels += ids.len();
            roots[i].1.extend(ids);
        } else {
            roots.push((id,ids));
        }
    }
    roots.into_iter().map(|(_,ids)|ids).collect()
}

fn process_name(entries: &[Entry], ids: Vec<usize>, policy: Policy,
    groups: &mut Vec<SearchGroup>, stats: &mut ObjectGroupingStatistics) {
    stats.entries += ids.len();
    let before = groups.len();
    let max_names = if policy.max_span > MAX_SPAN { MAX_LARGE_NAME_MATCHES } else { MAX_NAME_MATCHES };
    if ids.len() > max_names {
        stats.limited_names += 1;
        singletons(entries, ids, groups);
        stats.groups += groups.len() - before;
        return;
    }
    // Start with exact coincident anchors. Settlement LOD copies can then
    // attach to a unique finer label before polygon ambiguity is evaluated.
    let mut anchors = BTreeMap::<(i32,i32), Vec<usize>>::new();
    let mut shapes = Vec::new();
    for id in ids {
        let e = &entries[id];
        let rect = Rect::from_entry(e);
        if point(e) {
            anchors.entry((e.position.lat,e.position.lon)).or_default().push(id);
        } else if (e.kind == Kind::Polygon && rect.polygon_within(policy.max_span))
            || (e.kind == Kind::Line && rect.line_within(policy.max_span)) {
            shapes.push(id);
        } else {
            groups.push(make_group(entries, vec![id]));
        }
    }
    let mut anchors: Vec<_> = anchors.into_values().collect();
    if policy.settlement_lods {
        anchors = merge_settlement_lods(entries,anchors,stats);
    }
    if anchors.len().saturating_mul(shapes.len()) > MAX_PAIR_CHECKS {
        stats.limited_pair_names += 1;
        singletons(entries, shapes, groups);
        if policy.settlement_lods {
            groups.extend(anchors.into_iter().map(|ids| make_group(entries,ids)));
        } else {
            singletons(entries, anchors.into_iter().flatten(), groups);
        }
        stats.groups += groups.len() - before;
        return;
    }
    let anchor_reps: Vec<_> = anchors.iter().map(|ids| representative(entries, ids)).collect();
    let mut parents: Vec<_> = (0..shapes.len()).collect();
    let rects: Vec<_> = shapes.iter().map(|&id| Rect::from_entry(&entries[id])).collect();
    let mut gaps = Vec::new();
    let mut gaps_limited = false;
    // Every possible contact or gap must overlap on the latitude axis
    // (expanded by the maximum gap). Sorting on latitude is also safe at
    // the antimeridian; longitude is handled by Rect::near as before.
    let mut order: Vec<_> = (0..shapes.len()).collect();
    order.sort_unstable_by_key(|&i| (rects[i].0[1], i));
    let gap_units = (policy.short_gap_m.max(policy.long_gap_m) / METRES_PER_UNIT).ceil() as i64;
    let mut checks = 0usize;
    for (pos, &i) in order.iter().enumerate() {
        for &j in &order[pos+1..] {
            if rects[j].0[1] > rects[i].0[3] + gap_units { break; }
            checks += 1;
            if checks > MAX_PAIR_CHECKS {
                // Do not publish a partially traversed graph. Preserve all
                // records of this exceptionally dense name.
                stats.limited_pair_names += 1;
                singletons(entries, shapes.iter().copied(), groups);
                if policy.settlement_lods {
                    groups.extend(anchors.into_iter().map(|ids| make_group(entries,ids)));
                } else {
                    singletons(entries, anchors.into_iter().flatten(), groups);
                }
                stats.groups += groups.len() - before;
                return;
            }
            let line_i = entries[shapes[i]].kind == Kind::Line;
            let line_j = entries[shapes[j]].kind == Kind::Line;
            let adjacent = if line_i || line_j { rects[i].intersects(rects[j]) }
                else { rects[i].adjacent(rects[j]) };
            if adjacent {
                let a = root(&mut parents, i);
                let b = root(&mut parents, j);
                parents[b] = a;
            } else if (line_i && line_j || !line_i && !line_j && policy.areas && !policy.lines)
                && policy.short_gap_m > 0.0 && !gaps_limited {
                let metres = rects[i].gap_metres(rects[j]);
                if metres <= policy.short_gap_m.max(policy.long_gap_m) {
                    if gaps.len() == MAX_GAP_CANDIDATES {
                        // Fall back to contact-only grouping for this entire
                        // bucket, never use a truncated list of alternatives.
                        gaps.clear();
                        gaps_limited = true;
                    } else {
                        gaps.push(Gap { a:i, b:j, metres });
                    }
                }
            }
        }
    }
    if gaps_limited { stats.limited_gap_names += 1; }
    join_gaps(&mut parents, &rects, &shapes, entries, &gaps, policy, stats);
    let mut components = BTreeMap::<usize, Vec<usize>>::new();
    for (i,id) in shapes.into_iter().enumerate() {
        components.entry(root(&mut parents,i)).or_default().push(id);
    }
    for ids in components.into_values() {
        let rep = representative(entries, &ids);
        if !group_rect(entries, &ids, rep).within_span(policy.max_span) {
            stats.limited_components += 1;
            singletons(entries, ids, groups);
            continue;
        }
        // Test actual member rectangles, not the union's bounding box.
        // Reject every ambiguous component, preserving distinct anchors.
        let mut candidate = None;
        let mut ambiguous = false;
        for (a, &anchor) in anchor_reps.iter().enumerate() {
            if ids.iter().any(|&id| Rect::from_entry(&entries[id]).has_anchor(&entries[anchor])) {
                if candidate.is_some() { ambiguous = true; break; }
                candidate = Some((a, anchor));
            }
        }
        match (candidate, ambiguous) {
            (None, false) => groups.push(make_group(entries, ids)),
            (Some((a, anchor)), false) => {
                let rect = group_rect(entries, &anchors[a], anchor).union(group_rect(entries, &ids, rep));
                if rect.within_span(policy.max_span) {
                    anchors[a].extend(ids);
                } else {
                    stats.limited_components += 1;
                    singletons(entries, ids, groups);
                }
            }
            _ => {
                stats.ambiguous_components += 1;
                singletons(entries, ids, groups);
            }
        }
    }
    for ids in anchors {
        if ids.iter().any(|&id| entries[id].kind == Kind::Polygon) { stats.mixed_groups += 1; }
        groups.push(make_group(entries, ids));
    }
    stats.groups += groups.len() - before;
}

// LIZAALER.TYP 0x3c/0x3f are generic "water" areas, not necessarily
// lakes. A river is often represented by these polygons plus named lines
// and repeated 0x650d water labels. Restricted areas use 0x04, and an
// occasional same-name 0x640b bunker marker may lie inside the territory.
// Only these verified codes get the contextual cross-representation rule.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum AreaContext { Water, Restricted, Park }
fn liza_area_context(e: &Entry, family: MapFamily) -> Option<AreaContext> {
    if family != MapFamily::LizaAlert { return None; }
    if (e.kind == Kind::Polygon && matches!(e.type_code, 0x3c | 0x3f))
        || (point(e) && e.type_code == 0x650d)
        || (!point(e) && e.object_class(family) == ObjectClass::Watercourse) {
        Some(AreaContext::Water)
    } else if (e.kind == Kind::Polygon && e.type_code == 0x04)
        || (point(e) && e.type_code == 0x640b) {
        Some(AreaContext::Restricted)
    // LIZAALER.TYP: 0x16 and 0x10f1f are national park area/boundary;
    // 0x6612 is a reservation label. No generic boundary/park matching.
    } else if (e.kind == Kind::Polygon && e.type_code == 0x16)
        || (e.kind == Kind::Line && e.type_code == 0x10f1f)
        || (point(e) && e.type_code == 0x6612) {
        Some(AreaContext::Park)
    } else { None }
}

fn process_context_area(entries: &[Entry], ids: Vec<usize>, context: AreaContext,
    groups: &mut Vec<SearchGroup>, stats: &mut ObjectGroupingStatistics) {
    let before = groups.len();
    let policy = match context {
        AreaContext::Water => Policy::for_class(ObjectClass::Watercourse).unwrap(),
        AreaContext::Restricted => Policy { points: false, ..Policy::AREA },
        AreaContext::Park => Policy { points: false, lines: true, ..Policy::AREA },
    };
    let (labels, shapes): (Vec<_>, Vec<_>) = ids.into_iter().partition(|&id| point(&entries[id]));
    // Build the shape graph first. Multiple river labels are not competing
    // settlement anchors; they may attach to exactly one connected group.
    // The label itself must never connect two groups or expand their territory.
    let mut cores = Vec::new();
    process_name(entries, shapes, policy, &mut cores, stats);
    stats.groups -= cores.len();
    stats.entries += labels.len();
    let mut attachments = vec![Vec::new(); cores.len()];
    let label_limit = labels.len().saturating_mul(cores.iter().map(|g| g.members.len()).sum::<usize>());
    if label_limit > MAX_PAIR_CHECKS {
        stats.limited_pair_names += 1;
        singletons(entries, labels, groups);
    } else {
        for id in labels {
            let rect = Rect::from_entry(&entries[id]);
            let margin = if context == AreaContext::Restricted { 0.0 } else { 30.0 };
            let mut candidates = cores.iter().enumerate().filter(|(_, g)| {
                g.members.iter().any(|&member| {
                    Rect::from_entry(&entries[member]).gap_metres(rect) <= margin
                })
            });
            match (candidates.next(), candidates.next()) {
                (Some((i, _)), None) => attachments[i].push(id),
                (Some(_), Some(_)) => {
                    stats.ambiguous_components += 1;
                    groups.push(make_group(entries, vec![id]));
                }
                _ => groups.push(make_group(entries, vec![id])),
            }
        }
    }
    for (mut core, extra) in cores.into_iter().zip(attachments) {
        // A river line determines the displayed semantic class even when a
        // generic water polygon or label has higher precision. A restricted
        // area's representative stays a polygon, not a bunker.
        if context == AreaContext::Water {
            let rivers: Vec<_> = core.members.iter().copied().filter(|&id| {
                entries[id].object_class(MapFamily::LizaAlert) == ObjectClass::Watercourse
            }).collect();
            if !rivers.is_empty() {
                core.representative = representative(entries, &rivers);
                stats.contextual_water_areas += core.members.iter().filter(|&&id| {
                    entries[id].object_class(MapFamily::LizaAlert) == ObjectClass::Waterbody
                }).count();
            }
        }
        if context == AreaContext::Park {
            // Prefer a park polygon when present, otherwise the confirmed
            // national-park boundary line. The reservation point never
            // changes the displayed class or joins two territories.
            let areas: Vec<_> = core.members.iter().copied()
                .filter(|&id| entries[id].kind == Kind::Polygon).collect();
            if !areas.is_empty() { core.representative = representative(entries, &areas); }
        }
        if !extra.is_empty() {
            let mut members = core.members.clone();
            members.extend(extra.iter().copied());
            members.sort_unstable();
            let bounds = group_rect(entries, &members, core.representative);
            if bounds.within_span(policy.max_span) {
                match context {
                    AreaContext::Water => stats.contextual_water_labels += extra.len(),
                    AreaContext::Restricted => stats.contextual_restricted_labels += extra.len(),
                    AreaContext::Park => stats.contextual_park_labels += extra.len(),
                }
                stats.mixed_groups += 1;
                core.members = members;
                core.bounds = bounds.0.map(|v| v as i32);
            } else {
                stats.limited_components += 1;
                singletons(entries, extra, groups);
            }
        } else if core.members.len() > 1 {
            core.bounds = group_rect(entries, &core.members, core.representative).0.map(|v| v as i32);
        }
        groups.push(core);
    }
    stats.groups += groups.len() - before;
}

// Only the confirmed LizaAlert bus-stop types share this proximity policy.
// A generic standard bus station, railway station and metro entrance are
// not automatically treated as bus platforms by another producer's rules.
fn liza_stop(e: &Entry, family: MapFamily) -> bool {
    family == MapFamily::LizaAlert && point(e) && matches!(e.type_code, 0x2f08 | 0x11606 | 0x11607)
}

// LIZAALER.TYP: polygon 0x04 = restricted area, line 0x10f12 = fence,
// polygon 0x13 = building. They keep their static classes. Only a same-name
// airport with a confirmed territory can provide the context to attach them.
fn airport_infrastructure(e: &Entry, family: MapFamily) -> bool {
    family == MapFamily::LizaAlert && matches!((e.kind, e.type_code),
        (Kind::Polygon, 0x04 | 0x13) | (Kind::Line, 0x10f12))
}

// Deterministic complete-link point clustering in original entry order.
// A point may join only one compatible cluster, and must be near EVERY
// member. Multiple compatible clusters do not get bridged by that point.
// Each pair is checked at most once in this greedy pass (bounded bucket).
fn point_clusters(entries: &[Entry], ids: Vec<usize>, diameter_m: f64,
    ambiguous: &mut usize) -> Vec<Vec<usize>> {
    let mut clusters: Vec<Vec<usize>> = Vec::new();
    for id in ids {
        let rect = Rect::from_entry(&entries[id]);
        let mut candidate = None;
        let mut multiple = false;
        for (i, cluster) in clusters.iter().enumerate() {
            if cluster.iter().all(|&other| rect.gap_metres(Rect::from_entry(&entries[other])) <= diameter_m) {
                if candidate.is_some() { multiple = true; break; }
                candidate = Some(i);
            }
        }
        if multiple { *ambiguous += 1; }
        match (candidate, multiple) {
            (Some(i), false) => clusters[i].push(id),
            _ => clusters.push(vec![id]),
        }
    }
    clusters
}

// The exact meaning of trailing '+' and '*' in LizaAlert stop labels is
// unconfirmed. Treat them as contextual aliases ONLY for stop clustering.
// Preserve original text and codes; never merge distant namesakes by alias.
fn stop_name(name: &str) -> &str {
    let base = name.trim_end_matches(|c: char| c == '+' || c == '*' || c.is_whitespace());
    if base.is_empty() { name } else { base }
}
fn process_stops(index: &SearchIndex, ids: Vec<usize>, groups: &mut Vec<SearchGroup>,
    stats: &mut ObjectGroupingStatistics) {
    let entries = index.entries();
    let count = ids.len();
    let before = groups.len();
    if count > MAX_NAME_MATCHES {
        stats.limited_names += 1;
        singletons(entries, ids, groups);
    } else {
        for cluster in point_clusters(entries, ids, STOP_DIAMETER_M, &mut stats.transport.ambiguous_assignments) {
            // Prefer an original display label without a suffix when available.
            let plain: Vec<_> = cluster.iter().copied().filter(|&id| {
                let name = &index.names()[entries[id].name_id as usize].normalized;
                stop_name(name) == name.as_str()
            }).collect();
            let mut group = make_group(entries, cluster);
            if !plain.is_empty() {
                group.representative = representative(entries, &plain);
                group.bounds = group_rect(entries, &group.members, group.representative).0.map(|v| v as i32);
            }
            groups.push(group);
        }
    }
    let results = groups.len()-before;
    stats.entries += count;
    stats.groups += results;
    stats.transport.stop_entries += count;
    stats.transport.stop_groups += results;
}

// Assign a candidate to exactly one airport territory, using only the
// original airport polygons as evidence. Attached labels, fences, buildings
// and restricted areas never become bridges to more distant facilities.
fn unique_airport(cores: &[SearchGroup], mut accepts: impl FnMut(&SearchGroup) -> bool,
    ambiguous: &mut usize) -> Option<usize> {
    let mut matches = cores.iter().enumerate().filter(|(_, g)| accepts(g));
    let (i, _) = matches.next()?;
    if matches.next().is_some() { *ambiguous += 1; None } else { Some(i) }
}

fn process_airports(entries: &[Entry], ids: Vec<usize>, family: MapFamily,
    groups: &mut Vec<SearchGroup>, stats: &mut ObjectGroupingStatistics) {
    let count = ids.len();
    let before = groups.len();
    if count > MAX_NAME_MATCHES {
        stats.limited_names += 1;
        singletons(entries, ids, groups);
    } else {
        let mut primary = Vec::new();
        let mut labels = Vec::new();
        let mut facilities = Vec::new();
        for id in ids {
            let e = &entries[id];
            let rect = Rect::from_entry(e);
            if e.object_class(family) == ObjectClass::Airport && point(e) {
                labels.push(id);
            } else if e.kind == Kind::Polygon && e.type_code == 0x07 && rect.usable_polygon() {
                primary.push(id);
            } else if (e.kind == Kind::Polygon && rect.usable_polygon())
                || (e.kind == Kind::Line && rect.usable_line()) {
                facilities.push(id);
            } else {
                groups.push(make_group(entries, vec![id]));
            }
        }
        // Preserve the earlier airport-only polygon grouping when a standard
        // map supplies runway polygons but no airport-territory polygon.
        // Such a runway is not sufficient evidence to absorb infrastructure.
        let has_territory = !primary.is_empty();
        if !has_territory {
            facilities.retain(|&id| {
                let e = &entries[id];
                if e.kind == Kind::Polygon && e.object_class(family) == ObjectClass::Airport {
                    primary.push(id);
                    false
                } else { true }
            });
        }
        let mut cores = Vec::new();
        let mut primary_stats = ObjectGroupingStatistics::default();
        process_name(entries, primary, Policy { points: false, ..Policy::COMPACT_AREA }, &mut cores, &mut primary_stats);
        stats.limited_components += primary_stats.limited_components;
        let mut attached = vec![Vec::new(); cores.len()];
        let mut unattached_labels = Vec::new();
        for id in labels {
            let rect = Rect::from_entry(&entries[id]);
            let candidate = unique_airport(&cores, |g| {
                g.members.iter().any(|&member| rect.gap_metres(Rect::from_entry(&entries[member])) <= AIRPORT_MARGIN_M)
            }, &mut stats.transport.ambiguous_assignments);
            if let Some(i) = candidate { attached[i].push(id); }
            else { unattached_labels.push(id); }
        }
        for id in facilities {
            let e = &entries[id];
            let rect = Rect::from_entry(e);
            // A named building must fit strictly inside the territory envelope
            // and intersect a member rectangle; a perimeter/fence or runway
            // may extend slightly beyond it. These are bounding-box tests.
            let class = e.object_class(family);
            if !has_territory && class != ObjectClass::Airport {
                groups.push(make_group(entries, vec![id]));
                continue;
            }
            let margin = if class == ObjectClass::Building { 0.0 } else { AIRPORT_MARGIN_M };
            let candidate = unique_airport(&cores, |g| {
                Rect(g.bounds.map(i64::from)).contains_near(rect, margin)
                    && g.members.iter().any(|&member| rect.gap_metres(Rect::from_entry(&entries[member])) <= margin)
            }, &mut stats.transport.ambiguous_assignments);
            if let Some(i) = candidate { attached[i].push(id); }
            else { groups.push(make_group(entries, vec![id])); }
        }
        for (mut core, extra) in cores.into_iter().zip(attached) {
            if extra.is_empty() { groups.push(core); continue; }
            let mut ids = core.members.clone();
            ids.extend(extra.iter().copied());
            ids.sort_unstable();
            // Do not allow generic infrastructure to become the representative.
            // Prefer a precise airport point, otherwise the primary territory.
            let labels: Vec<_> = extra.iter().copied().filter(|&id| point(&entries[id])).collect();
            let rep = if labels.is_empty() { core.representative } else { representative(entries, &labels) };
            let rect = group_rect(entries, &ids, rep);
            if !rect.small() {
                stats.limited_components += 1;
                groups.push(core);
                singletons(entries, extra, groups);
                continue;
            }
            if !labels.is_empty() { stats.mixed_groups += 1; }
            stats.transport.airport_associated_infrastructure += extra.iter().filter(|&&id| {
                entries[id].object_class(family) != ObjectClass::Airport
            }).count();
            core.representative = rep;
            core.members = ids;
            core.bounds = rect.0.map(|v| v as i32);
            groups.push(core);
        }
        // If a primary territory is absent, nearby airport labels can still
        // group. Unassigned facilities stay separate rather than guessing
        // a territory from arbitrary infrastructure.
        for cluster in point_clusters(entries, unattached_labels, AIRPORT_LABEL_DIAMETER_M,
            &mut stats.transport.ambiguous_assignments) {
            groups.push(make_group(entries, cluster));
        }
    }
    let results = groups.len()-before;
    stats.entries += count;
    stats.groups += results;
    stats.transport.airport_entries += count;
    stats.transport.airport_groups += groups[before..].iter().filter(|g|
        entries[g.representative].object_class(family) == ObjectClass::Airport).count();
}

/// Collect independent culverts only where the current matches provide a
/// unique same-name river group. A collection does not absorb its river or
/// bridges and does not connect two rivers. All member IDs remain unchanged.
fn collect_culverts(index: &SearchIndex, family: MapFamily, out: &mut GroupedMatches) {
    let entries = index.entries();
    let name = |id: usize| index.names()[entries[id].name_id as usize].normalized.as_str();
    let mut rivers = BTreeMap::<&str, Vec<usize>>::new();
    let mut culverts = BTreeMap::<&str, Vec<usize>>::new();
    for (i, group) in out.groups.iter().enumerate() {
        let id = group.representative;
        match entries[id].object_class(family) {
            ObjectClass::Watercourse => { rivers.entry(name(id)).or_default().push(i); }
            ObjectClass::Culvert if group.members.len() == 1 => {
                culverts.entry(name(id)).or_default().push(i);
            }
            _ => {}
        }
    }
    let mut remove = vec![false; out.groups.len()];
    let mut collections = Vec::new();
    for (name, candidates) in culverts {
        let Some(river_ids) = rivers.get(name) else { continue; };
        if candidates.len() < 2 { continue; }
        // Bound worst-case work before examining any candidate. All records
        // for an over-budget name remain independent; no prefix collection.
        let member_count = river_ids.iter().map(|&i| out.groups[i].members.len()).sum::<usize>();
        if candidates.len().saturating_mul(member_count) > MAX_PAIR_CHECKS {
            out.statistics.culverts.limited_names += 1;
            continue;
        }
        let mut assigned = BTreeMap::<usize, Vec<usize>>::new();
        for i in candidates {
            let rect = Rect::from_entry(&entries[out.groups[i].representative]);
            let mut possible = river_ids.iter().copied().filter(|&j| {
                // The aggregate bounds only prefilter candidates. Each
                // accepted match must be near at least one original shape.
                let river = &out.groups[j];
                Rect(river.bounds.map(i64::from)).gap_metres(rect) <= CULVERT_RIVER_MARGIN_M
                    && river.members.iter().any(|&id| {
                        !point(&entries[id])
                            && Rect::from_entry(&entries[id]).gap_metres(rect) <= CULVERT_RIVER_MARGIN_M
                    })
            });
            match (possible.next(), possible.next()) {
                (Some(j), None) => assigned.entry(j).or_default().push(i),
                (Some(_), Some(_)) => out.statistics.culverts.ambiguous += 1,
                _ => {}
            }
        }
        for indices in assigned.into_values().filter(|ids| ids.len() > 1) {
            let members: Vec<_> = indices.iter().map(|&i| out.groups[i].representative).collect();
            for i in indices { remove[i] = true; }
            out.statistics.culverts.collections += 1;
            out.statistics.culverts.collected += members.len();
            collections.push(make_group(entries, members));
        }
    }
    if !collections.is_empty() {
        let mut i = 0;
        out.groups.retain(|_| { let keep = !remove[i]; i += 1; keep });
        out.groups.extend(collections);
    }
}

/// Compatibility/diagnostic mode: exactly the stage-7.1 settlement policy.
pub fn group_settlements(index: &SearchIndex, matches: &[usize], family: MapFamily) -> io::Result<GroupedMatches> {
    group_impl(index,matches,family,false)
}

/// Reversible display grouping of settlements and selected other classes.
/// Every supplied ID occurs exactly once, including in all limit fallbacks.
/// Input must contain valid, distinct IDs from this same live index. The
/// output is in original index order; Ranker can reorder it independently.
pub fn group_matches(index: &SearchIndex, matches: &[usize], family: MapFamily) -> io::Result<GroupedMatches> {
    group_impl(index,matches,family,true)
}

fn group_impl(index: &SearchIndex, matches: &[usize], family: MapFamily, other: bool) -> io::Result<GroupedMatches> {
    if matches.len() > MAX_GROUPED_MATCHES {
        return Err(io::Error::new(io::ErrorKind::InvalidInput, "too many query matches for grouping"));
    }
    let mut ids = matches.to_vec();
    ids.sort_unstable();
    if ids.last().is_some_and(|&id| id >= index.entries().len()) || ids.windows(2).any(|p| p[0] == p[1]) {
        return Err(io::Error::new(io::ErrorKind::InvalidInput, "invalid or duplicate query entry ID"));
    }
    let entries = index.entries();
    let mut names = BTreeMap::<(ObjectClass, &str, Option<(u32,bool)>), Vec<usize>>::new();
    let mut airports = BTreeMap::<&str, Vec<usize>>::new();
    let mut stops = BTreeMap::<&str, Vec<usize>>::new();
    let mut contextual = BTreeMap::<(AreaContext, &str), Vec<usize>>::new();
    if other {
        for &id in &ids {
            let e = &entries[id];
            if e.object_class(family) == ObjectClass::Airport {
                airports.entry(index.names()[e.name_id as usize].normalized.as_str()).or_default();
            }
        }
    }
    let mut out = GroupedMatches::default();
    let mut settlement = ObjectGroupingStatistics::default();
    for id in ids {
        let e = &entries[id];
        let class = e.object_class(family);
        let name = index.names()[e.name_id as usize].normalized.as_str();
        if other && liza_stop(e, family) {
            stops.entry(stop_name(name)).or_default().push(id);
            continue;
        }
        if other && (class == ObjectClass::Airport || airport_infrastructure(e, family)) {
            if let Some(bucket) = airports.get_mut(name) {
                bucket.push(id);
                continue;
            }
        }
        if other {
            if let Some(context) = liza_area_context(e, family) {
                contextual.entry((context, name)).or_default().push(id);
                continue;
            }
        }
        if let Some(policy) = Policy::for_class(class).filter(|p| (other || class == ObjectClass::Settlement) && p.accepts(e)) {
            // Identical numeric codes in line and polygon dictionaries
            // can have unrelated meanings. Point and indexed-point labels
            // still share a code as before.
            let code = policy.same_code.then_some((e.type_code, e.kind == Kind::Line));
            names.entry((class,index.names()[e.name_id as usize].normalized.as_str(),code)).or_default().push(id);
        } else {
            out.groups.push(make_group(entries, vec![id]));
        }
    }
    for ((class,name,_),ids) in names {
        let policy = if other { Policy::for_class(class).expect("eligible class").for_name(class,name) }
            else { Policy::COMPACT_AREA };
        let stats = if class == ObjectClass::Settlement { &mut settlement } else { &mut out.statistics.other };
        process_name(entries, ids, policy, &mut out.groups, stats);
    }
    for ((context, _), ids) in contextual {
        process_context_area(entries, ids, context, &mut out.groups, &mut out.statistics.other);
    }
    for ids in stops.into_values() {
        process_stops(index, ids, &mut out.groups, &mut out.statistics.other);
    }
    for ids in airports.into_values() {
        process_airports(entries, ids, family, &mut out.groups, &mut out.statistics.other);
    }
    if other { collect_culverts(index, family, &mut out); }
    out.statistics.settlement_entries = settlement.entries;
    out.statistics.settlement_groups = settlement.groups;
    out.statistics.settlement_lod_labels = settlement.settlement_lod_labels;
    out.statistics.settlement_lod_ambiguous = settlement.settlement_lod_ambiguous;
    out.statistics.settlement_limited_pairs = settlement.limited_pair_names;
    out.statistics.mixed_groups = settlement.mixed_groups;
    out.statistics.ambiguous_components = settlement.ambiguous_components;
    out.statistics.limited_names = settlement.limited_names;
    out.statistics.limited_components = settlement.limited_components;
    out.groups.sort_unstable_by_key(|g| g.members[0]);
    debug_assert_eq!(out.groups.iter().map(|g| g.members.len()).sum::<usize>(), matches.len());
    Ok(out)
}

#[cfg(test)]
mod tests {
    mod real_map_tests {
        include!(concat!(env!("CARGO_MANIFEST_DIR"), "/src/index/grouping/real_map_tests.rs"));
    }
    use super::*;
    use super::super::{Name, Statistics};
    use crate::Coord;

    fn p(x: i32,y: i32) -> Entry { entry(Kind::IndexedPoint,0x0900,[x,y,x,y]) }
    fn area(b: [i32;4]) -> Entry { entry(Kind::Polygon,0x03,b) }
    fn entry(kind: Kind, type_code: u32, bounds: [i32;4]) -> Entry {
        let [x,y,_,_] = bounds;
        let lon = ((i64::from(x)+WORLD/2).rem_euclid(WORLD)-WORLD/2) as i32;
        Entry { name_id:0, section_id:0, position:Coord { lon,lat:y }, bounds, type_code,kind,level:0,bits:24 }
    }
    fn fixture(entries: Vec<Entry>) -> SearchIndex {
        SearchIndex { names: vec![Name { text:"Ельцовка".into(), normalized:"ельцовка".into() },
            Name { text:"Другое".into(), normalized:"другое".into() },
            Name { text:"ЕЛЬЦОВКА".into(), normalized:"ельцовка".into() }], entries,
            sections:vec!["A.TRE".into(), "B.TRE".into()], statistics:Statistics::default() }
    }
    fn groups(entries: Vec<Entry>) -> GroupedMatches {
        let index = fixture(entries);
        let matches: Vec<_> = (0..index.entries().len()).collect();
        let out = group_settlements(&index,&matches,MapFamily::LizaAlert).unwrap();
        let mut members: Vec<_> = out.groups.iter().flat_map(|g| g.members.iter().copied()).collect();
        members.sort_unstable();
        assert_eq!(members,matches);
        out
    }

    #[test]
    fn adjacent_fragments_and_coarse_area_share_anchor_across_sections() {
        let mut other_section = area([100,0,200,100]); other_section.section_id = 1;
        let mut coarse = area([0,0,200,100]); coarse.bits = 22; coarse.level = 1;
        let out = groups(vec![area([0,0,100,100]),p(50,50),other_section,coarse,p(10000,5000),area([9900,4900,10100,5100])]);
        assert_eq!(out.statistics.settlement_entries,6);
        assert_eq!(out.statistics.mixed_groups,2);
        assert_eq!(out.groups.len(),2);
        assert_eq!(out.groups[0].members,vec![0,1,2,3]);
        assert_eq!(out.groups[0].representative,1);
        assert_eq!(out.groups[0].bounds,[0,0,200,100]);
        assert_eq!(out.groups[1].representative,4);
    }

    #[test]
    fn eltsovka_preview_bounds_from_sfo() {
        // First 19 settlement matches from the stage-6 diagnostic output,
        // converted from six decimal places back to integer Garmin units.
        // This is a partial preview, not a census of all SFO settlements.
        let mut entries = vec![p(3839753,2419078),p(3877356,2421575)];
        for (i,b) in [
            [3839721,2418376,3840128,2418528],
            [3839482,2418856,3839584,2418992],
            [3839488,2418992,3839584,2419129],
            [3839504,2419287,3839584,2419456],
            [3839584,2418528,3839856,2418992],
            [3839856,2418528,3840128,2418992],
            [3839584,2418992,3839856,2419456],
            [3839856,2418992,3840128,2419456],
            [3840128,2418377,3840605,2419451],
            [3839287,2419568,3839312,2419628],
            [3839312,2419456,3839584,2419817],
            [3839584,2419456,3840118,2419762],
            [3876299,2421052,3877120,2421583],
            [3877120,2421230,3877848,2421775],
            [3839584,2418528,3840128,2419456],
            [3839288,2419456,3839584,2419816],
            [3839480,2418856,3839584,2419128],
        ].into_iter().enumerate() {
            let mut e = area(b);
            if i >= 14 { e.level = if i == 16 { 2 } else { 1 }; e.bits = if i == 16 { 21 } else { 22 }; }
            entries.push(e);
        }
        let out = groups(entries);
        assert_eq!(out.statistics.settlement_entries,19);
        assert_eq!(out.statistics.mixed_groups,2);
        assert_eq!(out.groups.len(),2);
        assert_eq!(out.groups[0].representative,0);
        assert_eq!(out.groups[0].members.len(),16);
        assert_eq!(out.groups[1].representative,1);
        assert_eq!(out.groups[1].members.len(),3);
    }

    #[test]
    fn separate_anchors_not_merged_by_overlapping_areas() {
        let out = groups(vec![p(10,10),p(190,10),area([0,0,100,100]),area([90,0,200,100])]);
        assert_eq!(out.groups.len(),4);
        assert_eq!(out.statistics.ambiguous_components,1);
        assert_eq!(out.statistics.mixed_groups,0);
    }

    #[test]
    fn corner_gap_and_unrelated_classes_are_not_joined() {
        let out = groups(vec![area([0,0,100,100]),area([100,100,200,200]),area([201,100,300,200]),
            entry(Kind::Line,0x1f,[0,0,100,100]),entry(Kind::Polygon,0x10,[0,0,100,100])]);
        assert_eq!(out.groups.len(),5);
        assert_eq!(out.statistics.settlement_entries,3);
    }

    #[test]
    fn point_must_be_near_a_member_not_empty_union() {
        let out = groups(vec![area([0,0,300,50]),area([0,50,50,300]),p(200,200)]);
        assert_eq!(out.groups.len(),2);
        assert_eq!(out.statistics.mixed_groups,0);
    }

    #[test]
    fn normalized_names_match_but_different_names_do_not() {
        let mut caps = area([0,0,100,100]); caps.name_id=2;
        let mut different = area([0,0,100,100]); different.name_id=1;
        let out=groups(vec![p(10,10),caps,different]);
        assert_eq!(out.groups.len(),2);
        assert_eq!(out.groups[0].members,vec![0,1]);
    }

    #[test]
    fn point_duplicates_only_at_exact_coordinates() {
        let mut coarse=p(10,10); coarse.bits=22; coarse.level=1;
        let out=groups(vec![coarse,p(10,10),p(11,10)]);
        assert_eq!(out.groups.len(),2);
        assert_eq!(out.groups[0].representative,1);
    }

    #[test]
    fn dateline_bounds_are_local() {
        let out=groups(vec![p(-8_388_605,10),area([8_388_600,0,8_388_613,20]),area([-8_388_603,0,-8_388_590,20])]);
        assert_eq!(out.groups.len(),1);
        assert_eq!(out.groups[0].bounds,[-8_388_616,0,-8_388_590,20]);
        assert_eq!(out.groups[0].representative,0);
    }


    #[test]
    fn krivodanovka_raw_lod_labels_do_not_split_one_settlement() {
        // Independent extraction from 81390005.TRE, Novosibirsk 21.09.2026.
        // 5 point labels and 38 polygon records, before cache deduplication.
        let specs = [
            (true,4,18,[3851520,2567168,3851520,2567168]),
            (true,3,19,[3851488,2567200,3851488,2567200]),
            (false,3,19,[3850432,2566752,3853408,2567296]),
            (false,3,19,[3850368,2567296,3853120,2567840]),
            (true,2,21,[3851488,2567192,3851488,2567192]),
            (false,2,21,[3850432,2566752,3851776,2567296]),
            (false,2,21,[3851776,2566752,3853312,2567296]),
            (false,2,21,[3853312,2567096,3853392,2567240]),
            (false,2,21,[3850368,2567296,3853128,2567840]),
            (true,1,22,[3851492,2567188,3851492,2567188]),
            (false,1,22,[3850432,2566756,3851776,2567296]),
            (false,1,22,[3851776,2566748,3853312,2567296]),
            (false,1,22,[3853312,2567100,3853392,2567244]),
            (false,1,22,[3850372,2567296,3851776,2567844]),
            (false,1,22,[3851776,2567296,3853128,2567752]),
            (false,0,24,[3850431,2566800,3851008,2567296]),
            (true,0,24,[3851490,2567189,3851490,2567189]),
            (false,0,24,[3851008,2566755,3851776,2567296]),
            (false,0,24,[3851776,2566748,3852404,2566840]),
            (false,0,24,[3851776,2566840,3852160,2567068]),
            (false,0,24,[3851776,2567068,3852160,2567296]),
            (false,0,24,[3852160,2566840,3852544,2567068]),
            (false,0,24,[3852160,2567068,3852352,2567296]),
            (false,0,24,[3852352,2567068,3852544,2567296]),
            (false,0,24,[3852544,2566877,3852928,2567068]),
            (false,0,24,[3852544,2567068,3852736,2567296]),
            (false,0,24,[3852736,2567068,3852928,2567296]),
            (false,0,24,[3852928,2567035,3853312,2567296]),
            (false,0,24,[3853312,2567099,3853393,2567243]),
            (false,0,24,[3850370,2567449,3851008,2567807]),
            (false,0,24,[3850818,2567296,3851008,2567364]),
            (false,0,24,[3851008,2567296,3851392,2567752]),
            (false,0,24,[3851392,2567296,3851776,2567524]),
            (false,0,24,[3851392,2567524,3851776,2567752]),
            (false,0,24,[3851114,2567752,3851533,2567843]),
            (false,0,24,[3851548,2567752,3851776,2567809]),
            (false,0,24,[3851776,2567296,3851968,2567524]),
            (false,0,24,[3851968,2567296,3852160,2567524]),
            (false,0,24,[3851776,2567524,3852160,2567752]),
            (false,0,24,[3852160,2567296,3852352,2567524]),
            (false,0,24,[3852352,2567296,3852544,2567524]),
            (false,0,24,[3852160,2567524,3852531,2567625]),
            (false,0,24,[3852544,2567296,3853129,2567519]),
        ];
        let entries = specs.into_iter().map(|(label,level,bits,bounds)| {
            let mut e = if label { entry(Kind::IndexedPoint,0x500,bounds) }
                else { entry(Kind::Polygon,0x01,bounds) };
            e.level=level; e.bits=bits;
            e
        }).collect::<Vec<_>>();
        let out=all_groups(entries.clone());
        assert_eq!(out.groups.len(),1);
        assert_eq!(out.groups[0].members.len(),43);
        assert_eq!(out.groups[0].representative,16);
        assert_eq!(out.statistics.settlement_lod_labels,4);
        assert_eq!(out.statistics.ambiguous_components,0);
        // The finest-only geometry also forms one settlement; exercise the
        // common cache case where not all coarser shapes are retained.
        let finest:Vec<_> = entries.into_iter().filter(|e| point(e) || e.bits==24).collect();
        let out=all_groups(finest);
        assert_eq!(out.groups.len(),1);
        assert_eq!(out.groups[0].members.len(),32);
        assert_eq!(out.statistics.settlement_lod_labels,4);
    }

    #[test]
    fn settlement_lod_anchor_ambiguity_and_distinct_fine_labels() {
        let a=p(0,0);
        let b=p(40,0);
        let mut coarse=p(20,0); coarse.level=4; coarse.bits=18;
        let out=all_groups(vec![a,b,coarse]);
        assert_eq!(out.groups.len(),3);
        assert_eq!(out.statistics.settlement_lod_labels,0);
        assert_eq!(out.statistics.settlement_lod_ambiguous,1);
        // No proximity-only collapse of two separate equally precise labels.
        assert_eq!(all_groups(vec![a,p(1,0)]).groups.len(),2);
        // Same position tolerance but different section/code cannot explain
        // a coarse label. They may be different settlements.
        let mut foreign=coarse; foreign.section_id=1;
        let mut different=p(22,0); different.level=4; different.bits=18; different.type_code=0x500;
        assert_eq!(all_groups(vec![a,foreign,different]).groups.len(),3);
    }

    #[test]
    fn settlement_lod_labels_do_not_chain_and_wrap_at_dateline() {
        let fine=p(0,0);
        let mut middle=p(30,0); middle.level=3; middle.bits=19;
        let mut far=p(90,0); far.level=4; far.bits=18;
        let out=all_groups(vec![fine,middle,far]);
        assert_eq!(out.groups.len(),2);
        assert_eq!(out.groups[0].members,vec![0,1]);
        let a=p(8_388_605,0);
        let mut b=p(-8_388_605,0); b.level=3; b.bits=19;
        let out=all_groups(vec![a,b]);
        assert_eq!(out.groups.len(),1);
        assert_eq!(out.statistics.settlement_lod_labels,1);
    }

    #[test]
    fn connected_geographic_components_have_no_regional_span_limit() {
        let forest=|b|entry(Kind::Polygon,0x50,b);
        let out=all_groups(vec![forest([0,0,1_000_000,100]),forest([1_000_000,0,2_000_000,100]),
            forest([2_000_000,0,3_000_000,100]),forest([4_000_000,0,4_010_000,100])]);
        assert_eq!(out.groups.len(),2);
        assert_eq!(out.groups[0].members,vec![0,1,2]);
        assert_eq!(out.groups[0].bounds,[0,0,3_000_000,100]);
        assert_eq!(out.statistics.other.limited_components,0);
        // Connected river well beyond the old 45 degree extent, including
        // a dateline crossing; the aggregate contains every member interval.
        let out=all_groups(vec![water([6_000_000,0,8_000_000,100]),
            water([8_000_000,0,8_500_000,100]),
            water([-8_277_216,0,-6_000_000,100]),
            water([-6_000_000,0,-2_000_000,100]),water([-2_000_000,0,0,100])]);
        assert_eq!(out.groups.len(),1);
        let [w,_,e,_]=out.groups[0].bounds;
        assert_eq!(i64::from(e)-i64::from(w),WORLD-6_000_000);
        assert_eq!(out.statistics.other.limited_components,0);
        let around_world=all_groups(vec![water([0,0,4_000_000,100]),
            water([4_000_000,0,8_000_000,100]),water([8_000_000,0,8_388_608,100]),
            water([-8_388_608,0,-4_000_000,100]),water([-4_000_000,0,0,100])]);
        assert_eq!(around_world.groups.len(),1);
        assert_eq!(around_world.groups[0].bounds,[-8_388_608,0,8_388_608,100]);
    }

    #[test]
    fn limits_keep_all_entries_and_invalid_input_fails() {
        let out=groups(vec![p(0,0);MAX_NAME_MATCHES+1]);
        assert_eq!(out.statistics.limited_names,1);
        assert_eq!(out.groups.len(),MAX_NAME_MATCHES+1);
        let out=groups(vec![area([0,0,MAX_SPAN as i32,100]),area([MAX_SPAN as i32,0,MAX_SPAN as i32+1,100])]);
        assert_eq!(out.groups.len(),2);
        assert_eq!(out.statistics.limited_components,1);
        let index=fixture(vec![p(0,0)]);
        assert_eq!(index.matching_entry_ids("ЕЛЬЦОВКА").collect::<Vec<_>>(),vec![0]);
        assert_eq!(index.matching_entries("ельцовка").count(),1);
        assert!(group_settlements(&index,&[0,0],MapFamily::Standard).is_err());
        assert!(group_settlements(&index,&[1],MapFamily::Standard).is_err());
        assert!(group_settlements(&index,&vec![0; MAX_GROUPED_MATCHES+1],MapFamily::Standard).is_err());
    }

    fn all_groups(entries: Vec<Entry>) -> GroupedMatches {
        let index = fixture(entries);
        let ids: Vec<_> = (0..index.entries().len()).collect();
        let grouped = group_matches(&index, &ids, MapFamily::LizaAlert).unwrap();
        let mut members: Vec<_> = grouped.groups.iter().flat_map(|g| g.members.iter().copied()).collect();
        members.sort_unstable();
        assert_eq!(members, ids);
        for group in &grouped.groups {
            assert!(group.members.contains(&group.representative));
            let rep = &index.entries()[group.representative];
            for &id in &group.members {
                let e = &index.entries()[id];
                assert!(rep.object_class(MapFamily::LizaAlert) == e.object_class(MapFamily::LizaAlert)
                    || (liza_area_context(rep, MapFamily::LizaAlert).is_some()
                        && liza_area_context(rep, MapFamily::LizaAlert) == liza_area_context(e, MapFamily::LizaAlert)));
                assert_eq!(index.names()[rep.name_id as usize].normalized,index.names()[e.name_id as usize].normalized);
            }
        }
        grouped
    }

    fn units(deg: f64) -> i32 { (deg * WORLD as f64 / 360.0).round() as i32 }
    fn water(b: [i32;4]) -> Entry { entry(Kind::Line,0x18,b) }

    #[test]
    fn cherbuzy_five_water_fragments_and_separate_collector() {
        // Exact six-decimal bounds from the stage-6 diagnostic output.
        // Conversion to Garmin units is lossless at this precision.
        let bounds = [
            [83.077369,54.864972,83.087432,54.865508], // collector
            [83.075480,54.863276,83.075566,54.863555],
            [83.067970,54.861195,83.074815,54.862976],
            [83.077090,54.863555,83.077369,54.865208],
            [83.076210,54.863555,83.076618,54.863555],
            [83.087432,54.865508,83.092175,54.866281],
        ];
        let entries = bounds.into_iter().enumerate().map(|(i,b)| {
            entry(Kind::Line,if i==0 {0x28} else {0x18}, b.map(units))
        }).collect::<Vec<_>>();
        let mut index = fixture(entries);
        index.names[0] = Name { text:"Чербузы".into(), normalized:"чербузы".into() };
        index.names[1] = Name { text:"Коллектор ручья Чербузы".into(), normalized:"коллектор ручья чербузы".into() };
        index.entries[0].name_id = 1;
        let ids = (0..6).collect::<Vec<_>>();
        let old = group_settlements(&index,&ids,MapFamily::LizaAlert).unwrap();
        assert_eq!(old.groups.len(),6);
        let out = group_matches(&index,&ids,MapFamily::LizaAlert).unwrap();
        assert_eq!(out.groups.len(),2);
        assert_eq!(out.groups[0].members,vec![0]);
        assert_eq!(out.groups[1].members,vec![1,2,3,4,5]);
        assert_eq!(out.statistics.other.short_gap_links,3);
        assert_eq!(out.statistics.other.long_gap_links,1);
        // The grouping is not dependent on the pipeline being a displayed hit.
        let water_only = group_matches(&index,&ids[1..],MapFamily::LizaAlert).unwrap();
        assert_eq!(water_only.groups.len(),1);
        assert_eq!(water_only.groups[0].members,out.groups[1].members);
    }

    #[test]
    fn named_route_across_four_sfo_component_bounds() {
        // Envelopes of the four groups in the SFO Eltsovka diagnostic,
        // not a reconstruction of their individual member rectangles.
        let specs = [
            (0x11,53.268564,86.233063,53.353729,86.301298),
            (0x11,53.353729,86.309280,53.358128,86.310997),
            (0x13,53.357162,86.313400,53.358536,86.317520),
            (0x11503,53.345490,86.331038,53.362913,86.421397),
        ];
        let mut index = fixture(specs.into_iter().map(|(code,s,w,n,e)|
            entry(Kind::Line,code,[units(w),units(s),units(e),units(n)])).collect());
        // Same geometry as an ordinary street: do not infer large gaps.
        assert_eq!(group_matches(&index,&[0,1,2,3],MapFamily::LizaAlert).unwrap().groups.len(),4);
        index.names[0] = Name {text:"Ельцовка — Новокаменка — Бедреп".into(),
            normalized:"ельцовка — новокаменка — бедреп".into()};
        let out = group_matches(&index,&[0,1,2,3],MapFamily::LizaAlert).unwrap();
        assert_eq!(out.groups.len(),1);
        assert_eq!(out.groups[0].members,vec![0,1,2,3]);
        assert_eq!(out.statistics.other.long_gap_links,3);
    }

    #[test]
    fn lower_eltsovka_stop_aliases_cluster_but_distant_namesake_does_not() {
        let specs = [
            (54.889069,83.073635,0x11607,1,22,true),
            (54.888811,83.074408,0x11607,1,22,true),
            (54.889498,83.077154,0x11607,1,22,true),
            (54.889069,83.076382,0x11607,1,22,false),
            (54.889026,83.073614,0x11606,0,24,true),
            (54.888833,83.074386,0x11606,0,24,true),
            (54.889455,83.077111,0x11606,0,24,true),
            (54.889090,83.076403,0x11606,0,24,false),
            (54.900000,83.080000,0x11606,0,24,true),
        ];
        let mut index = fixture(specs.into_iter().map(|(lat,lon,code,level,bits,plus)| {
            let (x,y)=(units(lon),units(lat));
            let mut e=entry(Kind::Point,code,[x,y,x,y]);
            e.name_id=if plus {1} else {0}; e.level=level; e.bits=bits; e
        }).collect());
        index.names[0]=Name {text:"Нижняя Ельцовка".into(),normalized:"нижняя ельцовка".into()};
        index.names[1]=Name {text:"Нижняя Ельцовка +".into(),normalized:"нижняя ельцовка +".into()};
        index.names[2]=Name {text:"Нижняя Ельцовка *".into(),normalized:"нижняя ельцовка *".into()};
        index.entries[2].name_id=2;
        let out=group_matches(&index,&(0..9).collect::<Vec<_>>(),MapFamily::LizaAlert).unwrap();
        assert_eq!(out.groups.len(),2);
        assert_eq!(out.groups[0].members,(0..8).collect::<Vec<_>>());
        assert_eq!(out.groups[0].representative,7);
        assert_eq!(out.groups[1].members,vec![8]);
        let ranker=super::super::ranking::Ranker::new(&index,"нижняя ельцовка",Default::default());
        let target=ranker.navigation(&out.groups[0],MapFamily::LizaAlert);
        assert!((target.position[0]-54.889144).abs()<0.00003);
        assert!((target.position[1]-83.0753625).abs()<0.00003);
    }

    #[test]
    fn roads_join_across_type_and_section_but_not_across_large_gap() {
        let a = entry(Kind::Line,0x06,[0,0,100,0]);
        let mut b = entry(Kind::Line,0x07,[100,0,200,0]); b.section_id=1;
        let c = entry(Kind::Line,0x06,[204,0,300,0]); // 9.5 m gap
        let d = entry(Kind::Line,0x06,[320,0,400,0]); // 47.7 m gap
        let trail = entry(Kind::Line,0x16,[0,0,100,0]);
        let mut other_name = a; other_name.name_id=1;
        let out = all_groups(vec![a,b,c,d,trail,other_name]);
        assert_eq!(out.groups.len(),4);
        assert_eq!(out.groups[0].members,vec![0,1,2]);
        assert_eq!(out.statistics.other.short_gap_links,1);
        assert_eq!(out.statistics.other.long_gap_links,0);
    }

    #[test]
    fn water_gaps_with_equal_alternatives_are_not_joined() {
        let out = all_groups(vec![water([0,0,100,0]),water([0,20,100,20]),water([0,40,100,40])]);
        assert_eq!(out.groups.len(),3);
        assert_eq!(out.statistics.other.short_gap_links,0);
        assert_eq!(out.statistics.other.long_gap_links,0);
    }

    #[test]
    fn long_water_gap_requires_chain_and_unique_candidate() {
        // Two separate lines about 477 m apart do not suffice on their own.
        let a = water([0,0,100,0]);
        let b = water([300,0,400,0]);
        assert_eq!(all_groups(vec![a,b]).groups.len(),2);
        // With a connected chain and one isolated neighbour, a single long
        // link is allowed; adding another possible neighbour blocks it.
        let chain = water([-100,0,0,0]);
        let out = all_groups(vec![a,b,chain]);
        assert_eq!(out.groups.len(),1);
        assert_eq!(out.statistics.other.long_gap_links,1);
        let c = water([600,0,700,0]);
        let out = all_groups(vec![a,b,chain,c]);
        assert_eq!(out.groups.len(),3);
        assert_eq!(out.statistics.other.long_gap_links,0);
    }

    #[test]
    fn water_polygons_and_lines_group_but_lake_and_point_stay_separate() {
        let river = water([0,50,100,50]);
        let area = entry(Kind::Polygon,0x46,[90,0,200,100]);
        let lake = entry(Kind::Polygon,0x43,[90,0,200,100]); // distinct bay type, not generic water
        let mouth = entry(Kind::Point,0x6501,[95,50,95,50]);
        let out = all_groups(vec![river,area,lake,mouth]);
        assert_eq!(out.groups.len(),3);
        assert_eq!(out.groups[0].members,vec![0,1]);
        assert_eq!(out.groups[0].representative,0);
    }

    #[test]
    fn natural_area_anchor_and_ambiguous_point_labels() {
        let forest = entry(Kind::Polygon,0x50,[0,0,100,100]);
        let next = entry(Kind::Polygon,0x50,[100,0,200,100]);
        let anchor = entry(Kind::Point,0x660a,[50,50,50,50]);
        let other = entry(Kind::Point,0x660a,[150,50,150,50]);
        let out = all_groups(vec![forest,next,anchor]);
        assert_eq!(out.groups.len(),1);
        assert_eq!(out.groups[0].representative,2);
        assert_eq!(out.statistics.other.mixed_groups,1);
        let out = all_groups(vec![forest,next,anchor,other]);
        assert_eq!(out.groups.len(),4);
        assert_eq!(out.statistics.other.ambiguous_components,1);
    }

    #[test]
    fn transport_points_require_exact_position_and_code_and_protected_classes_stay_separate() {
        let station = entry(Kind::Point,0x11601,[10,10,10,10]);
        let other_code = entry(Kind::Point,0x2f17,[10,10,10,10]);
        let nearby = entry(Kind::Point,0x11601,[11,10,11,10]);
        let address = entry(Kind::Point,0x2c01,[10,10,10,10]);
        let building = entry(Kind::Polygon,0x13,[0,0,20,20]);
        let unknown = entry(Kind::Point,0x5a00,[10,10,10,10]);
        let active = entry(Kind::Line,0x14,[0,0,100,0]);
        let abandoned = entry(Kind::Line,0x0b,[100,0,200,0]);
        let out = all_groups(vec![station,station,other_code,nearby,address,address,
            building,building,unknown,unknown,active,abandoned]);
        assert_eq!(out.groups.len(),11);
        assert_eq!(out.groups[0].members,vec![0,1]);
        assert_eq!(out.statistics.other.entries,6);
    }

    #[test]
    fn line_gap_across_antimeridian_is_local() {
        let a=water([8_388_500,0,8_388_607,0]);
        let b=water([-8_388_600,0,-8_388_500,0]);
        let out=all_groups(vec![a,b]);
        assert_eq!(out.groups.len(),1);
        assert_eq!(out.statistics.other.short_gap_links,1);
        assert_eq!(i64::from(out.groups[0].bounds[2])-i64::from(out.groups[0].bounds[0]),216);
    }

    #[test]
    fn new_mode_keeps_settlement_policy_and_limits() {
        let entries=vec![p(10,10),area([0,0,100,100]),p(10000,5000),area([9900,4900,10100,5100])];
        let index=fixture(entries);
        let ids=vec![3,1,2,0];
        assert_eq!(group_matches(&index,&ids,MapFamily::LizaAlert).unwrap(),group_settlements(&index,&ids,MapFamily::LizaAlert).unwrap());
        let out=all_groups(vec![water([0,0,100,0]); MAX_LARGE_NAME_MATCHES+1]);
        assert_eq!(out.statistics.other.limited_names,1);
        assert_eq!(out.groups.len(),MAX_LARGE_NAME_MATCHES+1);
        assert!(group_matches(&index,&[0,0],MapFamily::LizaAlert).is_err());
    }

    #[test]
    fn dense_gap_candidates_use_complete_contact_only_fallback() {
        // >8192 non-contact candidate edges, but each rect is distinct.
        // All are horizontal one-unit lines on different grid coordinates.
        let mut entries=Vec::new();
        for y in 0..12 { for x in 0..12 { entries.push(water([3*x,3*y,3*x+1,3*y])); } }
        let count=entries.len();
        let out=all_groups(entries);
        assert_eq!(out.statistics.other.limited_gap_names,1);
        assert_eq!(out.statistics.other.short_gap_links,0);
        assert_eq!(out.groups.len(),count);
    }


    #[test]
    fn liza_stop_platforms_and_zoom_levels_form_one_result() {
        // Four entries for "reka Eltsovka +" from the stage-7.2 SFO log.
        let specs = [
            (55.048027,82.862577,0x11607,1,22),
            (55.047941,82.862749,0x11607,1,22),
            (55.048048,82.862535,0x11606,0,24),
            (55.047898,82.862706,0x11606,0,24),
        ];
        let entries = specs.into_iter().enumerate().map(|(i,(lat,lon,code,level,bits))| {
            let (x,y) = (units(lon),units(lat));
            let mut e = entry(Kind::Point,code,[x,y,x,y]);
            e.level=level; e.bits=bits;
            if i%2==1 { e.name_id=2; } // same normalized name, different case
            e
        }).collect();
        let out = all_groups(entries);
        assert_eq!(out.groups.len(),1);
        assert_eq!(out.groups[0].members,vec![0,1,2,3]);
        assert_eq!(out.groups[0].representative,2);
        assert_eq!(out.statistics.other.transport.stop_entries,4);
        assert_eq!(out.statistics.other.transport.stop_groups,1);
    }

    #[test]
    fn stop_diameter_prevents_chains_and_other_transport_stays_separate() {
        let a = entry(Kind::Point,0x11606,[0,0,0,0]);
        let b = entry(Kind::Point,0x11607,[80,0,80,0]);
        let c = entry(Kind::Point,0x11606,[160,0,160,0]);
        let mut different_name = a; different_name.name_id=1;
        let railway = entry(Kind::Point,0x11601,[0,0,0,0]);
        let metro = entry(Kind::Point,0x11017,[0,0,0,0]);
        let out = all_groups(vec![a,b,c,different_name,railway,metro]);
        assert_eq!(out.groups.len(),5);
        assert_eq!(out.groups[0].members,vec![0,1]);
        assert_eq!(out.groups[1].members,vec![2]);
        let standard = fixture(vec![entry(Kind::Point,0x2f08,[0,0,0,0]),
            entry(Kind::Point,0x2f08,[10,0,10,0])]);
        assert_eq!(group_matches(&standard,&[0,1],MapFamily::Standard).unwrap().groups.len(),2);
        assert_eq!(group_matches(&standard,&[0,1],MapFamily::LizaAlert).unwrap().groups.len(),1);
    }

    fn transport_groups(entries: Vec<Entry>) -> GroupedMatches {
        let index = fixture(entries);
        let ids = (0..index.entries().len()).collect::<Vec<_>>();
        let out = group_matches(&index, &ids, MapFamily::LizaAlert).unwrap();
        let mut actual = out.groups.iter().flat_map(|g| g.members.iter().copied()).collect::<Vec<_>>();
        actual.sort_unstable();
        assert_eq!(actual,ids);
        for g in &out.groups { assert!(g.members.contains(&g.representative)); }
        out
    }

    #[test]
    fn airport_eltsovka_preview_with_synthetic_territory() {
        // The SFO log supplies the union of 11 airport polygons, NOT the
        // individual rectangles. Use one synthetic territory rectangle with
        // those bounds and the exact printed point/infrastructure bounds.
        // This is a regression of the attachment rules, not a test of the map.
        let mut entries = vec![entry(Kind::Polygon,0x07,
            [82.986581,55.068283,83.017845,55.111542].map(units))];
        for (lat,lon,level,bits) in [
            (55.086823,83.003082,4,18), (55.087509,83.003082,3,19),
            (55.087509,83.003254,2,21), (55.087445,83.003168,0,24),
        ] {
            let (x,y)=(units(lon),units(lat));
            let mut e=entry(Kind::Point,0x2f04,[x,y,x,y]); e.level=level; e.bits=bits;
            entries.push(e);
        }
        for b in [
            [82.986581,55.071073,82.990723,55.078583],
            [82.990551,55.070150,82.990723,55.070343],
            [82.988899,55.078583,82.990723,55.081673],
            [82.990723,55.068498,83.003619,55.078583],
            [82.990723,55.078583,83.016536,55.099182],
            [83.002546,55.099182,83.007202,55.108023],
            [83.007202,55.099182,83.017824,55.111284],
            [83.002567,55.099182,83.017845,55.111284],
            [82.986603,55.071030,82.990723,55.081673],
            [82.990723,55.068455,83.016472,55.099182],
        ] { entries.push(entry(Kind::Polygon,0x04,b.map(units))); }
        entries.push(entry(Kind::Line,0x10f12,[82.986581,55.068498,83.017824,55.111284].map(units)));
        let out=transport_groups(entries);
        assert_eq!(out.groups.len(),1);
        assert_eq!(out.groups[0].members.len(),16);
        assert_eq!(out.groups[0].representative,4); // finest airport label
        assert_eq!(out.statistics.other.transport.airport_associated_infrastructure,11);
        assert_eq!(out.statistics.other.transport.airport_groups,1);
    }

    #[test]
    fn airport_attachments_use_original_territory_and_preserve_unrelated_features() {
        let a=entry(Kind::Polygon,0x07,[0,0,100,100]);
        let b=entry(Kind::Polygon,0x07,[100,0,200,100]);
        let label=entry(Kind::Point,0x2f04,[50,50,50,50]);
        let runway=entry(Kind::Line,0x27,[30,40,170,60]);
        let fence=entry(Kind::Line,0x10f12,[-10,-10,210,110]);
        let building=entry(Kind::Polygon,0x13,[10,10,20,20]);
        let zone=entry(Kind::Polygon,0x04,[200,10,275,90]);
        // Close to the attached zone but too far from the original territory.
        let other_zone=entry(Kind::Polygon,0x04,[275,10,350,90]);
        let oversized=entry(Kind::Polygon,0x04,[0,0,500,500]);
        let mut other_name=building; other_name.name_id=1;
        let bridge=entry(Kind::Line,0x10f16,[10,10,20,20]);
        let water=entry(Kind::Line,0x18,[10,10,20,20]);
        let out=transport_groups(vec![a,b,label,runway,fence,building,zone,other_zone,oversized,other_name,bridge,water]);
        assert_eq!(out.groups.len(),6);
        assert_eq!(out.groups[0].members,vec![0,1,2,3,4,5,6]);
        assert_eq!(out.groups[0].representative,2);
        assert_eq!(out.statistics.other.transport.airport_associated_infrastructure,3);
        let no_territory=transport_groups(vec![label,fence,building,zone]);
        assert_eq!(no_territory.groups.len(),4);
        let no_label=transport_groups(vec![a,building,fence]);
        assert_eq!(no_label.groups[0].representative,0);
        // The infrastructure remains searchable on its own with raw-category filtering.
        assert_eq!(transport_groups(vec![fence,building,zone]).groups.len(),3);
    }

    #[test]
    fn distinct_airports_and_ambiguous_attachment_stay_separate() {
        let a=entry(Kind::Polygon,0x07,[0,0,100,100]);
        let b=entry(Kind::Polygon,0x07,[180,0,280,100]);
        let label=entry(Kind::Point,0x2f04,[140,50,140,50]);
        let fence=entry(Kind::Line,0x10f12,[130,40,150,60]);
        let out=transport_groups(vec![a,b,label,fence]);
        assert_eq!(out.groups.len(),4);
        assert_eq!(out.statistics.other.transport.ambiguous_assignments,2);
        assert_eq!(out.statistics.other.transport.airport_groups,3);
        assert_eq!(out.statistics.other.transport.airport_associated_infrastructure,0);
        let label=entry(Kind::Point,0x2f04,[0,0,0,0]);
        let near=entry(Kind::Point,0x2f04,[80,0,80,0]);
        let far=entry(Kind::Point,0x2f04,[500,0,500,0]);
        let out=transport_groups(vec![label,near,far]);
        assert_eq!(out.groups.len(),2);
        assert_eq!(out.groups[0].members,vec![0,1]);
    }

    #[test]
    fn transport_wraps_longitude_and_respects_limits() {
        let a=entry(Kind::Point,0x11606,[8_388_600,0,8_388_600,0]);
        let b=entry(Kind::Point,0x11607,[-8_388_600,0,-8_388_600,0]);
        assert_eq!(all_groups(vec![a,b]).groups.len(),1);
        let area=entry(Kind::Polygon,0x07,[8_388_500,-50,8_388_700,50]);
        let label=entry(Kind::Point,0x2f04,[-8_388_600,0,-8_388_600,0]);
        let fence=entry(Kind::Line,0x10f12,[-8_388_650,-40,-8_388_550,40]);
        let out=transport_groups(vec![area,label,fence]);
        assert_eq!(out.groups.len(),1);
        assert_eq!(out.groups[0].representative,1);
        let out=transport_groups(vec![a;MAX_NAME_MATCHES+1]);
        assert_eq!(out.groups.len(),MAX_NAME_MATCHES+1);
        assert_eq!(out.statistics.other.limited_names,1);
        let out=transport_groups(vec![area;MAX_NAME_MATCHES+1]);
        assert_eq!(out.groups.len(),MAX_NAME_MATCHES+1);
        assert_eq!(out.statistics.other.limited_names,1);
    }

    #[test]
    fn standard_runway_polygon_still_groups_with_airport_label() {
        let area=entry(Kind::Polygon,0x0e,[0,0,100,100]);
        let label=entry(Kind::Point,0x2f04,[50,50,50,50]);
        let index=fixture(vec![area,label]);
        let out=group_matches(&index,&[0,1],MapFamily::Standard).unwrap();
        assert_eq!(out.groups.len(),1);
        assert_eq!(out.groups[0].representative,1);
    }

    #[test]
    fn generic_water_areas_are_contextual_not_globally_rivers() {
        let river = water([0,0,40000,100]);
        let area = entry(Kind::Polygon,0x3f,[40000,0,70000,100]);
        let label = entry(Kind::Point,0x650d,[50000,50,50000,50]);
        let lake = entry(Kind::Polygon,0x3f,[100000,1000,101000,2000]);
        let village = p(50000,50);
        let index = fixture(vec![river,area,label,lake,village]);
        let out = group_matches(&index,&[0,1,2,3,4],MapFamily::LizaAlert).unwrap();
        assert_eq!(out.groups.len(),3);
        assert_eq!(out.groups[0].members,vec![0,1,2]);
        assert_eq!(out.groups[0].representative,0);
        assert_eq!(out.groups[0].bounds,[0,0,70000,100]);
        assert_eq!(out.groups[1].members,vec![3]);
        assert_eq!(out.groups[2].members,vec![4]);
        assert_eq!(out.statistics.other.contextual_water_areas,1);
        assert_eq!(out.statistics.other.contextual_water_labels,1);
        let standard = group_matches(&index,&[0,1],MapFamily::Standard).unwrap();
        assert_eq!(standard.groups.len(),2);
    }

    #[test]
    fn repeated_road_name_above_old_limit_stays_geographically_separate() {
        let mut entries = Vec::new();
        for i in 0..300 {
            let y = i * 1000;
            entries.push(entry(Kind::Line,0x07,[0,y,100,y]));
            entries.push(entry(Kind::Line,0x06,[100,y,200,y]));
        }
        let out = all_groups(entries);
        assert_eq!(out.groups.len(),300);
        assert!(out.groups.iter().all(|g|g.members.len()==2));
        assert_eq!(out.statistics.other.limited_names,0);
        assert_eq!(out.statistics.other.limited_pair_names,0);
    }

    #[test]
    fn road_long_gap_requires_two_connected_chains_and_is_not_transitive() {
        let a = entry(Kind::Line,0x07,[0,0,100,0]);
        let b = entry(Kind::Line,0x06,[100,0,200,0]);
        let c = entry(Kind::Line,0x07,[230,0,300,0]); // 71.6 m
        let d = entry(Kind::Line,0x06,[300,0,400,0]);
        assert_eq!(all_groups(vec![a,b,c]).groups.len(),2);
        let out=all_groups(vec![a,b,c,d]);
        assert_eq!(out.groups.len(),1);
        assert_eq!(out.statistics.other.long_gap_links,1);
        let e=entry(Kind::Line,0x07,[430,0,500,0]);
        let f=entry(Kind::Line,0x06,[500,0,600,0]);
        let out=all_groups(vec![a,b,c,d,e,f]);
        assert_eq!(out.groups.len(),3);
        assert_eq!(out.statistics.other.long_gap_links,0);
    }

    #[test]
    fn same_type_infrastructure_shapes_but_not_buildings_or_other_types() {
        let a=entry(Kind::Polygon,0x0c,[0,0,100,100]);
        let b=entry(Kind::Polygon,0x0c,[100,0,200,100]);
        let c=entry(Kind::Polygon,0x0f,[0,0,100,100]);
        let building=entry(Kind::Polygon,0x13,[0,0,100,100]);
        let embankment=entry(Kind::Line,0x10107,[0,0,100,0]);
        let embankment2=entry(Kind::Line,0x10107,[100,0,200,0]);
        let out=all_groups(vec![a,b,c,building,building,embankment,embankment2]);
        assert_eq!(out.groups.len(),5);
        assert_eq!(out.groups[0].members,vec![0,1]);
        assert_eq!(out.groups[4].members,vec![5,6]);
    }

    #[test]
    fn dense_large_name_pair_limit_preserves_every_entry() {
        let n=1416; // n*(n-1)/2 exceeds MAX_PAIR_CHECKS
        let out=all_groups(vec![water([0,0,100,0]); n]);
        assert_eq!(out.statistics.other.limited_pair_names,1);
        assert_eq!(out.groups.len(),n);
    }


    #[test]
    fn forest_fragments_across_clearings_without_merging_distant_namesakes() {
        let forest = |b| entry(Kind::Polygon,0x50,b);
        let first = forest([0,0,100,100]);
        let second = entry(Kind::Polygon,0x15,[108,0,200,100]); // ~19 m gap
        let remote = forest([10000,0,10100,100]);
        let mut other_name = forest([0,0,100,100]); other_name.name_id = 1;
        let out = all_groups(vec![first,second,remote,other_name]);
        assert_eq!(out.groups.len(),3);
        assert_eq!(out.groups[0].members,vec![0,1]);
        assert_eq!(out.statistics.other.short_area_gap_links,1);
        assert_eq!(out.statistics.other.short_gap_links,0);
    }

    #[test]
    fn culverts_collect_per_river_not_per_name_or_enclosing_rectangle() {
        // Two independent rivers with the same name, and several distinct
        // culverts along each one. The second segment of the first river
        // overlaps the first one's edge, but the union contains empty space.
        let a = water([0,0,1000,0]);
        let b = water([1000,0,1000,1000]);
        let other_river = water([10000,0,11000,0]);
        let culvert = |x,y| entry(Kind::Line,0x11506,[x,y,x+1,y+1]);
        let mut wrong_name = culvert(200,0); wrong_name.name_id=1;
        let index = fixture(vec![a,b,other_river,culvert(100,0),culvert(1000,500),
            culvert(10100,0),culvert(10200,0),culvert(500,500),wrong_name]);
        let ids = (0..index.entries().len()).collect::<Vec<_>>();
        let out = group_matches(&index,&ids,MapFamily::LizaAlert).unwrap();
        let mut members = out.groups.iter().flat_map(|g|g.members.iter().copied()).collect::<Vec<_>>();
        members.sort_unstable(); assert_eq!(members,ids);
        assert_eq!(out.groups.len(),6);
        assert_eq!(out.statistics.culverts.collections,2);
        assert_eq!(out.statistics.culverts.collected,4);
        let collections = out.groups.iter().filter(|g|g.is_collection(&index,MapFamily::LizaAlert))
            .map(|g|g.members.clone()).collect::<Vec<_>>();
        assert_eq!(collections,vec![vec![3,4],vec![5,6]]);
        assert!(!out.groups[0].is_collection(&index,MapFamily::LizaAlert));
        assert!(out.groups.iter().any(|g|g.members==vec![7]));
        assert!(out.groups.iter().any(|g|g.members==vec![8]));
    }

    #[test]
    fn ambiguous_culverts_and_missing_rivers_stay_independent() {
        // The parallel rivers are ~143 m apart, so a culvert between
        // them could belong to either. Neither culvert gets guessed.
        let a = water([0,0,1000,0]);
        let b = water([0,60,1000,60]);
        let c = entry(Kind::Line,0x11506,[100,30,101,31]);
        let d = entry(Kind::Line,0x11506,[300,30,301,31]);
        let out = all_groups(vec![a,b,c,d]);
        assert_eq!(out.groups.len(),4);
        assert_eq!(out.statistics.culverts.ambiguous,2);
        assert_eq!(out.statistics.culverts.collections,0);
        let out = all_groups(vec![c,d]);
        assert_eq!(out.groups.len(),2);
        assert_eq!(out.statistics.culverts.collections,0);
    }

}
