//! On-demand geometry recovery for the existing, compact version-1 index.
//! Replay the original same-level joins for the selected names/codes/levels.
//! Inter-level matching only deletes entries; it does not change survivors.
//! Match complete entry signatures, never merely a name or bounding overlap.
//! An unresolved/ambiguous signature fails the entire request rather than
//! silently highlighting a partial or guessed object.
use super::{Entry, SearchIndex, bounds, representative, check_cancelled, dedup::SectionGeometry,
    lines, polygons::PolygonCollector};
use crate::{Coord, Feature, Img, Kind, LabelRef, Labels, Tre, ExtendedRgn, display_label, invalid, unsupported};
use std::{collections::{BTreeMap, BTreeSet, HashMap}, io, sync::atomic::AtomicBool};

const MAX_CANDIDATE_VERTICES:usize=2_000_000;
const MAX_CANDIDATES:usize=100_000;
const MAX_OUTPUT_VERTICES:usize=300_000;

#[derive(Debug,Clone,PartialEq,Eq)]
pub struct Part { pub kind:Kind, pub vertices:Vec<Coord> }
#[derive(Debug)]
pub struct Geometry { pub parts:Vec<Part> }
impl Geometry {
    pub fn vertex_count(&self)->usize { self.parts.iter().map(|p|p.vertices.len()).sum() }
    /// Nearest point of the displayed Web Mercator curve (not an ellipsoidal
    /// geodesic). For an area, stay at the center when it is inside a ring.
    /// Prefer actual lines when both river outlines and centerlines exist.
    /// Returns [latitude, longitude] in degrees.
    pub fn nearest(&self, center:[f64;2], prefer_lines:bool)->Option<[f64;2]> {
        let line_only=prefer_lines && self.parts.iter().any(|p|p.kind==Kind::Line);
        let x=center[1]; let y=merc_y(center[0]);
        let mut best=None::<(f64,f64,f64)>;
        let mut consider=|px:f64,py:f64| {
            let distance=(px-x).hypot(py-y);
            if best.is_none_or(|b|distance<b.0) { best=Some((distance,px,py)); }
        };
        for part in &self.parts {
            if line_only && part.kind!=Kind::Line { continue; }
            let Some(first)=part.vertices.first() else {continue;};
            // Shift the continuous longitude interval as a whole, not each
            // vertex independently, so dateline-crossing paths stay intact.
            let shift=((x-first.longitude())/360.0).round()*360.0;
            let point=|p:Coord| (p.longitude()+shift,merc_y(p.latitude()));
            let (px,py)=point(*first);
            consider(px,py);
            let mut inside=false;
            let mut edge=|a:Coord,b:Coord| {
                let (ax,ay)=point(a); let (bx,by)=point(b);
                let (dx,dy)=(bx-ax,by-ay); let l2=dx*dx+dy*dy;
                let t=if l2>0.0 {(((x-ax)*dx+(y-ay)*dy)/l2).clamp(0.0,1.0)} else {0.0};
                consider(ax+t*dx,ay+t*dy);
                if (ay>y)!=(by>y) && x < ax+(y-ay)*(bx-ax)/(by-ay) {inside=!inside;}
            };
            for pair in part.vertices.windows(2) {edge(pair[0],pair[1]);}
            if part.kind==Kind::Polygon {
                edge(*part.vertices.last().unwrap(),*first);
                if inside {return Some(center);}
            }
        }
        best.map(|(_,x,y)| [((2.0*y.to_radians().exp().atan())-std::f64::consts::FRAC_PI_2).to_degrees(),
            (x+180.0).rem_euclid(360.0)-180.0])
    }
}
fn merc_y(lat:f64)->f64 {
    (std::f64::consts::FRAC_PI_4+lat.clamp(-85.05112878,85.05112878).to_radians()/2.0).tan().ln().to_degrees()
}
fn kind(k:Kind)->u8 {match k {Kind::Point=>0,Kind::IndexedPoint=>1,Kind::Line=>2,Kind::Polygon=>3}}
type Key=(u32,u32,u8,u8,u8);
fn key(e:&Entry)->Key {(e.name_id,e.type_code,kind(e.kind),e.level,e.bits)}
type Signature=(Key,u32,i32,i32,[i32;4]);
fn signature(e:&Entry)->Signature {(key(e),e.section_id,e.position.lon,e.position.lat,e.bounds)}

#[derive(Default)]
struct Candidate { entries:Vec<Entry>, geometry:SectionGeometry }
impl Candidate {
    fn add(&mut self,e:Entry,v:&[Coord]) {
        self.geometry.record(v,1); self.entries.push(e);
    }
}
struct Matches { wanted:BTreeMap<Signature,Option<Vec<Part>>>, ambiguous:BTreeSet<Signature>, vertices:usize }
impl Matches {
    fn offer(&mut self,e:&Entry,parts:Vec<Part>)->io::Result<()> {
        let sig=signature(e);
        let Some(slot)=self.wanted.get_mut(&sig) else {return Ok(());};
        if let Some(old)=slot {
            if *old!=parts {self.ambiguous.insert(sig);}
        } else {
            self.vertices+=parts.iter().map(|p|p.vertices.len()).sum::<usize>();
            if self.vertices>MAX_OUTPUT_VERTICES {return Err(unsupported("selected geometry vertex limit exceeded"));}
            *slot=Some(parts);
        }
        Ok(())
    }
    fn wants(&self,e:&Entry)->bool { self.wanted.contains_key(&signature(e)) }
}

/// The supplied reader must be the same IMG as the index. The caller verifies
/// its fingerprint before and after the read. No nominal TRE/subdivision
/// bounding-box filtering: such rectangles are not guaranteed to enclose
/// decoded geometry. Only irrelevant geometry kinds and precisions are skipped.
pub fn recover(img:&mut Img,index:&SearchIndex,members:&[usize],cancel:&AtomicBool)->io::Result<Geometry> {
    let mut matches=Matches{wanted:BTreeMap::new(),ambiguous:BTreeSet::new(),vertices:0};
    let mut names=HashMap::<&str,u32>::new();
    let mut line_keys=BTreeSet::<Key>::new();
    let mut polygon_keys=BTreeMap::<u32,BTreeSet<Key>>::new();
    for &id in members {
        check_cancelled(Some(cancel))?;
        let e=index.entries().get(id).ok_or_else(||invalid("invalid selected entry"))?;
        if !matches!(e.kind,Kind::Line|Kind::Polygon) {continue;}
        names.insert(&index.names()[e.name_id as usize].text,e.name_id);
        matches.wanted.insert(signature(e),None);
        if e.kind==Kind::Line {line_keys.insert(key(e));}
        else {polygon_keys.entry(e.section_id).or_default().insert(key(e));}
    }
    if matches.wanted.is_empty() {return Err(invalid("no selected shape"));}
    let line_levels:BTreeSet<_>=line_keys.iter().map(|k|(k.3,k.4)).collect();
    let mut lines=BTreeMap::<Key,Candidate>::new();
    let mut count=0usize; let mut vertices=0usize;
    for (section_id,name) in index.sections().iter().enumerate() {
        check_cancelled(Some(cancel))?;
        let section_id=section_id as u32;
        let polys=polygon_keys.get(&section_id);
        if line_keys.is_empty() && polys.is_none() {continue;}
        let poly_levels:BTreeSet<_>=polys.into_iter().flatten().map(|k|(k.3,k.4)).collect();
        let tre=Tre::read(img,name)?;
        let ext=ExtendedRgn::read(img,&tre)?;
        let labels=Labels::read(img,&tre)?;
        let mut polygons=BTreeMap::<Key,PolygonCollector>::new();
        for (i,s) in tre.subdivisions.iter().enumerate() {
            check_cancelled(Some(cancel))?;
            let line=line_levels.contains(&(s.level,s.bits));
            let poly=poly_levels.contains(&(s.level,s.bits));
            if !line && !poly {continue;}
            let mut process=|features:Vec<Feature>|->io::Result<()> {
                for f in features {
                    check_cancelled(Some(cancel))?;
                    if !(line && f.kind==Kind::Line || poly && f.kind==Kind::Polygon) || f.label==LabelRef::None {continue;}
                    let keys=if f.kind==Kind::Line {&line_keys} else {polys.unwrap()};
                    if !keys.iter().any(|k|k.1==f.type_code && k.3==s.level && k.4==s.bits) {continue;}
                    let mut seen=BTreeSet::new();
                    for raw in labels.resolve(f.label)? {
                        let text=display_label(&raw);
                        let Some(&name_id)=names.get(text.as_str()) else {continue;};
                        if !seen.insert(name_id) {continue;}
                        let k=(name_id,f.type_code,kind(f.kind),s.level,s.bits);
                        if !keys.contains(&k) {continue;}
                        count+=1; vertices+=f.vertices.len();
                        if count>MAX_CANDIDATES || vertices>MAX_CANDIDATE_VERTICES {
                            return Err(unsupported("geometry replay candidate limit exceeded"));
                        }
                        let e=Entry{name_id,section_id,position:representative(&f)?,bounds:bounds(&f.vertices),
                            type_code:f.type_code,kind:f.kind,level:s.level,bits:s.bits};
                        if matches.wants(&e) {
                            matches.offer(&e,vec![Part{kind:e.kind,vertices:f.vertices.clone()}])?;
                        }
                        if f.kind==Kind::Line {lines.entry(k).or_default().add(e,&f.vertices);}
                        else {polygons.entry(k).or_default().record(&f.vertices,&[e],i);}
                    }
                }
                Ok(())
            };
            process(tre.standard_features(img,i)?)?;
            process(ext.features(img,&tre,i)?)?;
        }
        if !polygons.is_empty() {
            let rects:Vec<_>=tre.subdivisions.iter().map(|s|s.bounds()).collect();
            for (_,collector) in polygons {
                check_cancelled(Some(cancel))?;
                for (e,v) in collector.replay(&rects) {
                    // Offer both raw and joined signatures: differing
                    // candidates for one retained entry are ambiguous.
                    if matches.wants(&e) {matches.offer(&e,vec![Part{kind:e.kind,vertices:v}])?;}
                }
            }
        }
    }
    for (_,candidate) in lines {
        check_cancelled(Some(cancel))?;
        for (e,owners) in lines::replay(&candidate.entries,&candidate.geometry) {
            if matches.wants(&e) {
                let parts=owners.into_iter().map(|id|Part{kind:Kind::Line,vertices:candidate.geometry.vertices_for(id).to_vec()}).collect();
                matches.offer(&e,parts)?;
            }
        }
    }
    check_cancelled(Some(cancel))?;
    let missing=matches.wanted.values().filter(|v|v.is_none()).count();
    if missing!=0 || !matches.ambiguous.is_empty() {
        return Err(invalid(format!("geometry replay: {missing} missing, {} ambiguous signatures",matches.ambiguous.len())));
    }
    Ok(Geometry{parts:matches.wanted.into_values().flatten().flatten().collect()})
}

#[cfg(test)]
mod tests {
    use super::*;
    fn c(x:f64,y:f64)->Coord {Coord{lon:(x*16_777_216.0/360.0).round() as i32,lat:(y*16_777_216.0/360.0).round() as i32}}
    #[test]
    fn replay_keeps_source_fragments_separate() {
        let v1=vec![Coord{lon:0,lat:0},Coord{lon:10,lat:0}];
        let v2=vec![Coord{lon:12,lat:0},Coord{lon:20,lat:0}];
        let entry=|v:&[Coord]| Entry{name_id:0,section_id:0,position:v[0],bounds:bounds(v),
            type_code:0x18,kind:Kind::Line,level:1,bits:22};
        let mut candidate=Candidate::default();
        candidate.add(entry(&v1),&v1); candidate.add(entry(&v2),&v2);
        let joined=lines::replay(&candidate.entries,&candidate.geometry);
        assert_eq!(joined.len(),1);
        let (e,owners)=&joined[0];
        assert_eq!(e.bounds,[0,0,20,0]);
        assert_eq!(owners.len(),2);
        assert_eq!(candidate.geometry.vertices_for(owners[0]).len(),2);
        assert_eq!(candidate.geometry.vertices_for(owners[1]).len(),2);
    }
    #[test]
    fn differing_shapes_with_identical_signature_are_ambiguous() {
        let v1=vec![Coord{lon:0,lat:0},Coord{lon:2,lat:2},Coord{lon:4,lat:0}];
        let v2=vec![Coord{lon:0,lat:0},Coord{lon:1,lat:0},Coord{lon:2,lat:2},Coord{lon:4,lat:0}];
        let e=Entry{name_id:0,section_id:0,position:v1[1],bounds:bounds(&v1),type_code:0x18,kind:Kind::Line,level:0,bits:24};
        let mut m=Matches{wanted:BTreeMap::from([(signature(&e),None)]),ambiguous:BTreeSet::new(),vertices:0};
        m.offer(&e,vec![Part{kind:Kind::Line,vertices:v1}]).unwrap();
        m.offer(&e,vec![Part{kind:Kind::Line,vertices:v2}]).unwrap();
        assert_eq!(m.ambiguous.len(),1);
    }
    #[test]
    fn nearest_is_on_segment_not_just_vertex() {
        let g=Geometry{parts:vec![Part{kind:Kind::Line,vertices:vec![c(82.,55.),c(84.,55.)]}]};
        let p=g.nearest([54.9,83.],true).unwrap();
        assert!((p[0]-55.).abs()<0.00002 && (p[1]-83.).abs()<0.00002);
    }
    #[test]
    fn disconnected_parts_have_no_artificial_bridge() {
        let g=Geometry{parts:vec![Part{kind:Kind::Line,vertices:vec![c(0.,0.),c(1.,0.)]},Part{kind:Kind::Line,vertices:vec![c(3.,0.),c(4.,0.)]}]};
        let p=g.nearest([0.,2.],true).unwrap(); assert!((p[1]-2.).abs()>0.99);
    }
    #[test]
    fn area_inside_and_closing_edge() {
        let g=Geometry{parts:vec![Part{kind:Kind::Polygon,vertices:vec![c(0.,0.),c(1.,0.),c(1.,1.),c(0.,1.)]}]};
        assert_eq!(g.nearest([0.5,0.5],false),Some([0.5,0.5]));
        let p=g.nearest([0.5,-0.5],false).unwrap(); assert!(p[1].abs()<0.00002);
    }
    #[test]
    fn antimeridian_line() {
        let g=Geometry{parts:vec![Part{kind:Kind::Line,vertices:vec![c(179.,0.),c(181.,0.)]}]};
        let p=g.nearest([0.1,-179.5],true).unwrap(); assert!((p[1]+179.5).abs()<0.00002);
    }
}
