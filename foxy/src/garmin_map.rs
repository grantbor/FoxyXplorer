//! Regional Garmin basemap. One rendering/open worker, current and previous frames.
//! Geometry uses tiny-skia with a tile cache; cached label sprites are shaped
//! by usvg/resvg. Full-SVG diagnostics remain in the garminimg library.
use std::{path::PathBuf, sync::{Arc, Mutex, OnceLock, atomic::{AtomicBool, Ordering}}, time::{Duration, Instant}};
use garminimg::render::{MAX_RENDER_SIDE, MapRenderer, Profile, View};
use iced::{Rectangle, Size, widget::image::{Allocation, Handle}};
use crate::util::geo::{R, lonlat_of, merc_of};

#[derive(Debug, Clone)]
pub(crate) struct Map {
    pub path: PathBuf,
    pub bounds: [f64; 4], // projected west, south, east, north
    pub osm_credit: bool,
    pub liza_style: bool,
    liza_tooltips: bool,
    reader: Arc<Mutex<MapRenderer>>,
    text_cache: Arc<Mutex<crate::garmin_text::Cache>>,
    tile_cache: Arc<Mutex<crate::garmin_tiles::Cache>>,
}
impl Map {
    pub fn open(path: PathBuf, cancel: &AtomicBool) -> Result<Self, String> {
        let reader = MapRenderer::open_cancellable(&path,cancel)
            .map_err(|e| format!("{}: {e}",path.display()))?;
        let [w,s,e,n] = reader.bounds();
        let (w,s) = merc_of(w,s);
        let (e,n) = merc_of(e,n);
        Ok(Self {path, bounds:[w,s,e,n], osm_credit:reader.osm_credit(), liza_style:reader.liza_style(), liza_tooltips:reader.liza_tooltips(), reader:Arc::new(Mutex::new(reader)),text_cache:Default::default(),tile_cache:Default::default()})
    }
    fn release_render_caches(&mut self) {
        // Do not lock a cache on the UI thread. The obsolete worker retains
        // its own Arcs until it exits; a future render starts with empty caches.
        self.text_cache=Default::default();
        self.tile_cache=Default::default();
    }
    pub fn index_options(&self) -> garminimg::index::IndexOptions {
        garminimg::index::IndexOptions { liza_water_codes: self.liza_tooltips, ..Default::default() }
    }
    pub fn name(&self) -> String {
        self.path.file_name().unwrap_or(self.path.as_os_str()).to_string_lossy().into_owned()
    }
    pub fn fit(&self, size: Size) -> (f64,f64,f64) {
        let [w,s,e,n] = self.bounds;
        ((w+e)/2.0,(s+n)/2.0,1.05*((e-w)/f64::from(size.width.max(1.0))).max((n-s)/f64::from(size.height.max(1.0))))
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct Viewport {
    cx: f64, cy: f64, scale: f64, width: f64, height: f64,
}
// Reserve 25% of each visible dimension on both sides, without reducing
// the pixel density of an ordinary viewport to make room for the reserve.
const PAN_BUFFER: f64 = 1.50;

impl Viewport {
    pub fn new(cx:f64,cy:f64,scale:f64,size:Size)->Option<Self> {
        let (width,height)=(f64::from(size.width),f64::from(size.height));
        if [cx,cy,scale,width,height].iter().all(|v|v.is_finite()) && scale>0.0 && width>=2.0 && height>=2.0 {
            Some(Self{cx,cy,scale,width,height})
        } else {None}
    }
    fn bounds(self)->[f64;4] {
        let world=std::f64::consts::PI*R;
        [(self.cx-self.width*self.scale/2.0).clamp(-world,world),
         (self.cy-self.height*self.scale/2.0).clamp(-world,world),
         (self.cx+self.width*self.scale/2.0).clamp(-world,world),
         (self.cy+self.height*self.scale/2.0).clamp(-world,world)]
    }
    fn buffered(self)->Self {
        // Leave one pixel for floating-point rounding in the SVG dimensions.
        let cap=f64::from(MAX_RENDER_SIDE-1);
        let factor=(cap/self.width.max(self.height)).clamp(1.0,PAN_BUFFER);
        Self{width:self.width*factor,height:self.height*factor,..self}
    }
    fn rectangle(self,b:[f64;4])->Option<Rectangle> {
        let [w,s,e,n]=b;
        let x=(w-self.cx)/self.scale+self.width/2.0;
        let y=(self.cy-n)/self.scale+self.height/2.0;
        let width=(e-w)/self.scale;let height=(n-s)/self.scale;
        if ![x,y,width,height].iter().all(|v|v.is_finite())||width<=0.0||height<=0.0||x>=self.width||y>=self.height||x+width<=0.0||y+height<=0.0{return None;}
        Some(Rectangle{x:x as f32,y:y as f32,width:width as f32,height:height as f32})
    }
}
#[derive(Debug, Clone)]
pub(crate) struct Rendered {
    pub viewport: Viewport,
    pub bounds: [f64;4],
    pub image: Handle,
    hover: Option<Arc<crate::garmin_hover::Index>>,
    // Keep the renderer allocation alive for as long as this frame is displayed.
    _allocation: Option<Allocation>,
    pub features: usize,
    pub vertices: usize,
    pub labels: usize,
    pub subdivisions: usize,
    pub skipped: usize,
    pub fallback_features: usize,
    pub fallback_types: usize,
    pub unbuffered_retry: bool,
    pub tile_fallback: bool,
    pub lod_levels: Vec<u8>,
    pub road_lod_levels: Vec<u8>,
    pub svg_bytes: usize,
    pub pixel_size: (u32,u32),
    pub timings: Timings,
    pub text_cache: crate::garmin_text::Stats,
    pub tile_cache: Option<crate::garmin_tiles::Stats>,
}
#[derive(Debug, Clone, Copy)]
pub(crate) struct Timings {
    pub collect: Duration,
    pub svg: Duration,
    pub fonts: Duration,
    pub parse: Duration,
    pub geometry: Duration,
    pub raster: Duration,
    pub total: Duration,
}
impl Rendered {
    pub fn scale(&self)->f64 { self.viewport.scale }
    pub fn pin(mut self, allocation:Allocation)->Self {
        self._allocation=Some(allocation);
        self
    }
    fn covers(&self,current:Viewport)->bool {
        covers_with_reserve(self.viewport,self.bounds,current)
    }
    fn fully_covers(&self,current:Viewport)->bool {
        let [w,s,e,n]=current.bounds();
        let eps=current.scale*1e-6;
        w>=self.bounds[0]-eps && s>=self.bounds[1]-eps &&
            e<=self.bounds[2]+eps && n<=self.bounds[3]+eps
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
        let ratio=self.viewport.scale/current.scale;
        if !(0.125..=8.0).contains(&ratio){return None;}
        current.rectangle(self.bounds)
    }
}

// Ask for a replacement when half of the available pan reserve is used.
// Compare projected coordinates, not rounded pixel rectangles. At the world
// edge the guard is clipped just like the actual render bounds.
fn covers_with_reserve(rendered:Viewport,bounds:[f64;4],current:Viewport)->bool {
    if rendered.scale!=current.scale {return false;}
    let guard=Viewport{
        width:current.width+(rendered.width-current.width).max(0.0)*0.5,
        height:current.height+(rendered.height-current.height).max(0.0)*0.5,
        ..current
    }.bounds();
    let eps=current.scale*1e-6;
    guard[0]>=bounds[0]-eps && guard[1]>=bounds[1]-eps &&
        guard[2]<=bounds[2]+eps && guard[3]<=bounds[3]+eps
}

// Font lookup is potentially expensive. Load once off the GUI thread.
fn font_database()->Arc<resvg::usvg::fontdb::Database> {
    static DB: OnceLock<Arc<resvg::usvg::fontdb::Database>> = OnceLock::new();
    DB.get_or_init(|| {
        let mut options=resvg::usvg::Options::default();
        let db=options.fontdb_mut();db.load_system_fonts();
        // Explicitly select a family that is available on common platforms.
        for name in ["DejaVu Sans","Noto Sans","Arial","Liberation Sans"] {
            if db.faces().any(|f| f.families.iter().any(|(family,_)|family==name)) {
                db.set_sans_serif_family(name);break;
            }
        }
        options.fontdb
    }).clone()
}

pub(crate) fn check_cancelled(cancel:&AtomicBool)->Result<(),String> {
    if cancel.load(Ordering::Relaxed) {Err("Garmin job cancelled".into())} else {Ok(())}
}

pub(crate) fn render(map:Map,viewport:Viewport,cancel:&AtomicBool)->Result<Option<Rendered>,String> {
    check_cancelled(cancel)?;
    let started=Instant::now();
    let buffered=viewport.buffered();
    let mut retried=false;
    let mut result=match render_frame(&map,buffered,cancel) {
        // A dense map can hit the existing object/vertex/SVG limits in the
        // extra margin. Retry only the requested viewport rather than losing it.
        Err(_) if buffered!=viewport && !cancel.load(Ordering::Relaxed) => {
            retried=true;
            render_frame(&map,viewport,cancel)
        },
        result=>result,
    }?;
    check_cancelled(cancel)?;
    if let Some(frame)=&mut result {
        frame.timings.total=started.elapsed();
        frame.unbuffered_retry=retried;
    }
    Ok(result)
}

fn render_frame(map:&Map,viewport:Viewport,cancel:&AtomicBool)->Result<Option<Rendered>,String> {
    check_cancelled(cancel)?;
    let started=Instant::now();let bounds=viewport.bounds();
    let grid=crate::garmin_tiles::Grid::new(bounds,viewport.scale);
    // Integer world-pixel alignment keeps cached tiles, labels and overlays in
    // the same coordinate system. The frame reports its actual aligned bounds.
    let bounds=grid.map_or(bounds,|g|g.bounds(viewport.scale));
    let [w,s,e,n]=bounds;let [mw,ms,me,mn]=map.bounds;
    if w>=e||s>=n||w>=me||e<=mw||s>=mn||n<=ms {return Ok(None);}
    let (west,south)=lonlat_of(w,s);let (east,north)=lonlat_of(e,n);
    // Guard tiny round-off at the global Mercator limit.
    let max_lat=85.0511287798066;
    let side=grid.map_or_else(||(((e-w).max(n-s))/viewport.scale).clamp(2.0,f64::from(MAX_RENDER_SIDE-1)),|g|{let (w,h)=g.size();f64::from(w.max(h))});
    let view=View::new(west.clamp(-180.0,180.0),south.clamp(-max_lat,max_lat),east.clamp(-180.0,180.0),north.clamp(-max_lat,max_lat),side).map_err(|e|e.to_string())?;
    // Use the established interactive LOD policy (View defaults).
    let view=view.with_feature_tooltips(map.liza_tooltips);
    let (scene,lod_levels,road_lod_levels) = {
        let mut reader=map.reader.lock().map_err(|_|"Garmin renderer lock poisoned".to_owned())?;
        let mut lod_levels:Vec<_>=reader.lod_signature(&view).into_iter().flatten().collect();
        lod_levels.sort_unstable();lod_levels.dedup();
        let mut road_lod_levels:Vec<_>=reader.road_lod_signature(&view).into_iter().flatten().collect();
        road_lod_levels.sort_unstable();road_lod_levels.dedup();
        let scene=reader.render_scene_cancellable(&view,Profile::Foxy,cancel).map_err(|e|e.to_string())?;
        (scene,lod_levels,road_lod_levels)
    };
    check_cancelled(cancel)?;
    let svg=&scene.text;
    let stage=Instant::now();
    let options=resvg::usvg::Options{fontdb:font_database(),..Default::default()};
    let fonts=stage.elapsed();
    check_cancelled(cancel)?;
    let stage=Instant::now();
    // Match the six-decimal SVG viewport dimensions and usvg's f32 size.
    let rounded=|n:f64| ((n*1_000_000.0).round()/1_000_000.0) as f32;
    let (w,h)=(rounded(scene.width),rounded(scene.height));
    let (width,height)=grid.map_or((w.ceil() as u32,h.ceil() as u32),|g|g.size());
    if width==0||height==0||width>MAX_RENDER_SIDE||height>MAX_RENDER_SIDE{return Err("Garmin frame exceeds size limit".into());}
    let mut pixmap=resvg::tiny_skia::Pixmap::new(width,height).ok_or_else(||"Cannot allocate Garmin frame".to_owned())?;
    // Fill first so that the resulting pixels are opaque even at a rounded edge.
    let garminimg::Rgb(r,g,b)=garminimg::SEARCH_BACKGROUND;
    pixmap.fill(resvg::tiny_skia::Color::from_rgba8(r,g,b,255));
    let mut tile_cache=None;
    if let Some(grid)=grid {
        let mut reader=map.reader.lock().map_err(|_|"Garmin renderer lock poisoned".to_owned())?;
        let mut cache=map.tile_cache.lock().map_err(|_|"Garmin tile cache lock poisoned".to_owned())?;
        // A very dense padded tile can exceed the normal scene limits.
        // Preserve the established full-frame path rather than lose the map.
        tile_cache=cache.draw(&mut pixmap,grid,viewport.scale,&mut reader,&view,cancel).ok();
    }
    check_cancelled(cancel)?;
    if tile_cache.is_none() {
        pixmap.fill(resvg::tiny_skia::Color::from_rgba8(r,g,b,255));
        crate::garmin_raster::draw(&mut pixmap,&scene)?;
    }
    check_cancelled(cancel)?;
    let geometry=stage.elapsed();
    let (text_cache,parse,raster)=map.text_cache.lock().map_err(|_|"Garmin text cache lock poisoned".to_owned())?
        .draw(&mut pixmap,&scene.placed_labels,f64::from(w),f64::from(h),&options)?;
    let stage=Instant::now();
    check_cancelled(cancel)?;
    let image=Handle::from_rgba(width,height,pixmap.take());
    let raster=raster+stage.elapsed();
    let stage=Instant::now();
    let hover=Some(Arc::new(crate::garmin_hover::Index::from_scene(&scene,map.liza_tooltips)));
    check_cancelled(cancel)?;
    let index_time=stage.elapsed();
    let total=started.elapsed();
    let timings=Timings{collect:svg.collect_time+index_time,svg:svg.svg_time,fonts,parse,geometry,raster,total};
    Ok(Some(Rendered{viewport,bounds,image,hover,_allocation:None,features:svg.features,
        vertices:svg.vertices,labels:svg.labels,subdivisions:svg.subdivisions,
        skipped:svg.skipped,fallback_features:svg.fallback,fallback_types:svg.fallback_types.len(),
        unbuffered_retry:false,tile_fallback:grid.is_some() && tile_cache.is_none(),
        lod_levels,road_lod_levels,svg_bytes:svg.svg.len(),
        pixel_size:(width,height),timings,text_cache,tile_cache}))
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
        let v=Viewport::new(0.0,0.0,2.0,Size::new(100.0,100.0)).unwrap();
        let r=Viewport::new(10.0,20.0,1.0,Size::new(100.0,100.0)).unwrap().rectangle(v.bounds()).unwrap();
        assert_eq!(r,Rectangle{x:-60.0,y:-30.0,width:200.0,height:200.0});
    }
    fn frame(v:Viewport)->Rendered {
        let zero=Duration::ZERO;
        Rendered{viewport:v,bounds:v.bounds(),image:Handle::from_rgba(1,1,vec![0_u8;4]),hover:None,_allocation:None,
            features:0,vertices:0,labels:0,subdivisions:0,skipped:0,fallback_features:0,fallback_types:0,
            unbuffered_retry:false,tile_fallback:false,lod_levels:vec![],road_lod_levels:vec![],svg_bytes:0,
            pixel_size:(1,1),timings:Timings{collect:zero,svg:zero,fonts:zero,parse:zero,
                geometry:zero,raster:zero,total:zero},text_cache:Default::default(),tile_cache:None}
    }
    #[test] fn hover_matches_the_displayed_frame_and_scale() {
        use garminimg::render::{Item, Scene, RenderedSvg};
        let v=Viewport::new(0.0,0.0,2.0,Size::new(100.0,100.0)).unwrap();
        let scene=Scene {items:vec![Item{key:(1,0x06),xy:vec![(0.0,50.0),(100.0,50.0)],name:"Street".into()}],
            styles:Default::default(),width:100.0,height:100.0,placed_labels:vec![],
            text:RenderedSvg{svg:vec![],features:1,vertices:2,skipped:0,labels:0,styles:0,fallback:0,
                fallback_types:vec![],subdivisions:1,collect_time:Duration::ZERO,svg_time:Duration::ZERO}};
        let mut old=frame(v);old.hover=Some(Arc::new(crate::garmin_hover::Index::from_scene(&scene,true)));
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
        let v=Viewport::new(0.0,0.0,2.0,Size::new(1502.0,975.0)).unwrap();
        let b=v.buffered();
        assert_eq!(b.scale,v.scale);
        assert!((b.width-2253.0).abs()<1e-6);
        assert!((b.height-1462.5).abs()<1e-6);
        let big=Viewport::new(0.0,0.0,2.0,Size::new(2500.0,1600.0)).unwrap().buffered();
        assert!(big.width<=f64::from(MAX_RENDER_SIDE));
        assert_eq!(big.scale,2.0);
        let huge=Viewport::new(0.0,0.0,2.0,Size::new(3000.0,1800.0)).unwrap();
        assert_eq!(huge.buffered(),huge);
    }
    #[test] fn pan_reuses_frame_until_half_reserve_is_used() {
        let v=Viewport::new(0.0,0.0,2.0,Size::new(100.0,100.0)).unwrap();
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
        let v=Viewport::new(world-10.0,0.0,2.0,Size::new(100.0,100.0)).unwrap();
        let f=frame(v.buffered());
        assert!(f.covers(v));
        assert!(f.covers(Viewport{cx:world-1.0,..v}));
        assert!(!f.covers(Viewport{width:160.0,..v}));
        assert!(!f.covers(Viewport{scale:1.0,..v}));
    }
    #[test] fn unbuffered_fallback_refreshes_on_pan() {
        let v=Viewport::new(0.0,0.0,2.0,Size::new(100.0,100.0)).unwrap();
        let mut s=State::default();s.frame=Some(frame(v));
        assert!(!s.next_view(v));assert!(s.next_view(Viewport{cx:1.0,..v}));
    }
    #[test] fn upload_preserves_displayed_frame_and_owns_worker_slot() {
        let v=Viewport::new(0.0,0.0,2.0,Size::new(100.0,100.0)).unwrap();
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
        let v=Viewport::new(0.0,0.0,2.0,Size::new(100.0,100.0)).unwrap();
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
        let v=Viewport::new(0.0,0.0,2.0,Size::new(100.0,100.0)).unwrap();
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
        let v=Viewport::new(0.0,0.0,2.0,Size::new(100.0,100.0)).unwrap();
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
