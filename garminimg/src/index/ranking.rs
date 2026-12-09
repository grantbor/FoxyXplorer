//! Query-time ordering, independent of the persistent index and its builder.
//! A geographic score uses member rectangles, not reconstructed geometry.
use super::{Entry, SearchIndex, classification::{MapFamily, ObjectClass}, grouping::SearchGroup, normalize, search_key};
use crate::{Kind, degrees, display_label};
use std::{collections::BinaryHeap, io};

const EARTH_RADIUS_M: f64 = 6_371_008.8;

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum TextMatch { Exact, Prefix, Substring, Unmatched }
impl TextMatch {
    pub fn id(self) -> &'static str {
        match self { Self::Exact => "exact", Self::Prefix => "prefix", Self::Substring => "substring", Self::Unmatched => "unmatched" }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Visibility { Visible, Outside, Unspecified }
impl Visibility {
    pub fn id(self) -> &'static str {
        match self { Self::Visible => "visible", Self::Outside => "outside", Self::Unspecified => "unspecified" }
    }
}

// Longitude intervals are continuous; west/east need not be canonical.
#[derive(Debug, Clone, Copy)]
struct Rect { west: f64, south: f64, east: f64, north: f64 }
impl Rect {
    fn from_entry(e: &Entry) -> Self {
        if matches!(e.kind, Kind::Point | Kind::IndexedPoint) {
            let x = e.position.longitude();
            let y = e.position.latitude();
            Self { west:x, south:y, east:x, north:y }
        } else {
            let [west,south,east,north] = e.bounds.map(degrees);
            Self { west,south,east,north }
        }
    }
    fn middle_lon(self) -> f64 { (self.west+self.east)*0.5 }
    fn near(self, lon: f64) -> Self {
        let shift = ((lon-self.middle_lon())/360.0).round()*360.0;
        Self { west:self.west+shift, east:self.east+shift, ..self }
    }
    fn intersects(self, other: Self) -> bool {
        if self.south > other.north || other.south > self.north { return false; }
        if self.east-self.west >= 360.0 || other.east-other.west >= 360.0 { return true; }
        let r = other.near(self.middle_lon());
        [-360.0,0.0,360.0].into_iter().any(|shift|
            self.west <= r.east+shift && r.west+shift <= self.east)
    }
    fn distance(self, [lat,lon]: [f64;2]) -> f64 {
        // Nearest longitude on the cyclic interval, then the latitude on
        // that meridian maximizing the spherical dot product. Bounds are
        // only a proxy for the original shape (which is not in the index).
        let r = self.near(lon);
        let x = if r.east-r.west >= 360.0 { lon } else { lon.clamp(r.west,r.east) };
        if x == lon && (r.south..=r.north).contains(&lat) { return 0.0; }
        let delta = wrapped_delta(x-lon).to_radians();
        let phi = lat.to_radians();
        let candidate = phi.sin().atan2(phi.cos()*delta.cos()).to_degrees();
        let distance = |y| great_circle([lat,lon],[y,x]);
        if (r.south..=r.north).contains(&candidate) { distance(candidate) }
        else { distance(r.south).min(distance(r.north)) }
    }
}

fn wrapped_delta(delta: f64) -> f64 { (delta+180.0).rem_euclid(360.0)-180.0 }
fn great_circle(a: [f64;2], b: [f64;2]) -> f64 {
    let (a_lat,b_lat) = (a[0].to_radians(),b[0].to_radians());
    let dlat = (b_lat-a_lat)*0.5;
    let dlon = wrapped_delta(b[1]-a[1]).to_radians()*0.5;
    let h = dlat.sin().powi(2) + a_lat.cos()*b_lat.cos()*dlon.sin().powi(2);
    2.0*EARTH_RADIUS_M*h.clamp(0.0,1.0).sqrt().asin()
}
fn mm(m: f64) -> u64 { (m*1000.0).round() as u64 }

/// Coordinates in degrees, [latitude, longitude] and [south, west, north, east].
/// A west value greater than east denotes a viewport crossing the antimeridian.
/// If only the viewport is supplied, use its geographic midpoint. An explicit
/// center (e.g. the map projection's actual screen center) takes precedence.
#[derive(Debug, Clone, Copy, Default)]
pub struct RankContext { center: Option<[f64;2]>, viewport: Option<Rect> }
impl RankContext {
    pub fn new(center: Option<[f64;2]>, viewport: Option<[f64;4]>) -> io::Result<Self> {
        let valid_lat = |v: f64| (-90.0..=90.0).contains(&v);
        let valid_lon = |v: f64| (-180.0..=180.0).contains(&v);
        let invalid = |msg| io::Error::new(io::ErrorKind::InvalidInput,msg);
        if center.is_some_and(|[lat,lon]| !valid_lat(lat) || !valid_lon(lon)) {
            return Err(invalid("ranking center must be finite latitude/longitude in degrees"));
        }
        let viewport = if let Some([south,west,north,east]) = viewport {
            if !valid_lat(south) || !valid_lat(north) || !valid_lon(west) || !valid_lon(east) || south >= north {
                return Err(invalid("invalid ranking viewport (south west north east)"));
            }
            let east = if east < west { east+360.0 } else { east };
            if east <= west { return Err(invalid("ranking viewport must have positive longitude span")); }
            Some(Rect { west,south,east,north })
        } else { None };
        let center = center.or_else(|| viewport.map(|r| [(r.south+r.north)*0.5, wrapped_delta(r.middle_lon())]));
        Ok(Self { center, viewport })
    }
    pub fn center(self) -> Option<[f64;2]> { self.center }
    pub fn has_viewport(self) -> bool { self.viewport.is_some() }
}

/// Ascending order: textual match, visible first, distance to member bounds,
/// distance to the representative anchor, and original ID as stable tie break.
/// Distances are rounded to millimetres for total, deterministic ordering.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub struct RankKey {
    pub text: TextMatch,
    pub visibility: Visibility,
    distance_mm: Option<u64>,
    anchor_distance_mm: Option<u64>,
    pub entry_id: usize,
}
impl RankKey {
    pub fn distance_metres(self) -> Option<f64> { self.distance_mm.map(|v| v as f64/1000.0) }
}

/// A point the GUI can actually navigate to, as opposed to a lower bound
/// on the distance to a member rectangle. Coordinates are [lat, lon].
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct NavigationTarget {
    pub position: [f64;2],
    pub distance_metres: Option<f64>,
    pub visibility: Visibility,
}

/// Bound to one index and normalized query. Does not mutate the index or
/// filter by geography. Entry IDs and groups must belong to this index.
pub struct Ranker<'a> { index: &'a SearchIndex, query: String, context: RankContext }
impl<'a> Ranker<'a> {
    pub fn new(index: &'a SearchIndex, query: &str, context: RankContext) -> Self {
        Self { index, query:search_key(&normalize(&display_label(query))).into_owned(), context }
    }
    fn text(&self, e: &Entry) -> TextMatch {
        let name = &self.index.names()[e.name_id as usize].normalized;
        let score = |name: &str| {
            if self.query.is_empty() { TextMatch::Unmatched }
            else if name == self.query.as_str() { TextMatch::Exact }
            else if name.starts_with(self.query.as_str()) { TextMatch::Prefix }
            else if name.contains(self.query.as_str()) { TextMatch::Substring }
            else { TextMatch::Unmatched }
        };
        // Use the same query-only equivalence as matching_entry_ids.
        if self.query.contains(' ') { score(name).min(score(&search_key(name))) }
        else { score(name) }
    }
    fn include(&self, key: &mut RankKey, e: &Entry) {
        if self.context.center.is_none() && self.context.viewport.is_none() { return; }
        let rect = Rect::from_entry(e);
        if self.context.viewport.is_some_and(|view| view.intersects(rect)) {
            key.visibility = Visibility::Visible;
        }
        if let Some(center) = self.context.center {
            let distance = mm(rect.distance(center));
            key.distance_mm = Some(key.distance_mm.map_or(distance, |d| d.min(distance)));
        }
    }
    pub fn entry_key(&self, id: usize) -> RankKey {
        let e = &self.index.entries()[id];
        let mut key = RankKey { text:self.text(e),
            visibility:if self.context.has_viewport() { Visibility::Outside } else { Visibility::Unspecified },
            distance_mm:None,
            anchor_distance_mm:self.context.center.map(|c| mm(great_circle(c,[e.position.latitude(),e.position.longitude()]))),
            entry_id:id };
        self.include(&mut key,e);
        key
    }
    pub fn group_key(&self, group: &SearchGroup) -> RankKey {
        let mut key = self.entry_key(group.representative);
        // Do not rank the empty space inside the union rectangle as visible.
        for &id in &group.members {
            if id != group.representative {
                let e = &self.index.entries()[id];
                // A stop alias may match the query better than its display label.
                key.text = key.text.min(self.text(e));
                self.include(&mut key,e);
            }
        }
        key
    }
    /// Navigation to stored anchors only: this index does not contain
    /// full geometry. A line/polygon result chooses the closest retained
    /// anchor of the representative's geometry kind, not a point fabricated
    /// from a bounding box. Stop groups instead use the centre of their
    /// highest-precision platform positions. This is stable across LODs.
    pub fn navigation(&self, group: &SearchGroup, family: MapFamily) -> NavigationTarget {
        let entries = self.index.entries();
        let rep = &entries[group.representative];
        let position = |e: &Entry| [e.position.latitude(), e.position.longitude()];
        let mut target = position(rep);
        if rep.object_class(family) == ObjectClass::TransitStop && group.members.len() > 1 {
            let best_bits = group.members.iter().map(|&id| entries[id].bits).max().unwrap_or(rep.bits);
            let mut extent: Option<[f64;4]> = None;
            for &id in &group.members {
                let e = &entries[id];
                if e.bits != best_bits || !matches!(e.kind, Kind::Point | Kind::IndexedPoint) { continue; }
                let [lat,lon] = position(e);
                let lon = target[1] + wrapped_delta(lon-target[1]);
                extent = Some(match extent {
                    None => [lat,lon,lat,lon],
                    Some([s,w,n,e]) => [s.min(lat),w.min(lon),n.max(lat),e.max(lon)],
                });
            }
            if let Some([s,w,n,e]) = extent { target = [(s+n)*0.5,wrapped_delta((w+e)*0.5)]; }
        } else if matches!(rep.kind,Kind::Line | Kind::Polygon) {
            if let Some(center) = self.context.center {
                let mut best = great_circle(center,target);
                for &id in &group.members {
                    let e = &entries[id];
                    if e.kind != rep.kind { continue; }
                    let p = position(e);
                    let distance = great_circle(center,p);
                    if distance < best { target = p; best = distance; }
                }
            }
        }
        let [lat,lon] = target;
        let visibility = match self.context.viewport {
            None => Visibility::Unspecified,
            Some(view) if view.intersects(Rect { west:lon,south:lat,east:lon,north:lat }) => Visibility::Visible,
            Some(_) => Visibility::Outside,
        };
        NavigationTarget { position:target,
            distance_metres:self.context.center.map(|c| great_circle(c,target)), visibility }
    }
    /// Rank complete groups, retaining all original members and their bounds.
    pub fn rank_groups(&self, groups: &mut [SearchGroup]) {
        groups.sort_by_cached_key(|g| self.group_key(g));
    }
    /// For an ungrouped or very broad query, consider every filtered ID but
    /// keep only the best `limit` scores in memory. Never rank just a prefix.
    pub fn top_entries(&self, matches: impl IntoIterator<Item=usize>, limit: usize) -> Vec<RankKey> {
        if limit == 0 { return Vec::new(); }
        let mut heap = BinaryHeap::new();
        for id in matches {
            let key = self.entry_key(id);
            if heap.len() < limit { heap.push(key); }
            else if heap.peek().is_some_and(|worst| key < *worst) {
                heap.pop();
                heap.push(key);
            }
        }
        heap.into_sorted_vec()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use super::super::{Name, Statistics};
    use crate::Coord;

    fn units(d: f64) -> i32 { (d*16_777_216.0/360.0).round() as i32 }
    fn point(name_id: u32, lat: f64, lon: f64) -> Entry {
        let (x,y) = (units(lon),units(lat));
        Entry { name_id, section_id:0, position:Coord { lon:x,lat:y }, bounds:[x,y,x,y],
            type_code:0x900, kind:Kind::IndexedPoint, level:0,bits:24 }
    }
    fn area(name_id: u32, south: f64, west: f64, north: f64, east: f64) -> Entry {
        let mut e = point(name_id,south,west);
        e.kind=Kind::Polygon;
        e.bounds=[units(west),units(south),units(east),units(north)];
        e
    }
    fn fixture(entries: Vec<Entry>) -> SearchIndex {
        SearchIndex { names:["Ельцовка","Ельцовка (СНТ)","Нижняя Ельцовка","ЁЛКА"].into_iter()
            .map(|s| Name { text:s.into(),normalized:normalize(s) }).collect(), entries,
            sections:vec!["A.TRE".into()], statistics:Statistics::default() }
    }
    fn ids(keys: Vec<RankKey>) -> Vec<usize> { keys.into_iter().map(|k| k.entry_id).collect() }
    fn group(representative: usize, members: Vec<usize>, bounds: [i32;4]) -> SearchGroup {
        SearchGroup { representative,members,bounds }
    }
    #[test]
    fn relevance_before_geography_and_normalization() {
        let index=fixture(vec![point(2,0.0,0.0),point(1,0.0,0.0),point(0,40.0,40.0),point(3,0.0,0.0)]);
        let ctx=RankContext::new(Some([0.0,0.0]),Some([-1.0,-1.0,1.0,1.0])).unwrap();
        let r=Ranker::new(&index,"  ЕЛЬЦОВКА  ",ctx);
        assert_eq!(ids(r.top_entries([0,1,2],3)),vec![2,1,0]);
        assert_eq!(Ranker::new(&index,"елка",ctx).entry_key(3).text,TextMatch::Exact);
        assert_eq!(Ranker::new(&index," ",ctx).entry_key(3).text,TextMatch::Unmatched);
    }
    #[test]
    fn visible_first_then_distance_even_if_outside_is_closer() {
        let index=fixture(vec![point(0,0.11,0.0),point(0,0.0,0.9),point(0,0.0,0.2),point(0,0.0,2.0)]);
        let r=Ranker::new(&index,"ельцовка",RankContext::new(Some([0.0,0.0]),Some([-0.1,-1.0,0.1,1.0])).unwrap());
        assert_eq!(ids(r.top_entries(0..4,4)),vec![2,1,0,3]);
        assert_eq!(r.entry_key(0).visibility,Visibility::Outside);
        assert_eq!(r.entry_key(1).visibility,Visibility::Visible);
    }
    #[test]
    fn center_only_and_text_only() {
        let index=fixture(vec![point(0,0.0,5.0),point(0,0.0,1.0),point(0,0.0,1.0)]);
        let r=Ranker::new(&index,"ельцовка",RankContext::new(Some([0.0,0.0]),None).unwrap());
        assert_eq!(ids(r.top_entries([2,0,1],3)),vec![1,2,0]);
        assert_eq!(r.entry_key(1).visibility,Visibility::Unspecified);
        assert!((r.entry_key(1).distance_metres().unwrap()-111_195.0).abs()<2.0);
        let r=Ranker::new(&index,"ельцовка",RankContext::default());
        assert_eq!(ids(r.top_entries([2,1,0],3)),vec![0,1,2]);
        assert_eq!(r.entry_key(0).distance_metres(),None);
    }
    #[test]
    fn actual_member_rectangles_not_empty_union() {
        let index=fixture(vec![area(0,-2.0,-2.0,-1.0,-1.0),area(0,1.0,1.0,2.0,2.0),area(0,-0.5,-0.5,0.5,0.5)]);
        let r=Ranker::new(&index,"ельцовка",RankContext::new(None,Some([-0.1,-0.1,0.1,0.1])).unwrap());
        let mut groups=vec![group(0,vec![0,1],[units(-2.0),units(-2.0),units(2.0),units(2.0)]),group(2,vec![2],index.entries()[2].bounds)];
        assert_eq!(r.group_key(&groups[0]).visibility,Visibility::Outside);
        assert!(r.group_key(&groups[0]).distance_metres().unwrap()>100_000.0);
        assert_eq!(r.group_key(&groups[1]).distance_metres(),Some(0.0));
        r.rank_groups(&mut groups);
        assert_eq!(groups[0].representative,2);
        assert_eq!(groups[1].members,vec![0,1]);
    }
    #[test]
    fn nonrepresentative_member_can_make_group_visible() {
        let index=fixture(vec![point(0,0.0,3.0),area(0,-0.5,-0.5,0.5,0.5),point(0,0.0,0.2)]);
        let r=Ranker::new(&index,"ельцовка",RankContext::new(None,Some([-0.1,-0.1,0.1,0.1])).unwrap());
        let g=group(0,vec![0,1],[units(-0.5),units(-0.5),units(3.0),units(0.5)]);
        assert_eq!(r.group_key(&g).visibility,Visibility::Visible);
        assert_eq!(r.group_key(&g).distance_metres(),Some(0.0));
        assert!(r.group_key(&g)<r.entry_key(2));
    }
    #[test]
    fn dateline_viewport_and_continuous_bounds() {
        let index=fixture(vec![point(0,0.0,-179.9),point(0,0.0,0.0),area(0,-0.5,179.5,0.5,180.5)]);
        let ctx=RankContext::new(None,Some([-1.0,179.0,1.0,-179.0])).unwrap();
        assert_eq!(ctx.center(),Some([0.0,-180.0]));
        let r=Ranker::new(&index,"ельцовка",ctx);
        assert_eq!(ids(r.top_entries(0..3,3)),vec![2,0,1]);
        assert_eq!(r.entry_key(2).distance_metres(),Some(0.0));
        assert_eq!(r.entry_key(0).visibility,Visibility::Visible);
        assert_eq!(r.entry_key(1).visibility,Visibility::Outside);
        let ctx=RankContext::new(None,Some([-90.0,-180.0,90.0,180.0])).unwrap();
        let r=Ranker::new(&index,"ельцовка",ctx);
        assert!((0..3).all(|id| r.entry_key(id).visibility==Visibility::Visible));
    }
    #[test]
    fn top_k_checks_late_matches_and_agrees_with_full_sort() {
        let mut entries=vec![point(2,0.0,0.0);1200];
        entries.push(point(0,10.0,10.0));
        entries.push(point(0,0.0,1.0));
        let index=fixture(entries);
        let r=Ranker::new(&index,"ельцовка",RankContext::new(Some([0.0,0.0]),None).unwrap());
        let full=r.top_entries(0..1202,1202);
        assert_eq!(r.top_entries(0..1202,2).as_slice(),&full[..2]);
        assert_eq!(ids(r.top_entries(0..1202,2)),vec![1201,1200]);
        assert!(r.top_entries(0..1202,0).is_empty());
    }
    #[test]
    fn eltsovka_centers_reorder_equal_names_without_losing_groups() {
        // Representative coordinates from the stage-7.1 SFO output. This
        // fixture checks ordering, not reconstruction of their member shapes.
        let index=fixture(vec![point(0,51.907783,82.392161),point(0,51.961362,83.199034),
            point(0,53.252428,86.264176),point(0,53.058450,85.127714),
            point(1,55.067811,82.816465),point(2,54.888961,83.088892)]);
        let mut groups: Vec<_> = (0..6).map(|id| group(id,vec![id],index.entries()[id].bounds)).collect();
        let ctx=RankContext::new(Some([51.907783,82.392161]),Some([51.88,82.35,51.94,82.45])).unwrap();
        Ranker::new(&index,"ельцовка",ctx).rank_groups(&mut groups);
        assert_eq!(groups[0].representative,0);
        let ctx=RankContext::new(Some([51.961362,83.199034]),Some([51.93,83.16,51.99,83.23])).unwrap();
        Ranker::new(&index,"ельцовка",ctx).rank_groups(&mut groups);
        assert_eq!(groups[0].representative,1);
        let ctx=RankContext::new(Some([55.067811,82.816465]),Some([55.0,82.7,55.15,82.9])).unwrap();
        Ranker::new(&index,"ельцовка",ctx).rank_groups(&mut groups);
        assert!(groups[..4].iter().all(|g| g.representative < 4));
        assert_eq!(groups[4].representative,4);
        assert_eq!(groups[5].representative,5);
        let mut ids: Vec<_> = groups.iter().flat_map(|g| g.members.iter().copied()).collect();
        ids.sort_unstable();
        assert_eq!(ids,vec![0,1,2,3,4,5]);
    }
    #[test]
    fn dash_variants_match_and_rank_identically_without_changing_dictionary() {
        let mut index = fixture(vec![point(0,0.0,0.0),point(1,0.0,0.0)]);
        index.names[0] = Name {text:"Ельцовка — Новокаменка — Бедреп".into(),normalized:"ельцовка — новокаменка — бедреп".into()};
        index.names[1] = Name {text:"Ельцовка".into(),normalized:"ельцовка".into()};
        for query in ["ельцовка-новокаменка","ельцовка - новокаменка","Ельцовка — Новокаменка","ельцовка новокаменка"] {
            assert_eq!(index.matching_entry_ids(query).collect::<Vec<_>>(),vec![0]);
            assert_eq!(Ranker::new(&index,query,RankContext::default()).entry_key(0).text,TextMatch::Prefix);
        }
        assert_eq!(Ranker::new(&index,"ельцовка-новокаменка-бедреп",RankContext::default()).entry_key(0).text,TextMatch::Exact);
        assert_eq!(index.names[0].normalized,"ельцовка — новокаменка — бедреп");
    }
    #[test]
    fn navigation_uses_retained_point_not_empty_bounding_box() {
        let mut a=area(0,-2.0,-2.0,2.0,2.0); a.kind=Kind::Line;
        let mut b=area(0,0.3,0.3,0.5,0.5); b.kind=Kind::Line;
        let index=fixture(vec![a,b]);
        let ctx=RankContext::new(Some([0.0,0.0]),Some([-0.1,-0.1,0.1,0.1])).unwrap();
        let r=Ranker::new(&index,"ельцовка",ctx);
        let g=group(0,vec![0,1],a.bounds);
        assert_eq!(r.group_key(&g).distance_metres(),Some(0.0));
        let nav=r.navigation(&g,MapFamily::LizaAlert);
        assert_eq!(nav.position,[b.position.latitude(),b.position.longitude()]);
        assert!(nav.distance_metres.unwrap()>40_000.0);
        assert_eq!(nav.visibility,Visibility::Outside);
    }
    #[test]
    fn context_rejects_bad_coordinates() {
        for center in [[f64::NAN,0.0],[0.0,f64::INFINITY],[91.0,0.0],[0.0,181.0]] {
            assert!(RankContext::new(Some(center),None).is_err());
        }
        for view in [[1.0,0.0,0.0,1.0],[-1.0,0.0,1.0,0.0],[-1.0,180.0,1.0,-180.0],[-91.0,0.0,1.0,1.0],[0.0,f64::NAN,1.0,1.0]] {
            assert!(RankContext::new(None,Some(view)).is_err());
        }
        let ctx=RankContext::new(Some([1.0,1.0]),Some([-2.0,-2.0,2.0,2.0])).unwrap();
        assert_eq!(ctx.center(),Some([1.0,1.0]));
    }
}
