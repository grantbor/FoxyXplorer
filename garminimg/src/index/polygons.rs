//! Conservative section-local polygon assembly for the experimental index.
//! Exact straight clipping seams, not proximity or bounding box overlap,
//! justify joining. No holes, islands, antimeridian unions, or fuzzy seams.
use super::{check_cancelled, DedupStatistics, Entry, PolygonStatistics, bounds, dedup::SectionGeometry};
use std::{io, sync::atomic::AtomicBool};
use crate::{Bounds, Coord};
use std::{collections::{BTreeMap, BTreeSet}, time::Instant};

const MAX_LEVEL_GROUP: usize = 2048;
const MAX_GROUP_VERTICES: usize = 65_536;
const MAX_RING_VERTICES: usize = 1024;
const MAX_WORK: usize = 2_000_000;
const MAX_SAMPLES: usize = 32_768;

type Point = (i32, i32);
type Edge = (Point, Point);
fn point(p: Coord) -> Point { (p.lon, p.lat) }
fn coord(p: Point) -> Coord { Coord { lon: p.0, lat: p.1 } }
fn edge(a: Coord, b: Coord) -> Edge {
    let (a,b) = (point(a),point(b));
    if a < b { (a,b) } else { (b,a) }
}
fn ring_edges(v: &[Coord]) -> impl Iterator<Item=(Coord,Coord)> + '_ {
    v.iter().copied().zip(v.iter().copied().cycle().skip(1))
}
fn area2(v: &[Coord]) -> i128 {
    ring_edges(v).map(|(a,b)| i128::from(a.lon)*i128::from(b.lat)-i128::from(b.lon)*i128::from(a.lat)).sum()
}
fn cross(a: Coord, b: Coord, c: Coord) -> i128 {
    (i128::from(b.lon)-i128::from(a.lon))*(i128::from(c.lat)-i128::from(a.lat))-
    (i128::from(b.lat)-i128::from(a.lat))*(i128::from(c.lon)-i128::from(a.lon))
}
fn between(a: Coord, b: Coord, c: Coord) -> bool {
    b.lon >= a.lon.min(c.lon) && b.lon <= a.lon.max(c.lon) &&
    b.lat >= a.lat.min(c.lat) && b.lat <= a.lat.max(c.lat)
}
fn straight(a: Coord,b: Coord,c: Coord) -> bool { cross(a,b,c)==0 && between(a,b,c) }
fn canonical(b: [i32;4]) -> bool {
    b[0]>=-8_388_608 && b[2]<8_388_608 && i64::from(b[2])-i64::from(b[0])<8_388_608 &&
    b[1]>=-4_194_304 && b[3]<=4_194_304
}

/// Strip duplicate closing vertices and exactly collinear intermediate
/// vertices. Normalize winding, not the geographic position.
fn clean_ring(v: &[Coord]) -> Option<Vec<Coord>> {
    if v.len()>MAX_RING_VERTICES { return None; }
    let mut r = Vec::with_capacity(v.len());
    for &p in v {
        if r.last()==Some(&p) { continue; }
        while r.len()>=2 && straight(r[r.len()-2],r[r.len()-1],p) { r.pop(); }
        r.push(p);
    }
    if r.len()>1 && r.first()==r.last() { r.pop(); }
    // The cyclic start may be in the middle of a straight seam.
    let mut start=0;
    while r.len()-start>=3 {
        let n=r.len();
        if straight(r[n-2],r[n-1],r[start]) { r.pop(); }
        else if straight(r[n-1],r[start],r[start+1]) { start+=1; }
        else { break; }
    }
    drop(r.drain(..start));
    if r.len()<3 { return None; }
    let area=area2(&r);
    if area==0 { return None; }
    if area<0 { r.reverse(); }
    Some(r)
}

fn spend(work: &mut usize, amount: usize) -> Option<()> {
    *work=work.checked_sub(amount)?;
    Some(())
}
fn intersects(a: Coord,b: Coord,c: Coord,d: Coord) -> bool {
    let (ab_c,ab_d,cd_a,cd_b)=(cross(a,b,c),cross(a,b,d),cross(c,d,a),cross(c,d,b));
    (ab_c==0 && between(a,c,b)) || (ab_d==0 && between(a,d,b)) ||
    (cd_a==0 && between(c,a,d)) || (cd_b==0 && between(c,b,d)) ||
    (ab_c.signum()*ab_d.signum()<0 && cd_a.signum()*cd_b.signum()<0)
}
/// Reject self-intersection, touching nonadjacent edges, and backtracking.
/// The quadratic work is charged before entering the loop.
fn simple_ring(v: &[Coord], work: &mut usize) -> Option<bool> {
    let n=v.len();
    if n<3 { return Some(false); }
    if n>MAX_RING_VERTICES { return None; }
    spend(work,n*n)?;
    for i in 0..n {
        let (a,b,c)=(v[i],v[(i+1)%n],v[(i+2)%n]);
        if a==b || b==c || (cross(a,b,c)==0 && !between(a,b,c)) { return Some(false); }
        for j in i+2..n {
            if i==0 && j==n-1 { continue; }
            if intersects(a,b,v[j],v[(j+1)%n]) { return Some(false); }
        }
    }
    Some(area2(v)!=0)
}

#[derive(Default)]
pub(super) struct PolygonCollector {
    entries: Vec<Entry>,
    geometry: SectionGeometry,
    subdivisions: Vec<usize>,
    input_vertices: u64,
}
impl PolygonCollector {
    pub(super) fn record(&mut self, vertices: &[Coord], entries: &[Entry], subdivision: usize) {
        self.input_vertices+=vertices.len() as u64;
        self.geometry.record(vertices, entries.len());
        if self.geometry.exceeded() { self.subdivisions=Vec::new(); }
        else { self.subdivisions.resize(self.subdivisions.len()+entries.len(),subdivision); }
        self.entries.extend_from_slice(entries);
    }

    pub(super) fn finish(self, output: &mut Vec<Entry>, rectangles: &[Bounds],
        stats: &mut PolygonStatistics, dedup_stats: &mut DedupStatistics, cancel: Option<&AtomicBool>) -> io::Result<()> {
        check_cancelled(cancel)?;
        stats.input_vertices+=self.input_vertices;
        if self.geometry.exceeded() {
            stats.skipped_sections+=1;
            stats.skipped_associations+=self.entries.len() as u64;
            output.extend(self.entries);
            return Ok(());
        }
        let entries=&self.entries;
        let mut order: Vec<_>=(0..entries.len()).collect();
        let key=|i: usize| (entries[i].name_id,entries[i].type_code);
        let level=|i: usize| (entries[i].level,entries[i].bits);
        order.sort_unstable_by_key(|&i| (key(i),level(i),i));
        let mut offset=0;
        while offset<order.len() {
            check_cancelled(cancel)?;
            let end=offset+order[offset..].partition_point(|&i| key(i)==key(order[offset]));
            let group=&order[offset..end];
            if group.len()==1 { output.push(entries[group[0]]); }
            else {
                let mut joined=Vec::with_capacity(group.len());
                let mut shapes=SectionGeometry::default();
                let mut pos=0;
                while pos<group.len() {
                    check_cancelled(cancel)?;
                    let stop=pos+group[pos..].partition_point(|&i| level(i)==level(group[pos]));
                    self.join_level(&group[pos..stop],rectangles,&mut joined,&mut shapes,stats);
                    pos=stop;
                }
                let started=Instant::now();
                shapes.compact_polygons(&mut joined,dedup_stats,cancel)?;
                dedup_stats.matching_time+=started.elapsed();
                output.extend(joined);
            }
            offset=end;
        }
        check_cancelled(cancel)
    }

    /// Reproduce the same-level seam joins. The caller provides one name,
    /// type, section and level and compares the complete retained signature.
    pub(super) fn replay(&self, rectangles: &[Bounds]) -> Vec<(Entry,Vec<Coord>)> {
        if self.geometry.exceeded() { return Vec::new(); }
        let ids:Vec<_>=(0..self.entries.len()).collect();
        let mut joined=Vec::new(); let mut shapes=SectionGeometry::default();
        self.join_level(&ids,rectangles,&mut joined,&mut shapes,&mut PolygonStatistics::default());
        if shapes.exceeded() { return Vec::new(); }
        joined.into_iter().enumerate().map(|(i,e)|(e,shapes.vertices_for(i).to_vec())).collect()
    }

    fn keep(&self,i: usize, output: &mut Vec<Entry>, shapes: &mut SectionGeometry) {
        output.push(self.entries[i]);
        shapes.record(self.geometry.vertices_for(i),1);
    }

    fn join_level(&self, group: &[usize], rectangles: &[Bounds], output: &mut Vec<Entry>,
        shapes: &mut SectionGeometry, stats: &mut PolygonStatistics) {
        let keep_all=|output: &mut Vec<Entry>,shapes: &mut SectionGeometry| {
            for &i in group { self.keep(i,output,shapes); }
        };
        if group.len()==1 { keep_all(output,shapes); return; }
        // Bound both the seam map and the temporary ring copies. Aliases
        // are independent associations and never lose their names here.
        if group.len()>MAX_LEVEL_GROUP || group.iter().map(|&i| self.geometry.vertices_for(i).len()).sum::<usize>()>MAX_GROUP_VERTICES {
            stats.limited_groups+=1;
            stats.skipped_associations+=group.len() as u64;
            keep_all(output,shapes);
            return;
        }
        let mut rings=Vec::with_capacity(group.len());
        for &i in group {
            if !canonical(self.entries[i].bounds) || self.geometry.vertices_for(i).len()>MAX_RING_VERTICES {
                stats.limited_groups+=1;
                stats.skipped_associations+=group.len() as u64;
                keep_all(output,shapes);
                return;
            }
            let Some(r)=clean_ring(self.geometry.vertices_for(i)) else {
                stats.ambiguous_groups+=1;
                keep_all(output,shapes);
                return;
            };
            rings.push(r);
        }
        let mut seams: BTreeMap<Edge,Vec<(usize,bool)>>=BTreeMap::new();
        for (k,r) in rings.iter().enumerate() {
            let i=group[k];
            let entry=&self.entries[i];
            let rect=rectangles[self.subdivisions[i]];
            for (a,b) in ring_edges(r) {
                // The polygon must lie entirely to one side of the seam,
                // which must also be on its nominal subdivision boundary.
                if is_clipping_edge(a,b,entry.bounds,rect,entry.bits) {
                    seams.entry(edge(a,b)).or_default().push((k,point(a)<point(b)));
                }
            }
        }
        let mut parent: Vec<_>=(0..group.len()).collect();
        let mut approved=BTreeSet::new();
        for (e,owners) in seams {
            if owners.len()>2 {
                stats.ambiguous_groups+=1;
                keep_all(output,shapes);
                return;
            }
            let [(a,forward),(b,backward)]=owners.as_slice() else { continue; };
            if a==b || forward==backward || self.subdivisions[group[*a]]==self.subdivisions[group[*b]] { continue; }
            if !opposite_sides(e,self.entries[group[*a]].bounds,self.entries[group[*b]].bounds) { continue; }
            let (a,b)=(root(&mut parent,*a),root(&mut parent,*b));
            if a!=b { parent[a]=b; }
            approved.insert(e);
        }
        if approved.is_empty() { keep_all(output,shapes); return; }
        let mut components: BTreeMap<usize,Vec<usize>>=BTreeMap::new();
        for i in 0..group.len() { components.entry(root(&mut parent,i)).or_default().push(i); }
        let mut work=MAX_WORK;
        for component in components.values() {
            if component.len()==1 { self.keep(group[component[0]],output,shapes); continue; }
            match union_ring(&rings,component,&approved,&mut work) {
                Some(Some(r)) => {
                    let mut e=self.entries[group[component[0]]];
                    e.bounds=bounds(&r);
                    // Keep the original anchor on a real source boundary.
                    // No synthetic interior point or new polygon is exposed.
                    output.push(e);
                    shapes.record(&r,1);
                    stats.removed+=(component.len()-1) as u64;
                    stats.merged_components+=1;
                },
                failed => {
                    if failed.is_none() {
                        stats.limited_groups+=1;
                        stats.skipped_associations+=component.len() as u64;
                    } else { stats.rejected_components+=1; }
                    for &k in component { self.keep(group[k],output,shapes); }
                },
            }
        }
    }
}

fn root(parent: &mut [usize], mut i: usize) -> usize {
    while parent[i]!=i {
        let p=parent[i];
        parent[i]=parent[p];
        i=parent[i];
    }
    i
}
fn is_clipping_edge(a: Coord,b: Coord,bb: [i32;4],r: Bounds,bits: u8) -> bool {
    let tol=(1i64<<24u8.saturating_sub(bits).min(15)).min(64);
    let near=|x: i32,y: i32| (i64::from(x)-i64::from(y)).abs()<=tol;
    let within=|x: i32,lo: i32,hi: i32| i64::from(x)>=i64::from(lo)-tol && i64::from(x)<=i64::from(hi)+tol;
    if a.lon==b.lon && a.lat!=b.lat {
        (a.lon==bb[0] && near(a.lon,r.west) || a.lon==bb[2] && near(a.lon,r.east)) &&
        within(a.lat,r.south,r.north) && within(b.lat,r.south,r.north)
    } else if a.lat==b.lat && a.lon!=b.lon {
        (a.lat==bb[1] && near(a.lat,r.south) || a.lat==bb[3] && near(a.lat,r.north)) &&
        within(a.lon,r.west,r.east) && within(b.lon,r.west,r.east)
    } else { false }
}
fn opposite_sides(e: Edge,a: [i32;4],b: [i32;4]) -> bool {
    let ((x,y),(xx,_))=e;
    if x==xx { a[2]==x && b[0]==x || b[2]==x && a[0]==x }
    else { a[3]==y && b[1]==y || b[3]==y && a[1]==y }
}

/// Cancel only approved, oppositely directed seams. The remaining edges
/// must form one simple ring of exactly the sum of the fragment areas.
/// This is temporary comparison geometry, not a general polygon union.
fn union_ring(rings: &[Vec<Coord>], component: &[usize], approved: &BTreeSet<Edge>,
    work: &mut usize) -> Option<Option<Vec<Coord>>> {
    let mut edges: BTreeMap<Edge,(Coord,Coord,bool)>=BTreeMap::new();
    let mut sum=0i128;
    for &k in component {
        let r=&rings[k];
        if !simple_ring(r,work)? { return Some(None); }
        sum+=area2(r);
        for (a,b) in ring_edges(r) {
            let e=edge(a,b);
            if let Some((first,last,canceled))=edges.get_mut(&e) {
                if *canceled || *first!=b || *last!=a || !approved.contains(&e) { return Some(None); }
                *canceled=true;
            } else { edges.insert(e,(a,b,false)); }
        }
    }
    let mut next=BTreeMap::new();
    let mut incoming=BTreeSet::new();
    for (a,b,canceled) in edges.into_values() {
        if canceled { continue; }
        if next.insert(point(a),point(b)).is_some() || !incoming.insert(point(b)) { return Some(None); }
    }
    if next.len()>MAX_RING_VERTICES { return None; }
    let Some(&first)=next.keys().next() else { return Some(None); };
    let mut p=first;
    let mut path=Vec::with_capacity(next.len());
    loop {
        path.push(coord(p));
        let Some(q)=next.remove(&p) else { return Some(None); };
        p=q;
        if p==first { break; }
    }
    if !next.is_empty() { return Some(None); } // holes or multiple rings
    let Some(path)=clean_ring(&path) else { return Some(None); };
    if area2(&path)!=sum || !simple_ring(&path,work)? { return Some(None); }
    Some(Some(path))
}

fn distance2(p: (f64,f64),a: Coord,b: Coord) -> f64 {
    let (x,y)=(p.0-f64::from(a.lon),p.1-f64::from(a.lat));
    let (dx,dy)=(f64::from(b.lon)-f64::from(a.lon),f64::from(b.lat)-f64::from(a.lat));
    let len=dx*dx+dy*dy;
    let t=if len==0.0 { 0.0 } else { ((x*dx+y*dy)/len).clamp(0.0,1.0) };
    (x-t*dx).powi(2)+(y-t*dy).powi(2)
}
fn xy(p: Coord) -> (f64,f64) { (f64::from(p.lon),f64::from(p.lat)) }

/// Bidirectional sampled boundary coverage. If both endpoints lie in the
/// same target segment's convex tolerance corridor, its whole segment is
/// covered; otherwise sample at no more than one radius apart.
fn covered(a: &[Coord],b: &[Coord],radius: i32,work: &mut usize) -> Option<bool> {
    let r2=f64::from(radius).powi(2);
    let mut samples=0usize;
    for (p,q) in ring_edges(a) {
        let (p,q)=(xy(p),xy(q));
        spend(work,b.len())?;
        if ring_edges(b).any(|(x,y)| distance2(p,x,y)<=r2 && distance2(q,x,y)<=r2) { continue; }
        let (dx,dy)=(q.0-p.0,q.1-p.1);
        let n=(dx.hypot(dy)/f64::from(radius)).ceil().max(2.0) as usize;
        if n>=MAX_SAMPLES-samples { return None; }
        samples+=n+1;
        for k in 0..=n {
            spend(work,b.len())?;
            let t=k as f64/n as f64;
            if !ring_edges(b).any(|(x,y)| distance2((p.0+t*dx,p.1+t*dy),x,y)<=r2) { return Some(false); }
        }
    }
    Some(true)
}

/// Additional inter-level match after the original strict comparison fails.
/// Name/type and unique match in both directions are checked by dedup.rs.
/// This is a conservative heuristic, not a feature ID or exact set equality.
pub(super) fn generalized_equivalent(coarse: &Entry,a: [i32;4],av: &[Coord],
    b: [i32;4],bv: &[Coord],work: &mut usize) -> Option<bool> {
    if !canonical(a) || !canonical(b) { return Some(false); }
    let thickness=|r: [i32;4]| (r[2]-r[0]).min(r[3]-r[1]);
    let radius=(2*(1i32<<24u8.saturating_sub(coarse.bits).min(15))).min(64).min(thickness(a).min(thickness(b))/8);
    if radius<1 || a.iter().zip(b).any(|(&x,y)| (x-y).abs()>radius) { return Some(false); }
    if av.len()>MAX_RING_VERTICES || bv.len()>MAX_RING_VERTICES { return None; }
    spend(work,av.len()+bv.len())?;
    let (Some(a),Some(b))=(clean_ring(av),clean_ring(bv)) else { return None; };
    let (aa,ba)=(area2(&a),area2(&b));
    if (aa-ba).abs()*10>aa.max(ba) { return Some(false); }
    if !simple_ring(&a,work)? || !simple_ring(&b,work)? { return None; }
    Some(covered(&a,&b,radius,work)? && covered(&b,&a,radius,work)?)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Kind;

    fn p(x:i32,y:i32)->Coord { coord((x,y)) }
    fn rect(x0:i32,y0:i32,x1:i32,y1:i32)->[Coord;4] { [p(x0,y0),p(x1,y0),p(x1,y1),p(x0,y1)] }
    fn subdivision(x0:i32,y0:i32,x1:i32,y1:i32)->Bounds { Bounds { west:x0,south:y0,east:x1,north:y1 } }
    fn entry(v:&[Coord], name:u32, code:u32, level:u8)->Entry {
        Entry { name_id:name,section_id:0,position:v[0],bounds:bounds(v),type_code:code,
            kind:Kind::Polygon,level,bits:24-2*level }
    }
    fn add(c:&mut PolygonCollector,v:&[Coord], name:u32,code:u32,level:u8,sub:usize) {
        c.record(v,&[entry(v,name,code,level)],sub);
    }
    fn finish(c:PolygonCollector,rects:&[Bounds])->(Vec<Entry>,PolygonStatistics,DedupStatistics) {
        let mut out=Vec::new(); let mut stats=PolygonStatistics::default(); let mut dedup=DedupStatistics::default();
        c.finish(&mut out,rects,&mut stats,&mut dedup,None).unwrap();
        (out,stats,dedup)
    }

    #[test]
    fn three_exact_seams_form_one_polygon_and_namesake_survives() {
        let mut c=PolygonCollector::default();
        let rects=[subdivision(0,0,100,100),subdivision(100,0,200,100),subdivision(200,0,300,100),subdivision(400,0,500,100)];
        let a=rect(0,0,100,100);
        // Reverse winding and extra collinear seam vertex.
        let b=[p(100,0),p(100,50),p(100,100),p(200,100),p(200,0),p(100,0)];
        add(&mut c,&a,0,3,0,0); add(&mut c,&b,0,3,0,1);
        add(&mut c,&rect(200,0,300,100),0,3,0,2);
        add(&mut c,&rect(400,0,500,100),0,3,0,3);
        let (out,s,d)=finish(c,&rects);
        assert_eq!(s.removed,2); assert_eq!(s.merged_components,1);
        assert_eq!(d.removed(),0); assert_eq!(out.len(),2);
        assert!(out.iter().any(|e|e.bounds==[0,0,300,100]));
        assert!(out.iter().any(|e|e.bounds==[400,0,500,100]));
    }

    #[test]
    fn joined_fine_boundary_can_replace_coarse_polygon() {
        let mut c=PolygonCollector::default();
        let rects=[subdivision(0,0,200,100),subdivision(0,0,100,100),subdivision(100,0,200,100)];
        add(&mut c,&rect(0,0,200,100),0,3,1,0);
        add(&mut c,&rect(0,0,100,100),0,3,0,1);
        add(&mut c,&rect(100,0,200,100),0,3,0,2);
        let (out,s,d)=finish(c,&rects);
        assert_eq!(s.removed,1); assert_eq!(d.polygons,1);
        assert_eq!(out.len(),1); assert_eq!(out[0].level,0);
        assert_eq!(out[0].bounds,[0,0,200,100]);
    }

    #[test]
    fn mere_contact_overlap_and_off_boundary_seams_do_not_join() {
        let a=rect(0,0,100,100);
        for (b,second_rect,second_sub) in [
            (rect(100,100,200,200),subdivision(100,100,200,200),1), // corner only
            (rect(50,0,150,100),subdivision(50,0,150,100),1), // overlap
            (rect(101,0,201,100),subdivision(101,0,201,100),1), // gap
            (rect(100,0,200,100),subdivision(90,0,200,100),1), // not subdivision boundary
            (rect(100,0,200,100),subdivision(100,0,200,100),0), // same subdivision
        ] {
            let mut c=PolygonCollector::default();
            add(&mut c,&a,0,3,0,0); add(&mut c,&b,0,3,0,second_sub);
            let (out,s,_)=finish(c,&[subdivision(0,0,100,100),second_rect]);
            assert_eq!(out.len(),2); assert_eq!(s.removed,0);
        }
    }

    #[test]
    fn competing_seam_preserves_all_and_aliases_remain_searchable() {
        let rects=[subdivision(0,0,100,100),subdivision(100,0,200,100)];
        let a=rect(0,0,100,100); let b=rect(100,0,200,100);
        let mut c=PolygonCollector::default();
        c.record(&a,&[entry(&a,0,3,0),entry(&a,1,3,0)],0);
        add(&mut c,&b,0,3,0,1); add(&mut c,&b,0,3,0,1);
        add(&mut c,&b,0,4,0,1);
        let (out,s,_)=finish(c,&rects);
        assert_eq!(out.len(),5); assert_eq!(s.removed,0); assert_eq!(s.ambiguous_groups,1);
        assert_eq!(out.iter().filter(|e|e.name_id==1).count(),1);
        let mut c=PolygonCollector::default();
        c.record(&a,&[entry(&a,0,3,0),entry(&a,1,3,0)],0);
        add(&mut c,&b,0,3,0,1);
        let (out,s,_)=finish(c,&rects);
        assert_eq!(out.len(),2); assert_eq!(s.removed,1);
        assert!(out.iter().any(|e|e.name_id==1 && e.bounds==[0,0,100,100]));
    }

    #[test]
    fn ring_with_hole_is_not_replaced_by_single_outline() {
        let mut c=PolygonCollector::default();
        let mut rects=Vec::new();
        for x in 0..3 { for y in 0..3 {
            if (x,y)==(1,1) { continue; }
            let (x,y)=(x*100,y*100);
            let i=rects.len(); rects.push(subdivision(x,y,x+100,y+100));
            add(&mut c,&rect(x,y,x+100,y+100),0,3,0,i);
        }}
        let (out,s,_)=finish(c,&rects);
        assert_eq!(out.len(),8); assert_eq!(s.removed,0); assert_eq!(s.rejected_components,1);
    }

    #[test]
    fn generalized_boundary_matches_small_bend_but_not_different_area() {
        let coarse=rect(0,0,200,100);
        let fine=[p(0,0),p(100,-5),p(200,0),p(200,100),p(0,100)];
        let other=[p(0,0),p(200,0),p(200,100),p(100,65),p(0,100)];
        let e=entry(&coarse,0,3,1);
        let mut work=MAX_WORK;
        assert_eq!(generalized_equivalent(&e,bounds(&coarse),&coarse,bounds(&fine),&fine,&mut work),Some(true));
        assert_eq!(generalized_equivalent(&e,bounds(&coarse),&coarse,bounds(&other),&other,&mut work),Some(false));
        let mut c=PolygonCollector::default();
        add(&mut c,&coarse,0,3,1,0); add(&mut c,&fine,0,3,0,0); add(&mut c,&other,0,3,0,0);
        let (out,_,d)=finish(c,&[subdivision(-10,-10,210,110)]);
        assert_eq!(d.generalized_polygons,1); assert_eq!(d.polygons,1); assert_eq!(out.len(),2);
    }

    #[test]
    fn generalized_boundary_requires_unique_match_and_respects_budget() {
        let coarse=rect(0,0,200,100);
        let a=[p(0,0),p(100,-5),p(200,0),p(200,100),p(0,100)];
        let b=[p(0,0),p(100,5),p(200,0),p(200,100),p(0,100)];
        let mut c=PolygonCollector::default();
        add(&mut c,&coarse,0,3,1,0); add(&mut c,&a,0,3,0,0); add(&mut c,&b,0,3,0,0);
        let (out,_,d)=finish(c,&[subdivision(-10,-10,210,110)]);
        assert_eq!(out.len(),3); assert_eq!(d.polygons,0); assert!(d.ambiguous>0);
        let mut work=0;
        assert_eq!(generalized_equivalent(&entry(&coarse,0,3,1),bounds(&coarse),&coarse,bounds(&a),&a,&mut work),None);
    }
}
