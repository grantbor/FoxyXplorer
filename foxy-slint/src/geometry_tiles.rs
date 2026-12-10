//! S3.9: a bounded RAM-only cache of transparent line tiles. One reference
//! scale by default; optionally retain recent reference bands (S3.19).
//! No I/O, no full-screen raster and no Path items in the measured tile mode.
use crate::{TileView, geometry::{Geometry, DrawStats, LineTileScene, TileWork}, map::{Camera, Viewport, REPLAY_STEPS, replay_camera}};
use slint::{Image, Rgba8Pixel, SharedPixelBuffer};
use std::{collections::{BTreeSet, HashMap}, time::Instant};

// S3.14: vary the tile lattice, not the reference raster resolution.
// Keep the same worst-case source pixel budget (128 MiB) at every size.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum TileSize { #[default] S512, S256, S128 }
impl TileSize {
    pub fn parse(s: &str) -> Option<Self> {
        match s { "512" => Some(Self::S512), "256" => Some(Self::S256), "128" => Some(Self::S128), _ => None }
    }
    pub fn pixels(self) -> u32 {
        match self { Self::S512 => 512, Self::S256 => 256, Self::S128 => 128 }
    }
    fn capacity(self) -> usize {
        let side = self.pixels() as usize;
        (128 * 512 * 512) / (side * side)
    }
}
const RADIUS: f64 = 0.25;
// One active band plus up to four previously used bands, with a shared
// entry budget (128 MiB worst-case full tile pixels across ALL bands).
// Bound additional copies of prepared geometry independently of tile pixels.
const RETAINED_BANDS: usize = 4;
const RETAINED_SCENE_BYTES: usize = 32 * 1024 * 1024;
pub type Id = (i64, i64);

#[derive(Clone, Copy, Debug)]
struct Band { zoom: f64, dpi: f64, scale: f64, lod_scale: f64, raster_dpi: f64, tile_size: TileSize }
impl Band {
    fn new(v: Viewport, c: Camera, tile_size: TileSize) -> Self {
        let raster_dpi = v.dpi * RADIUS.exp2();
        let scale = c.world_size() * raster_dpi;
        Self { zoom: c.zoom, dpi: v.dpi, scale, lod_scale: scale, raster_dpi, tile_size }
    }
    // Preserve the actual viewport DPI for placement/invalidations and the
    // full-density scale for LOD. Cap only the static layer's sampling density
    // before applying the existing reference-band oversampling factor.
    fn with_dpi_cap(mut self, c: Camera, cap: Option<f64>) -> Self {
        if let Some(cap) = cap.filter(|&cap| cap < self.dpi) {
            self.raster_dpi = cap * RADIUS.exp2();
            self.scale = c.world_size() * self.raster_dpi;
        }
        self
    }
    fn accepts(self, v: Viewport, c: Camera) -> bool {
        self.dpi == v.dpi && (self.zoom-c.zoom).abs() <= RADIUS + 1e-10
    }
    fn ids(self, v: Viewport, c: Camera) -> Result<Vec<Id>, &'static str> {
        let (x,y) = c.world_position();
        let size = c.world_size();
        let to_tile = |p: f64| p*self.scale/f64::from(self.tile_size.pixels());
        let x0 = to_tile(x-v.w/(2.0*size)).floor() as i64;
        let x1 = to_tile(x+v.w/(2.0*size)).ceil() as i64;
        let y0 = to_tile(y-v.h/(2.0*size)).floor() as i64;
        let y1 = to_tile(y+v.h/(2.0*size)).ceil() as i64;
        let count = (x1-x0).saturating_mul(y1-y0);
        if count <= 0 || count > self.tile_size.capacity() as i64 {
            return Err("line tile viewport exceeds size-dependent capacity");
        }
        Ok((y0..y1).flat_map(|y| (x0..x1).map(move |x| (x,y))).collect())
    }
    fn placement(self, id: Id, v: Viewport, c: Camera, picture: Image) -> TileView {
        let (cx,cy) = c.world_position();
        let size = c.world_size();
        let edge = |i: i64, center: f64, extent: f64| {
            (((i as f64*f64::from(self.tile_size.pixels())/self.scale-center)*size+extent/2.0)*v.dpi).round()/v.dpi
        };
        let (left,top) = (edge(id.0,cx,v.w),edge(id.1,cy,v.h));
        TileView { left: left as f32, top: top as f32,
            tile_width: (edge(id.0+1,cx,v.w)-left) as f32,
            tile_height: (edge(id.1+1,cy,v.h)-top) as f32, picture }
    }
    fn replay_ids(self, v: Viewport, base: Camera) -> Result<Vec<Id>, &'static str> {
        let mut ids = BTreeSet::new();
        for step in 0..=REPLAY_STEPS {
            let c = if step == 0 { base } else { replay_camera(base,v,step) };
            if !self.accepts(v,c) { return Err("line tile zoom band does not cover replay"); }
            ids.extend(self.ids(v,c)?);
            if ids.len() > self.tile_size.capacity() { return Err("line tile replay exceeds size-dependent capacity"); }
        }
        Ok(ids.into_iter().collect())
    }
}

// S3.13: keep the world-aligned tile lattice and only trim
// fully transparent margins of the cached image. Leave a two-pixel clear
// guard where available, so linear filtering near a cut does not clamp to ink.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct PixelRect { x: u32, y: u32, w: u32, h: u32 }
impl PixelRect {
    fn full(side: u32) -> Self { Self { x: 0, y: 0, w: side, h: side } }
    fn bounds(bytes: &[u8], side: u32) -> Option<Self> {
        debug_assert_eq!(bytes.len(), Self::full(side).bytes());
        let (mut x0, mut y0, mut x1, mut y1) = (side, side, 0u32, 0u32);
        for (i,p) in bytes.chunks_exact(4).enumerate() {
            if p[3] == 0 { continue; }
            let (x,y) = (i as u32 % side, i as u32 / side);
            x0=x0.min(x); y0=y0.min(y); x1=x1.max(x+1); y1=y1.max(y+1);
        }
        if x1 == 0 { return None; }
        let (x,y) = (x0.saturating_sub(2),y0.saturating_sub(2));
        Some(Self { x,y,w:(x1+2).min(side)-x,h:(y1+2).min(side)-y })
    }
    fn bytes(self) -> usize { self.w as usize*self.h as usize*4 }
    fn copy_pixels(self, full: &[u8], dest: &mut [u8], side: u32) {
        let row_bytes = self.w as usize*4;
        for (i,row) in dest.chunks_exact_mut(row_bytes).enumerate() {
            let start = ((self.y as usize+i)*side as usize+self.x as usize)*4;
            row.copy_from_slice(&full[start..start+row_bytes]);
        }
    }
    fn place(self, mut row: TileView, side: u32) -> TileView {
        if self != Self::full(side) {
            // Sub-rectangle of the *same* rounded full-tile rectangle. Do
            // not independently snap the new edges or stretch the contents.
            let sx = row.tile_width / side as f32;
            let sy = row.tile_height / side as f32;
            row.left += self.x as f32*sx;
            row.top += self.y as f32*sy;
            row.tile_width = self.w as f32*sx;
            row.tile_height = self.h as f32*sy;
        }
        row
    }
}
// Only the pixel representation differs between synchronous and worker caches.
// All band selection, geometry, cropping and eviction rules are shared.
pub trait TilePixels: Clone {
    fn from_buffer(pixels: SharedPixelBuffer<Rgba8Pixel>) -> Self;
}
impl TilePixels for Image {
    fn from_buffer(pixels: SharedPixelBuffer<Rgba8Pixel>) -> Self {
        Image::from_rgba8_premultiplied(pixels)
    }
}
#[derive(Clone)]
struct CachedTile<P> { rect: PixelRect, picture: P }
fn visible_pixels(row: &TileView, v: Viewport) -> f64 {
    let x = f64::from(row.left);
    let y = f64::from(row.top);
    let w = ((x+f64::from(row.tile_width)).min(v.w)-x.max(0.0)).max(0.0);
    let h = ((y+f64::from(row.tile_height)).min(v.h)-y.max(0.0)).max(0.0);
    w*h*v.dpi*v.dpi
}
struct Active<P> { band: Band, scene: LineTileScene, entries: HashMap<Id, Option<CachedTile<P>>>, compact: bool, lod: bool, scene_bytes: usize }
pub struct TileCache<P> {
    active: Option<Active<P>>,
    // Oldest first. The most recently deactivated band is last.
    retained: Vec<Active<P>>,
    multi_band: bool,
    // Optional soft target for actual cached RGBA bytes (not process RAM).
    // Protect the complete active band; trim only inactive bands.
    pixel_target: Option<usize>,
    raster_dpi_cap: Option<f64>,
    block_culling: bool,
    tiled_grid_markers: bool, compact: bool, tile_size: TileSize,
}
pub type LineTiles = TileCache<Image>;
impl<P> Default for TileCache<P> {
    fn default() -> Self {
        Self { active: None, retained: Vec::new(), multi_band: false,
            pixel_target: None, raster_dpi_cap: None, block_culling: false,
            tiled_grid_markers: false, compact: false, tile_size: TileSize::default() }
    }
}
#[derive(Default, Debug, Clone, Copy)]
pub struct FrameStats {
    pub hits: usize, pub builds: usize, pub rows: usize, pub entries: usize, pub bytes: usize,
    pub reference_zoom: f64, pub prepare_ms: f64, pub raster_dpi: f64,
    pub compact: bool, pub full_quad_pixels: f64, pub shown_quad_pixels: f64, pub side: u32,
    pub multi_band: bool, pub band_reused: bool, pub bands: usize, pub total_bytes: usize,
    pub budget_evictions: usize,
    pub block_culling: bool, pub tested_edges: u64, pub skipped_edges: u64, pub ensure_ms: f64,
}
impl<P: TilePixels> Active<P> {
    fn ensure(&mut self, ids: &[Id]) -> Result<(usize,usize,TileWork), &'static str> {
        let missing = ids.iter().filter(|id| !self.entries.contains_key(*id)).count();
        // Never evict a requested tile. Retain all other tiles until pressure.
        if self.entries.len()+missing > self.band.tile_size.capacity() {
            let keep: BTreeSet<_> = ids.iter().copied().collect();
            self.entries.retain(|id,_| keep.contains(id));
        }
        let side = self.band.tile_size.pixels();
        let mut builds = 0;
        let mut work = TileWork::default();
        for &id in ids {
            if self.entries.contains_key(&id) { continue; }
            let rgba = self.scene.render_counted(id.0 as f64*f64::from(side),id.1 as f64*f64::from(side),side,&mut work)?;
            let image = rgba.and_then(|bytes| {
                let rect = if self.compact { PixelRect::bounds(&bytes,side)? } else { PixelRect::full(side) };
                let mut pixels = SharedPixelBuffer::<Rgba8Pixel>::new(rect.w,rect.h);
                if rect == PixelRect::full(side) { pixels.make_mut_bytes().copy_from_slice(&bytes); }
                else { rect.copy_pixels(&bytes,pixels.make_mut_bytes(),side); }
                Some(CachedTile { rect, picture: P::from_buffer(pixels) })
            });
            self.entries.insert(id,image);
            builds += 1;
        }
        Ok((ids.len()-builds, builds, work))
    }
    fn bytes(&self) -> usize { self.entries.values().filter_map(|i| i.as_ref()).map(|i| i.rect.bytes()).sum() }
}
impl<P: TilePixels> TileCache<P> {
    pub fn new(tiled_grid_markers: bool, compact: bool, tile_size: TileSize) -> Self {
        Self { tiled_grid_markers, compact, tile_size, ..Self::default() }
    }
    pub fn with_multi_band(mut self, enabled: bool) -> Self {
        self.multi_band = enabled;
        self
    }
    /// An additional soft byte target; the original shared entry cap still applies.
    pub fn with_pixel_target(mut self, bytes: usize) -> Self {
        self.pixel_target = Some(bytes);
        self
    }
    /// Optional cap on reference sampling DPI before band oversampling.
    /// A new cache must be constructed when changing this policy.
    pub fn with_raster_dpi_cap(mut self, cap: f64) -> Self {
        assert!(cap.is_finite() && cap >= 1.0);
        self.raster_dpi_cap = Some(cap);
        // Also safe if called on an already populated cache.
        self.active = None;
        self.retained.clear();
        self
    }
    pub fn with_block_culling(mut self, enabled: bool) -> Self {
        self.block_culling = enabled;
        self
    }
    // Keep an accepting active band to avoid churn. On a crossing, reuse
    // the closest accepting inactive band (most recent on a tie); otherwise
    // create a scene exactly as before. No tolerance or LOD rule changes.
    // Geometry is immutable for this experimental application's lifetime.
    fn select(&mut self, g: &Geometry, v: Viewport, c: Camera, lod: bool, exact: bool) -> bool {
        // A changed DPI or LOD policy invalidates every cached scene/image.
        if self.active.as_ref().is_some_and(|a| a.band.dpi != v.dpi || a.lod != lod) {
            self.active = None;
            self.retained.clear();
        }
        let accepts = |a: &Active<P>| a.band.accepts(v,c) && (!exact || a.band.zoom == c.zoom);
        if self.active.as_ref().is_some_and(accepts) { return false; }
        let previous = self.active.take();
        let found = if self.multi_band {
            self.retained.iter().enumerate().rev().filter(|(_,a)| accepts(a))
                .min_by(|(_,a),(_,b)| (a.band.zoom-c.zoom).abs().total_cmp(&(b.band.zoom-c.zoom).abs()))
                .map(|(i,_)| i)
        } else { None };
        let reused = found.is_some();
        self.active = Some(if let Some(i) = found { self.retained.remove(i) }
            else {
                let band = Band::new(v,c,self.tile_size).with_dpi_cap(c,self.raster_dpi_cap);
                let mut scene = g.line_tile_scene_with_lod_scale(band.scale,band.raster_dpi,band.lod_scale,lod,self.tiled_grid_markers);
                if self.block_culling { scene.build_edge_blocks(); }
                let scene_bytes = if self.multi_band { scene.heap_bytes() } else { 0 };
                Active { band, scene, entries: HashMap::new(), compact: self.compact, lod, scene_bytes }
            });
        if self.multi_band {
            if let Some(old) = previous { self.retained.push(old); }
        }
        reused
    }
    // Reserve room for the active view before allocation. Active::ensure
    // already caps the active band and never evicts a requested tile.
    // Evict entire inactive bands in LRU order, including empty entries.
    fn trim_retained(&mut self, ids: &[Id]) {
        if self.retained.is_empty() { return; }
        let active = self.active.as_ref().expect("line tile band");
        let capacity = self.tile_size.capacity();
        let missing = ids.iter().filter(|id| !active.entries.contains_key(*id)).count();
        let projected = (active.entries.len() + missing).min(capacity);
        while !self.retained.is_empty() && (self.retained.len() > RETAINED_BANDS
            || projected + self.retained.iter().map(|a| a.entries.len()).sum::<usize>() > capacity
            || self.retained.iter().map(|a| a.scene_bytes).sum::<usize>() > RETAINED_SCENE_BYTES) {
            self.retained.remove(0);
        }
    }
    // Use actual compact image sizes after construction, not the maximum
    // untrimmed tile size. The active band is never evicted by this policy.
    // The target may be exceeded by the active band alone or transiently
    // during construction; the original hard entry cap is unchanged.
    fn trim_pixel_target(&mut self, active_bytes: usize) -> (usize,usize) {
        let mut retained_bytes: usize = self.retained.iter().map(|a| a.bytes()).sum();
        let mut evictions = 0;
        if let Some(target) = self.pixel_target {
            while !self.retained.is_empty() && active_bytes + retained_bytes > target {
                let old = self.retained.remove(0);
                retained_bytes -= old.bytes();
                evictions += 1;
            }
        }
        (retained_bytes,evictions)
    }
    /// Start a measured pass with a fresh scene and empty tile cache, at
    /// exactly the same reference scale used by the warmed replay.
    pub fn begin_cold_replay(&mut self, g: &Geometry, v: Viewport, c: Camera, lod: bool) {
        self.active = None;
        self.retained.clear();
        self.select(g,v,c,lod,true);
    }
    pub fn warm_replay(&mut self, g: &Geometry, v: Viewport, c: Camera, lod: bool) -> Result<(), &'static str> {
        let start = Instant::now();
        self.select(g,v,c,lod,true);
        let ids = self.active.as_ref().expect("line tile band").band.replay_ids(v,c)?;
        self.trim_retained(&ids);
        let a = self.active.as_mut().expect("line tile band");
        let (hits,builds,_) = a.ensure(&ids)?;
        let bytes = a.bytes();
        self.trim_pixel_target(bytes);
        let a = self.active.as_ref().expect("line tile band");
        println!("[slint-s3] line_tile_coverage required={} ready={} hits={hits} builds={builds} cached_nonempty={} cache_mib={:.2} reference_zoom={:.3} prepare_ms={:.3} side={} capacity={}",
            ids.len(),ids.len(),a.entries.values().filter(|i|i.is_some()).count(),a.bytes() as f64/1048576.0,a.band.zoom,start.elapsed().as_secs_f64()*1000.0,
            a.band.tile_size.pixels(),a.band.tile_size.capacity());
        Ok(())
    }
    fn prepare(&mut self, g: &Geometry, v: Viewport, c: Camera, lod: bool, stats: &mut DrawStats)
        -> Result<(Vec<Id>, FrameStats), &'static str> {
        let start = Instant::now();
        let band_reused = self.select(g,v,c,lod,false);
        let ids = self.active.as_ref().expect("line tile band").band.ids(v,c)?;
        self.trim_retained(&ids);
        let a = self.active.as_mut().expect("line tile band");
        let ensure_start = Instant::now();
        let (hits,builds,work) = a.ensure(&ids)?;
        let ensure_ms = ensure_start.elapsed().as_secs_f64()*1000.0;
        let bytes = a.bytes();
        let (retained_bytes,budget_evictions) = self.trim_pixel_target(bytes);
        let bands = 1 + self.retained.len();
        let a = self.active.as_ref().expect("line tile band");
        a.scene.add_stats(stats);
        let sample = FrameStats { hits, builds, entries: a.entries.len(), bytes,
            reference_zoom: a.band.zoom, prepare_ms: start.elapsed().as_secs_f64()*1000.0, raster_dpi: a.band.raster_dpi,
            compact: a.compact, side: a.band.tile_size.pixels(),
            multi_band: self.multi_band, band_reused, bands, total_bytes: bytes + retained_bytes,
            budget_evictions, block_culling: self.block_culling, tested_edges: work.tested_edges,
            skipped_edges: work.skipped_edges, ensure_ms, ..FrameStats::default() };
        Ok((ids,sample))
    }
}
impl TileCache<Image> {
    pub fn frame(&mut self, g: &Geometry, v: Viewport, c: Camera, lod: bool, stats: &mut DrawStats)
        -> Result<(Vec<Id>, Vec<TileView>, FrameStats), &'static str> {
        let start = Instant::now();
        let (ids,mut sample)=self.prepare(g,v,c,lod,stats)?;
        let a=self.active.as_ref().expect("line tile band");
        let mut keys = Vec::new();
        let mut rows = Vec::new();
        for id in ids {
            if let Some(Some(image)) = a.entries.get(&id) {
                let full = a.band.placement(id,v,c,image.picture.clone());
                sample.full_quad_pixels += visible_pixels(&full,v);
                let row = image.rect.place(full,a.band.tile_size.pixels());
                sample.shown_quad_pixels += visible_pixels(&row,v);
                keys.push(id);
                rows.push(row);
            }
        }
        sample.rows=rows.len();
        sample.prepare_ms=start.elapsed().as_secs_f64()*1000.0;
        Ok((keys,rows,sample))
    }

}

// Also used by the desktop shell. The S3 benchmark keeps its synchronous path.
#[allow(dead_code)]
#[path = "geometry_tiles_background.rs"]
pub mod background;

#[cfg(test)]
mod tests {
    use super::*;
    const SIZES: [TileSize; 3] = [TileSize::S512, TileSize::S256, TileSize::S128];
    #[test]
    fn tile_size_budget_is_constant() {
        for (size, capacity) in SIZES.into_iter().zip([128,512,2048]) {
            let side = size.pixels() as usize;
            assert_eq!(size.capacity(),capacity);
            assert_eq!(size.capacity()*side*side*4,128*1024*1024);
            assert_eq!(TileSize::parse(&side.to_string()),Some(size));
        }
        assert_eq!(TileSize::default(),TileSize::S512);
        assert_eq!(TileSize::parse("64"),None);
    }
    #[test]
    fn reference_band_covers_whole_replay_at_user_resolution() {
        let c = Camera::from_lat_lon(55.518843,59.587983,13.0).unwrap();
        let v = Viewport::new(3000.0,1571.2,1.25).unwrap();
        for tile_size in SIZES {
            let b = Band::new(v,c,tile_size);
            let ids = b.replay_ids(v,c).unwrap();
            assert!(!ids.is_empty() && ids.len() <= tile_size.capacity());
            for step in 0..=REPLAY_STEPS {
                let frame = replay_camera(c,v,step);
                assert!(b.accepts(v,frame));
                for id in b.ids(v,frame).unwrap() { assert!(ids.binary_search(&id).is_ok()); }
            }
            assert!(!b.accepts(Viewport { dpi: 2.0,..v },c));
            assert_eq!(b.scale,Band::new(v,c,TileSize::S512).scale);
            assert_eq!(b.raster_dpi,Band::new(v,c,TileSize::S512).raster_dpi);
        }
    }
    #[test]
    fn mobile_sampling_cap_preserves_lod_and_physical_placement() {
        let c = Camera::from_lat_lon(55.518843,59.587983,13.0).unwrap();
        let v = Viewport::new(351.4,465.7,3.5).unwrap();
        let full = Band::new(v,c,TileSize::S256);
        let reduced = full.with_dpi_cap(c,Some(2.5));
        assert_eq!(reduced.dpi,v.dpi);
        assert_eq!(reduced.lod_scale,full.lod_scale);
        assert!((reduced.scale/full.scale-2.5/3.5).abs()<1e-12);
        assert!(reduced.ids(v,c).unwrap().len()<full.ids(v,c).unwrap().len());
        assert_eq!(full.with_dpi_cap(c,Some(4.0)).scale,full.scale);
        for id in reduced.ids(v,c).unwrap() {
            let row=reduced.placement(id,v,c,Image::default());
            let right=reduced.placement((id.0+1,id.1),v,c,Image::default());
            let below=reduced.placement((id.0,id.1+1),v,c,Image::default());
            assert!((row.left+row.tile_width-right.left).abs()<0.001);
            assert!((row.top+row.tile_height-below.top).abs()<0.001);
            let (cx,cy)=c.world_position();
            let expected_x=(id.0 as f64*256.0/reduced.scale-cx)*c.world_size()+v.w/2.0;
            let expected_y=(id.1 as f64*256.0/reduced.scale-cy)*c.world_size()+v.h/2.0;
            assert!((f64::from(row.left)-expected_x).abs()<=0.5/v.dpi+0.001);
            assert!((f64::from(row.top)-expected_y).abs()<=0.5/v.dpi+0.001);
        }
        let g=Geometry::stress(c,10000).unwrap();
        let mut original=DrawStats::default();
        let mut capped=DrawStats::default();
        g.line_tile_scene(full.scale,full.raster_dpi,true,true).add_stats(&mut original);
        g.line_tile_scene_with_lod_scale(reduced.scale,reduced.raster_dpi,reduced.lod_scale,true,true).add_stats(&mut capped);
        assert!(original.track_drawn_vertices>0);
        assert_eq!(original.track_drawn_vertices,capped.track_drawn_vertices);
        assert_eq!(original.track_source_vertices,capped.track_source_vertices);
    }
    #[test]
    fn mobile_sampling_cap_resets_existing_cache_and_warms_selected_density() {
        let c = Camera::from_lat_lon(55.518843,59.587983,13.0).unwrap();
        let v = Viewport::new(351.4,465.7,3.5).unwrap();
        let g = Geometry::default();
        let mut cache=LineTiles::new(true,true,TileSize::S256).with_multi_band(true);
        cache.warm_replay(&g,v,c,true).unwrap();
        let before=cache.active.as_ref().unwrap().entries.len();
        cache=cache.with_raster_dpi_cap(2.5);
        assert!(cache.active.is_none() && cache.retained.is_empty());
        cache.warm_replay(&g,v,c,true).unwrap();
        assert!(cache.active.as_ref().unwrap().entries.len()<before);
        let (_,_,frame)=cache.frame(&g,v,c,true,&mut DrawStats::default()).unwrap();
        assert_eq!(frame.builds,0);
        assert_eq!(frame.raster_dpi,2.5*RADIUS.exp2());
    }
    #[test]
    fn warm_replay_caches_empty_tiles_too() {
        let c = Camera::from_lat_lon(55.518843,59.587983,13.0).unwrap();
        let v = Viewport::new(3000.0,1571.2,1.25).unwrap();
        let g = Geometry::default();
        for tile_size in SIZES {
            let mut cache = LineTiles::new(false,true,tile_size);
            cache.warm_replay(&g,v,c,true).unwrap();
            let expected = cache.active.as_ref().unwrap().entries.len();
            assert!(expected > 0);
            for step in 0..=REPLAY_STEPS {
                let mut stats = DrawStats::default();
                let (_,rows,frame) = cache.frame(&g,v,replay_camera(c,v,step),true,&mut stats).unwrap();
                assert!(rows.is_empty() && frame.hits > 0);
                assert_eq!((frame.builds,frame.entries,frame.bytes,frame.side),(0,expected,0,tile_size.pixels()));
            }
            cache.warm_replay(&g,v,c,true).unwrap();
            assert_eq!(cache.active.as_ref().unwrap().entries.len(),expected);
        }
    }
    #[test]
    fn cold_replay_resets_warmed_entries_and_preserves_reference() {
        let c = Camera::from_lat_lon(55.518843,59.587983,13.0).unwrap();
        let v = Viewport::new(1200.0,800.0,1.25).unwrap();
        let g = Geometry::default();
        for size in SIZES {
            let mut cache = LineTiles::new(false,true,size);
            cache.warm_replay(&g,v,c,true).unwrap();
            assert!(!cache.active.as_ref().unwrap().entries.is_empty());
            cache.begin_cold_replay(&g,v,c,true);
            assert!(cache.active.as_ref().unwrap().entries.is_empty());
            let step = replay_camera(c,v,1);
            let mut stats = DrawStats::default();
            let (_,_,first) = cache.frame(&g,v,step,true,&mut stats).unwrap();
            assert!(first.builds > 0);
            assert_eq!(first.hits,0);
            assert_eq!(first.reference_zoom,c.zoom);
            let (_,_,again) = cache.frame(&g,v,step,true,&mut stats).unwrap();
            assert_eq!(again.builds,0);
            assert_eq!(again.hits,first.builds);
            assert_eq!(again.reference_zoom,c.zoom);
        }
    }
    #[test]
    fn multi_band_reuses_reference_on_zoom_return_and_cold_reset() {
        let c = Camera::from_lat_lon(55.518843,59.587983,13.0).unwrap();
        let v = Viewport::new(1200.0,800.0,1.25).unwrap();
        let g = Geometry::default();
        let mut cache = LineTiles::new(false,true,TileSize::S256).with_multi_band(true);
        let frame = |cache: &mut LineTiles, zoom: f64, dpi: f64, lod: bool| {
            let mut stats = DrawStats::default();
            cache.frame(&g,Viewport { dpi,..v },Camera::from_lat_lon(55.518843,59.587983,zoom).unwrap(),lod,&mut stats).unwrap().2
        };
        let first = frame(&mut cache,13.0,v.dpi,true);
        assert!(first.builds > 0 && !first.band_reused);
        let second = frame(&mut cache,13.4,v.dpi,true);
        assert!(second.builds > 0 && !second.band_reused && second.bands == 2);
        let returned = frame(&mut cache,13.0,v.dpi,true);
        assert!(returned.band_reused && returned.builds == 0);
        assert_eq!(returned.reference_zoom,13.0);
        // DPI or LOD changes must not revive obsolete images.
        let dpi = frame(&mut cache,13.0,1.5,true);
        assert!(!dpi.band_reused && dpi.builds > 0 && dpi.bands == 1);
        let lod = frame(&mut cache,13.0,1.5,false);
        assert!(!lod.band_reused && lod.builds > 0 && lod.bands == 1);
        frame(&mut cache,13.4,1.5,false);
        cache.begin_cold_replay(&g,v,c,true);
        assert!(cache.retained.is_empty());
        assert!(cache.active.as_ref().unwrap().entries.is_empty());
        assert!(frame(&mut cache,13.0,v.dpi,true).builds > 0);
    }
    #[test]
    fn multi_band_wide_replay_reduces_builds_under_shared_budget() {
        use crate::map::ReplayMotion;
        let c = Camera::from_lat_lon(55.518843,59.587983,13.0).unwrap();
        let v = Viewport::new(1704.0,1062.4,1.25).unwrap();
        let g = Geometry::default();
        let run = |enabled| {
            let size = TileSize::S256;
            let mut cache = LineTiles::new(false,true,size).with_multi_band(enabled);
            cache.begin_cold_replay(&g,v,c,true);
            let (mut builds,mut reuses) = (0,0);
            for step in 1..=REPLAY_STEPS {
                let camera = ReplayMotion::WideZoom.camera(c,v,step);
                let (_,_,sample) = cache.frame(&g,v,camera,true,&mut DrawStats::default()).unwrap();
                assert!(cache.active.as_ref().unwrap().band.accepts(v,camera));
                assert!(sample.bands <= 1 + RETAINED_BANDS);
                assert!(sample.entries + cache.retained.iter().map(|a| a.entries.len()).sum::<usize>() <= size.capacity());
                assert!(sample.total_bytes <= 128*1024*1024);
                builds += sample.builds;
                reuses += sample.band_reused as usize;
            }
            (builds,reuses)
        };
        let single = run(false);
        let multi = run(true);
        assert_eq!(single.1,0);
        assert!(multi.1 > 0 && multi.0 < single.0, "{single:?} -> {multi:?}");
    }
    #[test]
    fn multi_band_evicts_old_bands_under_pressure() {
        let v = Viewport::new(1200.0,800.0,1.25).unwrap();
        let g = Geometry::default();
        let size = TileSize::S512;
        let mut cache = LineTiles::new(false,true,size).with_multi_band(true);
        for zoom in [10.0,11.0,12.0,13.0,14.0,15.0,16.0,17.0] {
            let (_,_,sample) = cache.frame(&g,v,Camera::from_lat_lon(55.518843,59.587983,zoom).unwrap(),true,&mut DrawStats::default()).unwrap();
            assert!(sample.bands <= 1 + RETAINED_BANDS);
            assert!(sample.entries + cache.retained.iter().map(|a| a.entries.len()).sum::<usize>() <= size.capacity());
        }
        let (_,_,sample) = cache.frame(&g,v,Camera::from_lat_lon(55.518843,59.587983,10.0).unwrap(),true,&mut DrawStats::default()).unwrap();
        assert!(!sample.band_reused && sample.builds > 0);
    }
    #[test]
    fn soft_pixel_target_evicts_old_bands_first_and_protects_active() {
        let v = Viewport::new(1200.0,800.0,1.25).unwrap();
        let g = Geometry::default();
        let rect = PixelRect::full(256);
        let bytes = rect.bytes();
        let mut cache = LineTiles::new(false,true,TileSize::S256)
            .with_multi_band(true).with_pixel_target(2*bytes);
        // Synthetic cache entries: only metadata is needed for accounting.
        for zoom in [10.0,11.0,12.0] {
            let c = Camera::from_lat_lon(55.518843,59.587983,zoom).unwrap();
            assert!(!cache.select(&g,v,c,true,false));
            cache.active.as_mut().unwrap().entries.insert((0,0),Some(CachedTile { rect, picture: Image::default() }));
        }
        assert_eq!(cache.trim_pixel_target(bytes),(bytes,1));
        assert_eq!(cache.retained.len(),1);
        assert_eq!(cache.retained[0].band.zoom,11.0);
        assert_eq!(cache.active.as_ref().unwrap().band.zoom,12.0);
        // If the active band itself exceeds the target, keep it intact.
        cache.pixel_target = Some(bytes/2);
        assert_eq!(cache.trim_pixel_target(bytes),(0,1));
        assert_eq!(cache.active.as_ref().unwrap().entries.len(),1);
        assert_eq!(cache.active.as_ref().unwrap().bytes(),bytes);
        assert_eq!(cache.trim_pixel_target(bytes),(0,0));
    }
    #[test]
    fn crop_keeps_every_nontransparent_pixel_and_guard() {
        for tile_size in SIZES {
            let side = tile_size.pixels();
            let mut full = vec![0u8; PixelRect::full(side).bytes()];
            assert_eq!(PixelRect::bounds(&full,side),None);
            // Include very faint AA pixels, and exercise an actual tile edge.
            for (x,y,rgba) in [(0usize,12usize,[1u8,0,0,1]),(7,20,[8,9,10,12])] {
                let i=(y*side as usize+x)*4;
                full[i..i+4].copy_from_slice(&rgba);
            }
            let rect=PixelRect::bounds(&full,side).unwrap();
            assert_eq!(rect,PixelRect { x:0,y:10,w:10,h:13 });
            let mut cropped=vec![0u8;rect.bytes()];
            rect.copy_pixels(&full,&mut cropped,side);
            let mut restored=vec![0u8;full.len()];
            for (i,row) in cropped.chunks_exact(rect.w as usize*4).enumerate() {
                let start=((rect.y as usize+i)*side as usize+rect.x as usize)*4;
                restored[start..start+row.len()].copy_from_slice(row);
            }
            assert_eq!(restored,full);
            let n=full.len();
            full[n-1]=1;
            assert_eq!(PixelRect::bounds(&full,side).unwrap(),PixelRect { x:0,y:10,w:side,h:side-10 });
        }
    }
    #[test]
    fn compact_placement_preserves_tile_transform_and_clips_area() {
        for tile_size in SIZES {
            let side = tile_size.pixels();
            let full = TileView { left:-16.0,top:8.0,tile_width:256.0,tile_height:384.0,picture:Image::default() };
            let cropped=PixelRect { x:side/16,y:side/32,w:side-side/16,h:side-side/32 }.place(full,side);
            assert_eq!((cropped.left,cropped.top,cropped.tile_width,cropped.tile_height),(0.0,20.0,240.0,372.0));
            let v=Viewport { w:100.0,h:100.0,dpi:2.0 };
            assert_eq!(visible_pixels(&cropped,v),100.0*80.0*4.0);
        }
    }
    #[test]
    fn shared_edges_and_scale() {
        let c = Camera::from_lat_lon(55.518843,59.587983,13.0).unwrap();
        let v = Viewport::new(3000.0,1571.2,1.25).unwrap();
        for tile_size in SIZES {
            let b = Band::new(v,c,tile_size);
            for step in 0..=REPLAY_STEPS {
                let c = replay_camera(c,v,step);
                for id in b.ids(v,c).unwrap() {
                    let p = b.placement(id,v,c,Image::default());
                    let q = b.placement((id.0+1,id.1),v,c,Image::default());
                    let t = b.placement((id.0,id.1+1),v,c,Image::default());
                    assert!((p.left+p.tile_width-q.left).abs()<0.001);
                    assert!((p.top+p.tile_height-t.top).abs()<0.001);
                    assert!(p.tile_width>0.0 && p.tile_height>0.0);
                }
            }
        }
    }
}
