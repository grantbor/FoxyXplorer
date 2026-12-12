//! Iced adapter for shared global search; GUI events and navigation effects.
use crate::{App, Message};
use crate::util::geo::{lonlat_of, merc_of};
use iced::{Size, Task};
use std::{sync::Arc, time::Instant};

pub(crate) use foxy_services::global_search::{State, Results, CoordinateHit, MIN_CHARS, session_objects};
use foxy_services::global_search::{fit_object, fit_projected, rank_context, run, MARKER_TIME};
use session_objects::Snapshot;

fn viewport_size(size: Size) -> (f64,f64) {
    (f64::from(size.width), f64::from(size.height))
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
        let context=rank_context(self.cx,self.cy,self.scale,viewport_size(self.last_bounds.get()));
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
                    && self.global_search.is_running(revision);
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
                        let Some((x,y,scale))=hit.bounds.and_then(|b|fit_projected(b,viewport_size(self.last_bounds.get())))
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
                    let Some((x,y,scale))=fit_object(result.group.bounds,viewport_size(self.last_bounds.get())) else { return Task::none(); };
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
