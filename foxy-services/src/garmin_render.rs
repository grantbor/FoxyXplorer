//! GUI-independent regional Garmin map rendering. The caller owns job scheduling and image upload.
//! Geometry uses tiny-skia with a tile cache; cached label sprites are shaped
//! by usvg/resvg. Full-SVG diagnostics remain in the garminimg library.
use std::{path::PathBuf, sync::{Arc, Mutex, OnceLock, atomic::{AtomicBool, Ordering}}, time::{Duration, Instant}};
use garminimg::render::{MapRenderer, Profile, View};
pub use garminimg::render::MAX_RENDER_SIDE;
use foxy_core::map::{R, lonlat_of, merc_of};
pub use crate::garmin_hover::Index as HoverIndex;
pub use crate::garmin_text::Stats as TextCacheStats;
pub use crate::garmin_tiles::Stats as TileCacheStats;

#[derive(Debug, Clone)]
pub struct Map {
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
        Ok(Self::from_reader(path, reader))
    }
    /// A document picker grants a file, not necessarily a filesystem path.
    /// The display name is metadata only. The reader owns the open file.
    pub fn from_file(file: std::fs::File, name: &str, cancel: &AtomicBool) -> Result<Self, String> {
        let reader = MapRenderer::from_file_cancellable(file, cancel)
            .map_err(|e| format!("{name}: {e}"))?;
        Ok(Self::from_reader(name.into(), reader))
    }
    fn from_reader(path: PathBuf, reader: MapRenderer) -> Self {
        let [w,s,e,n] = reader.bounds();
        let (w,s) = merc_of(w,s);
        let (e,n) = merc_of(e,n);
        Self {path, bounds:[w,s,e,n], osm_credit:reader.osm_credit(), liza_style:reader.liza_style(), liza_tooltips:reader.liza_tooltips(), reader:Arc::new(Mutex::new(reader)),text_cache:Default::default(),tile_cache:Default::default()}
    }
    pub fn release_render_caches(&mut self) {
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
    pub fn fit(&self, width: f64, height: f64) -> (f64,f64,f64) {
        let [w,s,e,n] = self.bounds;
        ((w+e)/2.0,(s+n)/2.0,1.05*((e-w)/width.max(1.0)).max((n-s)/height.max(1.0)))
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Viewport {
    pub cx: f64, pub cy: f64, pub scale: f64, pub width: f64, pub height: f64,
}
// Reserve 25% of each visible dimension on both sides, without reducing
// the pixel density of an ordinary viewport to make room for the reserve.
const PAN_BUFFER: f64 = 1.50;

impl Viewport {
    pub fn new(cx:f64,cy:f64,scale:f64,width:f64,height:f64)->Option<Self> {
        if [cx,cy,scale,width,height].iter().all(|v|v.is_finite()) && scale>0.0 && width>=2.0 && height>=2.0 {
            Some(Self{cx,cy,scale,width,height})
        } else {None}
    }
    pub fn bounds(self)->[f64;4] {
        let world=std::f64::consts::PI*R;
        [(self.cx-self.width*self.scale/2.0).clamp(-world,world),
         (self.cy-self.height*self.scale/2.0).clamp(-world,world),
         (self.cx+self.width*self.scale/2.0).clamp(-world,world),
         (self.cy+self.height*self.scale/2.0).clamp(-world,world)]
    }
    pub fn buffered(self)->Self {
        // Leave one pixel for floating-point rounding in the SVG dimensions.
        let cap=f64::from(MAX_RENDER_SIDE-1);
        let factor=(cap/self.width.max(self.height)).clamp(1.0,PAN_BUFFER);
        Self{width:self.width*factor,height:self.height*factor,..self}
    }
    pub fn rectangle(self,b:[f64;4])->Option<[f32;4]> {
        let [w,s,e,n]=b;
        let x=(w-self.cx)/self.scale+self.width/2.0;
        let y=(self.cy-n)/self.scale+self.height/2.0;
        let width=(e-w)/self.scale;let height=(n-s)/self.scale;
        if ![x,y,width,height].iter().all(|v|v.is_finite())||width<=0.0||height<=0.0||x>=self.width||y>=self.height||x+width<=0.0||y+height<=0.0{return None;}
        Some([x as f32,y as f32,width as f32,height as f32])
    }
}
#[derive(Debug, Clone)]
pub struct FrameInfo {
    pub viewport: Viewport,
    pub bounds: [f64;4],
    pub hover: Option<Arc<HoverIndex>>,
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
    pub text_cache: TextCacheStats,
    pub tile_cache: Option<TileCacheStats>,
}
#[derive(Debug, Clone, Copy)]
pub struct Timings {
    pub collect: Duration,
    pub svg: Duration,
    pub fonts: Duration,
    pub parse: Duration,
    pub geometry: Duration,
    pub raster: Duration,
    pub total: Duration,
}
impl FrameInfo {
    pub fn scale(&self)->f64 { self.viewport.scale }
    pub fn covers(&self,current:Viewport)->bool {
        covers_with_reserve(self.viewport,self.bounds,current)
    }
    pub fn fully_covers(&self,current:Viewport)->bool {
        let [w,s,e,n]=current.bounds();
        let eps=current.scale*1e-6;
        w>=self.bounds[0]-eps && s>=self.bounds[1]-eps &&
            e<=self.bounds[2]+eps && n<=self.bounds[3]+eps
    }
    pub fn rect(&self,current:Viewport)->Option<[f32;4]> {
        let ratio=self.viewport.scale/current.scale;
        if !(0.125..=8.0).contains(&ratio){return None;}
        current.rectangle(self.bounds)
    }
}

/// Opaque RGBA8 pixels and the metadata for exactly this completed frame.
/// The GUI can consume the pixel buffer without copying it into another Vec.
#[derive(Debug)]
pub struct Frame {
    pub info: FrameInfo,
    pub rgba: Vec<u8>,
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
        // fontdb does not scan Android's system fonts. Avoid loading the
        // entire directory (including large CJK fonts) into a mobile process.
        #[cfg(target_os = "android")]
        {
            for file in ["Roboto-Regular.ttf", "RobotoStatic-Regular.ttf", "NotoSans-Regular.ttf"] {
                if db.load_font_file(format!("/system/fonts/{file}")).is_ok() { break; }
            }
            let family = db.faces().find_map(|f| f.families.first().map(|p| p.0.clone()));
            if let Some(name) = family {
                db.set_sans_serif_family(name);
            }
        }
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

pub fn render(map:Map,viewport:Viewport,cancel:&AtomicBool)->Result<Option<Frame>,String> {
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
        frame.info.timings.total=started.elapsed();
        frame.info.unbuffered_retry=retried;
    }
    Ok(result)
}

fn render_frame(map:&Map,viewport:Viewport,cancel:&AtomicBool)->Result<Option<Frame>,String> {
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
    let rgba=pixmap.take();
    let raster=raster+stage.elapsed();
    let stage=Instant::now();
    let hover=Some(Arc::new(crate::garmin_hover::Index::from_scene(&scene,map.liza_tooltips)));
    check_cancelled(cancel)?;
    let index_time=stage.elapsed();
    let total=started.elapsed();
    let timings=Timings{collect:svg.collect_time+index_time,svg:svg.svg_time,fonts,parse,geometry,raster,total};
    Ok(Some(Frame{rgba,info:FrameInfo{viewport,bounds,hover,features:svg.features,
        vertices:svg.vertices,labels:svg.labels,subdivisions:svg.subdivisions,
        skipped:svg.skipped,fallback_features:svg.fallback,fallback_types:svg.fallback_types.len(),
        unbuffered_retry:false,tile_fallback:grid.is_some() && tile_cache.is_none(),
        lod_levels,road_lod_levels,svg_bytes:svg.svg.len(),
        pixel_size:(width,height),timings,text_cache,tile_cache}}))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn viewport_rectangle_and_buffer_use_projected_metres() {
        let original = Viewport::new(0.0, 0.0, 2.0, 100.0, 100.0).unwrap();
        let moved = Viewport::new(10.0, 20.0, 1.0, 100.0, 100.0).unwrap();
        assert_eq!(moved.rectangle(original.bounds()), Some([-60.0, -30.0, 200.0, 200.0]));
        let buffered = original.buffered();
        assert_eq!(buffered.scale, original.scale);
        assert_eq!(buffered.bounds(), [-150.0, -150.0, 150.0, 150.0]);
        assert!(covers_with_reserve(buffered, buffered.bounds(), Viewport { cx: 24.0, ..original }));
        assert!(!covers_with_reserve(buffered, buffered.bounds(), Viewport { cx: 26.0, ..original }));
    }

    #[test]
    fn invalid_viewport_and_cancelled_open_are_rejected() {
        assert!(Viewport::new(0.0, 0.0, 0.0, 100.0, 100.0).is_none());
        assert!(Viewport::new(f64::NAN, 0.0, 1.0, 100.0, 100.0).is_none());
        assert!(Viewport::new(0.0, 0.0, 1.0, 1.0, 100.0).is_none());
        let error = Map::open(PathBuf::from("unused.img"), &AtomicBool::new(true)).unwrap_err();
        assert!(error.contains("Garmin job cancelled"));
    }
}
