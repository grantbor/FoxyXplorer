//! Iced adapter for the shared Garmin renderer. Owns image upload and scheduling.
use std::{path::PathBuf, sync::{Arc, atomic::{AtomicBool, Ordering}}, time::Instant};
#[cfg(test)]
use std::time::Duration;
use iced::{Rectangle, Size, widget::image::{Allocation, Handle}};
pub(crate) use foxy_services::garmin_render::{Map, Viewport, Timings};
use foxy_services::garmin_render::{self, FrameInfo};
#[cfg(test)]
use foxy_core::map::R;
#[cfg(test)]
use garminimg::render::MAX_RENDER_SIDE;

pub(crate) fn viewport(cx: f64, cy: f64, scale: f64, size: Size) -> Option<Viewport> {
    Viewport::new(cx, cy, scale, f64::from(size.width), f64::from(size.height))
}

#[derive(Debug, Clone)]
pub(crate) struct Rendered {
    info: FrameInfo,
    pub image: Handle,
    // Keep the renderer allocation alive for as long as this frame is displayed.
    _allocation: Option<Allocation>,
}
impl std::ops::Deref for Rendered {
    type Target = FrameInfo;
    fn deref(&self) -> &FrameInfo { &self.info }
}
impl Rendered {
    pub fn pin(mut self, allocation:Allocation)->Self {
        self._allocation=Some(allocation);
        self
    }
    fn feature_at(&self, current:Viewport, point:iced::Point)->Option<&str> {
        if self.viewport.scale!=current.scale {return None;}
        let rect=self.rect(current)?;
        if !rect.contains(point) {return None;}
        let hover=self.hover.as_ref()?;
        let sx=hover.width/f64::from(rect.width);
        let sy=hover.height/f64::from(rect.height);
        hover.hit(f64::from(point.x-rect.x)*sx,f64::from(point.y-rect.y)*sy,8.0*sx.max(sy))
    }
    pub fn rect(&self,current:Viewport)->Option<Rectangle> {
        let [x,y,width,height]=self.info.rect(current)?;
        Some(Rectangle{x,y,width,height})
    }
}

pub(crate) fn render(map:Map,view:Viewport,cancel:&AtomicBool)->Result<Option<Rendered>,String> {
    let Some(garmin_render::Frame { mut info, rgba }) = garmin_render::render(map,view,cancel)? else {return Ok(None);};
    let stage=Instant::now();
    let (width,height)=info.pixel_size;
    let image=Handle::from_rgba(width,height,rgba);
    if cancel.load(Ordering::Relaxed) {return Err("Garmin job cancelled".into());}
    let elapsed=stage.elapsed();
    // Preserve the Iced timing convention: CPU-side Handle creation is
    // included in raster and total; GPU upload is still measured separately.
    info.timings.raster+=elapsed;
    info.timings.total+=elapsed;
    Ok(Some(Rendered{info,image,_allocation:None}))
}

#[derive(Default)]
pub(crate) struct State {
    pub map:Option<Map>,
    pub search:crate::garmin_search::State,
    pub active:bool,
    pub pending:Option<PathBuf>,
    opening:bool,
    select_on_open:bool,
    pub busy:bool,
    cpu_job:Option<Arc<AtomicBool>>,
    pub generation:u64,
    pub frame:Option<Rendered>,
    previous:Option<Rendered>,
    uploading:Option<Rendered>,
    pub attempted:Option<Viewport>,
    pub candidate:Option<Viewport>,
    pub error:Option<String>,
}
impl State {
    pub fn wants_tick(&self)->bool {self.active||self.pending.is_some()}
    pub fn is_opening(&self)->bool { self.opening }
    pub fn begin_cpu_job(&mut self)->Arc<AtomicBool> {
        debug_assert!(!self.busy);
        let cancel=Arc::new(AtomicBool::new(false));
        self.busy=true;
        self.cpu_job=Some(cancel.clone());
        cancel
    }
    fn finish_cpu_job(&mut self) {
        self.cpu_job=None;
        self.busy=false;
    }
    pub fn finish_render(&mut self,generation:u64)->bool {
        self.finish_cpu_job();
        generation==self.generation && self.active
    }
    pub fn request_open(&mut self,path:PathBuf,select:bool) {
        self.clear();
        self.pending=Some(path); self.opening=true; self.select_on_open=select;
    }
    // Selecting another basemap must not cancel the global file load.
    pub fn deactivate(&mut self) {
        self.select_on_open=false;
        if !self.opening {
            self.generation=self.generation.wrapping_add(1);
            if let Some(cancel)=&self.cpu_job {cancel.store(true,Ordering::Relaxed);}
        }
        if self.active {
            if let Some(map)=&mut self.map {map.release_render_caches();}
        }
        self.active=false;
        self.clear_frames();self.uploading=None;self.candidate=None;self.attempted=None;
        if self.map.is_some() { self.error=None; }
        // Do not clear busy: an in-flight job still owns the worker slot.
    }
    pub fn clear(&mut self) {
        self.search.clear();
        self.opening=false; self.pending=None;
        self.deactivate(); self.map=None; self.error=None;
    }
    pub fn select_default(&mut self) {
        if self.opening { self.select_on_open=true; }
        else if self.map.is_some() { self.activate(); }
    }
    pub fn finish_open(&mut self,generation:u64)->Option<bool> {
        self.finish_cpu_job();
        if generation!=self.generation || !self.opening { return None; }
        self.opening=false;
        Some(std::mem::take(&mut self.select_on_open))
    }
    pub fn clear_frames(&mut self) {self.frame=None;self.previous=None;}
    // Retain at most one older pinned frame, at the same scale. The newest
    // frame is always painted on top; the older one fills only exposed areas.
    pub fn install_frame(&mut self,frame:Rendered) {
        let scale=frame.viewport.scale;
        let old=self.frame.replace(frame);
        self.previous=old.filter(|f| f.viewport.scale==scale);
    }
    // Count only retained completed frame payloads, not GPU copies or the
    // in-flight renderer allocation.
    pub fn cache_usage(&self)->(usize,u64) {
        let frames=self.frame.iter().chain(self.previous.iter());
        frames.fold((0,0),|(count,bytes),f| {
            let (w,h)=f.pixel_size;
            (count+1,bytes+u64::from(w)*u64::from(h)*4)
        })
    }
    pub fn underlay(&self,view:Viewport)->Option<&Rendered> {
        let newest=self.frame.as_ref()?;
        if newest.viewport.scale!=view.scale || newest.fully_covers(view) {return None;}
        self.previous.as_ref().filter(|f|f.viewport.scale==view.scale && f.rect(view).is_some())
    }
    pub fn feature_at(&self, view:Viewport, point:iced::Point)->Option<&str> {
        if !self.active {return None;}
        let newest=self.frame.as_ref()?;
        // The newest opaque frame occludes the previous one, even when
        // no named feature exists at the cursor. Never hit stale zoom geometry.
        if newest.rect(view).is_some_and(|r|r.contains(point)) {
            return newest.feature_at(view,point);
        }
        self.underlay(view)?.feature_at(view,point)
    }
    pub fn activate(&mut self) {self.active=self.map.is_some();self.candidate=None;self.attempted=None;self.error=None;}
    // CPU rendering and image allocation share the single in-flight slot.
    // Do not replace the displayed frame until Iced confirms its successor
    // can be drawn immediately, otherwise large asynchronous uploads flicker.
    pub fn begin_upload(&mut self, frame:Rendered)->Handle {
        let handle=frame.image.clone();
        self.uploading=Some(frame);
        self.busy=true;
        handle
    }
    pub fn finish_upload(&mut self,generation:u64)->Option<Rendered> {
        self.busy=false;
        let frame=self.uploading.take();
        if generation==self.generation && self.active {frame} else {None}
    }
    pub fn next_view(&mut self,view:Viewport)->bool {
        if self.attempted==Some(view) || self.frame.as_ref().is_some_and(|f|f.covers(view)) {
            self.candidate=None;return false;
        }
        // Pan requests can start immediately; a changing zoom waits one
        // short tick so a wheel burst does not continuously rebuild the map.
        if self.frame.as_ref().is_some_and(|f|f.viewport.scale!=view.scale)
            && self.candidate!=Some(view) {
            self.candidate=Some(view);return false;
        }
        self.candidate=None;self.attempted=Some(view);true
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test] fn old_frame_tracks_pan_and_zoom() {
        let v=viewport(0.0,0.0,2.0,Size::new(100.0,100.0)).unwrap();
        let r=viewport(10.0,20.0,1.0,Size::new(100.0,100.0)).unwrap().rectangle(v.bounds()).unwrap();
        assert_eq!(r,[-60.0,-30.0,200.0,200.0]);
    }
    fn frame(v:Viewport)->Rendered {
        let zero=Duration::ZERO;
        Rendered{image:Handle::from_rgba(1,1,vec![0_u8;4]),_allocation:None,info:FrameInfo{viewport:v,bounds:v.bounds(),hover:None,
            features:0,vertices:0,labels:0,subdivisions:0,skipped:0,fallback_features:0,fallback_types:0,
            unbuffered_retry:false,tile_fallback:false,lod_levels:vec![],road_lod_levels:vec![],svg_bytes:0,
            pixel_size:(1,1),timings:Timings{collect:zero,svg:zero,fonts:zero,parse:zero,
                geometry:zero,raster:zero,total:zero},text_cache:Default::default(),tile_cache:None}}
    }
    #[test] fn hover_matches_the_displayed_frame_and_scale() {
        use garminimg::render::{Item, Scene, RenderedSvg};
        let v=viewport(0.0,0.0,2.0,Size::new(100.0,100.0)).unwrap();
        let scene=Scene {items:vec![Item{key:(1,0x06),xy:vec![(0.0,50.0),(100.0,50.0)],name:"Street".into()}],
            styles:Default::default(),width:100.0,height:100.0,placed_labels:vec![],
            text:RenderedSvg{svg:vec![],features:1,vertices:2,skipped:0,labels:0,styles:0,fallback:0,
                fallback_types:vec![],subdivisions:1,collect_time:Duration::ZERO,svg_time:Duration::ZERO}};
        let mut old=frame(v);old.info.hover=Some(Arc::new(garmin_render::HoverIndex::from_scene(&scene,true)));
        let mut state=State::default();state.active=true;state.install_frame(old);
        let point=iced::Point::new;
        assert_eq!(state.feature_at(v,point(25.0,50.0)),Some("Street"));
        state.install_frame(frame(Viewport{cx:100.0,..v}));
        assert_eq!(state.feature_at(v,point(25.0,50.0)),Some("Street"));
        assert_eq!(state.feature_at(v,point(75.0,50.0)),None);
        assert_eq!(state.feature_at(Viewport{scale:1.0,..v},point(25.0,50.0)),None);
        state.deactivate();assert_eq!(state.feature_at(v,point(25.0,50.0)),None);
    }
    #[test] fn buffered_frame_preserves_scale_and_has_bounded_size() {
        let v=viewport(0.0,0.0,2.0,Size::new(1502.0,975.0)).unwrap();
        let b=v.buffered();
        assert_eq!(b.scale,v.scale);
        assert!((b.width-2253.0).abs()<1e-6);
        assert!((b.height-1462.5).abs()<1e-6);
        let big=viewport(0.0,0.0,2.0,Size::new(2500.0,1600.0)).unwrap().buffered();
        assert!(big.width<=f64::from(MAX_RENDER_SIDE));
        assert_eq!(big.scale,2.0);
        let huge=viewport(0.0,0.0,2.0,Size::new(3000.0,1800.0)).unwrap();
        assert_eq!(huge.buffered(),huge);
    }
    #[test] fn pan_reuses_frame_until_half_reserve_is_used() {
        let v=viewport(0.0,0.0,2.0,Size::new(100.0,100.0)).unwrap();
        let mut s=State::default();assert!(s.next_view(v));assert!(!s.next_view(v));
        s.frame=Some(frame(v.buffered()));
        // Twenty-five logical pixels on each side; refresh after using half.
        assert!(!s.next_view(Viewport{cx:24.0,..v}));
        assert!(s.next_view(Viewport{cx:26.0,..v}));
        assert!(!s.next_view(Viewport{cx:26.0,..v}));
        assert!(!s.next_view(Viewport{cx:-24.0,..v}));
        assert!(s.next_view(Viewport{cx:-26.0,..v}));
        let zoom=Viewport{scale:1.0,..v};
        assert!(!s.next_view(zoom));assert!(s.next_view(zoom));assert!(!s.next_view(zoom));
    }
    #[test] fn coverage_respects_resize_and_world_edge() {
        let world=std::f64::consts::PI*R;
        let v=viewport(world-10.0,0.0,2.0,Size::new(100.0,100.0)).unwrap();
        let f=frame(v.buffered());
        assert!(f.covers(v));
        assert!(f.covers(Viewport{cx:world-1.0,..v}));
        assert!(!f.covers(Viewport{width:160.0,..v}));
        assert!(!f.covers(Viewport{scale:1.0,..v}));
    }
    #[test] fn unbuffered_fallback_refreshes_on_pan() {
        let v=viewport(0.0,0.0,2.0,Size::new(100.0,100.0)).unwrap();
        let mut s=State::default();s.frame=Some(frame(v));
        assert!(!s.next_view(v));assert!(s.next_view(Viewport{cx:1.0,..v}));
    }
    #[test] fn upload_preserves_displayed_frame_and_owns_worker_slot() {
        let v=viewport(0.0,0.0,2.0,Size::new(100.0,100.0)).unwrap();
        let mut s=State::default();s.active=true;s.frame=Some(frame(v));
        let old=s.frame.as_ref().unwrap().image.id();
        let next=s.begin_upload(frame(Viewport{cx:20.0,..v}));
        assert!(s.busy);
        assert_eq!(s.frame.as_ref().unwrap().image.id(),old);
        let generation=s.generation;
        assert_eq!(s.finish_upload(generation).unwrap().image.id(),next.id());
        assert!(!s.busy);
        assert_eq!(s.frame.as_ref().unwrap().image.id(),old);
    }
    #[test] fn stale_upload_does_not_replace_frame_or_block_new_open() {
        let v=viewport(0.0,0.0,2.0,Size::new(100.0,100.0)).unwrap();
        let mut s=State::default();s.active=true;s.frame=Some(frame(v));
        s.begin_upload(frame(v));let generation=s.generation;
        s.request_open("other.img".into(),true);
        assert!(s.busy);assert!(s.finish_upload(generation).is_none());
        assert!(!s.busy);assert!(s.pending.is_some());
        // A replaced configuration must never show pixels of the old map.
        assert!(s.frame.is_none());
        s.begin_upload(frame(v));let generation=s.generation;s.clear();
        assert!(s.busy);assert!(s.finish_upload(generation).is_none());
        assert!(!s.busy);assert!(s.frame.is_none());
    }
    #[test] fn previous_frame_fills_only_exposed_same_scale_area() {
        let v=viewport(0.0,0.0,2.0,Size::new(100.0,100.0)).unwrap();
        let mut s=State::default();
        let old=frame(v);let id=old.image.id();s.install_frame(old);
        let next=Viewport{cx:100.0,..v};s.install_frame(frame(next));
        assert_eq!(s.underlay(v).unwrap().image.id(),id);
        assert_eq!(s.cache_usage(),(2,8));
        assert!(s.underlay(next).is_none());
        assert!(s.underlay(Viewport{cx:1000.0,..v}).is_none());
        assert!(s.underlay(Viewport{scale:1.0,..v}).is_none());
        let next_id=s.frame.as_ref().unwrap().image.id();
        s.install_frame(frame(Viewport{cx:200.0,..v}));
        assert_eq!(s.previous.as_ref().unwrap().image.id(),next_id);
        s.install_frame(frame(Viewport{scale:1.0,..v}));
        assert!(s.previous.is_none());
        assert_eq!(s.cache_usage(),(1,4));
    }
    #[test] fn clearing_frames_drops_previous_map_pixels() {
        let v=viewport(0.0,0.0,2.0,Size::new(100.0,100.0)).unwrap();
        let mut s=State::default();s.install_frame(frame(v));s.install_frame(frame(v));
        assert!(s.previous.is_some());s.clear_frames();
        assert!(s.frame.is_none());assert!(s.previous.is_none());
        s.install_frame(frame(v));s.install_frame(frame(v));s.deactivate();
        assert!(s.frame.is_none());assert!(s.previous.is_none());
    }
    #[test] fn switching_basemap_does_not_cancel_configured_open() {
        let mut s=State::default(); s.request_open("map.img".into(),true);
        let generation=s.generation;
        s.deactivate();
        assert!(s.pending.is_some()); assert!(s.is_opening());
        assert_eq!(s.finish_open(generation),Some(false));
    }
    #[test] fn replaced_open_cannot_install_old_map() {
        let mut s=State::default(); s.request_open("old.img".into(),true);
        let old=s.generation; s.pending.take(); s.busy=true;
        s.request_open("new.img".into(),false);
        assert!(s.busy); assert_eq!(s.finish_open(old),None);
        assert!(s.is_opening()); assert_eq!(s.pending.as_deref(),Some(std::path::Path::new("new.img")));
        s.select_default();
        let generation=s.generation; s.pending.take();
        assert_eq!(s.finish_open(generation),Some(true));
    }
    #[test] fn switching_away_cancels_render_but_not_configured_open() {
        let mut s=State::default();
        s.active=true;
        let generation=s.generation;
        let render=s.begin_cpu_job();
        s.deactivate();
        assert!(render.load(Ordering::Relaxed));
        assert!(s.busy);
        assert!(!s.finish_render(generation));
        assert!(!s.busy);
        s.request_open("map.img".into(),true);
        s.pending.take();
        let generation=s.generation;
        let open=s.begin_cpu_job();
        s.deactivate();
        assert!(!open.load(Ordering::Relaxed));
        assert!(s.busy);
        assert_eq!(s.finish_open(generation),Some(false));
        assert!(!s.busy);
    }
    #[test] fn replacing_configuration_cancels_old_open_without_releasing_slot() {
        let mut s=State::default();
        s.request_open("old.img".into(),true);
        s.pending.take();
        let old=s.generation;
        let cancel=s.begin_cpu_job();
        s.request_open("new.img".into(),true);
        assert!(cancel.load(Ordering::Relaxed));
        assert!(s.busy);
        assert_eq!(s.finish_open(old),None);
        assert!(!s.busy);
        assert!(s.is_opening());
        assert_eq!(s.pending.as_deref(),Some(std::path::Path::new("new.img")));
        s.pending.take();
        let fresh=s.begin_cpu_job();
        assert!(!fresh.load(Ordering::Relaxed));
        let generation=s.generation;
        s.clear();
        assert!(fresh.load(Ordering::Relaxed));
        assert!(s.busy);
        assert_eq!(s.finish_open(generation),None);
        assert!(!s.busy);
    }
    #[test] fn search_job_survives_basemap_switch_but_not_map_replacement() {
        let mut s=State::default();
        s.search.request("old.img".into(), Default::default());
        let (id, _, cancel)=s.search.begin().unwrap();
        s.active=true;
        s.deactivate();
        assert!(!cancel.load(Ordering::Relaxed));
        assert_eq!(s.search.status_key(),Some("garmin_index_preparing"));
        s.request_open("new.img".into(),false);
        assert!(cancel.load(Ordering::Relaxed));
        assert!(!s.search.finish(id, Err("obsolete".into())));
        assert!(s.search.status_key().is_none());
        assert!(s.search.begin().is_none());
    }
    #[test] fn clearing_never_releases_inflight_worker_slot() {
        let mut s=State::default();s.busy=true;s.request_open("map.img".into(),true);let id=s.generation;
        s.clear();assert!(s.busy);assert_ne!(s.generation,id);assert!(!s.wants_tick());
    }
}
