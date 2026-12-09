//! Live operational objects. Search snapshots share the existing immutable
//! Arcs; no track vertices are copied or placed in the IMG index.
use crate::domain::{AreaKind, Track, Waypoint};
use crate::util::{geo::{lonlat_of, merc_of}, search_text::{NameQuery, TextMatch}};
use std::sync::{Arc, Weak, atomic::{AtomicBool, Ordering}};

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) enum Kind { Waypoint, Track, Circle, Polygon }

#[derive(Debug)]
pub(crate) struct Hit {
    pub id: u64,
    pub kind: Kind,
    pub name: String,
    pub description: Option<String>,
    pub visible: bool,
    // Mercator coordinates, matching the ordinary session renderer.
    pub target: Option<(f64, f64)>,
    pub bounds: Option<[f64; 4]>,
    pub distance_metres: Option<f64>,
    // Name matches precede description-only matches; native spelling precedes
    // transliteration within each field. All session hits precede IMG hits.
    score: (bool, TextMatch),
}

impl Hit {
    pub fn can_fit(&self) -> bool {
        self.bounds.is_some_and(|[w,s,e,n]| w < e || s < n)
    }
}

/// Weak allocation identities detect replacement, edits (Arc::make_mut),
/// deletion, Undo and imports without keeping old session geometry alive.
/// Keeping the Weak prevents address reuse from masquerading as equality.
pub(super) struct Revision {
    tracks: Vec<Weak<Track>>,
    waypoints: Vec<Weak<Waypoint>>,
}

impl Revision {
    pub(super) fn new(tracks: &[Arc<Track>], waypoints: &[Arc<Waypoint>]) -> Self {
        Self { tracks: tracks.iter().map(Arc::downgrade).collect(),
            waypoints: waypoints.iter().map(Arc::downgrade).collect() }
    }
    pub(super) fn matches(&self, tracks: &[Arc<Track>], waypoints: &[Arc<Waypoint>]) -> bool {
        self.tracks.len() == tracks.len() && self.waypoints.len() == waypoints.len()
            && self.tracks.iter().zip(tracks).all(|(a,b)| a.as_ptr() == Arc::as_ptr(b))
            && self.waypoints.iter().zip(waypoints).all(|(a,b)| a.as_ptr() == Arc::as_ptr(b))
    }
}

#[derive(Default)]
pub(super) struct Snapshot {
    pub tracks: Vec<Arc<Track>>,
    pub waypoints: Vec<Arc<Waypoint>>,
}

fn check(cancel: &AtomicBool) -> Result<(), String> {
    if cancel.load(Ordering::Relaxed) { Err("search cancelled".into()) } else { Ok(()) }
}

fn project(lon: f64, lat: f64) -> Option<(f64,f64)> {
    if !lon.is_finite() || !(-90.0..=90.0).contains(&lat) { return None; }
    let (x,y) = merc_of(lon,lat.clamp(-85.05112878,85.05112878));
    (x.is_finite() && y.is_finite()).then_some((x,y))
}

fn nearest_on_segment(p: (f64,f64), a: (f64,f64), b: (f64,f64)) -> (f64,f64) {
    let (dx,dy) = (b.0-a.0,b.1-a.1);
    let length2 = dx*dx+dy*dy;
    let t = if length2.is_finite() && length2 > 0.0 {
        (((p.0-a.0)*dx+(p.1-a.1)*dy)/length2).clamp(0.0,1.0)
    } else { 0.0 };
    (a.0+t*dx,a.1+t*dy)
}

fn consider(center: (f64,f64), point: (f64,f64), best: &mut Option<((f64,f64),f64)>) {
    let distance = (point.0-center.0).hypot(point.1-center.1);
    if distance.is_finite() && best.as_ref().is_none_or(|(_,d)| distance < *d) {
        *best = Some((point,distance));
    }
}

/// Compute nearest position and extent from the actual in-memory geometry.
/// Never invent a segment across two disjoint GPS recordings or invalid fixes.
/// A valid circle uses its stored centre for the ordinary click. The extent
/// comes from the same contour that is displayed on the map.
fn geometry(track: &Track, center: (f64,f64), cancel: &AtomicBool)
    -> Result<(Option<(f64,f64)>,Option<[f64;4]>),String> {
    let mut bounds: Option<[f64;4]> = None;
    let mut best = None;
    for segment in &track.segments {
        check(cancel)?;
        let mut previous = None;
        for (i,p) in segment.points.iter().enumerate() {
            if i % 256 == 0 { check(cancel)?; }
            let Some(point) = project(p.lon,p.lat) else { previous=None; continue; };
            let (x,y) = point;
            let b = bounds.get_or_insert([x,y,x,y]);
            *b = [b[0].min(x),b[1].min(y),b[2].max(x),b[3].max(y)];
            consider(center,point,&mut best);
            if let Some(a) = previous {
                consider(center,nearest_on_segment(center,a,point),&mut best);
            }
            previous = Some(point);
        }
    }
    let mut target = best.map(|(point,_)| point);
    if let Some(AreaKind::Circle {center_lon,center_lat,..}) = &track.area {
        target = project(*center_lon,*center_lat).or(target);
    }
    Ok((target,bounds))
}

fn distance(center:(f64,f64), target:Option<(f64,f64)>) -> Option<f64> {
    let (lon,lat) = lonlat_of(center.0,center.1);
    let (x,y) = target?;
    let (target_lon,target_lat) = lonlat_of(x,y);
    let metres=crate::domain::haversine_m(lat,lon,target_lat,target_lon);
    metres.is_finite().then_some(metres)
}

fn match_fields(query:&NameQuery, name:&str, description:Option<&str>)
    -> Option<((bool,TextMatch),Option<String>)> {
    if let Some(rank) = query.rank(name) { return Some(((false,rank),None)); }
    let description = description?;
    let rank = query.rank(description)?;
    // Descriptions can be much longer than a title; keep result rows compact.
    let mut preview:String = description.chars().take(180).map(|c| if c.is_control() {' '} else {c}).collect();
    if description.chars().nth(180).is_some() { preview.push('\u{2026}'); }
    Some(((true,rank),Some(preview)))
}

impl Snapshot {
    pub(super) fn search(&self, query:&str, center:(f64,f64), cancel:&AtomicBool)
        -> Result<Vec<Hit>,String> {
        let query = NameQuery::new(query.trim());
        let mut hits=Vec::new();
        if query.is_empty() { return Ok(hits); }
        for point in &self.waypoints {
            check(cancel)?;
            let Some((score,description)) = match_fields(&query,&point.name,point.description.as_deref()) else {continue;};
            let target=project(point.lon,point.lat);
            hits.push(Hit { id:point.id,kind:Kind::Waypoint,name:point.name.clone(),description,
                visible:point.visible,target,bounds:None,distance_metres:distance(center,target),score });
        }
        for track in &self.tracks {
            check(cancel)?;
            let Some((score,description))=match_fields(&query,&track.name,Some(&track.props.description)) else {continue;};
            let kind=match &track.area {
                Some(AreaKind::Circle {..})=>Kind::Circle,
                Some(AreaKind::Polygon)=>Kind::Polygon,
                None=>Kind::Track,
            };
            let (target,bounds)=geometry(track,center,cancel)?;
            hits.push(Hit {id:track.id,kind,name:track.name.clone(),description,visible:track.visible,
                target,bounds,distance_metres:distance(center,target),score});
        }
        check(cancel)?;
        hits.sort_by(|a,b| a.score.cmp(&b.score)
            .then_with(|| a.distance_metres.unwrap_or(f64::INFINITY).total_cmp(&b.distance_metres.unwrap_or(f64::INFINITY)))
            .then_with(|| a.kind.cmp(&b.kind)).then_with(|| a.id.cmp(&b.id)));
        Ok(hits)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::domain::{FileSource, TrackPoint, TrackProps, TrackSegment};

    fn point(lon:f64,lat:f64)->TrackPoint {
        TrackPoint {lon,lat,ele:None,time:None,hdop:None,speed_m_s:None}
    }
    fn track(id:u64,name:&str,area:Option<AreaKind>,segments:Vec<Vec<TrackPoint>>)->Arc<Track> {
        Arc::new(Track {id,name:name.into(),color:[0,0,0],visible:true,
            segments:segments.into_iter().map(|points|TrackSegment{points}).collect(),
            source:FileSource::New,props:TrackProps::default(),area,needs_simplification:false,
            cached_points:0,cached_distance_m:0.0})
    }
    fn waypoint(id:u64,name:&str,desc:&str)->Arc<Waypoint> {
        Arc::new(Waypoint {id,name:name.into(),lon:83.0,lat:55.0,ele:None,time:None,
            symbol:None,description:Some(desc.into()),visible:false,source:FileSource::New,
            text_color:[0,0,0],bg_color:[255,255,255],category_code:None,azimuth:None,
            timezone_id:None,utc_offset_minutes:None})
    }

    #[test]
    fn searches_names_transliteration_and_descriptions_without_img() {
        let snapshot=Snapshot {tracks:vec![track(1,"20261208_Lisa2_Fantom",None,
            vec![vec![point(83.0,55.0)]])],waypoints:vec![waypoint(2,"P1","Фантом замечен"),
            waypoint(3,"Фантом","описание")]};
        let hits=snapshot.search("Фантом",merc_of(83.0,55.0),&AtomicBool::new(false)).unwrap();
        assert_eq!(hits.iter().map(|h|h.id).collect::<Vec<_>>(),vec![3,1,2]);
        assert!(hits[2].description.as_deref().unwrap().contains("Фантом"));
        assert!(!hits[2].visible);
    }
    #[test]
    fn same_name_different_objects_are_not_merged() {
        let snapshot=Snapshot {tracks:vec![track(1,"Зона",Some(AreaKind::Circle{center_lon:83.0,center_lat:55.0,radius_m:50.0}),vec![]),
            track(2,"Зона",Some(AreaKind::Polygon),vec![vec![point(83.1,55.0),point(83.2,55.0),point(83.2,55.1),point(83.1,55.0)]]),
            track(3,"Зона",None,vec![vec![point(83.0,55.0)]])],waypoints:vec![]};
        let hits=snapshot.search("зона",merc_of(83.0,55.0),&AtomicBool::new(false)).unwrap();
        assert_eq!(hits.len(),3);
        assert!(hits.iter().any(|h|h.kind==Kind::Circle && h.target==Some(merc_of(83.0,55.0))));
        assert!(hits.iter().any(|h|h.kind==Kind::Polygon && h.can_fit()));
        assert!(hits.iter().any(|h|h.kind==Kind::Track));
    }
    #[test]
    fn nearest_segment_not_just_vertex_and_no_invented_gap_link() {
        let center=merc_of(83.5,55.0);
        let cancel=AtomicBool::new(false);
        let continuous=track(1,"line",None,vec![vec![point(83.0,55.0),point(84.0,55.0)]]);
        let (target,bounds)=geometry(&continuous,center,&cancel).unwrap();
        assert!((target.unwrap().0-center.0).abs()<0.001);
        assert!(bounds.is_some());
        let split=track(2,"line",None,vec![vec![point(83.0,55.0)],vec![point(84.0,55.0)]]);
        let (target,_)=geometry(&split,center,&cancel).unwrap();
        assert!((target.unwrap().0-center.0).abs()>50_000.0);
        cancel.store(true,Ordering::Relaxed);
        assert!(geometry(&split,center,&cancel).is_err());
    }
    #[test]
    fn combined_results_cap_keeps_session_hits_and_rejects_stale_clicks() {
        use super::super::{DEBOUNCE,MAX_RESULTS,State,run};
        use garminimg::index::ranking::RankContext;
        use std::time::Instant;
        let points:Vec<_>=(0..125).map(|id|waypoint(id,"Фантом","описание")).collect();
        let now=Instant::now(); let mut state=State::default();
        state.sync_source(1,false,now);
        state.change("Фантом".into(),now);
        state.sync_session(&[],&points,now);
        let (revision,query,cancel)=state.begin(now+DEBOUNCE).unwrap();
        let results=run(None,Snapshot {tracks:vec![],waypoints:points.clone()},&query,
            RankContext::default(),merc_of(83.0,55.0),&cancel).unwrap();
        assert_eq!(results.total,125);
        assert_eq!(results.shown(),MAX_RESULTS);
        assert!(results.img_row(0).is_none());
        state.finish(revision,Ok(results));
        assert_eq!(state.current_session(revision,0).unwrap().id,0);
        state.sync_session(&[],&points[1..],now+DEBOUNCE);
        assert!(state.current_session(revision,0).is_none());
        assert!(state.wants_tick());
    }

    #[test]
    fn weak_revision_detects_edits_removal_and_replacement() {
        let mut tracks=vec![track(1,"before",None,vec![])];
        let revision=Revision::new(&tracks,&[]);
        assert!(revision.matches(&tracks,&[]));
        Arc::make_mut(&mut tracks[0]).name="after".into();
        assert!(!revision.matches(&tracks,&[]));
        let revision=Revision::new(&tracks,&[]);
        assert!(!revision.matches(&[],&[]));
        assert!(!revision.matches(&[track(1,"after",None,vec![])],&[]));
    }
}
