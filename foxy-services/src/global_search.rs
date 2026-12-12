//! GUI-independent combined search and query lifecycle for clients with Garmin IMG support.
use crate::garmin_index::Ready;
pub use garminimg::{Kind as ImgKind, index::ranking::Visibility as ImgVisibility};
use foxy_core::map::{lonlat_of, merc_of, R};
pub use foxy_core::global_search::{CoordinateHit, MIN_CHARS, MAX_RESULTS, MARKER_TIME, fit_projected, session_objects};
use foxy_core::global_search::{MAX_CHARS, DEBOUNCE, sufficient};
use session_objects::{Hit, Revision, Snapshot};
use garminimg::index::{classification::MapFamily, grouping::{MAX_GROUPED_MATCHES, SearchGroup, group_matches}, ranking::{NavigationTarget, RankContext, RankKey, Ranker}};
use std::{sync::{Arc, atomic::{AtomicBool, Ordering}}, time::Instant};

#[derive(Debug)]
pub struct Row {
    pub group: SearchGroup,
    pub rank: RankKey,
    pub navigation: NavigationTarget,
    pub collection: bool,
}

#[derive(Debug)]
pub struct Results {
    pub coordinate: Option<CoordinateHit>,
    // Live session objects always occupy the prefix of the displayed list.
    // The following IMG rows retain their existing grouping/ranking rules.
    pub session_rows: Vec<Hit>,
    pub rows: Vec<Row>,
    pub total: usize,
    pub grouped: bool,
    pub family: MapFamily,
    pub img_error: bool,
}

impl Results {
    fn empty() -> Self {
        Self {coordinate:None,session_rows:Vec::new(),rows:Vec::new(),total:0,grouped:true,
            family:MapFamily::Standard,img_error:false}
    }
    pub fn for_coordinate(hit:CoordinateHit)->Self {
        Self {coordinate:Some(hit),total:1,..Self::empty()}
    }
    pub fn shown(&self) -> usize { (self.coordinate.is_some() as usize)+self.session_rows.len()+self.rows.len() }
    fn prepend_session(&mut self,mut hits:Vec<Hit>) {
        self.total+=hits.len();
        hits.truncate(MAX_RESULTS);
        self.rows.truncate(MAX_RESULTS-hits.len());
        self.session_rows=hits;
    }
    fn img_row(&self,row:usize)->Option<&Row> {
        self.rows.get(row.checked_sub(self.session_rows.len())?)
    }
}

/// Use the actual Mercator map canvas, not the whole window/sidebar. A
/// continuous interval may cross 180 degrees; a world-wide view stays global.
pub fn rank_context(cx: f64, cy: f64, scale: f64, size: (f64,f64)) -> RankContext {
    let (lon, lat) = lonlat_of(cx, cy);
    if !lon.is_finite() || !lat.is_finite() { return RankContext::default(); }
    let wrap = |v: f64| (v + 180.0).rem_euclid(360.0) - 180.0;
    let center = Some([lat.clamp(-90.0,90.0),wrap(lon)]);
    let mut viewport = None;
    if scale.is_finite() && scale > 0.0 && size.0.is_finite() && size.1.is_finite()
        && size.0 > 0.0 && size.1 > 0.0 {
        let dx = size.0 * scale / 2.0;
        let dy = size.1 * scale / 2.0;
        let (w,s) = lonlat_of(cx-dx,cy-dy);
        let (e,n) = lonlat_of(cx+dx,cy+dy);
        if [w,s,e,n].iter().all(|v| v.is_finite()) && s < n && w < e {
            let (w,e) = if dx >= std::f64::consts::PI * R { (-180.0,180.0) }
                else { (wrap(w),wrap(e)) };
            viewport = Some([s,w,n,e]);
        }
    }
    RankContext::new(center,viewport).or_else(|_| RankContext::new(center,None)).unwrap_or_default()
}

fn run_img(ready: &Ready, query: &str, context: RankContext, cancel: &AtomicBool) -> Result<Results, String> {
    let check = || if cancel.load(Ordering::Relaxed) { Err("search cancelled".to_owned()) } else { Ok(()) };
    check()?;
    let index = &ready.index;
    let family = ready.family;
    let mut ids = Vec::new();
    let mut associations = 0;
    for id in index.matching_entry_ids(query) {
        check()?;
        associations += 1;
        if ids.len() < MAX_GROUPED_MATCHES { ids.push(id); }
    }
    check()?;
    let ranker = Ranker::new(index,query,context);
    let grouped = associations <= MAX_GROUPED_MATCHES;
    let (mut rows,total): (Vec<Row>,usize) = if grouped {
        let mut groups = group_matches(index,&ids,family).map_err(|e| e.to_string())?.groups;
        check()?;
        let total = groups.len();
        ranker.rank_groups(&mut groups);
        let rows = groups.into_iter().take(MAX_RESULTS).map(|mut group| {
            let collection = group.is_collection(index, family);
            let rank = ranker.group_key(&group);
            if collection { group.members.sort_by_cached_key(|&id| ranker.entry_key(id)); }
            let navigation = ranker.navigation(&group,family);
            Row { rank, navigation, group, collection }
        }).collect();
        (rows,total)
    } else {
        // Never rank only the initial MAX_GROUPED_MATCHES IDs. For a broad
        // query the bounded heap sees every match, and grouping is deferred.
        drop(ids);
        let keys = ranker.top_entries(index.matching_entry_ids(query)
            .take_while(|_| !cancel.load(Ordering::Relaxed)),MAX_RESULTS);
        let rows = keys.into_iter().map(|rank| {
            let id = rank.entry_id;
            let group = SearchGroup { representative:id, members:vec![id], bounds:index.entries()[id].bounds };
            let navigation = ranker.navigation(&group,family);
            Row { rank, navigation, collection:false, group }
        }).collect();
        (rows,associations)
    };
    check()?;
    rows.sort_by_key(|row| row.rank);
    Ok(Results { coordinate:None,session_rows:Vec::new(),rows,total,grouped,family,img_error:false })
}

pub fn run(ready:Option<&Ready>,session:Snapshot,query:&str,context:RankContext,
    center:(f64,f64),cancel:&AtomicBool)->Result<Arc<Results>,String> {
    let hits=session.search(query,center,cancel)?;
    let mut results=match ready {
        Some(ready)=>match run_img(ready,query,context,cancel) {
            Ok(results)=>results,
            Err(error)=> {
                if cancel.load(Ordering::Relaxed) { return Err(error); }
                eprintln!("IMG query failed: {error}");
                Results {img_error:true,..Results::empty()}
            }
        },
        None=>Results::empty(),
    };
    if cancel.load(Ordering::Relaxed) {return Err("search cancelled".into());}
    results.prepend_session(hits);
    Ok(Arc::new(results))
}

/// Fit the retained continuous longitude/latitude envelope, not a guessed
/// curve. A large object may require a much smaller map scale than the
/// current view. Never impose the ordinary wheel-zoom limit on this action.
pub fn fit_object(bounds:[i32;4], viewport:(f64,f64)) -> Option<(f64,f64,f64)> {
    let [w,s,e,n] = bounds.map(garminimg::degrees);
    if !(w<=e && s<=n) || (w==e && s==n)
        || !viewport.0.is_finite() || !viewport.1.is_finite()
        || viewport.0<=0.0 || viewport.1<=0.0 { return None; }
    let (x0,y0)=merc_of(w,s.clamp(-85.05112878,85.05112878));
    let (x1,y1)=merc_of(e,n.clamp(-85.05112878,85.05112878));
    let (x,y,scale)=fit_projected([x0,y0,x1,y1],viewport)?;
    let world=2.0*std::f64::consts::PI*R;
    let x=(x+world*0.5).rem_euclid(world)-world*0.5;
    Some((x,y,scale))
}

// Only true collections expose independent member navigation. A technical
// representation list can still be inspected with the console diagnostic.
fn selection_target(group: &SearchGroup, collection: bool, member: Option<usize>) -> Option<usize> {
    match member {
        Some(id) if collection && group.members.contains(&id) => Some(id),
        None if !collection => Some(group.representative),
        _ => None,
    }
}

struct Running { revision: u64, cancel: Arc<AtomicBool> }

#[derive(Default)]
pub struct State {
    pub query: String,
    pub open: bool,
    pub revision: u64,
    source: Option<(u64,bool)>,
    session_revision: Option<Revision>,
    due: Option<Instant>,
    running: Option<Running>,
    pub results: Option<Arc<Results>>,
    pub error: bool,
    pub expanded: Option<usize>,
    pub marker: Option<(f64,f64,Instant)>, // lon, lat, expiry; never a waypoint
}

impl State {
    pub fn invalidate(&mut self, now: Instant) {
        self.revision = self.revision.wrapping_add(1);
        if let Some(job) = &self.running { job.cancel.store(true,Ordering::Relaxed); }
        // Retain the single worker slot until completion, including cancelled jobs.
        self.results = None;
        self.expanded = None;
        self.error = false;
        self.due = (self.open && sufficient(&self.query))
            .then_some(now+DEBOUNCE);
    }
    pub fn sync_source(&mut self, generation: u64, ready: bool, now: Instant) -> bool {
        if self.source == Some((generation,ready)) { return false; }
        self.source = Some((generation,ready));
        self.invalidate(now);
        self.marker.take().is_some()
    }
    pub fn sync_session(&mut self, tracks:&[Arc<foxy_core::domain::Track>],
        waypoints:&[Arc<foxy_core::domain::Waypoint>],now:Instant) {
        if !self.open || !sufficient(&self.query) { self.session_revision=None; return; }
        if self.session_revision.as_ref().is_some_and(|r|r.matches(tracks,waypoints)) {return;}
        self.session_revision=Some(Revision::new(tracks,waypoints));
        self.invalidate(now);
    }
    pub fn focus(&mut self, open: bool, now: Instant) {
        if open != self.open { self.open=open; self.invalidate(now); }
        if !open { self.session_revision=None; }
    }
    pub fn change(&mut self, query: String, now: Instant) {
        self.open = true;
        self.query = query.chars().take(MAX_CHARS).collect();
        self.invalidate(now);
    }
    pub fn begin(&mut self, now: Instant) -> Option<(u64,String,Arc<AtomicBool>)> {
        if self.running.is_some() || !self.open || !self.due.is_some_and(|due| now>=due) { return None; }
        self.due=None;
        let cancel=Arc::new(AtomicBool::new(false));
        self.running=Some(Running {revision:self.revision,cancel:cancel.clone()});
        Some((self.revision,self.query.clone(),cancel))
    }
    pub fn finish(&mut self, revision: u64, result: Result<Arc<Results>,String>) {
        if !self.running.as_ref().is_some_and(|job|job.revision==revision) { return; }
        self.running=None;
        if self.open && self.revision==revision {
            match result {
                Ok(results)=>self.results=Some(results),
                Err(error)=> { eprintln!("Global search: {error}"); self.error=true; }
            }
        }
    }
    /// True only for the worker owning the supplied revision.
    pub fn is_running(&self, revision:u64) -> bool {
        self.running.as_ref().is_some_and(|job|job.revision==revision)
    }
    pub fn wants_tick(&self) -> bool {
        self.due.is_some() && self.running.is_none()
    }
    pub fn current_row(&self, revision:u64, row:usize) -> Option<&Row> {
        if !self.open || self.revision!=revision { return None; }
        self.results.as_ref()?.img_row(row)
    }
    pub fn current_coordinate(&self,revision:u64,row:usize)->Option<CoordinateHit> {
        if !self.open || self.revision!=revision || row!=0 {return None;}
        self.results.as_ref()?.coordinate
    }
    pub fn current_session(&self,revision:u64,row:usize)->Option<&Hit> {
        if !self.open || self.revision!=revision {return None;}
        self.results.as_ref()?.session_rows.get(row)
    }
    pub fn toggle_collection(&mut self, revision:u64, row:usize) -> bool {
        if !self.current_row(revision,row).is_some_and(|r| r.collection) { return false; }
        self.expanded=(self.expanded!=Some(row)).then_some(row);
        true
    }
    pub fn target(&self, revision:u64, row:usize, member:Option<usize>) -> Option<usize> {
        let result=self.current_row(revision,row)?;
        selection_target(&result.group, result.collection, member)
    }
}
impl Drop for State {
    fn drop(&mut self) {
        if let Some(job)=&self.running { job.cancel.store(true,Ordering::Relaxed); }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn coordinate_query_has_one_row_and_rejects_stale_clicks() {
        let now=Instant::now(); let mut state=State::default();
        state.change("54 83".into(),now);
        let (revision,query,_)=state.begin(now+DEBOUNCE).unwrap();
        let hit=CoordinateHit::from_query(&query,None,0.0,(0.0,0.0)).unwrap();
        let results=Results::for_coordinate(hit);
        assert_eq!((results.total,results.shown()),(1,1));
        assert!(results.session_rows.is_empty() && results.rows.is_empty());
        state.finish(revision,Ok(Arc::new(results)));
        assert!(state.running.is_none());
        assert_eq!(state.current_coordinate(revision,0).unwrap().lat,54.0);
        assert!(state.current_coordinate(revision,1).is_none());
        assert!(state.current_row(revision,0).is_none());
        assert!(state.current_session(revision,0).is_none());
        state.change("Фантом".into(),now);
        assert!(state.current_coordinate(revision,0).is_none());
    }

    #[test]
    fn search_runs_without_a_configured_img() {
        let now=Instant::now(); let mut state=State::default();
        state.sync_source(1,false,now); state.change("Фантом".into(),now);
        let (revision,query,cancel)=state.begin(now+DEBOUNCE).unwrap();
        let result=run(None,Snapshot::default(),&query,RankContext::default(),(0.0,0.0),&cancel);
        state.finish(revision,result);
        assert_eq!(state.results.as_ref().unwrap().shown(),0);
        assert!(!state.error);
    }
    #[test]
    fn superseded_queries_keep_slot_and_discard_late_results() {
        let now=Instant::now(); let later=now+DEBOUNCE;
        let mut state=State::default(); state.sync_source(1,true,now);
        state.change("one".into(),now); assert!(state.begin(now).is_none());
        let (old,_,cancel)=state.begin(later).unwrap();
        state.change("two".into(),later);
        assert!(cancel.load(Ordering::Relaxed));
        assert!(state.begin(later+DEBOUNCE).is_none());
        state.finish(old,Err("stale".into())); assert!(!state.error);
        let (new,query,_)=state.begin(later+DEBOUNCE).unwrap(); assert_eq!(query,"two");
        assert_ne!(new,old);
        state.finish(old,Err("duplicate".into())); assert!(state.running.is_some());
        state.finish(new,Err("current".into())); assert!(state.error);
    }
    #[test]
    fn source_change_and_close_cancel_query_and_remove_old_marker() {
        let now=Instant::now(); let mut state=State::default();
        state.sync_source(1,true,now); state.change("abc".into(),now);
        let (old,_,cancel)=state.begin(now+DEBOUNCE).unwrap();
        state.marker=Some((0.0,0.0,now+MARKER_TIME));
        assert!(state.sync_source(2,false,now)); assert!(cancel.load(Ordering::Relaxed));
        state.finish(old,Err("old map".into())); assert!(!state.error);
        // An unavailable IMG does not block a live-session query.
        let (local,_,cancel)=state.begin(now+DEBOUNCE).unwrap();
        state.sync_source(2,true,now); assert!(cancel.load(Ordering::Relaxed));
        state.finish(local,Err("stale local".into()));
        let (_,_,cancel)=state.begin(now+DEBOUNCE).unwrap();
        state.focus(false,now); assert!(cancel.load(Ordering::Relaxed));
        assert!(!state.wants_tick()); assert!(state.target(old,0,None).is_none());
    }
    #[test]
    fn minimum_query_and_viewport_context() {
        assert!(!sufficient(" a ")); assert!(sufficient(" ab "));
        let (x,y)=merc_of(179.9,55.0);
        let c=rank_context(x,y,100.0,(1600.0,800.0));
        assert!(c.has_viewport()); let [lat,lon]=c.center().unwrap();
        assert!((lat-55.0).abs()<1e-8 && (lon-179.9).abs()<1e-8);
        assert!(!rank_context(x,y,0.0,(0.0,0.0)).has_viewport());
    }
    #[test]
    fn clearing_query_invalidates_pending_results_and_keeps_search_open() {
        let now=Instant::now(); let mut state=State::default();
        state.sync_source(1,true,now); state.change("abc".into(),now);
        let (old,_,cancel)=state.begin(now+DEBOUNCE).unwrap();
        state.change(String::new(),now+DEBOUNCE);
        assert!(state.open && state.query.is_empty());
        assert!(cancel.load(Ordering::Relaxed));
        state.finish(old,Err("stale".into()));
        assert!(!state.error && state.results.is_none());
        assert!(!state.wants_tick());
    }

    #[test]
    fn fit_uses_both_dimensions_and_preserves_a_large_extent() {
        let u=|d:f64|(d*16_777_216.0/360.0).round() as i32;
        let bounds=[u(82.0),u(54.0),u(90.0),u(55.0)];
        let size=(800.0,300.0);
        let (x,y,scale)=fit_object(bounds,size).unwrap();
        for (lon,lat) in [(82.0,54.0),(90.0,55.0)] {
            let (px,py)=merc_of(lon,lat);
            assert!((px-x).abs()/scale<400.0);
            assert!((py-y).abs()/scale<150.0);
        }
        assert!(fit_object(bounds,(0.0,0.0)).is_none());
        assert!(fit_object([0,0,0,0],size).is_none());
    }
    #[test]
    fn a_single_object_has_one_target_but_collections_expose_each_member() {
        let group = SearchGroup { representative:4, members:vec![4,7,9], bounds:[0,0,100,100] };
        assert_eq!(selection_target(&group,false,None),Some(4));
        assert_eq!(selection_target(&group,false,Some(7)),None);
        assert_eq!(selection_target(&group,true,None),None);
        assert_eq!(selection_target(&group,true,Some(7)),Some(7));
        assert_eq!(selection_target(&group,true,Some(12)),None);
    }

    use foxy_core::domain::{Waypoint, FileSource};
    fn waypoint(id:u64,name:&str,desc:&str)->Arc<Waypoint> {
        Arc::new(Waypoint {id,name:name.into(),lon:83.0,lat:55.0,ele:None,time:None,
            symbol:None,description:Some(desc.into()),visible:false,source:FileSource::New,
            text_color:[0,0,0],bg_color:[255,255,255],category_code:None,azimuth:None,
            timezone_id:None,utc_offset_minutes:None})
    }

    #[test]
    fn combined_results_cap_keeps_session_hits_and_rejects_stale_clicks() {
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

}
