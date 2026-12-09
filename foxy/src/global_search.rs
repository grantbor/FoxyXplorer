//! Query jobs for the toolbar search. The configured IMG and live session
//! snapshots are shared immutable inputs. Only the current query and object
//! revisions can publish results or navigate.
use crate::{App, Message};
use crate::garmin_search::Ready;
use crate::util::geo::{lonlat_of, merc_of, R};
use garminimg::index::{classification::MapFamily, grouping::{MAX_GROUPED_MATCHES, SearchGroup, group_matches}, ranking::{NavigationTarget, RankContext, RankKey, Ranker}};
use iced::{Size, Task};
use std::{sync::{Arc, atomic::{AtomicBool, Ordering}}, time::{Duration, Instant}};

pub(crate) mod session_objects;
use session_objects::{Hit, Revision, Snapshot};

pub(crate) const MIN_CHARS: usize = 2;
const MAX_CHARS: usize = 256;
const MAX_RESULTS: usize = 100;
const DEBOUNCE: Duration = Duration::from_millis(150);
const MARKER_TIME: Duration = Duration::from_secs(5);

#[derive(Debug)]
pub(crate) struct Row {
    pub group: SearchGroup,
    pub rank: RankKey,
    pub navigation: NavigationTarget,
    pub collection: bool,
}

/// A complete coordinate query is a single virtual result, not a waypoint
/// or a session edit. Keep the unrounded geographic coordinates for clicks.
#[derive(Debug, Clone, Copy)]
pub(crate) struct CoordinateHit {
    pub lat: f64,
    pub lon: f64,
    pub distance_metres: Option<f64>,
}

impl CoordinateHit {
    fn from_query(query:&str, grid:Option<&grid::Grid>, declination:f64, center:(f64,f64)) -> Option<Self> {
        let (lat,lon)=crate::util::coords::parse_search_coords(query,grid,declination)?;
        let (center_lon,center_lat)=lonlat_of(center.0,center.1);
        let distance=crate::domain::haversine_m(center_lat,center_lon,lat,lon);
        let distance_metres=(center.0.is_finite() && center.1.is_finite() && distance.is_finite())
            .then_some(distance);
        Some(Self {lat,lon,distance_metres})
    }

    pub fn label(&self)->String {
        coord::format_pair(self.lat,self.lon,coord::CoordFormat::Decimal)
    }

    pub fn target(&self)->Option<(f64,f64)> {
        // Do not silently clamp a valid polar coordinate to another place.
        // The map's Web Mercator domain cannot display it exactly.
        if self.lat.abs()>85.05112878 {return None;}
        let (x,y)=merc_of(self.lon,self.lat);
        (x.is_finite() && y.is_finite()).then_some((x,y))
    }
}

#[derive(Debug)]
pub(crate) struct Results {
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
    fn for_coordinate(hit:CoordinateHit)->Self {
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

fn sufficient(query: &str) -> bool { query.trim().chars().take(MIN_CHARS).count() >= MIN_CHARS }

/// Use the actual Mercator map canvas, not the whole window/sidebar. A
/// continuous interval may cross 180 degrees; a world-wide view stays global.
fn rank_context(cx: f64, cy: f64, scale: f64, size: Size) -> RankContext {
    let (lon, lat) = lonlat_of(cx, cy);
    if !lon.is_finite() || !lat.is_finite() { return RankContext::default(); }
    let wrap = |v: f64| (v + 180.0).rem_euclid(360.0) - 180.0;
    let center = Some([lat.clamp(-90.0,90.0),wrap(lon)]);
    let mut viewport = None;
    if scale.is_finite() && scale > 0.0 && size.width.is_finite() && size.height.is_finite()
        && size.width > 0.0 && size.height > 0.0 {
        let dx = f64::from(size.width) * scale / 2.0;
        let dy = f64::from(size.height) * scale / 2.0;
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

fn run(ready:Option<&Ready>,session:Snapshot,query:&str,context:RankContext,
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
fn fit_object(bounds:[i32;4], viewport:Size) -> Option<(f64,f64,f64)> {
    let [w,s,e,n] = bounds.map(garminimg::degrees);
    if !(w<=e && s<=n) || (w==e && s==n)
        || !viewport.width.is_finite() || !viewport.height.is_finite()
        || viewport.width<=0.0 || viewport.height<=0.0 { return None; }
    let (x0,y0)=merc_of(w,s.clamp(-85.05112878,85.05112878));
    let (x1,y1)=merc_of(e,n.clamp(-85.05112878,85.05112878));
    let (x,y,scale)=fit_projected([x0,y0,x1,y1],viewport)?;
    let world=2.0*std::f64::consts::PI*R;
    let x=(x+world*0.5).rem_euclid(world)-world*0.5;
    Some((x,y,scale))
}

/// Shared by IMG envelopes and real session geometry, without changing
/// the existing sidebar FitTrackToScreen action or its selection semantics.
fn fit_projected([w,s,e,n]:[f64;4],viewport:Size)->Option<(f64,f64,f64)> {
    if ![w,s,e,n].iter().all(|v|v.is_finite()) || w>e || s>n || (w==e && s==n)
        || !viewport.width.is_finite() || !viewport.height.is_finite()
        || viewport.width<=0.0 || viewport.height<=0.0 {return None;}
    let width=f64::from(viewport.width); let height=f64::from(viewport.height);
    let margin=40.0_f64.min(width.min(height)*0.15);
    let scale=((e-w)/(width-2.0*margin)).max((n-s)/(height-2.0*margin)).max(0.1);
    let (x,y)=((w+e)*0.5,(s+n)*0.5);
    (x.is_finite() && y.is_finite() && scale.is_finite()).then_some((x,y,scale))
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
pub(crate) struct State {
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
    fn invalidate(&mut self, now: Instant) {
        self.revision = self.revision.wrapping_add(1);
        if let Some(job) = &self.running { job.cancel.store(true,Ordering::Relaxed); }
        // Retain the single worker slot until completion, including cancelled jobs.
        self.results = None;
        self.expanded = None;
        self.error = false;
        self.due = (self.open && sufficient(&self.query))
            .then_some(now+DEBOUNCE);
    }
    fn sync_source(&mut self, generation: u64, ready: bool, now: Instant) -> bool {
        if self.source == Some((generation,ready)) { return false; }
        self.source = Some((generation,ready));
        self.invalidate(now);
        self.marker.take().is_some()
    }
    fn sync_session(&mut self, tracks:&[Arc<crate::domain::Track>],
        waypoints:&[Arc<crate::domain::Waypoint>],now:Instant) {
        if !self.open || !sufficient(&self.query) { self.session_revision=None; return; }
        if self.session_revision.as_ref().is_some_and(|r|r.matches(tracks,waypoints)) {return;}
        self.session_revision=Some(Revision::new(tracks,waypoints));
        self.invalidate(now);
    }
    pub(crate) fn focus(&mut self, open: bool, now: Instant) {
        if open != self.open { self.open=open; self.invalidate(now); }
        if !open { self.session_revision=None; }
    }
    fn change(&mut self, query: String, now: Instant) {
        self.open = true;
        self.query = query.chars().take(MAX_CHARS).collect();
        self.invalidate(now);
    }
    fn begin(&mut self, now: Instant) -> Option<(u64,String,Arc<AtomicBool>)> {
        if self.running.is_some() || !self.open || !self.due.is_some_and(|due| now>=due) { return None; }
        self.due=None;
        let cancel=Arc::new(AtomicBool::new(false));
        self.running=Some(Running {revision:self.revision,cancel:cancel.clone()});
        Some((self.revision,self.query.clone(),cancel))
    }
    fn finish(&mut self, revision: u64, result: Result<Arc<Results>,String>) {
        if !self.running.as_ref().is_some_and(|job|job.revision==revision) { return; }
        self.running=None;
        if self.open && self.revision==revision {
            match result {
                Ok(results)=>self.results=Some(results),
                Err(error)=> { eprintln!("Global search: {error}"); self.error=true; }
            }
        }
    }
    pub fn wants_tick(&self) -> bool {
        self.due.is_some() && self.running.is_none()
    }
    fn current_row(&self, revision:u64, row:usize) -> Option<&Row> {
        if !self.open || self.revision!=revision { return None; }
        self.results.as_ref()?.img_row(row)
    }
    fn current_coordinate(&self,revision:u64,row:usize)->Option<CoordinateHit> {
        if !self.open || self.revision!=revision || row!=0 {return None;}
        self.results.as_ref()?.coordinate
    }
    fn current_session(&self,revision:u64,row:usize)->Option<&Hit> {
        if !self.open || self.revision!=revision {return None;}
        self.results.as_ref()?.session_rows.get(row)
    }
    fn toggle_collection(&mut self, revision:u64, row:usize) -> bool {
        if !self.current_row(revision,row).is_some_and(|r| r.collection) { return false; }
        self.expanded=(self.expanded!=Some(row)).then_some(row);
        true
    }
    fn target(&self, revision:u64, row:usize, member:Option<usize>) -> Option<usize> {
        let result=self.current_row(revision,row)?;
        selection_target(&result.group, result.collection, member)
    }
}
impl Drop for State {
    fn drop(&mut self) {
        if let Some(job)=&self.running { job.cancel.store(true,Ordering::Relaxed); }
    }
}

impl App {
    pub(crate) fn global_search_allowed(&self) -> bool {
        !self.compact_view && self.modal.is_none() && self.context_menu.is_none()
            && self.session_alert.is_none() && self.track_inspection.is_none()
            && self.area_edit.is_none() && self.drawing_track.is_none()
            && self.circle_draft.is_none() && !self.freehand_is_drawing
            && self.ruler_points.is_empty() && !self.dragging && !self.middle_panning
            && !self.moving_points && !self.point_is_dragging && self.rubber_band_start.is_none()
    }
    pub(crate) fn sync_global_search(&mut self) {
        let now=Instant::now();
        if !self.global_search_allowed() { self.global_search.focus(false,now); }
        if self.global_search.sync_source(self.garmin.search.generation(),self.garmin.search.ready.is_some(),now) {
            self.tracks_cache.clear();
        }
        self.global_search.sync_session(&self.tracks,&self.waypoints,now);
    }
    fn global_search_tick(&mut self) -> Task<Message> {
        let now=Instant::now();
        let Some((revision,query,cancel))=self.global_search.begin(now) else { return Task::none(); };
        let center=(self.cx,self.cy);
        // Resolve coordinates before cloning session inputs or starting the
        // IMG worker. No index or active basemap is required.
        if let Some(hit)=CoordinateHit::from_query(&query,self.grid.as_ref(),self.declination,center) {
            let results=Arc::new(Results::for_coordinate(hit));
            if self.perf.is_some() {
                crate::ui::global_search::report_search_distance_colors(&self.theme,&results);
            }
            self.global_search.finish(revision,Ok(results));
            return Task::none();
        }
        let ready=self.garmin.search.ready.clone();
        let session=Snapshot {tracks:self.tracks.clone(),waypoints:self.waypoints.clone()};
        let context=rank_context(self.cx,self.cy,self.scale,self.last_bounds.get());
        Task::perform(async move {
            tokio::task::spawn_blocking(move ||run(ready.as_deref(),session,&query,context,center,&cancel))
                .await.unwrap_or_else(|e|Err(e.to_string()))
        },move |result|Message::GlobalSearchFinished(revision,result))
    }
    pub(crate) fn update_global_search(&mut self, message: Message) -> Task<Message> {
        self.sync_global_search();
        let now=Instant::now();
        match message {
            Message::GlobalSearchFocus(open) => {
                if !open || self.global_search_allowed() { self.global_search.focus(open,now); }
                if open && self.global_search.open { self.search_focused=false; self.space_pan_active=false; }
            }
            Message::GlobalSearchChanged(query) if self.global_search_allowed()=> {
                self.global_search.change(query,now);
                self.search_focused=false;
                self.space_pan_active=false;
            }
            Message::GlobalSearchDismiss => self.global_search.focus(false,now),
            Message::GlobalSearchTick => return self.global_search_tick(),
            Message::GlobalSearchFinished(revision,result) => {
                let report_colors=self.perf.is_some() && self.global_search.open
                    && self.global_search.revision==revision
                    && self.global_search.running.as_ref().is_some_and(|job|job.revision==revision);
                self.global_search.finish(revision,result);
                if report_colors {
                    if let Some(results)=self.global_search.results.as_ref() {
                        crate::ui::global_search::report_search_distance_colors(&self.theme,results);
                    }
                }
                return self.global_search_tick();
            }
            Message::GlobalSearchMarkerExpired(expiry) => {
                if self.global_search.marker.is_some_and(|(_,_,current)|current==expiry) {
                    self.global_search.marker=None;
                    self.tracks_cache.clear();
                }
            }
            Message::GlobalSearchExpand(revision,row) => {
                self.global_search.toggle_collection(revision,row);
            }
            action @ (Message::GlobalSearchSelect(..) | Message::GlobalSearchFit(..)) => {
                let (revision,row,member,fit)=match action {
                    Message::GlobalSearchSelect(revision,row,member)=>(revision,row,member,false),
                    Message::GlobalSearchFit(revision,row)=>(revision,row,None,true),
                    _=>unreachable!(),
                };
                if let Some(hit)=self.global_search.current_coordinate(revision,row) {
                    if fit || member.is_some() {return Task::none();}
                    // A grid-based expression depends on the loaded grid and
                    // declination. Never navigate to an old resolved position.
                    if crate::util::coords::parse_search_coords(&self.global_search.query,self.grid.as_ref(),self.declination)
                        != Some((hit.lat,hit.lon)) {
                        self.global_search.invalidate(now);
                        return Task::none();
                    }
                    let Some(target)=hit.target() else {return Task::none();};
                    return self.navigate_search((target,self.scale),(hit.lon,hit.lat),now);
                }
                // Session hits are the first rows, even when no IMG is ready.
                // They address live objects by stable ID, never by list index.
                if let Some(hit)=self.global_search.current_session(revision,row) {
                    if member.is_some() {return Task::none();}
                    let is_waypoint=hit.kind==session_objects::Kind::Waypoint;
                    let id=hit.id;
                    let Some(target)=hit.target else {return Task::none();};
                    let mut view=(target,self.scale);
                    if fit {
                        let Some((x,y,scale))=hit.bounds.and_then(|b|fit_projected(b,self.last_bounds.get()))
                            else {return Task::none();};
                        view=((x,y),scale);
                    }
                    let (lon,lat)=lonlat_of(target.0,target.1);
                    // Validate the fit first, then show/select the live object
                    // and reveal the same row for both navigation actions.
                    let Some(sidebar)=self.select_global_search_object(is_waypoint,id)
                        else { return Task::none(); };
                    return Task::batch([self.navigate_search(view,(lon,lat),now),sidebar]);
                }
                // Enter on a collection opens its independent targets too.
                if !fit && member.is_none() && self.global_search.toggle_collection(revision,row) {
                    return Task::none();
                }
                let Some(result)=self.global_search.current_row(revision,row) else { return Task::none(); };
                let Some(id)=self.global_search.target(revision,row,member) else { return Task::none(); };
                let Some(ready)=self.garmin.search.ready.as_ref() else { return Task::none(); };
                let Some(entry)=ready.index.entries().get(id) else { return Task::none(); };
                let [lat,lon]=if member.is_some() { [entry.position.latitude(),entry.position.longitude()] }
                    else { result.navigation.position };
                let lat=lat.clamp(-85.05112878,85.05112878);
                let mut view=(merc_of(lon,lat),self.scale);
                if fit {
                    let Some((x,y,scale))=fit_object(result.group.bounds,self.last_bounds.get()) else { return Task::none(); };
                    view=((x,y),scale);
                }
                return self.navigate_search(view,(lon,lat),now);
            }
            _=>{}
        }
        self.global_search.sync_session(&self.tracks,&self.waypoints,now);
        Task::none()
    }

    /// Shared viewport movement for session and IMG hits. Selection and
    /// visibility are handled separately, only for live session objects.
    fn navigate_search(&mut self,view:((f64,f64),f64),(lon,lat):(f64,f64),now:Instant)->Task<Message> {
        self.global_search.focus(false,now);
        let expiry=now+MARKER_TIME;
        self.global_search.marker=Some((lon,lat,expiry));
        let ((mx,my),scale)=view;
        self.cx=mx; self.cy=my; self.scale=scale;
        self.canvas_cache.clear(); self.osm_canvas_cache.clear();
        self.grid_cache.clear(); self.wiki_cache.clear(); self.tracks_cache.clear();
        self.maybe_update_declination(true);
        self.refresh_status();
        let view=self.current_dem_view(); self.dem.sync(view);
        let clear=Task::perform(async move { tokio::time::sleep(MARKER_TIME).await; },
            move |_| Message::GlobalSearchMarkerExpired(expiry));
        Task::batch([self.request_osm_tiles(),clear])
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn coordinate_result_keeps_precision_and_uses_geographic_distance() {
        let center=merc_of(83.0,54.0);
        let hit=CoordinateHit::from_query("54.123456789, 83.0",None,0.0,center).unwrap();
        assert_eq!(hit.label(),"54.123457  83.000000");
        assert_eq!(hit.lat,54.123456789);
        let (x,y)=hit.target().unwrap();
        let (lon,lat)=lonlat_of(x,y);
        assert!((lat-hit.lat).abs()<1e-10 && (lon-hit.lon).abs()<1e-10);
        let expected=6_371_000.0*0.123456789_f64.to_radians();
        assert!((hit.distance_metres.unwrap()-expected).abs()<1e-6);
        let same=CoordinateHit::from_query("54 83",None,0.0,center).unwrap();
        assert!(same.distance_metres.unwrap()<1e-6);
        let polar=CoordinateHit::from_query("90 -180",None,0.0,center).unwrap();
        assert_eq!(polar.label(),"90.000000  -180.000000");
        assert!(polar.target().is_none());
        assert!(polar.distance_metres.is_some());
        assert!(CoordinateHit::from_query("91 82",None,0.0,center).is_none());
    }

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
        let c=rank_context(x,y,100.0,Size::new(1600.0,800.0));
        assert!(c.has_viewport()); let [lat,lon]=c.center().unwrap();
        assert!((lat-55.0).abs()<1e-8 && (lon-179.9).abs()<1e-8);
        assert!(!rank_context(x,y,0.0,Size::ZERO).has_viewport());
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
        let size=Size::new(800.0,300.0);
        let (x,y,scale)=fit_object(bounds,size).unwrap();
        for (lon,lat) in [(82.0,54.0),(90.0,55.0)] {
            let (px,py)=merc_of(lon,lat);
            assert!((px-x).abs()/scale<400.0);
            assert!((py-y).abs()/scale<150.0);
        }
        assert!(fit_object(bounds,Size::ZERO).is_none());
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

}
